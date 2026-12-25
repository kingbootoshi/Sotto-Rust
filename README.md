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
- When a recording stops early, Sotto copies recovered words without
  pasting them. Check the text for gaps. The same rule applies if History
  could not save a new transcript. Sotto skips the copy if a newer take
  started or it sees a clipboard change since recording began. macOS
  cannot make that last check and the copy a single operation.
  Canceling, reopening Sotto and retrying in History never trigger this copy.
- For long recordings, the writer requests `4 MiB` of disk space at a time
  without adding silence to the WAV. A failed request does not stop recording.
  If an audio write fails, Sotto keeps the readable audio and does not replay
  the failed buffer. Capture diagnostics log fault categories and numbers only.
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

These are intended durations, not measured display times. Listening
requests `60 Hz` updates. Settled bars move one slot per tick. Each audio
batch fills the newest open slots, with a partial level at the tip when
available. The tip holds between expected batches, then fades if input
stops. The merge and flight request `120 Hz` updates and use elapsed time.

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

`proof/Sotto.tla` models two takes, delayed delivery, one restart and
bounded retries. TLC checked `11,543` distinct states. The model checks
ownership across delayed callbacks, impact and paste. A restart may
cancel a flight. Progress requires fair scheduling.

`proof/Capture.tla` covers two takes with up to three callbacks each,
two writer slots and `60,678` distinct states. It checks ordered drain,
failure on loss, fresh levels and reset between takes. Sample age assumes
bounded callback, publication and UI delays. This is not a display bound.
Each of ten guard removals must produce its own counterexample.

Verus checks the production decisions in `src/core/mod.rs`. These include
tap and hold timing, audio retention, claims, overlay ownership, impact,
paste eligibility, recovery copy rules, latest-window selection, ring slots,
waveform placement bounds and WAV bounds. The gate rejects nine false
claims, including overwriting settled bars and copying after cancellation,
a newer recording or a clipboard change.
PDD also checks the trust account, including compiler-derived equality.

This is not a proof of the whole executable. The model does not prove that
every framework callback matches a modeled event. Native controls, audio
devices, disk I/O, the Swift bridge, model output, rendering, scheduling
and the receiving app still need tests on the Mac.

## Rust responsiveness

Matched release probes on one Mac compared this change with `aa6c477846`.
Times are median / p95 in milliseconds. These are measurements, not
guarantees or a `100x` speedup.

| App-only display capture at 120 Hz | Before | After |
|---|---:|---:|
| Local Right Command event to Listening pixels | 21.09 / 26.21 | 21.30 / 25.45 |
| Signal onset to matching rightmost bar | No match | 30.35 / 39.84 |
| Audio callback to matching bar | No match | 24.80 / 34.68 |
| Merge to first visible shrink | 28.24 / 36.20 | 26.26 / 32.78 |
| Launch to first visible movement | 37.34 / 61.60 | 38.05 / 62.16 |

Each build ran 80 local inputs. A 5 ms pulse ended the second 100 ms
audio block after silence. The old rightmost bar stayed at 3 pixels.
The new bar reached the expected 26 pixels in all 80 runs. Neither
the `16.7 ms` panel goal nor the `25 ms` signal goal was met.
These are captured frames, not physical key or microphone measurements.

The motion probe used a fixed 100 ms wait, not recognition. Each build
ran 20 launches per style and 20 overlapping pairs. Each of 100 launches
had one impact. The median gap between changed head positions was
`8.33 ms` in each group. The p95 gap was about `16.67 ms`. Capture
also skipped frames. The recordings do not show a clear smoothness gain.

| Local transcription and insertion | Before | After | Median speed ratio |
|---|---:|---:|---:|
| Press to first injected sample | 7.387 / 10.894 | 7.087 / 9.440 | 1.04x |
| First sample to first write | 1.029 / 5.309 | 0.728 / 4.491 | 1.41x |
| Stop to WAV ready | 0.578 / 0.810 | 0.548 / 0.920 | 1.05x |
| WAV ready to enqueue | 1.065 / 1.363 | 0.106 / 0.341 | 10.09x |
| Stop to recognition start | 1.826 / 3.288 | 0.932 / 2.702 | 1.96x |
| Key release to recognition start | 1.979 / 3.514 | 1.117 / 2.926 | 1.77x |
| Recognition before vocabulary | 118.964 / 127.493 | 117.199 / 125.500 | 1.02x |
| Vocabulary | 0.168 / 0.246 | 0.124 / 0.159 | 1.36x |
| Text to save | 0.715 / 1.353 | 0.724 / 0.938 | 0.99x |
| Paste trigger to end of posting | 10.410 / 11.586 | 0.257 / 0.307 | 40.57x |
| Stop to private text view | 128.285 / 138.284 | 122.815 / 131.509 | 1.04x |
| Key release to private text view | 128.436 / 138.434 | 122.969 / 131.651 | 1.04x |

The four blocks ran in baseline, change, change, baseline order. Each
build had 20 fresh and 20 reused capture starts after v2 became ready.
All 80 takes preserved the same 27,122 samples and words. Both builds
logged a model shape warning. The first baseline block also reported a
model recompile. These times exclude startup.

The stop handler met its `1 ms` median goal for starting recognition.
Private receipt missed `100 ms`. Recognition alone took longer.
Posting all events is not the same as receiving text. This test used
Instant mode and a private text view, not another app or the system
clipboard. Ratios compare unrounded medians.

## Original port measurements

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
