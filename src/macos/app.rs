use super::{
    delivery, flight, history_window, input,
    menu::{self, Menu},
    overlay, preview,
    recorder::Recorder,
    sound,
};
use crate::{
    history::{self, Entry},
    prefs,
    recognition::{self, Job, Kind, Response},
    trace, vocabulary,
};
use dispatch2::{DispatchQueue, DispatchQueueGlobalPriority, GlobalQueueIdentifier};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSEvent};
use objc2_foundation::NSPoint;
use sotto::core::{self, Action, Disposition, Event, State};
use std::{
    cell::{OnceCell, RefCell},
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::mpsc::Sender,
    time::Duration,
};

type Completion = Box<dyn FnOnce(Result<(), String>)>;

struct Pending {
    path: PathBuf,
    aim: Option<NSPoint>,
    kind: Kind,
    done: Option<Completion>,
}
struct App {
    menu: Option<Menu>,
    state: State,
    press_ns: u64,
    recorder: Recorder,
    active: Option<Entry>,
    worker: Sender<Job>,
    pending: Vec<Option<(u64, Pending)>>,
    recovery: VecDeque<Entry>,
    recovering: bool,
    scan: u64,
    background: u64,
    requested: i32,
    loads: usize,
    ready: bool,
}
thread_local! { static APP: OnceCell<RefCell<App>> = const { OnceCell::new() }; }
fn with<T>(f: impl FnOnce(&mut App) -> T) -> T {
    APP.with(|app| f(&mut app.get().unwrap().borrow_mut()))
}

pub fn run(mode: Option<&str>) {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    menu::edit_commands(&app, mtm);
    let history_only = mode == Some("historypreview");
    if history_only || mode == Some("designpreview") {
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    } else {
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
    if mode == Some("designpreview") {
        preview::show();
        app.run();
        return;
    }
    let menu = if history_only {
        None
    } else {
        Some(Menu::new(mtm))
    };
    APP.with(|cell| {
        assert!(cell
            .set(RefCell::new(App {
                menu,
                state: core::initial(),
                press_ns: 0,
                recorder: Recorder::new(),
                active: None,
                worker: recognition::worker(),
                pending: Vec::new(),
                background: u64::MAX,
                recovery: VecDeque::new(),
                recovering: false,
                scan: 0,
                requested: 0,
                loads: 0,
                ready: false,
            }))
            .is_ok())
    });
    if history_only {
        history_window::show();
        settings_changed();
    } else {
        if let Err(e) = vocabulary::ensure() {
            eprintln!("Vocabulary: {e}");
        }
        history::warm_up();
        sound::warm_up();
        overlay::prepare();
        if std::env::var_os("SOTTO_TEST_HOME").is_none() {
            input::install();
            delivery::prompt();
        }
        settings_changed();
    }
    app.run();
}

pub fn settings_changed() {
    with(|a| {
        if let Some(m) = &a.menu {
            m.hint();
        }
        let version = prefs::model();
        if version != a.requested {
            a.requested = version;
            a.ready = false;
            a.loads += 1;
            if let Some(m) = &a.menu {
                m.status("Model: downloading / loading…");
            }
            a.worker.send(Job::Load(version)).unwrap();
        }
    });
}

fn key_event(
    press_ns: &mut u64,
    pressed: bool,
    down: bool,
    at_ns: u64,
    on_down: impl FnOnce() -> Event,
) -> Option<Event> {
    if down == pressed {
        return None;
    }
    Some(if down {
        *press_ns = at_ns;
        on_down()
    } else {
        Event::Up(core::held_ns(*press_ns, at_ns))
    })
}

pub fn edge(down: bool, at_ns: u64) {
    with(|a| {
        let event = key_event(&mut a.press_ns, a.state.pressed, down, at_ns, || {
            trace("key_down", a.state.id + u64::from(a.active.is_none()));
            Event::Down(
                a.ready,
                a.active.is_none() && a.ready && input::authorized(),
            )
        });
        if let Some(event) = event {
            a.handle(event);
        }
    });
}
pub fn permission(id: u64, granted: bool) {
    with(|a| a.handle(Event::Permission(id, granted)));
}
pub fn escape() {
    with(|a| a.handle(Event::Escape));
}
pub fn interrupt(id: u64) {
    with(|a| a.handle(Event::Interrupt(id)));
}
pub fn busy(path: &Path) -> bool {
    with(|a| a.busy(path))
}

pub fn drain() {
    with(|a| {
        if a.active.is_some() {
            a.recorder.stop();
            a.active.take();
        }
    });
}
pub fn paste_failed(id: u64) {
    if with(|a| a.state.id == id) {
        overlay::error(id, "Paste failed. Your recording is in History.", 3.5);
    }
}

impl App {
    fn busy(&self, path: &Path) -> bool {
        self.active.as_ref().is_some_and(|entry| entry.path == path)
            || self.pending.iter().flatten().any(|(_, p)| p.path == path)
    }
    fn handle(&mut self, event: Event) {
        let transition = core::step(self.state, event);
        self.state = transition.next;
        let id = self.state.id;
        match transition.action {
            Action::None => (),
            Action::Ask => input::request(id),
            Action::Denied => overlay::error(id,"Microphone access is off. Enable it in System Settings, Privacy & Security, Microphone.",3.5),
            Action::NotReady => overlay::error(id,"The speech model is still loading. Try again in a moment.",1.8),
            Action::Begin | Action::BeginAndStop => {
                let Ok(mut entry) = history::new_recording() else {
                    self.handle(Event::Failed(id));
                    overlay::error(id,"Could not create a recording file. Check your disk space.",3.5);
                    return;
                };
                overlay::listen(id,self.recorder.levels());
                sound::play("ack");
                trace("ack_request",id);
                if let Err(e) = self.recorder.start(id,&mut entry) {
                    self.recorder.stop();
                    self.handle(Event::Failed(id));
                    if entry.claimed() { self.close(entry,Duration::ZERO,None,true); }
                    overlay::error(id,&format!("Could not start recording: {e}"),3.5);
                    return;
                }
                self.active = Some(entry);
                if let Some(m) = &self.menu { m.recording(true); }
                if transition.action == Action::BeginAndStop { self.stop(false,false); }
            }
            Action::Stop => self.stop(false,matches!(event,Event::Interrupt(_))),
            Action::Cancel => self.stop(true,false),
        }
    }
    fn stop(&mut self, cancel: bool, interrupted: bool) {
        let aim = (!cancel).then(NSEvent::mouseLocation);
        let id = self.state.id;
        trace("stop", id);
        let (duration, fault) = self.recorder.stop();
        trace("wav_ready", id);
        if std::env::var_os("SOTTO_TRACE").is_some() {
            let (sample, write) = self.recorder.timings();
            if let Some(t) = sample {
                eprintln!("sotto\t{t}\t{id}\tfirst_sample");
            }
            if let Some(t) = write {
                eprintln!("sotto\t{t}\t{id}\tfirst_write");
            }
        }
        let entry = self.active.take().unwrap();
        let failed = interrupted || fault;
        let decision = self.close(entry, duration, aim, failed);
        if let Some(m) = &self.menu {
            m.recording(false);
        }
        if failed {
            overlay::error(
                id,
                "Recording stopped early. Check History before using the text.",
                3.5,
            );
        } else if decision == Disposition::Deliver {
            sound::play("merge");
            trace("merge", id);
            overlay::merge(id);
            sound::play("charge");
        } else {
            overlay::hide(id);
        }
    }
    fn close(
        &mut self,
        mut entry: Entry,
        duration: Duration,
        aim: Option<NSPoint>,
        failed: bool,
    ) -> Disposition {
        let id = self.state.id;
        let ns = duration.as_nanos() as u64;
        let bytes = if failed || ns < 250_000_000 {
            entry.path.metadata().ok().map(|m| m.len())
        } else {
            None
        };
        let decision = core::finish(aim.is_none(), failed, ns, bytes);
        if decision == Disposition::Discard {
            if let Err(e) = std::fs::remove_file(&entry.path) {
                eprintln!("Empty recording: {e}");
            }
            return decision;
        }
        if decision != Disposition::Salvage {
            entry.duration = duration.as_secs_f64();
        }
        let live = decision == Disposition::Deliver;
        self.queue(
            id,
            entry,
            if live { Kind::Live } else { Kind::History },
            if live { aim } else { None },
            None,
        );
        decision
    }
    fn queue(
        &mut self,
        id: u64,
        entry: Entry,
        kind: Kind,
        aim: Option<NSPoint>,
        done: Option<Completion>,
    ) {
        self.pending.push(Some((
            id,
            Pending {
                path: entry.path.clone(),
                aim,
                kind,
                done,
            },
        )));
        trace("enqueue", id);
        self.worker.send(Job::Take(id, kind, entry)).unwrap();
    }
    fn background(&mut self, entry: Entry, kind: Kind, done: Option<Completion>) {
        let id = self.background;
        self.background -= 1;
        self.queue(id, entry, kind, None, done);
    }
    fn complete(&mut self, id: u64) -> Option<(Pending, bool)> {
        let index = self
            .pending
            .iter()
            .position(|slot| matches!(slot,Some((owner,_)) if *owner == id))?;
        let pending = core::claim(&mut self.pending[index], id)?;
        self.pending.swap_remove(index);
        Some((pending, self.state.id == id))
    }
    fn next_recovery(&mut self) {
        while self.ready {
            let Some(entry) = self.recovery.pop_front() else {
                break;
            };
            if !self.busy(&entry.path) {
                self.background(entry, Kind::Recovery, None);
                return;
            }
        }
        self.recovery.clear();
        self.recovering = false;
        self.scan_history(false);
    }
    fn scan_history(&mut self, recover: bool) {
        if self.recovering {
            return;
        }
        self.recovering = recover;
        self.scan += 1;
        let scan = self.scan;
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
            DispatchQueueGlobalPriority::Default,
        ));
        queue.exec_async(move || {
            let result = objc2::rc::autoreleasepool(|_| history::list());
            DispatchQueue::main().exec_async(move || {
                with(|a| {
                    if a.scan != scan {
                        return;
                    }
                    match result {
                        Ok(entries) => {
                            let pending = entries
                                .into_iter()
                                .filter(|e| e.unfinished && !a.busy(&e.path));
                            if recover && a.ready {
                                let batch = pending.collect::<VecDeque<_>>();
                                if let Some(m) = &a.menu {
                                    m.pending(Some(batch.len()))
                                }
                                if !batch.is_empty() {
                                    a.recovery = batch;
                                    a.next_recovery();
                                    return;
                                }
                            } else if let Some(m) = &a.menu {
                                m.pending(Some(pending.count()))
                            }
                        }
                        Err(e) => {
                            eprintln!("Recovery: {e}");
                            if let Some(m) = &a.menu {
                                m.pending(None)
                            }
                        }
                    }
                    a.recovering = false;
                })
            });
        });
    }
}

pub fn recover() {
    with(|a| a.scan_history(true));
}

pub fn retry(path: PathBuf, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    if !with(|a| a.ready) {
        done(Err(
            "Wait for the speech model to load, then try again.".into()
        ));
        return;
    }
    if busy(&path) {
        done(Err("This recording is still in use.".into()));
        return;
    }
    let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::Priority(
        DispatchQueueGlobalPriority::Default,
    ));
    queue.exec_async(move || {
        let result = objc2::rc::autoreleasepool(|_| history::lookup(path));
        DispatchQueue::main().exec_async(move || match result {
            Ok(mut entry) if !busy(&entry.path) && with(|a| a.ready) => {
                entry.duration = 0.;
                with(|a| a.background(entry, Kind::Retry, Some(Box::new(done))));
            }
            Ok(_) => done(Err("Sotto is busy. Please try again in a moment.".into())),
            Err(e) => done(Err(e)),
        });
    });
}

pub fn response(result: Response) {
    let (id, words, failed_save) = match result {
        Response::Loaded(version, result) => {
            let current = with(|a| {
                a.loads -= 1;
                if a.loads != 0 || version != a.requested {
                    return false;
                }
                a.ready = result.is_ok();
                if let Some(menu) = &a.menu {
                    match &result {
                        Ok(_) => menu.status("Model: ready"),
                        Err(e) => menu.status(&format!("Model failed: {e}")),
                    }
                }
                true
            });
            if current {
                trace(
                    if result.is_ok() {
                        "ready"
                    } else {
                        "model_failed"
                    },
                    0,
                );
                if with(|a| a.menu.is_some()) {
                    recover();
                }
            }
            return;
        }
        Response::Saved(id, result) => (id, result, false),
        Response::SaveFailed(id, e) => (id, Err(e), true),
    };
    let Some((p, owns)) = with(|a| a.complete(id)) else {
        return;
    };
    if let Err(e) = &words {
        eprintln!("Transcription: {e}");
    }
    if let Some(done) = p.done {
        done(words.as_ref().map(|_| ()).map_err(|_| {
            if failed_save {
                "Could not save the transcript. Check disk space and try again.".to_owned()
            } else {
                "Sotto could not transcribe this recording. Check that the audio plays.".to_owned()
            }
        }));
    } else if failed_save && (p.aim.is_none() || !owns) {
        if owns {
            overlay::error(
                id,
                "Could not save the transcript. Check your disk space.",
                3.5,
            );
        } else {
            with(|a| {
                if let Some(m) = &a.menu {
                    m.status("Could not save a transcript. Check disk space and retry in History.")
                }
            });
        }
    }
    if let Some(aim) = p.aim {
        match words {
            Ok(text) if !text.is_empty() => delivery::after_post(move || {
                let owns = with(|a| a.state.id == id);
                deliver(id, text, aim, owns);
            }),
            Ok(_) if owns => {
                overlay::error(id, "Heard no words. The recording is kept in History.", 2.5)
            }
            Err(_) if owns => overlay::error(
                id,
                if failed_save {
                    "Could not save the transcript. Your audio is in History."
                } else {
                    "Transcription failed. The recording is kept in History."
                },
                3.5,
            ),
            _ => (),
        }
    }
    history_window::refresh();
    if p.kind == Kind::Recovery {
        with(App::next_recovery);
    } else if p.kind == Kind::Retry || failed_save {
        with(|a| a.scan_history(false));
    }
}

fn deliver(id: u64, text: String, aim: NSPoint, owns: bool) {
    if !delivery::copy(&text) {
        if owns {
            overlay::error(id, "Copy failed. Your words are in History.", 3.5);
        }
        return;
    }
    trace("clipboard", id);
    if !delivery::trusted() {
        if owns {
            overlay::error(id,"Copied to the clipboard. Press ⌘V. Turn on Sotto in System Settings, Privacy, Accessibility for automatic paste.",5.);
        }
        return;
    }
    let origin = overlay::origin();
    let style = prefs::get("launchStyle");
    let instant = prefs::flag("instantPaste");
    if owns {
        overlay::vanish(id);
    }
    sound::play(if style == "turboStreak" {
        "launch"
    } else {
        "laserLaunch"
    });
    let mut words = Some(text);
    if core::enqueue(instant, false) {
        delivery::enqueue(id, words.take().unwrap());
    }
    trace("launch", id);
    flight::launch(id, origin, aim, &style, move || {
        sound::play("arrive");
        if core::enqueue(instant, true) {
            delivery::enqueue(id, words.unwrap());
        }
    });
}

#[test]
fn delayed_edges_use_the_first_down_time_across_the_hold_boundary() {
    for (ms, expected) in [(449, Action::None), (450, Action::Stop), (451, Action::Stop)] {
        let mut state = core::initial();
        let mut press_ns = 0;
        let mut edge = |down, at_ns| {
            let event = key_event(&mut press_ns, state.pressed, down, at_ns, || {
                Event::Down(true, true)
            })?;
            let transition = core::step(state, event);
            state = transition.next;
            Some(transition.action)
        };
        assert_eq!(edge(true, 1_000_000_000), Some(Action::Begin));
        assert_eq!(edge(true, 1_400_000_000), None);
        assert_eq!(edge(false, 1_000_000_000 + ms * 1_000_000), Some(expected));
        assert_eq!(edge(false, 2_000_000_000), None);
    }
}
