use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSAutoresizingMaskOptions as Mask, NSBox, NSButton, NSColor,
    NSControl, NSControlSize, NSControlStateValueOn, NSFont, NSFontWeightSemibold, NSLineBreakMode,
    NSPopUpButton, NSSwitch, NSTextAlignment, NSTextField, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{ns_string, NSError, NSObject, NSObjectProtocol, NSSize, NSString};

use super::{app, history_window, sound};
use crate::prefs;
use controls::{rect, rounded, window};

pub(super) mod controls {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSBackingStoreType, NSBox, NSBoxType, NSColor, NSTitlePosition, NSWindow, NSWindowStyleMask,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    pub fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    pub fn window(
        mtm: MainThreadMarker,
        title: &NSString,
        size: NSSize,
        style: NSWindowStyleMask,
    ) -> Retained<NSWindow> {
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::new(NSPoint::new(0.0, 0.0), size),
                NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | style,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // Both controllers retain and reopen the same window after a close.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(title);
        window.center();
        window
    }

    pub fn rounded(
        mtm: MainThreadMarker,
        frame: NSRect,
        radius: f64,
        fill: &NSColor,
        border: Option<&NSColor>,
    ) -> Retained<NSBox> {
        let view = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        view.setBoxType(NSBoxType::Custom);
        view.setTitlePosition(NSTitlePosition::NoTitle);
        view.setContentViewMargins(NSSize::new(0.0, 0.0));
        view.setCornerRadius(radius);
        view.setFillColor(fill);
        view.setBorderWidth(if border.is_some() { 1.0 } else { 0.0 });
        if let Some(color) = border {
            view.setBorderColor(color);
        }
        view
    }
}

const HOTKEYS: &[(&str, &str)] = &[
    ("fn", "Hold Fn (globe)"),
    ("rightCommand", "Hold Right Command"),
    ("rightOption", "Hold Right Option"),
    ("rightControl", "Hold Right Control"),
];
const STYLES: &[(&str, &str)] = &[
    ("laser", "Laser Beam (fastest, 78ms)"),
    ("turboStreak", "Turbo Streak (slingshot, 130ms)"),
    ("plasmaLance", "Plasma Lance (streak + laser wake, 110ms)"),
];
const PACKS: &[(&str, &str)] = &[
    (
        "sotto",
        "Sotto — the certified set (F/C, wood + felt + swell)",
    ),
    ("velvetThud", "Velvet Thud — sub pulses you feel"),
    ("warmGlass", "Warm Glass — muted mallet tones"),
    ("woodBar", "Wood Bar — round marimba notes"),
    ("breath", "Breath — pure air, almost silent"),
    ("heartbeat", "Heartbeat — lub-dub pulses"),
];

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {
    #[link_name = "OBJC_CLASS_$_SMAppService"]
    static APP_SERVICE: AnyClass;
}

fn login_service() -> Retained<AnyObject> {
    unsafe { msg_send![&APP_SERVICE, mainAppService] }
}

fn login_enabled() -> bool {
    const SM_APP_SERVICE_STATUS_ENABLED: isize = 1;
    let status: isize = unsafe { msg_send![&*login_service(), status] };
    status == SM_APP_SERVICE_STATUS_ENABLED
}

const WIDTH: f64 = 400.0;
const INSET: f64 = 20.0;
const GROUP: f64 = WIDTH - 2.0 * INSET;
const ROW: f64 = 38.0;
const SECTION: f64 = 2.0 * ROW + 44.0;

struct Settings {
    window: Retained<NSWindow>,
    pack: Retained<NSPopUpButton>,
    pack_label: Retained<NSTextField>,
    login: Retained<NSSwitch>,
    login_error: Retained<NSTextField>,
    app_group: Retained<NSBox>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = Settings]
    struct SottoSettings;

    unsafe impl NSObjectProtocol for SottoSettings {}

    impl SottoSettings {
        #[unsafe(method(changeHotkey:))]
        fn change_hotkey(&self, sender: &NSPopUpButton) {
            if select(sender, "hotkey", HOTKEYS) {
                app::settings_changed();
            }
        }

        #[unsafe(method(changeModel:))]
        fn change_model(&self, sender: &NSPopUpButton) {
            let multilingual = sender.indexOfSelectedItem() == 1;
            if multilingual != prefs::flag("useMultilingualModel") {
                prefs::set_flag("useMultilingualModel", multilingual);
                app::settings_changed();
            }
        }

        #[unsafe(method(changeLaunchStyle:))]
        fn change_launch_style(&self, sender: &NSPopUpButton) {
            select(sender, "launchStyle", STYLES);
        }

        #[unsafe(method(toggleInstantPaste:))]
        fn toggle_instant_paste(&self, sender: &NSSwitch) {
            prefs::set_flag("instantPaste", sender.state() == NSControlStateValueOn);
        }

        #[unsafe(method(toggleSounds:))]
        fn toggle_sounds(&self, sender: &NSSwitch) {
            let enabled = sender.state() == NSControlStateValueOn;
            prefs::set_flag("soundsEnabled", enabled);
            self.ivars().enable_pack(enabled);
        }

        #[unsafe(method(changeSoundPack:))]
        fn change_sound_pack(&self, sender: &NSPopUpButton) {
            if select(sender, "soundPack", PACKS) {
                sound::play("arrive");
            }
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, sender: &NSSwitch) {
            let service = login_service();
            let result: Result<(), Retained<NSError>> = unsafe {
                if sender.state() == NSControlStateValueOn {
                    msg_send![&service, registerAndReturnError: _]
                } else {
                    msg_send![&service, unregisterAndReturnError: _]
                }
            };
            sender.setState(login_enabled() as isize);
            self.ivars().set_login_error(result.err().as_deref());
        }

        #[unsafe(method(openHistoryFolder:))]
        fn open_folder(&self, _: &NSButton) {
            history_window::open_folder();
        }
    }
);

fn select(sender: &NSPopUpButton, key: &str, options: &[(&str, &str)]) -> bool {
    let Some(&(value, _)) = options.get(sender.indexOfSelectedItem() as usize) else {
        return false;
    };
    if prefs::get(key) == value {
        return false;
    }
    prefs::set(key, value);
    true
}

fn caption(mtm: MainThreadMarker, text: &NSString) -> Retained<NSTextField> {
    let label = NSTextField::wrappingLabelWithString(text, mtm);
    label.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    label.setTextColor(Some(&NSColor::secondaryLabelColor()));
    label.setPreferredMaxLayoutWidth(GROUP - 24.0);
    label
}

fn caption_height(label: &NSTextField) -> f64 {
    label
        .sizeThatFits(NSSize::new(GROUP - 24.0, f64::MAX))
        .height
        .ceil()
}

fn section(form: &NSView, title: &str, bottom: f64) -> Retained<NSBox> {
    let mtm = form.mtm();
    let heading = NSTextField::labelWithString(&NSString::from_str(title), mtm);
    heading.setFont(Some(&NSFont::systemFontOfSize_weight(13.0, unsafe {
        NSFontWeightSemibold
    })));
    heading.setFrame(rect(INSET, bottom + ROW * 2.0 + 6.0, GROUP, 18.0));
    heading.setAutoresizingMask(Mask::ViewMinYMargin);
    form.addSubview(&heading);
    let group = rounded(
        mtm,
        rect(INSET, bottom, GROUP, ROW * 2.0),
        10.0,
        &NSColor::quaternarySystemFillColor(),
        Some(&NSColor::quaternaryLabelColor()),
    );
    group.setAutoresizingMask(Mask::ViewMinYMargin);
    form.addSubview(&group);
    let rule = rounded(
        mtm,
        rect(12.0, ROW, GROUP - 24.0, 0.5),
        0.0,
        &NSColor::separatorColor(),
        None,
    );
    group.contentView().unwrap().addSubview(&rule);
    group
}

fn popup(mtm: MainThreadMarker, key: &str, options: &[(&str, &str)]) -> Retained<NSPopUpButton> {
    let button = NSPopUpButton::new(mtm);
    let value = prefs::get(key);
    for (index, &(raw, title)) in options.iter().enumerate() {
        button.addItemWithTitle(&NSString::from_str(title));
        if raw == value {
            button.selectItemAtIndex(index as isize);
        }
    }
    button
}

impl Settings {
    fn enable_pack(&self, enabled: bool) {
        self.pack.setEnabled(enabled);
        self.pack_label.setEnabled(enabled);
    }

    fn set_login_error(&self, error: Option<&NSError>) {
        let label = &self.login_error;
        let height = if let Some(error) = error {
            label.setStringValue(&NSString::from_str(&format!(
                "Launch at login needs the bundled Sotto.app: {}",
                error.localizedDescription()
            )));
            caption_height(label) + 12.0
        } else {
            0.0
        };
        label.setHidden(error.is_none());
        let mut group = self.app_group.frame();
        let delta = ROW * 2.0 + height - group.size.height;
        let mut frame = self.window.frame();
        frame.origin.y -= delta;
        frame.size.height += delta;
        self.window.setFrame_display(frame, true);
        group.size.height += delta;
        self.app_group.setFrame(group);
        label.setFrame(rect(
            INSET + 12.0,
            group.origin.y + ROW + 6.0,
            GROUP - 24.0,
            (height - 12.0).max(0.0),
        ));
    }
}

impl SottoSettings {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let help = caption(mtm, ns_string!("Tap or hold the hotkey, speak, tap again. The transcript shoots straight to your cursor as soon as Parakeet finishes."));
        let help_height = caption_height(&help);
        let bottom = INSET + help_height + 24.0 + 16.0;
        let win = window(
            mtm,
            ns_string!("Sotto Settings"),
            NSSize::new(WIDTH, bottom + 4.0 * SECTION),
            NSWindowStyleMask::empty(),
        );
        let form = win.contentView().unwrap();
        let app_group = section(&form, "App", bottom);
        app_group.setAutoresizingMask(Mask::empty());
        let login_error = caption(mtm, ns_string!(""));
        login_error.setHidden(true);
        form.addSubview(&login_error);
        let ivars = Settings {
            window: win,
            pack: popup(mtm, "soundPack", PACKS),
            pack_label: NSTextField::labelWithString(ns_string!("Sound pack"), mtm),
            login: NSSwitch::new(mtm),
            login_error,
            app_group,
        };
        let this = Self::alloc(mtm).set_ivars(ivars);
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        let state = this.ivars();
        let dictation = bottom + 3.0 * SECTION;
        let delivery = bottom + 2.0 * SECTION;
        let sounds = bottom + SECTION;
        section(&form, "Dictation", dictation);
        let hotkey = popup(mtm, "hotkey", HOTKEYS);
        this.picker(
            &hotkey,
            &NSTextField::labelWithString(ns_string!("Hotkey"), mtm),
            dictation + ROW,
            sel!(changeHotkey:),
        );
        let model = NSPopUpButton::new(mtm);
        model.addItemWithTitle(ns_string!("Parakeet v2 — English, best accuracy"));
        model.addItemWithTitle(ns_string!("Parakeet v3 — 25 languages"));
        model.selectItemAtIndex(prefs::flag("useMultilingualModel") as isize);
        this.picker(
            &model,
            &NSTextField::labelWithString(ns_string!("Model"), mtm),
            dictation,
            sel!(changeModel:),
        );

        section(&form, "Delivery", delivery);
        let style = popup(mtm, "launchStyle", STYLES);
        this.picker(
            &style,
            &NSTextField::labelWithString(ns_string!("Launch style"), mtm),
            delivery + ROW,
            sel!(changeLaunchStyle:),
        );
        this.toggle(
            &NSSwitch::new(mtm),
            "Paste before animation finishes (0ms visual tax)",
            prefs::flag("instantPaste"),
            delivery,
            sel!(toggleInstantPaste:),
        );

        section(&form, "Sounds", sounds);
        let enabled = prefs::flag("soundsEnabled");
        this.toggle(
            &NSSwitch::new(mtm),
            "Sound effects",
            enabled,
            sounds + ROW,
            sel!(toggleSounds:),
        );
        this.picker(
            &state.pack,
            &state.pack_label,
            sounds,
            sel!(changeSoundPack:),
        );
        state.enable_pack(enabled);

        this.toggle(
            &state.login,
            "Launch at login",
            login_enabled(),
            bottom + ROW,
            sel!(toggleLogin:),
        );
        let folder = unsafe {
            NSButton::buttonWithTitle_target_action(
                ns_string!("Open History Folder"),
                Some(&this),
                Some(sel!(openHistoryFolder:)),
                mtm,
            )
        };
        folder.sizeToFit();
        let size = folder.frame().size;
        folder.setFrame(rect(
            INSET + 8.0,
            bottom + (ROW - size.height) / 2.0,
            size.width,
            size.height,
        ));
        form.addSubview(&folder);
        form.addSubview(&rounded(
            mtm,
            rect(INSET, INSET, GROUP, help_height + 24.0),
            10.0,
            &NSColor::quaternarySystemFillColor(),
            Some(&NSColor::quaternaryLabelColor()),
        ));
        help.setFrame(rect(INSET + 12.0, INSET + 12.0, GROUP - 24.0, help_height));
        form.addSubview(&help);
        this
    }

    fn toggle(&self, control: &NSSwitch, text: &str, enabled: bool, y: f64, action: Sel) {
        control.setState(enabled as isize);
        control.setControlSize(NSControlSize::Small);
        control.sizeToFit();
        let size = control.frame().size;
        let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), self.mtm());
        self.row(&label, control, y, size, action);
    }

    fn picker(&self, button: &NSPopUpButton, label: &NSTextField, y: f64, action: Sel) {
        button.setBordered(false);
        button.setAlignment(NSTextAlignment::Right);
        button.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        label.sizeToFit();
        self.row(
            label,
            button,
            y,
            NSSize::new(GROUP - label.frame().size.width - 32.0, 26.0),
            action,
        );
    }

    fn row(&self, label: &NSTextField, control: &NSControl, y: f64, size: NSSize, action: Sel) {
        let form = self.ivars().window.contentView().unwrap();
        let width = GROUP - size.width - 28.0;
        label.setPreferredMaxLayoutWidth(width);
        let height = label
            .sizeThatFits(NSSize::new(width, f64::MAX))
            .height
            .ceil()
            .max(18.0);
        label.setFrame(rect(INSET + 12.0, y + (ROW - height) / 2.0, width, height));
        control.setFrame(rect(
            WIDTH - INSET - size.width - 10.0,
            y + (ROW - size.height) / 2.0,
            size.width,
            size.height,
        ));
        control.setAccessibilityLabel(Some(&label.stringValue()));
        unsafe {
            control.setTarget(Some(self));
            control.setAction(Some(action));
        }
        let children: [&NSView; 2] = [label, control];
        for view in children {
            view.setAutoresizingMask(Mask::ViewMinYMargin);
            form.addSubview(view);
        }
    }
}

thread_local! {
    static SETTINGS: Retained<SottoSettings> = SottoSettings::new(MainThreadMarker::new().unwrap());
}

pub fn show() {
    SETTINGS.with(|settings| {
        settings.ivars().login.setState(login_enabled() as isize);
        settings.ivars().window.makeKeyAndOrderFront(None);
        NSApplication::sharedApplication(settings.mtm()).activate();
    });
}
