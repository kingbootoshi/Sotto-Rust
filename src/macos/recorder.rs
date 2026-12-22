use std::cell::{Cell, RefCell};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64,
    Ordering::{AcqRel, Acquire, Relaxed, Release},
};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::history::Entry;
use block2::RcBlock;
use dispatch2::{
    DispatchQueue, DispatchRetained, DispatchSemaphore, DispatchTime, MainThreadBound,
};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker};
use objc2_avf_audio::{
    AVAudioCommonFormat, AVAudioEngine, AVAudioEngineConfigurationChangeNotification, AVAudioFile,
    AVAudioFormat, AVAudioPCMBuffer, AVAudioTime, AVFormatIDKey, AVLinearPCMBitDepthKey,
    AVLinearPCMIsBigEndianKey, AVLinearPCMIsFloatKey, AVNumberOfChannelsKey, AVSampleRateKey,
};
use objc2_foundation::{
    NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSString, NSTimer, NSURL,
};
use sotto::core::{read_index, slot};

extern "C" {
    fn clock_gettime_nsec_np(clock: u32) -> u64;
    fn mach_absolute_time() -> u64;
}

#[derive(Default)]
struct Timings {
    sample: AtomicU64,
    write: AtomicU64,
}

fn mark_first(time: &AtomicU64) {
    const CLOCK_UPTIME_RAW: u32 = 8;
    if time.load(Relaxed) == 0 {
        time.store(unsafe { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }, Release);
    }
}

pub struct Levels {
    slots: [AtomicU32; 64],
    read: AtomicU64,
    write: AtomicU64,
    peak: AtomicU32,
}

impl Levels {
    fn new() -> Self {
        Self {
            slots: [const { AtomicU32::new(0) }; 64],
            read: AtomicU64::new(0),
            write: AtomicU64::new(0),
            peak: AtomicU32::new(0),
        }
    }

    fn reset(&self) {
        self.read.store(self.write.load(Acquire), Relaxed);
        self.peak.store(0.08_f32.to_bits(), Relaxed);
    }

    fn push_slices(&self, samples: &[f32], window: usize) {
        let mut peak = f32::from_bits(self.peak.load(Relaxed));
        for slice in samples.chunks(window) {
            let sum = slice.iter().map(|s| s * s).sum::<f32>();
            let rms = (sum / slice.len() as f32).sqrt();
            peak = rms.max(peak * 0.995).max(0.015);
            let norm = 0.4 * rms * 7.0 + 0.6 * (rms / peak);
            let level = norm.powf(0.75).min(1.0);
            let write = self.write.load(Relaxed);
            self.slots[slot(write)].store(level.to_bits(), Relaxed);
            self.write.store(write.wrapping_add(1), Release);
        }
        self.peak.store(peak.to_bits(), Relaxed);
    }

    pub fn pop(&self) -> Option<f32> {
        let write = self.write.load(Acquire);
        let read = self.read.load(Relaxed);
        if read >= write {
            return None;
        }
        let read = read_index(read, write);
        let value = self.slots[slot(read)].load(Relaxed);
        self.read.store(read + 1, Relaxed);
        Some(f32::from_bits(value))
    }
}

fn open_wave(path: &Path, rate: f64, channels: u32) -> Result<Retained<AVAudioFile>, String> {
    let url = NSURL::from_file_path(path).ok_or("Invalid recording path.")?;
    unsafe {
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(
            &[
                AVFormatIDKey.unwrap(),
                AVSampleRateKey.unwrap(),
                AVNumberOfChannelsKey.unwrap(),
                AVLinearPCMBitDepthKey.unwrap(),
                AVLinearPCMIsFloatKey.unwrap(),
                AVLinearPCMIsBigEndianKey.unwrap(),
            ],
            &[
                &NSNumber::new_u32(u32::from_be_bytes(*b"lpcm")),
                &NSNumber::new_f64(rate),
                &NSNumber::new_u32(channels),
                &NSNumber::new_i32(32),
                &NSNumber::new_bool(true),
                &NSNumber::new_bool(false),
            ],
        );
        AVAudioFile::initForWriting_settings_commonFormat_interleaved_error(
            AVAudioFile::alloc(),
            &url,
            &settings,
            AVAudioCommonFormat::PCMFormatFloat32,
            false,
        )
        .map_err(|e| e.localizedDescription().to_string())
    }
}

fn interrupt(tap: &Arc<Tap>, id: u64) {
    tap.failed.store(true, Release);
    let epoch = tap.gate.load(Acquire) & !BUSY;
    if epoch > ARMING {
        let tap = tap.clone();
        DispatchQueue::main().exec_async(move || {
            if tap.gate.load(Acquire) & !BUSY == epoch {
                super::app::interrupt(id);
            }
        });
    }
}

// Each PCM buffer belongs exclusively to the tap until published, then exclusively
// to the file thread until consumed. Neither thread keeps pointers after handoff.
struct Pcm(Retained<AVAudioPCMBuffer>);
unsafe impl Send for Pcm {}
unsafe impl Sync for Pcm {}

const QUEUE_LEN: usize = 16;
const BUSY: u64 = 1;
const ARMING: u64 = 2;

struct Tap {
    levels: Arc<Levels>,
    timings: Arc<Timings>,
    rate: f64,
    channels: u32,
    frames_per_tick: f64,
    window: usize,
    buffers: Vec<Pcm>,
    published: AtomicU64,
    consumed: AtomicU64,
    ready: DispatchRetained<DispatchSemaphore>,
    fault: AtomicBool,
    failed: AtomicBool,
    route_changed: AtomicBool,
    // High bits are this take's host-time boundary, low bit is a callback in flight.
    // Zero is both closed to new callbacks and safe for the writer to finish.
    gate: AtomicU64,
}

impl Tap {
    fn new(
        format: &AVAudioFormat,
        levels: Arc<Levels>,
        timings: Arc<Timings>,
    ) -> Result<Self, String> {
        let rate = unsafe { format.sampleRate() };
        let channels = unsafe { format.channelCount() };
        if !rate.is_finite() || rate <= 0.0 || channels == 0 || !unsafe { format.isStandard() } {
            return Err("No microphone is available.".into());
        }
        // The 1024-frame request is advisory; AVAudioNode may deliver up to 400 ms.
        let capacity = ((rate * 0.4).ceil() as u32).max(1024);
        let mut buffers = Vec::with_capacity(QUEUE_LEN);
        for _ in 0..QUEUE_LEN {
            let buffer = unsafe {
                AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                    AVAudioPCMBuffer::alloc(),
                    format,
                    capacity,
                )
            }
            .ok_or("Could not allocate a recording buffer.")?;
            buffers.push(Pcm(buffer));
        }
        Ok(Self {
            levels,
            timings,
            rate,
            channels,
            frames_per_tick: rate / unsafe { AVAudioTime::hostTimeForSeconds(1.0) } as f64,
            window: ((rate / 60.0) as usize).max(256),
            buffers,
            published: AtomicU64::new(0),
            consumed: AtomicU64::new(0),
            ready: DispatchSemaphore::new(0),
            fault: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            route_changed: AtomicBool::new(false),
            gate: AtomicU64::new(0),
        })
    }

    fn receive(&self, buffer: &AVAudioPCMBuffer, when: &AVAudioTime) {
        let epoch = self.gate.load(Acquire);
        if epoch <= ARMING || epoch & BUSY != 0 {
            return;
        }
        if self
            .gate
            .compare_exchange(epoch, epoch | BUSY, Acquire, Relaxed)
            .is_err()
        {
            return;
        }
        if !self.publish(buffer, when, epoch) {
            self.fault.store(true, Release);
        }
        self.gate.fetch_and(!BUSY, AcqRel);
        self.ready.signal();
    }

    fn publish(&self, input: &AVAudioPCMBuffer, when: &AVAudioTime, epoch: u64) -> bool {
        let total = unsafe { input.frameLength() } as usize;
        // A warm tap can deliver a buffer spanning two takes. Never put the
        // preceding take (or idle microphone audio) into the new file.
        if !unsafe { when.isHostTimeValid() } {
            return false;
        }
        let before = epoch.saturating_sub(unsafe { when.hostTime() });
        let skip = (before as f64 * self.frames_per_tick).ceil() as usize;
        if skip >= total {
            return true;
        }
        let frames = total - skip;
        let write = self.published.load(Relaxed);
        if write.wrapping_sub(self.consumed.load(Acquire)) >= QUEUE_LEN as u64 {
            return false;
        }
        let out = &self.buffers[write as usize % QUEUE_LEN].0;
        unsafe {
            if input.audioBufferList().as_ref().mNumberBuffers != self.channels
                || input.stride() != 1
                || frames > out.frameCapacity() as usize
            {
                return false;
            }
            let src = input.floatChannelData();
            out.setFrameLength(frames as u32);
            let dst = out.floatChannelData();
            if src.is_null() || dst.is_null() {
                return false;
            }
            mark_first(&self.timings.sample);
            // Both formats are planar Float32. The tap only lends these samples
            // for this call; the writer must own a separate copy of every plane.
            for c in 0..self.channels as usize {
                let from = (*src.add(c)).as_ptr().add(skip);
                let to = (*dst.add(c)).as_ptr();
                std::ptr::copy_nonoverlapping(from, to, frames);
            }
            let voice = std::slice::from_raw_parts((*src).as_ptr().add(skip), frames);
            self.levels.push_slices(voice, self.window);
        }
        self.published.store(write.wrapping_add(1), Release);
        true
    }

    fn write_file(self: &Arc<Self>, file: Retained<AVAudioFile>, id: u64) {
        let mut failures = 0_u32;
        let mut read = self.consumed.load(Relaxed);
        loop {
            self.ready.wait(DispatchTime::FOREVER);
            // Test closure *before* inspecting the queue: acquiring zero includes
            // publication by the final callback, even if stop raced its copy.
            let closed = self.gate.load(Acquire) == 0;
            if self.fault.swap(false, AcqRel) {
                interrupt(self, id);
            }
            while read != self.published.load(Acquire) {
                let buffer = &self.buffers[read as usize % QUEUE_LEN].0;
                let ok = autoreleasepool(|_| unsafe { file.writeFromBuffer_error(buffer).is_ok() });
                if ok {
                    mark_first(&self.timings.write);
                    failures = 0;
                } else {
                    self.failed.store(true, Release);
                    failures = failures.saturating_add(1);
                    if failures == 5 {
                        interrupt(self, id);
                    }
                }
                read = read.wrapping_add(1);
                self.consumed.store(read, Release);
            }
            if closed {
                break;
            }
        }
        unsafe { file.close() };
    }

    fn watchdog(self: &Arc<Self>, id: u64) -> Retained<NSTimer> {
        let tap = self.clone();
        let last = Cell::new(self.consumed.load(Acquire));
        let quiet = Cell::new(0);
        let tick = RcBlock::new(move |timer: NonNull<NSTimer>| {
            let ticks = tap.consumed.load(Acquire);
            if last.replace(ticks) == ticks {
                quiet.set(quiet.get() + 1);
            } else {
                quiet.set(0);
            }
            if quiet.get() >= 3 {
                unsafe { timer.as_ref() }.invalidate();
                interrupt(&tap, id);
            }
        });
        unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &tick) }
    }
}

struct Take {
    id: u64,
    started: Instant,
    writer: JoinHandle<()>,
    watchdog: Retained<NSTimer>,
}

type Owner = Arc<MainThreadBound<RefCell<Option<Engine>>>>;

struct Engine {
    device: Retained<AVAudioEngine>,
    tap: Arc<Tap>,
    observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    cooldown: Option<Retained<NSTimer>>,
    take: Option<Take>,
}

impl Engine {
    fn new(recorder: &Recorder) -> Result<Self, String> {
        let device = unsafe { AVAudioEngine::new() };
        let input = unsafe { device.inputNode() };
        let format = unsafe { input.outputFormatForBus(0) };
        let tap = Arc::new(Tap::new(
            &format,
            recorder.levels(),
            recorder.timings.clone(),
        )?);
        let audio = tap.clone();
        let block = RcBlock::new(
            move |buf: NonNull<AVAudioPCMBuffer>, when: NonNull<AVAudioTime>| {
                unsafe { audio.receive(buf.as_ref(), when.as_ref()) };
            },
        );
        unsafe {
            input.installTapOnBus_bufferSize_format_block(
                0,
                1024,
                Some(&format),
                RcBlock::as_ptr(&block),
            );
        }

        // The notification runs on an internal engine queue. Teardown must not
        // wait there for the main thread, which can itself be stopping the engine.
        let owner = Arc::downgrade(&recorder.owner);
        let route = tap.clone();
        let changed = RcBlock::new(move |_: NonNull<NSNotification>| {
            route.route_changed.store(true, Release);
            let owner = owner.clone();
            let route = route.clone();
            DispatchQueue::main().exec_async(move || {
                let Some(owner) = owner.upgrade() else { return };
                let mut state = owner.get(MainThreadMarker::new().unwrap()).borrow_mut();
                let Some(engine) = state.as_ref() else { return };
                if !Arc::ptr_eq(&engine.tap, &route) {
                    return;
                }
                if let Some(take) = &engine.take {
                    let id = take.id;
                    drop(state);
                    super::app::interrupt(id);
                } else {
                    *state = None;
                }
            });
        });
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(AVAudioEngineConfigurationChangeNotification),
                Some(&device),
                None,
                &changed,
            )
        };
        Ok(Self {
            device,
            tap,
            observer,
            cooldown: None,
            take: None,
        })
    }

    fn start(&mut self, id: u64, entry: &mut Entry, epoch: u64, cold: bool) -> Result<(), String> {
        let file = entry.create_wave(|path| open_wave(path, self.tap.rate, self.tap.channels))?;
        if let Some(timer) = self.cooldown.take() {
            timer.invalidate();
        }
        self.tap.levels.reset();
        self.tap.fault.store(false, Relaxed);
        self.tap.failed.store(false, Relaxed);
        // A spare wake from a previous batch must not look like this file closing.
        self.tap.gate.store(ARMING, Release);
        let tap = self.tap.clone();
        let writer = thread::Builder::new()
            .spawn(move || tap.write_file(file, id))
            .map_err(|e| e.to_string())?;
        self.tap.gate.store(epoch, Release);
        if cold {
            unsafe { self.device.prepare() };
            if let Err(error) = unsafe { self.device.startAndReturnError() } {
                self.finish(writer);
                return Err(error.localizedDescription().to_string());
            }
        }
        self.take = Some(Take {
            id,
            started: Instant::now(),
            writer,
            watchdog: self.tap.watchdog(id),
        });
        Ok(())
    }

    fn finish(&self, writer: JoinHandle<()>) {
        // Keep BUSY if an accepted callback still owns a slot. It will publish,
        // clear the final bit and wake the writer itself. Never wait in the tap.
        if self.tap.gate.fetch_and(BUSY, AcqRel) & BUSY == 0 {
            self.tap.ready.signal();
        }
        writer.join().expect("Sotto WAV writer failed");
    }

    fn stop(&mut self) -> Option<Duration> {
        let take = self.take.take()?;
        take.watchdog.invalidate();
        let duration = take.started.elapsed();
        self.finish(take.writer);
        Some(duration)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop();
        if let Some(timer) = self.cooldown.take() {
            timer.invalidate();
        }
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver((*self.observer).as_ref());
            self.device.inputNode().removeTapOnBus(0);
            self.device.stop();
        }
    }
}

pub struct Recorder {
    owner: Owner,
    levels: Arc<Levels>,
    timings: Arc<Timings>,
    main: MainThreadMarker,
}

impl Recorder {
    pub fn new() -> Self {
        let main = MainThreadMarker::new().unwrap();
        Self {
            owner: Arc::new(MainThreadBound::new(RefCell::new(None), main)),
            levels: Arc::new(Levels::new()),
            timings: Arc::new(Timings::default()),
            main,
        }
    }

    pub fn levels(&self) -> Arc<Levels> {
        self.levels.clone()
    }

    /// First accepted nonempty tap and first successful file write, in CLOCK_UPTIME_RAW ns.
    pub fn timings(&self) -> (Option<u64>, Option<u64>) {
        let stamp = |time: &AtomicU64| match time.load(Acquire) {
            0 => None,
            ns => Some(ns),
        };
        (stamp(&self.timings.sample), stamp(&self.timings.write))
    }

    pub fn start(&mut self, id: u64, entry: &mut Entry) -> Result<(), String> {
        let epoch = unsafe { mach_absolute_time() } & !BUSY;
        let mut state = self.owner.get(self.main).borrow_mut();
        if let Some(engine) = state.as_ref() {
            if engine.take.is_some() {
                return Err("A recording is already in progress.".into());
            }
            if engine.tap.route_changed.load(Acquire) || !unsafe { engine.device.isRunning() } {
                *state = None;
            }
        }
        self.timings.sample.store(0, Relaxed);
        self.timings.write.store(0, Relaxed);
        let cold = state.is_none();
        if cold {
            *state = Some(Engine::new(self)?);
        }
        let result = state.as_mut().unwrap().start(id, entry, epoch, cold);
        if result.is_err() {
            *state = None;
        }
        result
    }

    pub fn stop(&mut self) -> (Duration, bool) {
        let mut state = self.owner.get(self.main).borrow_mut();
        let Some(engine) = state.as_mut() else {
            return (Duration::ZERO, true);
        };
        let Some(duration) = engine.stop() else {
            return (Duration::ZERO, true);
        };
        // Drain can fail after the gate closes, when an interrupt can no longer fire.
        let route_changed = engine.tap.route_changed.load(Acquire);
        let failed = route_changed || engine.tap.failed.load(Acquire);
        if route_changed {
            *state = None;
        } else {
            let owner = Arc::downgrade(&self.owner);
            let expire = RcBlock::new(move |timer: NonNull<NSTimer>| {
                let Some(owner) = owner.upgrade() else { return };
                let mut state = owner.get(MainThreadMarker::new().unwrap()).borrow_mut();
                if let Some(engine) = state.as_ref() {
                    if engine.take.is_none()
                        && engine
                            .cooldown
                            .as_deref()
                            .is_some_and(|t| std::ptr::eq(t, timer.as_ptr()))
                    {
                        *state = None;
                    }
                }
            });
            engine.cooldown = Some(unsafe {
                NSTimer::scheduledTimerWithTimeInterval_repeats_block(20.0, false, &expire)
            });
        }
        (duration, failed)
    }
}

#[test]
fn overflow_survives_a_successful_drain_after_gate_closure() {
    let name = objc2_foundation::NSUUID::UUID().UUIDString().to_string();
    let path = std::env::temp_dir().join(name).with_extension("wav");
    let file = open_wave(&path, 16_000.0, 1).unwrap();
    let format = unsafe { file.processingFormat() };
    let tap = Arc::new(
        Tap::new(
            &format,
            Arc::new(Levels::new()),
            Arc::new(Timings::default()),
        )
        .unwrap(),
    );
    let buffer = unsafe {
        let pcm = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            &format,
            1,
        )
        .unwrap();
        pcm.setFrameLength(1);
        (*pcm.floatChannelData()).as_ptr().write(0.25);
        pcm
    };
    let when = unsafe { AVAudioTime::timeWithHostTime(4) };
    tap.gate.store(4, Release);
    for _ in 0..=QUEUE_LEN {
        tap.receive(&buffer, &when);
    }
    assert_eq!(tap.published.load(Acquire), QUEUE_LEN as u64);
    tap.gate.store(0, Release);
    tap.write_file(file, 1);
    std::fs::remove_file(path).unwrap();
    assert_eq!(tap.consumed.load(Acquire), QUEUE_LEN as u64);
    assert_ne!(tap.timings.write.load(Acquire), 0);
    assert!(tap.failed.load(Acquire));
}
