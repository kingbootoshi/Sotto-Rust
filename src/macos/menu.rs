use super::{app, history_window, input, settings};
use crate::vocabulary;
use objc2::{
    class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSWorkspace};
use objc2_foundation::{ns_string, NSObject, NSString, NSURL};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SottoActions"]
    struct Actions;
    impl Actions {
        #[unsafe(method(willTerminate:))]
        fn terminating(&self, _: &AnyObject) { app::drain(); }
        #[unsafe(method(history:))]
        fn history(&self, _: &AnyObject) { history_window::show(); }
        #[unsafe(method(settings:))]
        fn settings(&self, _: &AnyObject) { settings::show(); }
        #[unsafe(method(recover:))]
        fn recover(&self, _: &AnyObject) { app::recover(); }
        #[unsafe(method(vocabulary:))]
        fn vocabulary(&self, _: &AnyObject) {
            match vocabulary::ensure() {
                Ok(path) => { NSWorkspace::sharedWorkspace().openURL(&NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))); }
                Err(e) => eprintln!("Vocabulary: {e}"),
            }
        }
    }
);

fn add(menu: &NSMenu, title: &str, key: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
    unsafe {
        menu.addItemWithTitle_action_keyEquivalent(
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    }
}

pub fn edit_commands(app: &NSApplication, mtm: MainThreadMarker) {
    let main = NSMenu::new(mtm);
    let file = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("File"));
    let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));
    add(&file, "Close Window", "w", Some(sel!(performClose:)));
    add(&edit, "Undo", "z", Some(sel!(undo:)));
    add(&edit, "Redo", "Z", Some(sel!(redo:)));
    edit.addItem(&NSMenuItem::separatorItem(mtm));
    for (name, key, action) in [
        ("Cut", "x", sel!(cut:)),
        ("Copy", "c", sel!(copy:)),
        ("Paste", "v", sel!(paste:)),
        ("Select All", "a", sel!(selectAll:)),
    ] {
        add(&edit, name, key, Some(action));
    }
    for menu in [file, edit] {
        add(&main, "", "", None).setSubmenu(Some(&menu));
    }
    app.setMainMenu(Some(&main));
}

pub struct Menu {
    item: Retained<NSStatusItem>,
    _target: Retained<Actions>,
    hint: Retained<NSMenuItem>,
    status: Retained<NSMenuItem>,
    pending: Retained<NSMenuItem>,
}

impl Menu {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(-2.);
        let m = NSMenu::new(mtm);
        let target: Retained<Actions> = unsafe { msg_send![Actions::alloc(mtm), init] };
        unsafe {
            objc2_foundation::NSNotificationCenter::defaultCenter()
                .addObserver_selector_name_object(
                    &target,
                    sel!(willTerminate:),
                    Some(objc2_app_kit::NSApplicationWillTerminateNotification),
                    None,
                );
        }
        let hint = add(&m, &input::hint(), "", None);
        let status = add(&m, "Model: not loaded", "", None);
        hint.setEnabled(false);
        status.setEnabled(false);
        m.addItem(&NSMenuItem::separatorItem(mtm));
        let command = |name, key, action| {
            let entry = add(&m, name, key, Some(action));
            unsafe {
                entry.setTarget(Some(&target));
            }
            entry
        };
        let pending = command("Recover Unfinished Recordings", "", sel!(recover:));
        pending.setHidden(true);
        for (title, key, action, symbol) in [
            ("History…", "h", sel!(history:), "clock.arrow.circlepath"),
            (
                "Vocabulary…",
                "",
                sel!(vocabulary:),
                "character.book.closed",
            ),
        ] {
            let entry = command(title, key, action);
            unsafe {
                let image: *mut AnyObject = msg_send![class!(NSImage), imageWithSystemSymbolName:&*NSString::from_str(symbol), accessibilityDescription:std::ptr::null::<NSString>()];
                let _: () = msg_send![&*entry, setImage:image];
            }
        }
        command("Settings…", ",", sel!(settings:));
        m.addItem(&NSMenuItem::separatorItem(mtm));
        add(&m, "Quit Sotto", "q", Some(sel!(terminate:)));
        item.setMenu(Some(&m));
        let menu = Self {
            item,
            _target: target,
            hint,
            status,
            pending,
        };
        menu.recording(false);
        menu
    }
    pub fn hint(&self) {
        self.hint.setTitle(&NSString::from_str(&input::hint()));
    }
    pub fn status(&self, text: &str) {
        self.status.setTitle(&NSString::from_str(text));
    }
    pub fn pending(&self, n: Option<usize>) {
        let title = match n {
            Some(n) => format!("Recover Unfinished Recordings ({n})"),
            None => "History unavailable. Try recovery again".to_owned(),
        };
        self.pending.setTitle(&NSString::from_str(&title));
        self.pending.setHidden(n == Some(0));
    }
    pub fn recording(&self, active: bool) {
        unsafe {
            let mut image: *mut AnyObject = msg_send![class!(NSImage), imageWithSystemSymbolName:ns_string!("waveform"), accessibilityDescription:ns_string!("Sotto")];
            if active {
                let color: *mut AnyObject = msg_send![class!(NSColor), colorWithSRGBRed:1f64, green:0.62f64, blue:0.11f64, alpha:1f64];
                let colors: *mut AnyObject = msg_send![class!(NSArray), arrayWithObject:color];
                let config: *mut AnyObject = msg_send![class!(NSImageSymbolConfiguration), configurationWithPaletteColors:colors];
                image = msg_send![image, imageWithSymbolConfiguration:config];
            }
            let _: () = msg_send![image,setTemplate:!active];
            let button: *mut AnyObject = msg_send![&*self.item, button];
            let _: () = msg_send![button,setImage:image];
        }
    }
}
