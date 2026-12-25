use std::cell::{Cell, RefCell};
use std::fs::File;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize,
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
    fn NSLog(format: *const NSString, ...);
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

const NO_PREVIEW: u32 = f32::NAN.to_bits();

#[derive(Default)]
struct Batch {
    slots: [AtomicU32; 26],
    revision: AtomicU64,
    read: AtomicU64,
    end: AtomicU64,
    preview: AtomicU32,
    source_end: AtomicU64,
    completed_end: AtomicU64,
}

pub struct Levels {
    sum: AtomicU32,
    count: AtomicUsize,
    peak: AtomicU32,
    revision: AtomicU64,
    slots: [AtomicU32; 64],
    write: AtomicU64,
    preview: AtomicU32,
    source_end: AtomicU64,
    completed_end: AtomicU64,
    batch: Batch,
}

fn level(rms: f32, peak: f32) -> f32 {
    let norm = 0.4 * rms * 7.0 + 0.6 * (rms / peak.max(rms));
    norm.powf(0.75).min(1.0)
}

impl Levels {
    fn new() -> Self {
        Self {
            sum: AtomicU32::new(0),
            count: AtomicUsize::new(0),
            peak: AtomicU32::new(0.08_f32.to_bits()),
            revision: AtomicU64::new(0),
            slots: [const { AtomicU32::new(0) }; 64],
            write: AtomicU64::new(0),
            preview: AtomicU32::new(NO_PREVIEW),
            source_end: AtomicU64::new(0),
            completed_end: AtomicU64::new(0),
            batch: Batch {
                preview: AtomicU32::new(NO_PREVIEW),
                ..Batch::default()
            },
        }
    }

    fn reset(&self) {
        // The main thread has joined the old writer and has not armed the next take.
        let write = self.write.load(Relaxed);
        self.batch.read.store(write, Relaxed);
        self.batch.end.store(write, Relaxed);
        self.batch.preview.store(NO_PREVIEW, Relaxed);
        self.batch.source_end.store(0, Relaxed);
        self.batch.completed_end.store(0, Relaxed);
        self.preview.store(NO_PREVIEW, Relaxed);
        self.source_end.store(0, Relaxed);
        self.completed_end.store(0, Relaxed);
        self.sum.store(0, Relaxed);
        self.count.store(0, Relaxed);
        self.peak.store(0.08_f32.to_bits(), Relaxed);
    }

    fn push_slices(&self, mut samples: &[f32], window: usize, end: u64, frames_per_tick: f64) {
        let mut sum = f32::from_bits(self.sum.load(Relaxed));
        let mut count = self.count.load(Relaxed);
        let mut peak = f32::from_bits(self.peak.load(Relaxed));
        let start = self.write.load(Relaxed);
        let mut write = start;
        // One BUSY producer. Any acquire that sees a changed slot also sees
        // this odd revision, even when the producer laps the whole ring.
        let revision = self.revision.load(Relaxed);
        self.revision.store(revision.wrapping_add(1), Relaxed);
        while !samples.is_empty() {
            let n = (window - count).min(samples.len());
            sum = samples[..n].iter().fold(sum, |acc, s| acc + s * s);
            count += n;
            samples = &samples[n..];
            if count == window {
                let rms = (sum / window as f32).sqrt();
                peak = rms.max(peak * 0.995).max(0.015);
                self.slots[slot(write)].store(level(rms, peak).to_bits(), Release);
                write = write.wrapping_add(1);
                sum = 0.;
                count = 0;
            }
        }
        let preview = if count == 0 {
            NO_PREVIEW
        } else {
            level((sum / count as f32).sqrt(), peak).to_bits()
        };
        if write != start {
            let tail = (count as f64 / frames_per_tick).round() as u64;
            self.completed_end.store(end.saturating_sub(tail), Release);
            self.write.store(write, Release);
        }
        self.source_end.store(end, Release);
        self.preview.store(preview, Release);
        self.revision.store(revision.wrapping_add(2), Release);
        self.sum.store(sum.to_bits(), Relaxed);
        self.count.store(count, Relaxed);
        self.peak.store(peak.to_bits(), Relaxed);
    }

    /// Main thread only. A race skips this tick without advancing the reader.
    pub fn snapshot(&self) -> bool {
        let revision = self.revision.load(Acquire);
        if revision & 1 != 0 {
            return false;
        }
        let batch = &self.batch;
        let write = self.write.load(Acquire);
        let first = read_index(batch.read.load(Relaxed), write);
        for index in first..write {
            let value = self.slots[slot(index)].load(Acquire);
            batch.slots[index as usize % batch.slots.len()].store(value, Relaxed);
        }
        let preview = self.preview.load(Acquire);
        let source_end = self.source_end.load(Acquire);
        let completed_end = self.completed_end.load(Acquire);
        if self.revision.load(Acquire) != revision {
            return false;
        }
        batch.read.store(first, Relaxed);
        batch.end.store(write, Relaxed);
        let fresh = batch.revision.load(Relaxed) != revision;
        batch.revision.store(revision, Relaxed);
        batch.preview.store(if fresh { preview } else { NO_PREVIEW }, Relaxed);
        batch.source_end.store(source_end, Relaxed);
        batch.completed_end.store(completed_end, Relaxed);
        true
    }

    pub fn pop(&self) -> Option<f32> {
        let batch = &self.batch;
        let read = batch.read.load(Relaxed);
        if read >= batch.end.load(Relaxed) {
            return None;
        }
        let value = batch.slots[read as usize % batch.slots.len()].load(Relaxed);
        batch.read.store(read + 1, Relaxed);
        Some(f32::from_bits(value))
    }

    pub fn preview(&self) -> Option<f32> {
        let bits = self.batch.preview.load(Relaxed);
        (bits != NO_PREVIEW).then(|| f32::from_bits(bits))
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

fn log_fault(category: &'static str, code: isize) {
    let message = NSString::from_str(&format!("Sotto capture: {category} code={code}"));
    unsafe { NSLog(&*message) };
}

// Reserve physical blocks only. Extending the WAV's logical length would
// make crash recovery mistake unwritten space for recorded silence.
fn reserve_audio(file: &File) -> std::io::Result<()> {
    let mut request = libc::fstore_t {
        fst_flags: libc::F_ALLOCATEALL,
        fst_posmode: libc::F_PEOFPOSMODE,
        fst_offset: 0,
        fst_length: RESERVE_BYTES,
        fst_bytesalloc: 0,
    };
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &mut request) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

const RESERVE_BYTES: i64 = 4 * 1024 * 1024;
const INVALID_TIME: u32 = 1;
const QUEUE_FULL: u32 = 2;
const INVALID_FORMAT: u32 = 3;
const MISSING_CHANNELS: u32 = 4;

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
    fault: AtomicU32,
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
            fault: AtomicU32::new(0),
            failed: AtomicBool::new(false),
            route_changed: AtomicBool::new(false),
            gate: AtomicU64::new(0),
        })
    }

    fn start_writer(
        self: &Arc<Self>,
        file: Retained<AVAudioFile>,
        reserve: Option<File>,
        id: u64,
        epoch: u64,
    ) -> Result<JoinHandle<()>, String> {
        self.levels.reset();
        self.fault.store(0, Relaxed);
        self.failed.store(false, Relaxed);
        // A spare wake from a previous batch must not look like this file closing.
        self.gate.store(ARMING, Release);
        let tap = self.clone();
        let writer = thread::Builder::new()
            .spawn(move || tap.write_file(file, reserve, id))
            .map_err(|e| e.to_string())?;
        self.gate.store(epoch, Release);
        Ok(writer)
    }

    fn close(&self) {
        // Keep BUSY until the accepted callback has finished with the borrowed PCM.
        if self.gate.fetch_and(BUSY, AcqRel) & BUSY == 0 {
            self.ready.signal();
        }
    }

    fn finish(&self, writer: JoinHandle<()>) {
        self.close();
        writer.join().expect("Sotto WAV writer failed");
    }

    fn drain_status(&self) -> (bool, bool) {
        // Drain can fail after the gate closes, when an interrupt can no longer fire.
        let route_changed = self.route_changed.load(Acquire);
        (route_changed, route_changed || self.failed.load(Acquire))
    }

    fn accept(&self) -> Option<u64> {
        let epoch = self.gate.load(Acquire);
        if epoch <= ARMING || epoch & BUSY != 0 {
            return None;
        }
        self.gate
            .compare_exchange(epoch, epoch | BUSY, Acquire, Relaxed)
            .ok()
    }

    fn receive(&self, buffer: &AVAudioPCMBuffer, when: &AVAudioTime) {
        if let Some(epoch) = self.accept() {
            self.receive_accepted(buffer, when, epoch);
        }
    }

    fn receive_accepted(&self, buffer: &AVAudioPCMBuffer, when: &AVAudioTime, epoch: u64) {
        let fault = self.publish(buffer, when, epoch);
        if fault != 0 {
            self.fault.store(fault, Release);
        }
        let closing = self.gate.fetch_and(!BUSY, AcqRel) == BUSY;
        if closing || fault != 0 {
            self.ready.signal();
        }
    }

    fn publish(&self, input: &AVAudioPCMBuffer, when: &AVAudioTime, epoch: u64) -> u32 {
        let total = unsafe { input.frameLength() } as usize;
        // A warm tap can deliver a buffer spanning two takes. Never put the
        // preceding take (or idle microphone audio) into the new file.
        if !unsafe { when.isHostTimeValid() } {
            return INVALID_TIME;
        }
        let host = unsafe { when.hostTime() };
        let before = epoch.saturating_sub(host);
        let skip = (before as f64 * self.frames_per_tick).ceil() as usize;
        if skip >= total {
            return 0;
        }
        let frames = total - skip;
        let write = self.published.load(Relaxed);
        if write.wrapping_sub(self.consumed.load(Acquire)) >= QUEUE_LEN as u64 {
            return QUEUE_FULL;
        }
        let out = &self.buffers[write as usize % QUEUE_LEN].0;
        unsafe {
            if input.audioBufferList().as_ref().mNumberBuffers != self.channels
                || input.stride() != 1
                || frames > out.frameCapacity() as usize
            {
                return INVALID_FORMAT;
            }
            let src = input.floatChannelData();
            out.setFrameLength(frames as u32);
            let dst = out.floatChannelData();
            if src.is_null() || dst.is_null() {
                return MISSING_CHANNELS;
            }
            mark_first(&self.timings.sample);
            // Both formats are planar Float32. The tap only lends these samples
            // for this call; the writer must own a separate copy of every plane.
            for c in 0..self.channels as usize {
                let from = (*src.add(c)).as_ptr().add(skip);
                let to = (*dst.add(c)).as_ptr();
                std::ptr::copy_nonoverlapping(from, to, frames);
            }
            self.published.store(write.wrapping_add(1), Release);
            self.ready.signal();
            let voice = std::slice::from_raw_parts((*src).as_ptr().add(skip), frames);
            let end = host.saturating_add((total as f64 / self.frames_per_tick).round() as u64);
            self.levels.push_slices(voice, self.window, end, self.frames_per_tick);
        }
        0
    }

    fn write_file(
        self: &Arc<Self>,
        file: Retained<AVAudioFile>,
        mut reserve: Option<File>,
        id: u64,
    ) {
        let mut until_reserve = RESERVE_BYTES / 4;
        self.drain(id, |buffer| {
            let bytes = i64::from(unsafe { buffer.frameLength() }) * i64::from(self.channels) * 4;
            until_reserve -= bytes;
            if until_reserve <= 0 {
                if let Some(handle) = &reserve {
                    if let Err(e) = reserve_audio(handle) {
                        log_fault("reserve", e.raw_os_error().unwrap_or(-1) as isize);
                        reserve = None;
                    }
                }
                until_reserve += RESERVE_BYTES;
            }
            autoreleasepool(|_| unsafe { file.writeFromBuffer_error(buffer).map_err(|e| e.code()) })
        });
        unsafe { file.close() };
    }

    fn drain(
        self: &Arc<Self>,
        id: u64,
        mut write: impl FnMut(&AVAudioPCMBuffer) -> Result<(), isize>,
    ) {
        let mut failures = 0_u32;
        let mut read = self.consumed.load(Relaxed);
        loop {
            self.ready.wait(DispatchTime::FOREVER);
            // Test closure *before* inspecting the queue: acquiring zero includes
            // publication by the final callback, even if stop raced its copy.
            let closed = self.gate.load(Acquire) == 0;
            let fault = self.fault.swap(0, AcqRel);
            if fault != 0 {
                log_fault("tap", fault as isize);
                interrupt(self, id);
            }
            while read != self.published.load(Acquire) {
                let buffer = &self.buffers[read as usize % QUEUE_LEN].0;
                if let Err(code) = write(buffer) {
                    // AVAudioFile does not promise a failed write consumed zero frames.
                    if !self.failed.swap(true, AcqRel) {
                        log_fault("write", code);
                    }
                    failures = failures.saturating_add(1);
                    if failures == 5 {
                        interrupt(self, id);
                    }
                } else {
                    mark_first(&self.timings.write);
                    failures = 0;
                }
                read = read.wrapping_add(1);
                self.consumed.store(read, Release);
            }
            if closed {
                break;
            }
        }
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
                log_fault("watchdog", quiet.get());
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
        let (file, reserve) = entry.create_wave(|path| {
            let file = open_wave(path, self.tap.rate, self.tap.channels)?;
            let reserve = File::options()
                .write(true)
                .open(path)
                .map_err(|e| log_fault("reserve-open", e.raw_os_error().unwrap_or(-1) as isize))
                .ok();
            Ok((file, reserve))
        })?;
        if let Some(timer) = self.cooldown.take() {
            timer.invalidate();
        }
        let writer = self.tap.start_writer(file, reserve, id, epoch)?;
        if cold {
            unsafe { self.device.prepare() };
            if let Err(error) = unsafe { self.device.startAndReturnError() } {
                self.tap.finish(writer);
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

    fn stop(&mut self) -> Option<Duration> {
        let take = self.take.take()?;
        take.watchdog.invalidate();
        let duration = take.started.elapsed();
        self.tap.finish(take.writer);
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
        let (route_changed, failed) = engine.tap.drain_status();
        if route_changed {
            log_fault("route-change", 1);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn wave(rate: f64) -> (PathBuf, Retained<AVAudioFile>) {
        let name = objc2_foundation::NSUUID::UUID().UUIDString().to_string();
        let path = std::env::temp_dir().join(name).with_extension("wav");
        let file = open_wave(&path, rate, 1).unwrap();
        (path, file)
    }

    fn tap(file: &AVAudioFile) -> Arc<Tap> {
        let format = unsafe { file.processingFormat() };
        Arc::new(
            Tap::new(
                &format,
                Arc::new(Levels::new()),
                Arc::new(Timings::default()),
            )
            .unwrap(),
        )
    }

    fn pcm(format: &AVAudioFormat, samples: &[f32]) -> Retained<AVAudioPCMBuffer> {
        unsafe {
            let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                format,
                samples.len() as u32,
            )
            .unwrap();
            buffer.setFrameLength(samples.len() as u32);
            let channels = buffer.floatChannelData();
            assert!(!channels.is_null());
            std::ptr::copy_nonoverlapping(samples.as_ptr(), (*channels).as_ptr(), samples.len());
            buffer
        }
    }

    fn check_wave(path: &Path, expected: &[f32]) {
        let url = NSURL::from_file_path(path).unwrap();
        unsafe {
            let file = AVAudioFile::initForReading_error(AVAudioFile::alloc(), &url).unwrap();
            assert_eq!(file.length(), expected.len() as i64);
            let buffer = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
                AVAudioPCMBuffer::alloc(),
                &file.processingFormat(),
                expected.len() as u32,
            )
            .unwrap();
            file.readIntoBuffer_error(&buffer).unwrap();
            assert_eq!(buffer.frameLength() as usize, expected.len());
            let channels = buffer.floatChannelData();
            assert!(!channels.is_null());
            assert_eq!(std::slice::from_raw_parts((*channels).as_ptr(), expected.len()), expected);
            file.close();
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reserving_space_does_not_append_silence_or_change_samples() {
        let (path, file) = wave(48_000.);
        let reserve = File::options().write(true).open(&path).unwrap();
        let before = reserve.metadata().unwrap().len();
        reserve_audio(&reserve).unwrap();
        assert_eq!(reserve.metadata().unwrap().len(), before);
        let tap = tap(&file);
        let format = unsafe { file.processingFormat() };
        let buffer = pcm(&format, &[0.125; 16_384]);
        let when = unsafe { AVAudioTime::timeWithHostTime(4) };
        tap.gate.store(4, Release);
        for _ in 0..16 {
            tap.receive(&buffer, &when);
        }
        tap.close();
        tap.write_file(file, Some(reserve), 1);
        assert_eq!(tap.drain_status(), (false, false));
        check_wave(&path, &vec![0.125; 16 * 16_384]);
    }

    #[test]
    fn split_pulse_replaces_preview_without_advancing_peak_or_history() {
        for rate in [16_000., 44_100., 48_000.] {
            let (path, file) = wave(rate);
            let tap = tap(&file);
            let format = unsafe { file.processingFormat() };
            let writer = tap.start_writer(file, None, 1, 4).unwrap();
            let mut samples = vec![0.; tap.window * 2];
            samples[tap.window - 6..tap.window - 2].fill(0.125);
            let mut offset = 0;
            for end in [tap.window - 6, tap.window - 2, samples.len()] {
                let when = unsafe {
                    AVAudioTime::timeWithHostTime(4 + AVAudioTime::hostTimeForSeconds(offset as f64 / rate))
                };
                tap.receive(&pcm(&format, &samples[offset..end]), &when);
                assert!(tap.levels.snapshot());
                if end < tap.window {
                    assert_eq!(tap.levels.pop(), None);
                    let preview = tap.levels.preview().unwrap();
                    assert_eq!(preview > 0., offset != 0);
                    assert!(tap.levels.snapshot());
                    assert_eq!(tap.levels.preview(), None);
                }
                offset = end;
            }
            let rms = (4. * 0.125_f32.powi(2) / tap.window as f32).sqrt();
            assert_eq!(tap.levels.pop(), Some(level(rms, 0.08 * 0.995)));
            assert_eq!(tap.levels.pop(), Some(0.));
            assert_eq!(tap.levels.pop(), None);
            assert_eq!(tap.levels.preview(), None);
            tap.finish(writer);
            check_wave(&path, &samples);
        }
    }

    #[test]
    fn snapshot_survives_wrap_and_next_tick_keeps_the_newest_26_once() {
        let levels = Levels::new();
        let mut first = [0.; 1600];
        first[1596..].fill(0.125);
        levels.push_slices(&first, 266, 1600, 1.);
        assert!(levels.snapshot());
        levels.push_slices(&[0.; 262], 266, 1862, 1.);
        for i in 1..=80 {
            let sample = if i % 3 == 0 || i == 80 { 0.25 } else { 0. };
            levels.push_slices(&[sample; 266], 266, 1862 + i * 266, 1.);
        }
        for _ in 0..6 {
            assert_eq!(levels.pop(), Some(0.));
        }
        assert_eq!(levels.pop(), None);
        assert!(levels.preview().unwrap() > 0.);
        assert_eq!(levels.batch.completed_end.load(Relaxed), 1596);
        assert_eq!(levels.batch.source_end.load(Relaxed), 1600);

        levels.revision.fetch_add(1, Relaxed);
        assert!(!levels.snapshot());
        levels.revision.fetch_add(1, Release);
        assert!(levels.snapshot());
        for i in 55..=80 {
            assert_eq!(levels.pop().unwrap() > 0., i % 3 == 0 || i == 80);
        }
        assert_eq!(levels.pop(), None);
        assert_eq!(levels.preview(), None);
        assert_eq!(levels.batch.completed_end.load(Relaxed), 1862 + 80 * 266);
        assert!(levels.snapshot());
        assert_eq!(levels.pop(), None);
    }

    #[test]
    fn stop_drains_the_accepted_callback_but_rejects_late_arrivals() {
        let (path, file) = wave(16_000.);
        let tap = tap(&file);
        let format = unsafe { file.processingFormat() };
        let when = unsafe { AVAudioTime::timeWithHostTime(4) };
        let writer = tap.start_writer(file, None, 1, 4).unwrap();
        tap.receive(&pcm(&format, &[0.125]), &when);
        let epoch = tap.accept().unwrap();
        tap.close();
        assert_eq!(tap.gate.load(Acquire), BUSY);
        tap.receive(&pcm(&format, &[-1.]), &when);
        tap.receive_accepted(&pcm(&format, &[0.25, -0.5]), &when, epoch);
        assert_eq!(tap.gate.load(Acquire), 0);
        tap.receive(&pcm(&format, &[1.]), &when);
        writer.join().unwrap();
        assert_eq!(tap.consumed.load(Acquire), 2);
        assert_eq!(tap.drain_status(), (false, false));
        check_wave(&path, &[0.125, 0.25, -0.5]);
    }

    #[test]
    fn warm_restart_clips_old_pcm_and_resets_peak_partial_and_unread_levels() {
        let (first, file) = wave(16_000.);
        let tap = tap(&file);
        let format = unsafe { file.processingFormat() };
        let writer = tap.start_writer(file, None, 1, 4).unwrap();
        let old = unsafe { AVAudioTime::timeWithHostTime(4) };
        let loud = pcm(&format, &[0.75; 267]);
        tap.receive(&loud, &old);
        assert!(tap.levels.snapshot());
        assert!(tap.levels.preview().unwrap() > 0.);
        tap.finish(writer);

        let (second, file) = wave(16_000.);
        let epoch = unsafe { AVAudioTime::hostTimeForSeconds(1.) } & !BUSY;
        let writer = tap.start_writer(file, None, 2, epoch).unwrap();
        assert_eq!(tap.levels.pop(), None);
        assert_eq!(tap.levels.preview(), None);
        tap.receive(&loud, &old);
        assert!(tap.levels.snapshot());
        assert_eq!(tap.levels.pop(), None);
        assert_eq!(tap.levels.preview(), None);
        assert_eq!(tap.levels.batch.source_end.load(Relaxed), 0);
        let mut input = [0.015625; 267];
        input[0] = -1.;
        input[266] = -0.015625;
        let crossing = unsafe { AVAudioTime::timeWithHostTime(epoch - 1) };
        tap.receive(&pcm(&format, &input), &crossing);
        tap.finish(writer);
        assert_eq!(tap.drain_status(), (false, false));
        assert!(tap.levels.snapshot());
        assert_eq!(tap.levels.pop(), Some(level(0.015625, 0.08 * 0.995)));
        assert_eq!(tap.levels.pop(), None);
        assert_eq!(tap.levels.preview(), None);
        let end = epoch - 1 + (267. / tap.frames_per_tick).round() as u64;
        assert_eq!(tap.levels.batch.source_end.load(Relaxed), end);
        check_wave(&first, &[0.75; 267]);
        check_wave(&second, &input[1..]);
    }

    #[test]
    fn overflow_survives_a_successful_drain_after_gate_closure() {
        let (path, file) = wave(16_000.);
        let tap = tap(&file);
        let format = unsafe { file.processingFormat() };
        let buffer = pcm(&format, &[0.25]);
        let when = unsafe { AVAudioTime::timeWithHostTime(4) };
        tap.gate.store(4, Release);
        for _ in 0..=QUEUE_LEN {
            tap.receive(&buffer, &when);
        }
        assert_eq!(tap.published.load(Acquire), QUEUE_LEN as u64);
        tap.close();
        tap.write_file(file, None, 1);
        assert_eq!(tap.consumed.load(Acquire), QUEUE_LEN as u64);
        assert_ne!(tap.timings.write.load(Acquire), 0);
        assert_eq!(tap.drain_status(), (false, true));
        check_wave(&path, &[0.25; QUEUE_LEN]);
    }

    #[test]
    fn write_loss_or_route_change_rejects_a_drained_take() {
        for route_changed in [false, true] {
            let (path, file) = wave(16_000.);
            let tap = tap(&file);
            let format = unsafe { file.processingFormat() };
            let buffer = pcm(&format, &[0.25]);
            let when = unsafe { AVAudioTime::timeWithHostTime(4) };
            tap.gate.store(4, Release);
            tap.receive(&buffer, &when);
            tap.receive(&buffer, &when);
            tap.close();
            tap.route_changed.store(route_changed, Release);
            let mut first = true;
            tap.drain(1, |buffer| {
                if std::mem::take(&mut first) && !route_changed {
                    return Err(-40);
                }
                unsafe { file.writeFromBuffer_error(buffer).map_err(|e| e.code()) }
            });
            unsafe { file.close() };
            assert_eq!(tap.drain_status(), (route_changed, true));
            assert_eq!(tap.consumed.load(Acquire), 2);
            let written = 1 + usize::from(route_changed);
            check_wave(&path, &[0.25; 2][..written]);
        }
    }
}
