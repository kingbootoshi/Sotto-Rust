use crate::{later, trace};
use objc2::{
    class, msg_send,
    runtime::{AnyObject, Bool},
};
use objc2_foundation::NSString;
use sotto::core;
use std::{cell::RefCell, collections::VecDeque, ffi::c_void};

type Ref = *const c_void;
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(opts: Ref) -> bool;
    static kAXTrustedCheckOptionPrompt: Ref;
    fn CGEventSourceCreate(state: i32) -> Ref;
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventPost(tap: u32, event: Ref);
    fn CFRelease(value: Ref);
}

pub fn trusted() -> bool {
    std::env::var_os("SOTTO_TEST_HOME").is_none() && unsafe { AXIsProcessTrusted() }
}

pub fn prompt() {
    if trusted() {
        return;
    }
    unsafe {
        let yes: *mut AnyObject = msg_send![class!(NSNumber), numberWithBool: true];
        let opts: *mut AnyObject = msg_send![class!(NSDictionary), dictionaryWithObject: yes, forKey: kAXTrustedCheckOptionPrompt.cast::<AnyObject>()];
        AXIsProcessTrustedWithOptions(opts.cast());
    }
}

pub fn copy(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    unsafe {
        let board: *mut AnyObject = if std::env::var_os("SOTTO_TEST_HOME").is_some() {
            msg_send![class!(NSPasteboard), pasteboardWithName: &*NSString::from_str("app.sotto.isolatedQA")]
        } else {
            msg_send![class!(NSPasteboard), generalPasteboard]
        };
        let _: isize = msg_send![board, clearContents];
        let ok: Bool = msg_send![board, setString: &*NSString::from_str(text), forType: &*NSString::from_str("public.utf8-plain-text")];
        ok.as_bool()
    }
}

thread_local! { static QUEUE: RefCell<VecDeque<Option<(u64,String)>>> = const { RefCell::new(VecDeque::new()) }; }

pub fn enqueue(id: u64, text: String) {
    let first = QUEUE.with_borrow_mut(|q| {
        q.push_back(Some((id, text)));
        q.len() == 1
    });
    if first {
        later(0., move || dispatch(id, 0));
    }
}

fn dispatch(id: u64, attempt: u8) {
    let held: usize = unsafe { msg_send![class!(NSEvent), modifierFlags] };
    if attempt < 16 && held & (0xf << 17) != 0 {
        later(0.005, move || dispatch(id, attempt + 1));
        return;
    }
    let Some(text) = QUEUE.with_borrow_mut(|q| core::claim(q.front_mut()?, id)) else {
        return;
    };
    let authorized = trusted();
    if !core::post(authorized, authorized && copy(&text), !text.is_empty()) || !unsafe { paste() } {
        super::app::paste_failed(id);
    } else {
        trace("paste_post", id);
    }
    let next = QUEUE.with_borrow_mut(|q| {
        q.pop_front();
        Some(q.front()?.as_ref()?.0)
    });
    if let Some(next) = next {
        later(0., move || dispatch(next, 0));
    }
}

unsafe fn paste() -> bool {
    let source = CGEventSourceCreate(0);
    if source.is_null() {
        return false;
    }
    let keys = [
        (55, true, 1 << 20),
        (9, true, 1 << 20),
        (9, false, 1 << 20),
        (55, false, 0),
    ];
    let events = keys.map(|(key, down, _)| CGEventCreateKeyboardEvent(source, key, down));
    let ready = events.iter().all(|e| !e.is_null());
    for (event, (_, _, flags)) in events.into_iter().zip(keys) {
        if ready {
            CGEventSetFlags(event, flags);
            CGEventPost(0, event);
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        if !event.is_null() {
            CFRelease(event);
        }
    }
    CFRelease(source);
    ready
}
