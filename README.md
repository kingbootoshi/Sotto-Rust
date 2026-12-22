# Sotto

Sotto runs local dictation from the Mac menu bar. Tap right Command to start.
Tap again to stop, or hold for at least `450 ms` and release. Escape skips
paste. Settings also offers Fn, right Option and right Control.

The Rust app uses native macOS controls. A small Swift library connects it
to [FluidAudio](https://github.com/FluidInference/FluidAudio) `0.15.6`.
Parakeet v2 recognizes English. V3 supports multiple languages. Model setup
can download files. Speech recognition runs on the Mac.

## Recording and delivery

Sotto needs Microphone access to record. Accessibility enables global
shortcuts and automatic paste. Without paste access, Sotto copies the
transcript and tells you to paste it yourself.

- Sotto writes audio under `~/Library/Application Support/Sotto/History/`.
  Each day's folder holds WAV files and matching JSON records.
- History supports search, playback, copy, retry and trash. Recovery looks
  for unfinished recordings and skips files still in use. An interrupted
  recording can only be recovered if enough readable audio reached disk.
- Vocabulary opens `vocabulary.txt` in the Sotto support folder. Sotto
  applies whole-word replacements after recognition, longest match first.
- The microphone engine stays warm for `20 s`. A new recording can start
  while a previous one is processing. Recognition runs one job at a time.
- The ball aims at the pointer position at stop. Paste goes to the focused
  app, not necessarily to that point. Instant Paste queues delivery before
  launch. Otherwise, impact queues it. The receiving app decides when to
  read the clipboard.

| Style | Pull back | Flight | Fade |
|---|---:|---:|---:|
| Laser | none | 78 ms | 125 ms |
| Turbo Streak | 28 ms | 102 ms | none |
| Plasma Lance | 15 ms | 95 ms | 120 ms |

These are intended durations, not measured display times. The waveform
requests `60 Hz` updates. Flights request `120 Hz` and use elapsed time.

## Build and entry points

The release targets Apple Silicon and macOS `15+`. The build uses Xcode,
Swift `6.3`, Rust `1.100.0`, the locked Swift packages and a populated
Cargo cache for frozen builds. `scripts/bundle.sh` requires exactly one
valid `Sotto Dev Signing` identity. It signs the bundled library, then
the app, and checks the signature and library path. Its output is
`.build/rust/Sotto.app`. It does not install or replace an app in `/Applications`.

The executable is `Contents/MacOS/Sotto`. With no arguments it runs the
menu bar app. `transcribe <file>` prints the transcript to standard output,
reports timing and confidence on standard error and exits `1` on failure.
`designpreview` and `historypreview` open native previews.

## Port map and checks

Rust paths below are relative to `src/`. The Swift column names the
original app files, not runtime dependencies.

| Swift source | Rust owner | Evidence |
|---|---|---|
| `main.swift` | `main.rs` | Signed CLI, bad files, both preview modes |
| `AppDelegate.swift` | `macos/app.rs`, `macos/menu.rs` | Menu, ready status, model switch, quit |
| `DictationController.swift` | `core/mod.rs`, `macos/app.rs` | State proof, permission orders, cancellation, overlapping takes |
| `Recorder.swift` | `macos/recorder.rs` | Sample comparison, overflow and drain tests |
| `HotkeyMonitor.swift` | `macos/input.rs`, `macos/delivery.rs` | Repeated edges, held modifiers, private text receiver |
| `Preferences.swift` | `prefs.rs` | Isolated preferences and native controls |
| `TranscriptionEngine.swift` | `recognition.rs`, `Sources/SottoASR/Bridge.swift` at repo root | Real audio through both models, failure then success |
| `HistoryStore.swift` | `history.rs` | Two-way metadata reads, repair, damaged JSON and file claims |
| `Vocabulary.swift` | `vocabulary.rs` | Live reload and literal replacement tests |
| `HistoryWindow.swift` | `macos/history_window.rs` | Search and copy on a Swift record |
| `SettingsView.swift` | `macos/settings.rs` | Hotkey, launch, sound and model controls |
| `DesignPreview.swift` | `macos/preview.rs` | Native preview captures |
| `Overlay.swift` | `macos/overlay.rs` | Waveform, merge frames and stale hide test |
| `CometFlight.swift` | `macos/flight.rs` | Recorded flights, overlaps and impact checks |
| `SoundPlayer.swift` | `macos/sound.rs` | Six packs, repeatable mono samples and silent tails |

## What the proof covers

`scripts/verify.sh` uses [PDD Kit `0.0.2`](https://github.com/githubnext/pdd-kit/releases/tag/0.0.2).
It needs `PDD` set to the kit's `bin/pdd-kit.mjs`, Node, Java, TLC,
Verus `0.2026.11.29.f823b28` and the macOS `trash` command.

`proof/Sotto.tla` models two takes, one shared clipboard, delayed work,
one restart and bounded retries. TLC explored `9,835` distinct states.
Eventual release assumes progress from callbacks, recording and timers.
Removing each of four guards produced a counterexample: wrong text,
wrong dispatch, stale hide or unsafe retry.

Verus checks the production Rust decisions in `core/mod.rs`. These include
state changes, audio retention, claims, overlay ownership, single impact,
paste eligibility, level buffer indexing and WAV chunk bounds. The gate
also checks that duplicate claims, duplicate impacts and stale hides fail.

This is not a proof of the whole executable. The model does not prove that
every framework callback matches a modeled event. Native controls, audio
devices, disk I/O, the Swift bridge, model output, rendering, scheduling
and the receiving app still need tests on the Mac.

## Release measurements

These are separate runs on one Mac. Times are median / 95th percentile
in milliseconds. Each build took the same 1.70 s audio clip 40 times,
20 with a new input source and 20 with a reused source. Both kept all
27,122 samples and produced the same words every time.

| Stage | Swift | Rust |
| --- | ---: | ---: |
| Scripted press to first injected sample | 9.12 / 13.17 | 6.02 / 8.63 |
| Scripted press to first WAV write | 9.29 / 13.43 | 7.01 / 13.54 |
| Stop to recognition start | 4.95 / 6.80 | 0.93 / 4.14 |
| Recognition plus vocabulary | 122.41 / 138.77 | 132.32 / 147.24 |
| Release to private text view | 134.92 / 148.60 | 138.61 / 153.43 |

The test used Parakeet v2, Laser, instant paste and muted cues.
It did not time hardware input, microphone startup or another app's paste.
Rust started recognition sooner but did not deliver text sooner overall.

Separate screen recordings covered 20 launches per style and 20 pairs.
They used a fixed 100 ms wait after the listening panel began to shrink.
These are not speech recognition times.

| Start of shrink to first visible moving head | Swift | Rust |
| --- | ---: | ---: |
| Laser | 167.8 / 175.2 | 132.9 / 137.0 |
| Turbo Streak | 167.7 / 176.4 | 132.5 / 136.7 |
| Plasma Lance | 167.2 / 237.7 | 132.7 / 137.9 |
| Overlap, first | 170.1 / 241.9 | 129.9 / 137.8 |
| Overlap, second | 237.8 / 275.2 | 158.0 / 169.4 |

Only 13 of 20 second Swift heads were visible to the detector.
It found all other heads. Both builds delivered one impact per launch.
For solo flights, the median gap between visible position changes fell
from 33.3 to 8.3 ms. Capture gaps were 8.3 / 16.7 ms for both builds.
Screen capture cannot count physical display refreshes.

Local evidence lives under `.build/evidence/`: `journey-comparison.json`,
`final-motion/` (MP4, frame times and trial results), and the proof logs.

## License

[MIT](LICENSE)
