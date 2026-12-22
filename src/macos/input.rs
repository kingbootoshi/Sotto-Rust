use super::app;
use crate::prefs;
use block2::RcBlock;
use objc2::{
    class, msg_send,
    runtime::{AnyObject, Bool},
};
use objc2_foundation::NSString;
use std::cell::Cell;

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

pub fn authorized() -> bool {
    unsafe {
        let status: isize =
            msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio];
        status == 3
    }
}

pub fn request(id: u64) {
    let callback = RcBlock::new(move |grant: Bool| {
        dispatch2::DispatchQueue::main().exec_async(move || app::permission(id, grant.as_bool()));
    });
    unsafe {
        let _: () = msg_send![class!(AVCaptureDevice), requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*callback];
    }
}

fn key() -> (u16, usize, &'static str) {
    match prefs::get("hotkey").as_str() {
        "fn" => (63, 1 << 23, "fn"),
        "rightOption" => (61, 1 << 19, "right ⌥"),
        "rightControl" => (62, 1 << 18, "right ⌃"),
        _ => (54, 1 << 20, "right ⌘"),
    }
}

pub fn hint() -> String {
    format!(
        "Tap {} to dictate, tap again to stop, Esc skips the paste",
        key().2
    )
}

thread_local! { static HELD: Cell<Option<(u16,usize)>> = const { Cell::new(None) }; }

unsafe fn monitor(event: *mut AnyObject) {
    let code: u16 = msg_send![event, keyCode];
    let kind: usize = msg_send![event, type];
    if kind == 10 {
        if code == 53 {
            app::escape();
        }
        return;
    }
    let (target, mask) = HELD.get().unwrap_or_else(|| {
        let (code, mask, _) = key();
        (code, mask)
    });
    if target != code {
        return;
    }
    let flags: usize = msg_send![event, modifierFlags];
    let down = flags & mask != 0;
    if down == HELD.get().is_some() {
        return;
    }
    HELD.set(down.then_some((target, mask)));
    app::edge(down);
}

pub fn install() {
    unsafe {
        let mask = (1usize << 12) | (1usize << 10);
        let global = RcBlock::new(|event: *mut AnyObject| monitor(event));
        let local = RcBlock::new(|event: *mut AnyObject| {
            monitor(event);
            event
        });
        let _: *mut AnyObject = msg_send![class!(NSEvent), addGlobalMonitorForEventsMatchingMask: mask, handler: &*global];
        let _: *mut AnyObject = msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: mask, handler: &*local];
    }
}
