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

fn modifier_time(key: (u16, usize), down: bool, seconds: f64) -> Option<u64> {
    if down == HELD.get().is_some() {
        return None;
    }
    let ns = (seconds * 1_000_000_000.).round();
    if !(1.0..u64::MAX as f64).contains(&ns) {
        return None;
    }
    HELD.set(down.then_some(key));
    Some(ns as u64)
}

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
    let seconds: f64 = msg_send![event, timestamp];
    if let Some(at_ns) = modifier_time((target, mask), down, seconds) {
        app::edge(down, at_ns);
    }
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

#[test]
fn invalid_and_duplicate_edges_leave_the_held_key_unchanged() {
    let key = (54, 1 << 20);
    for seconds in [f64::NAN, f64::INFINITY, -1., 0., f64::MAX] {
        assert_eq!(modifier_time(key, true, seconds), None);
        assert_eq!(HELD.get(), None);
        assert_eq!(modifier_time(key, true, 10. + 0.6e-9), Some(10_000_000_001));
        assert_eq!(modifier_time(key, true, 10.4), None);
        assert_eq!(modifier_time(key, false, seconds), None);
        assert_eq!(HELD.get(), Some(key));
        assert_eq!(modifier_time(key, false, 10.45), Some(10_450_000_000));
        assert_eq!(modifier_time(key, false, 11.), None);
    }
}

#[test]
fn modifier_seconds_round_to_the_hold_boundary_at_long_uptimes() {
    let key = (54, 1 << 20);
    for ms in [449_u64, 450, 451] {
        let start = 1_234_567.891;
        let down = modifier_time(key, true, start).unwrap();
        let up = modifier_time(key, false, start + ms as f64 / 1000.).unwrap();
        assert_eq!(up - down, ms * 1_000_000);
    }
}
