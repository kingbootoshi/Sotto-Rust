mod history;
mod macos;
mod prefs;
mod recognition;
mod vocabulary;

use block2::RcBlock;
use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
use std::ptr::NonNull;
use std::{cell::RefCell, path::PathBuf, process::exit};

extern "C" {
    fn dispatch_main() -> !;
    fn clock_gettime_nsec_np(clock: u32) -> u64;
}

pub fn trace(stage: &str, id: u64) {
    static TRACE: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("SOTTO_TRACE").is_some());
    if *TRACE {
        eprintln!("sotto\t{}\t{id}\t{stage}", unsafe {
            clock_gettime_nsec_np(8)
        });
    }
}

pub fn later(seconds: f64, f: impl FnOnce() + 'static) {
    let f = RefCell::new(Some(f));
    let block = RcBlock::new(move |_: NonNull<NSTimer>| {
        if let Some(f) = f.take() {
            f();
        }
    });
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(seconds, false, &block);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

fn main() {
    objc2::rc::autoreleasepool(|_| {
        let mut args = std::env::args_os().skip(1);
        let mode = args.next();
        let mode = mode.as_deref().and_then(|s| s.to_str());
        if mode == Some("transcribe") {
            let Some(path) = args.next().map(PathBuf::from) else {
                eprintln!("error: missing audio file");
                exit(1);
            };
            let model = prefs::model();
            std::thread::spawn(move || {
                objc2::rc::autoreleasepool(|_| match recognition::cli(&path, model) {
                    Ok(w) => {
                        println!("{}", w.text);
                        eprintln!(
                            "confidence={:.3} audio={:.2}s processing={:.2}s",
                            w.confidence, w.duration, w.processing
                        );
                        exit(0);
                    }
                    Err(e) => {
                        eprintln!("error: {e}");
                        exit(1);
                    }
                })
            });
            unsafe { dispatch_main() }
        }
        macos::app::run(mode);
    });
}
