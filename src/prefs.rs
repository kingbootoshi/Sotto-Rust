use objc2::{msg_send, rc::Retained, AnyThread};
use objc2_foundation::{NSString, NSUserDefaults};

fn defaults() -> Retained<NSUserDefaults> {
    if std::env::var_os("SOTTO_TEST_HOME").is_some() {
        thread_local! {
            static QA: Retained<NSUserDefaults> = unsafe {
                msg_send![NSUserDefaults::alloc(), initWithSuiteName: &*NSString::from_str("app.sotto.isolatedQA")]
            };
        }
        return QA.with(Clone::clone);
    }
    NSUserDefaults::standardUserDefaults()
}

pub fn get(key: &str) -> String {
    let value = defaults().stringForKey(&NSString::from_str(key));
    value.map(|s| s.to_string()).unwrap_or_else(|| {
        match key {
            "hotkey" => "rightCommand",
            "launchStyle" => "laser",
            "soundPack" => "sotto",
            _ => unreachable!(),
        }
        .to_owned()
    })
}

pub fn flag(key: &str) -> bool {
    let defaults = defaults();
    let name = NSString::from_str(key);
    if key == "soundsEnabled" && defaults.objectForKey(&name).is_none() {
        return true;
    }
    defaults.boolForKey(&name)
}

pub fn set(key: &str, value: &str) {
    unsafe {
        defaults().setObject_forKey(Some(&NSString::from_str(value)), &NSString::from_str(key));
    }
}

pub fn set_flag(key: &str, value: bool) {
    defaults().setBool_forKey(value, &NSString::from_str(key));
}

pub fn model() -> i32 {
    if flag("useMultilingualModel") {
        3
    } else {
        2
    }
}

pub fn model_label(model: i32) -> &'static str {
    match model {
        3 => "Parakeet v3 (multilingual)",
        2 => "Parakeet v2 (English)",
        _ => unreachable!(),
    }
}
