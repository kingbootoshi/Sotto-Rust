use std::cell::Cell;
use std::f64::consts::TAU;
use std::sync::OnceLock;

use dispatch2::{DispatchQoS, DispatchQueue, GlobalQueueIdentifier};
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_avf_audio::{
    AVAudioEngine, AVAudioFormat, AVAudioPCMBuffer, AVAudioPlayerNode,
    AVAudioPlayerNodeBufferOptions,
};

use crate::prefs;

const RATE: f64 = 44_100.0;

#[derive(Clone, Copy, Debug)]
enum Pack {
    Sotto,
    VelvetThud,
    WarmGlass,
    WoodBar,
    Breath,
    Heartbeat,
}

impl Pack {
    fn active() -> Self {
        match prefs::get("soundPack").as_str() {
            "velvetThud" => Self::VelvetThud,
            "warmGlass" => Self::WarmGlass,
            "woodBar" => Self::WoodBar,
            "breath" => Self::Breath,
            "heartbeat" => Self::Heartbeat,
            _ => Self::Sotto,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Cue {
    Ack,
    Merge,
    Charge,
    Launch,
    LaserLaunch,
    Arrive,
}

const CUES: [Cue; 6] = [
    Cue::Ack,
    Cue::Merge,
    Cue::Charge,
    Cue::Launch,
    Cue::LaserLaunch,
    Cue::Arrive,
];

thread_local! {
    static PLAYER: Player = Player::new(MainThreadMarker::new().unwrap());
}

pub fn warm_up() {
    let pack = Pack::active();
    let format = PLAYER.with(|player| player.format.clone());
    let qos = GlobalQueueIdentifier::QualityOfService(DispatchQoS::UserInitiated);
    DispatchQueue::global_queue(qos).exec_async(move || {
        for cue in CUES {
            buffer(&format, pack, cue);
        }
        DispatchQueue::main().exec_async(|| {
            PLAYER.with(Player::start);
        });
    });
}

pub fn play(cue: &str) {
    if !prefs::flag("soundsEnabled") {
        return;
    }
    let cue = match cue {
        "ack" => Cue::Ack,
        "merge" => Cue::Merge,
        "charge" => Cue::Charge,
        "launch" => Cue::Launch,
        "laserLaunch" => Cue::LaserLaunch,
        "arrive" => Cue::Arrive,
        _ => {
            eprintln!("Unknown Sotto sound cue: {cue}");
            return;
        }
    };
    let pack = Pack::active();
    PLAYER.with(|player| player.play(buffer(&player.format, pack, cue)));
}

struct Player {
    engine: Retained<AVAudioEngine>,
    format: Retained<AVAudioFormat>,
    nodes: [Retained<AVAudioPlayerNode>; 4],
    next: Cell<usize>,
}

fn mono_format() -> Retained<AVAudioFormat> {
    unsafe {
        AVAudioFormat::initStandardFormatWithSampleRate_channels(AVAudioFormat::alloc(), RATE, 1)
    }
    .expect("AVFAudio requires a valid mono PCM format")
}

impl Player {
    fn new(_main: MainThreadMarker) -> Self {
        let format = mono_format();
        unsafe {
            let engine = AVAudioEngine::new();
            let mixer = engine.mainMixerNode();
            let nodes = std::array::from_fn(|_| {
                let node = AVAudioPlayerNode::new();
                engine.attachNode(&node);
                engine.connect_to_format(&node, &mixer, Some(&format));
                node
            });
            mixer.setOutputVolume(0.9);
            Self {
                engine,
                format,
                nodes,
                next: Cell::new(0),
            }
        }
    }

    fn start(&self) -> bool {
        unsafe {
            if !self.engine.isRunning() {
                if let Err(error) = self.engine.startAndReturnError() {
                    eprintln!("Sotto sound output failed to start: {error:?}");
                    return false;
                }
            }
        }
        true
    }

    fn play(&self, pcm: &AVAudioPCMBuffer) {
        if !self.start() {
            return;
        }
        let index = self.next.get();
        self.next.set((index + 1) % self.nodes.len());
        let node = &self.nodes[index];
        unsafe {
            node.stop();
            node.scheduleBuffer_atTime_options_completionHandler(
                pcm,
                None,
                AVAudioPlayerNodeBufferOptions::empty(),
                std::ptr::null_mut(),
            );
            node.play();
        }
    }
}

struct Rendered(Retained<AVAudioPCMBuffer>);

// SAFETY: Only the renderer writes samples, before publication. The cache keeps
// each completed buffer alive and playback nodes only read it, even on overlap.
unsafe impl Send for Rendered {}
unsafe impl Sync for Rendered {}

fn buffer(format: &AVAudioFormat, pack: Pack, cue: Cue) -> &'static AVAudioPCMBuffer {
    static CACHE: [[OnceLock<Rendered>; CUES.len()]; 6] =
        [const { [const { OnceLock::new() }; CUES.len()] }; 6];
    let slot = &CACHE[pack as usize][cue as usize];
    &slot.get_or_init(|| render(format, voices(pack, cue))).0
}

#[derive(Clone, Copy)]
enum Shape {
    Sine,
    Triangle,
    Sawtooth,
    Noise,
}

struct Voice {
    shape: Shape,
    f0: f64,
    f1: f64,
    duration: f64,
    gain: f64,
    delay: f64,
    low_pass: f64,
    attack: f64,
}

impl Voice {
    const fn after(mut self, delay: f64) -> Self {
        self.delay = delay;
        self
    }
}

const fn tone(f0: f64, f1: f64, duration: f64, gain: f64, low_pass: f64, attack: f64) -> Voice {
    Voice {
        shape: Shape::Sine,
        f0,
        f1,
        duration,
        gain,
        delay: 0.0,
        low_pass,
        attack,
    }
}

const fn noise(f0: f64, f1: f64, duration: f64, gain: f64, attack: f64) -> Voice {
    Voice {
        shape: Shape::Noise,
        ..tone(f0, f1, duration, gain, 2_200.0, attack)
    }
}

const fn thud(f0: f64, f1: f64, duration: f64, gain: f64) -> Voice {
    tone(f0, f1, duration, gain, 300.0, 0.002)
}

const fn knock(gain: f64) -> Voice {
    noise(420.0, 180.0, 0.04, gain, 0.002)
}

fn voices(pack: Pack, cue: Cue) -> &'static [Voice] {
    use Cue::*;
    use Pack::*;
    match (pack, cue) {
        (Sotto, Ack) => {
            const {
                &[
                    tone(175.0, 0.0, 0.16, 0.3, 800.0, 0.002),
                    tone(350.0, 0.0, 0.05, 0.07, 800.0, 0.002),
                ]
            }
        }
        (Sotto, Merge) => {
            const {
                &[
                    tone(131.0, 0.0, 0.14, 0.24, 600.0, 0.002),
                    tone(262.0, 0.0, 0.06, 0.05, 600.0, 0.002),
                ]
            }
        }
        (Sotto | VelvetThud, Charge) => const { &[tone(46.0, 88.0, 0.16, 0.32, 240.0, 0.045)] },
        (Sotto, Launch) => const { &[noise(660.0, 150.0, 0.16, 0.44, 0.004)] },
        (Sotto, LaserLaunch) => {
            const {
                &[
                    tone(262.0, 87.0, 0.095, 0.26, 950.0, 0.002),
                    noise(1_150.0, 220.0, 0.095, 0.28, 0.003),
                ]
            }
        }
        (Sotto, Arrive) => {
            const {
                &[
                    noise(1_800.0, 220.0, 0.11, 0.21, 0.003),
                    thud(87.0, 44.0, 0.11, 0.32).after(0.01),
                ]
            }
        }

        (VelvetThud, Ack) => {
            const {
                &[
                    thud(95.0, 50.0, 0.14, 0.55),
                    knock(0.06),
                    thud(78.0, 44.0, 0.14, 0.4).after(0.1),
                    knock(0.06).after(0.1),
                ]
            }
        }
        (VelvetThud, Merge) => const { &[thud(82.0, 40.0, 0.12, 0.45), knock(0.06)] },
        (VelvetThud, Launch | LaserLaunch) => const { &[noise(580.0, 140.0, 0.15, 0.45, 0.005)] },
        (VelvetThud, Arrive) => const { &[thud(66.0, 36.0, 0.14, 0.6), knock(0.1)] },

        (WarmGlass, Ack) => {
            const {
                &[
                    tone(392.0, 0.0, 0.24, 0.12, 1_100.0, 0.004),
                    tone(587.0, 0.0, 0.26, 0.07, 1_100.0, 0.004).after(0.06),
                    thud(70.0, 48.0, 0.14, 0.2),
                ]
            }
        }
        (WarmGlass, Merge) => {
            const {
                &[
                    tone(523.0, 349.0, 0.14, 0.1, 950.0, 0.004),
                    thud(75.0, 45.0, 0.14, 0.2),
                ]
            }
        }
        (WarmGlass, Charge) => {
            const {
                &[Voice {
                    shape: Shape::Triangle,
                    ..tone(131.0, 196.0, 0.16, 0.12, 700.0, 0.04)
                }]
            }
        }
        (WarmGlass, Launch | LaserLaunch) => const { &[noise(950.0, 260.0, 0.14, 0.28, 0.005)] },
        (WarmGlass, Arrive) => {
            const {
                &[
                    tone(659.0, 0.0, 0.16, 0.09, 1_300.0, 0.004),
                    tone(494.0, 0.0, 0.2, 0.07, 1_100.0, 0.004).after(0.015),
                    thud(64.0, 40.0, 0.14, 0.4),
                ]
            }
        }

        (WoodBar, Ack) => {
            const {
                &[
                    tone(220.0, 0.0, 0.18, 0.22, 900.0, 0.004),
                    tone(440.0, 0.0, 0.06, 0.06, 900.0, 0.004),
                    tone(262.0, 0.0, 0.18, 0.18, 900.0, 0.004).after(0.09),
                ]
            }
        }
        (WoodBar, Merge) => {
            const {
                &[
                    tone(175.0, 0.0, 0.13, 0.2, 800.0, 0.004),
                    thud(70.0, 46.0, 0.14, 0.18),
                ]
            }
        }
        (WoodBar, Charge) => {
            const {
                &[Voice {
                    shape: Shape::Triangle,
                    ..tone(98.0, 147.0, 0.16, 0.16, 500.0, 0.04)
                }]
            }
        }
        (WoodBar, Launch | LaserLaunch) => const { &[noise(740.0, 200.0, 0.14, 0.32, 0.005)] },
        (WoodBar, Arrive) => {
            const {
                &[
                    tone(147.0, 0.0, 0.18, 0.28, 700.0, 0.004),
                    tone(294.0, 0.0, 0.06, 0.07, 800.0, 0.004),
                ]
            }
        }

        (Breath, Ack) => {
            const {
                &[
                    noise(650.0, 280.0, 0.14, 0.3, 0.01),
                    noise(800.0, 350.0, 0.09, 0.2, 0.01).after(0.09),
                ]
            }
        }
        (Breath, Merge) => const { &[noise(460.0, 160.0, 0.14, 0.3, 0.008)] },
        (Breath, Charge) => const { &[noise(180.0, 520.0, 0.16, 0.2, 0.04)] },
        (Breath, Launch | LaserLaunch) => const { &[noise(1_050.0, 190.0, 0.14, 0.38, 0.005)] },
        (Breath, Arrive) => {
            const {
                &[
                    noise(380.0, 200.0, 0.08, 0.28, 0.008),
                    thud(58.0, 38.0, 0.11, 0.38),
                ]
            }
        }

        (Heartbeat, Ack) => {
            const {
                &[
                    thud(62.0, 44.0, 0.1, 0.5),
                    thud(54.0, 40.0, 0.1, 0.34).after(0.13),
                ]
            }
        }
        (Heartbeat, Merge) => const { &[thud(58.0, 40.0, 0.11, 0.4)] },
        (Heartbeat, Charge) => {
            const {
                &[
                    thud(60.0, 42.0, 0.08, 0.28),
                    thud(68.0, 44.0, 0.08, 0.36).after(0.08),
                ]
            }
        }
        (Heartbeat, Launch | LaserLaunch) => {
            const {
                &[
                    Voice {
                        shape: Shape::Sawtooth,
                        ..tone(190.0, 55.0, 0.14, 0.16, 280.0, 0.004)
                    },
                    noise(420.0, 120.0, 0.14, 0.28, 0.005),
                ]
            }
        }
        (Heartbeat, Arrive) => const { &[thud(68.0, 34.0, 0.16, 0.65), knock(0.08)] },
    }
}

fn render(format: &AVAudioFormat, voices: &[Voice]) -> Rendered {
    let duration = voices
        .iter()
        .map(|v| v.delay + v.duration + 0.05)
        .reduce(f64::max)
        .unwrap();
    let frames = (duration * RATE) as u32;
    // SAFETY: The private format is non-interleaved mono Float32. Initialize all
    // frames before forming a slice and end the exclusive borrow before caching.
    unsafe {
        let pcm = AVAudioPCMBuffer::initWithPCMFormat_frameCapacity(
            AVAudioPCMBuffer::alloc(),
            format,
            frames,
        )
        .expect("AVFAudio rejected Sotto PCM capacity");
        pcm.setFrameLength(frames);
        let channel = (*pcm.floatChannelData()).as_ptr();
        channel.write_bytes(0, frames as usize);
        mix(
            voices,
            std::slice::from_raw_parts_mut(channel, frames as usize),
        );
        Rendered(pcm)
    }
}

fn low_pass(cutoff: f64) -> f64 {
    1.0 - (-TAU * cutoff.min(12_000.0) / RATE).exp()
}

fn mix(voices: &[Voice], out: &mut [f32]) {
    let mut noise_state = 0x9E37_79B9_7F4A_7C15_u64;
    let ceiling = low_pass(2_000.0);
    for v in voices {
        let start = (v.delay * RATE) as usize;
        let count = (v.duration * RATE) as usize;
        let mut phase = 0.0;
        let mut filtered = 0.0;
        let mut limited = 0.0;
        let cutoff = low_pass(v.low_pass);
        let sweep = v.f1 > 0.0 && v.f1 != v.f0;
        let ratio = v.f1 / v.f0;
        let decay_time = (v.duration - v.attack).max(0.001);
        let floor = 0.0001 / v.gain;
        for (i, frame) in out[start..start + count].iter_mut().enumerate() {
            let t = i as f64 / RATE;
            let amp = if t < v.attack {
                v.gain * (t / v.attack)
            } else {
                v.gain * floor.powf((t - v.attack) / decay_time)
            };
            let freq = if sweep {
                v.f0 * ratio.powf(t / v.duration)
            } else {
                v.f0
            };
            let (sample, coefficient) = match v.shape {
                Shape::Noise => {
                    noise_state ^= noise_state << 13;
                    noise_state ^= noise_state >> 7;
                    noise_state ^= noise_state << 17;
                    (noise_state as i64 as f64 / i64::MAX as f64, low_pass(freq))
                }
                shape => {
                    phase += freq / RATE;
                    let p = phase.fract();
                    let sample = match shape {
                        Shape::Sine => (TAU * p).sin(),
                        Shape::Triangle => 4.0 * (p - 0.5).abs() - 1.0,
                        Shape::Sawtooth => 2.0 * p - 1.0,
                        Shape::Noise => unreachable!(),
                    };
                    (sample, cutoff)
                }
            };
            filtered += coefficient * (sample - filtered);
            limited += ceiling * (filtered - limited);
            *frame += (limited * amp) as f32;
        }
    }
    for frame in out {
        *frame = frame.clamp(-1.0, 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(pcm: &AVAudioPCMBuffer) -> &[f32] {
        unsafe {
            std::slice::from_raw_parts(
                (*pcm.floatChannelData()).as_ptr(),
                pcm.frameLength() as usize,
            )
        }
    }

    #[test]
    fn all_packs_render_repeatable_mono_cues_with_silent_tails() {
        use Pack::*;
        let format = mono_format();
        for (pack, lengths_ms) in [
            (Sotto, [210, 190, 210, 210, 145, 170]),
            (VelvetThud, [290, 170, 210, 200, 200, 190]),
            (WarmGlass, [370, 190, 210, 190, 190, 265]),
            (WoodBar, [320, 190, 210, 190, 190, 230]),
            (Breath, [230, 190, 210, 190, 190, 160]),
            (Heartbeat, [280, 160, 210, 190, 190, 210]),
        ] {
            for (cue, ms) in CUES.into_iter().zip(lengths_ms) {
                let first = samples(buffer(&format, pack, cue));
                let second = render(&format, voices(pack, cue));
                assert_eq!(first, samples(&second.0), "{pack:?} {cue:?}");
                let duration = first.len() as f64 / RATE;
                assert!(
                    (duration - ms as f64 / 1_000.0).abs() <= 1.01 / RATE,
                    "{pack:?} {cue:?}"
                );
                assert!(first.iter().all(|v| (-1.0..=1.0).contains(v)));
                assert!(first.iter().any(|v| v.abs() > 0.001));
                assert!(first[first.len() - 2_204..].iter().all(|v| *v == 0.0));
            }
            assert_eq!(
                samples(buffer(&format, pack, Cue::Launch))
                    == samples(buffer(&format, pack, Cue::LaserLaunch)),
                !matches!(pack, Sotto),
                "{pack:?}",
            );
        }
    }
}
