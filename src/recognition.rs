use crate::{history, prefs, trace, vocabulary};
use std::{
    ffi::{c_char, c_void, CStr, CString},
    path::Path,
    sync::mpsc,
    thread,
};

pub struct Words {
    pub text: String,
    pub confidence: f64,
    pub duration: f64,
    pub processing: f64,
}

type Reply = Result<Option<Words>, String>;
type Done = unsafe extern "C" fn(*mut c_void, i32, *const c_char, f64, f64, f64, *const c_char);
extern "C" {
    fn sotto_prepare(model: i32, ctx: *mut c_void, done: Done);
    fn sotto_recognize(path: *const c_char, ctx: *mut c_void, done: Done);
}

unsafe extern "C" fn complete(
    ctx: *mut c_void,
    status: i32,
    text: *const c_char,
    confidence: f64,
    duration: f64,
    processing: f64,
    error: *const c_char,
) {
    // The bridge returns this token exactly once. Both strings expire on return.
    let sender = Box::from_raw(ctx as *mut mpsc::Sender<Reply>);
    let reply = if status != 0 {
        Err(if error.is_null() {
            "Transcription failed.".into()
        } else {
            CStr::from_ptr(error).to_string_lossy().into_owned()
        })
    } else if text.is_null() {
        Ok(None)
    } else {
        Ok(Some(Words {
            text: CStr::from_ptr(text).to_string_lossy().into_owned(),
            confidence,
            duration,
            processing,
        }))
    };
    let _ = sender.send(reply);
}

fn call(send: impl FnOnce(*mut c_void)) -> Reply {
    let (tx, rx) = mpsc::channel::<Reply>();
    send(Box::into_raw(Box::new(tx)).cast());
    rx.recv().map_err(|_| "Speech engine disconnected.")?
}

fn load(model: i32) -> Result<(), String> {
    call(|ctx| unsafe { sotto_prepare(model, ctx, complete) }).map(|_| ())
}

fn recognize(id: u64, path: &Path) -> Result<Words, String> {
    let path = CString::new(path.to_str().ok_or("Invalid file path.")?)
        .map_err(|_| "Invalid file path.")?;
    trace("inference", id);
    let mut result = call(|ctx| unsafe { sotto_recognize(path.as_ptr(), ctx, complete) })?
        .ok_or("No result from speech engine.")?;
    result.text = vocabulary::apply(&result.text)?;
    trace("text", id);
    Ok(result)
}

pub fn cli(path: &Path, model: i32) -> Result<Words, String> {
    let _claim = history::repair(path)?;
    load(model)?;
    recognize(0, path)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Live,
    Interrupted,
    History,
    Recovery,
    Retry,
}
pub enum Job {
    Load(i32),
    Take(u64, Kind, history::Entry),
}
pub enum Response {
    Loaded(i32, Result<(), String>),
    Saved(u64, Result<String, String>),
    SaveFailed(u64, Option<String>),
}

pub fn worker() -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut model = None;
        for job in rx {
            let result = objc2::rc::autoreleasepool(|_| match job {
                Job::Load(version) => {
                    let result = load(version);
                    model = result.as_ref().ok().map(|_| version);
                    Response::Loaded(version, result)
                }
                Job::Take(id, kind, mut entry) => {
                    trace("dequeue", id);
                    if kind == Kind::Recovery {
                        // A scan isn't ownership: another process may have finalized
                        // this take while it waited in the queue.
                        entry = match history::lookup(entry.path) {
                            Ok(current) if current.unfinished => current,
                            Ok(_) => {
                                return Response::Saved(
                                    id,
                                    Err("Recording is already finalized.".into()),
                                )
                            }
                            Err(e) => return Response::Saved(id, Err(e)),
                        };
                    }
                    let result = match model {
                        Some(m) => {
                            entry.model = prefs::model_label(m).to_owned();
                            entry.repair().and_then(|_| recognize(id, &entry.path))
                        }
                        None => Err("The speech model is not ready.".into()),
                    };
                    match result {
                        Ok(words) => {
                            if matches!(kind, Kind::Interrupted | Kind::Recovery | Kind::Retry) {
                                entry.duration = words.duration;
                            }
                            let trimmed = words.text.trim();
                            entry.text = Some(if trimmed.len() == words.text.len() {
                                words.text
                            } else {
                                trimmed.to_owned()
                            });
                            entry.confidence = Some(words.confidence);
                            entry.processing_time = Some(words.processing);
                            entry.error = None;
                        }
                        Err(message) => {
                            if kind == Kind::Recovery {
                                return Response::Saved(id, Err(message));
                            }
                            entry.error = Some(message);
                            entry.text = None;
                            entry.confidence = None;
                            entry.processing_time = None;
                        }
                    }
                    entry.unfinished = false;
                    if history::save(&entry).is_err() {
                        return Response::SaveFailed(id, entry.text);
                    }
                    trace("commit", id);
                    Response::Saved(
                        id,
                        match entry.error {
                            Some(e) => Err(e),
                            None => Ok(entry.text.unwrap()),
                        },
                    )
                }
            });
            dispatch2::DispatchQueue::main()
                .exec_async(move || crate::macos::app::response(result));
        }
    });
    tx
}
