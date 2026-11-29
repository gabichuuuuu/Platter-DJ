# Dependencies

The goal is a program written entirely by the project; today it is not. Every external
dependency is temporary: it is to be replaced by project code, and the maintainer decides when,
piece by piece. Until then each one is confined to a single crate or module, so replacing it
touches one place.

## In use

Every direct dependency of a workspace crate has a row here. `cargo xtask layers` fails when a
dependency has no row or a row has no dependency.

| Crate | Use | Licence | Confined to | Possible replacement |
| --- | --- | --- | --- | --- |
| `async-hid` | Lists the HID devices of the system, opens one, reads its input reports and writes its output reports: hidraw on Linux, IOHIDManager on macOS, Win32 on Windows; written in Rust, with no C library. Brings `windows` on Windows, `nix` and `async-io` on Linux and the `objc2` crates on macOS | MIT; what it brings MIT, Apache-2.0 or both | `platter-device-io`, module `hid`; none of its types is public (`docs/decisions/0044-hid-devices.md`) | Own calls to each system API, which would need `unsafe` |
| `audio_thread_priority` | Raises the worker threads of key lock to the priority of audio: MMCSS on Windows, the time-constraint policy on macOS, SCHED_FIFO on Linux; its feature `with_dbus` stays off. Brings mach2 on macOS | MPL-2.0, used unmodified; its source is at <https://github.com/mozilla/audio_thread_priority>; mach2 BSD-2-Clause OR MIT OR Apache-2.0 | `platter-engine`, module `stretch_pool` (`docs/decisions/0039-key-lock-threads.md`) | Own calls to each system API, which would need `unsafe` in a crate of its own |
| `cargo_metadata` | Reads the workspace graph for the layer rules and the dependency registry | MIT | `xtask` (not distributed) | Parse the JSON of `cargo metadata` with project code |
| `cpal` | Lists the output devices and runs the output stream: WASAPI, CoreAudio, ALSA | Apache-2.0 | `platter-audio-io`, module `device`; none of its types is public (`docs/decisions/0010-audio-output.md`) | Own bindings to each system API, which would need `unsafe` |
| `eframe` | Opens the window, runs the event loop and puts the frames of egui on the screen through `wgpu` | MIT OR Apache-2.0 | `platter` (the application); its `accesskit` feature stays off (`docs/behavior/interface.md`) | An own window and GPU layer over the system APIs, which would need `unsafe` |
| `egui` | The interface: layout, input, text and painting | MIT OR Apache-2.0 | `platter-ui-egui`; the widgets and panels use its painter and input, nothing of its stock widgets (`docs/decisions/0013-interface.md`) | Another immediate-mode layer, or an own renderer |
| `futures-lite` | Runs the futures of `async-hid` to their end on the thread that asks, and walks the list of devices it gives as a stream | Apache-2.0 OR MIT | `platter-device-io`, module `hid` | An own executor over `std::task`, a few dozen lines, and the stream trait of `futures-core` |
| `midir` | Lists the MIDI inputs of the system and receives their messages, and sends the MIDI clock to an output: WinMM, CoreMIDI, ALSA | MIT | `platter-device-io`, modules `port` and `output`; none of its types is public (`docs/decisions/0025-midi-ports.md`, `docs/decisions/0041-midi-clock.md`) | Own bindings to each system API, which would need `unsafe` |
| `opus` | Codes the mix as Opus for broadcasting, with libopus, which `opusic-sys` builds from its source with cmake and a C compiler | MIT OR Apache-2.0; opusic-sys and libopus BSD-3-Clause | `platter-broadcast`, module `stream`; none of its types is public (`docs/decisions/0046-broadcast-encoding.md`) | An own Opus encoder after RFC 6716, a large codec to write and verify |
| `proptest` | Property tests: damaged files in the decoder, command sequences in the engine, untrusted mappings | MIT OR Apache-2.0 | Tests of `platter-decode`, `platter-engine`, `platter-control` and `platter-library` (not distributed) | Hand-written generators with a fixed seed |
| `rtrb` | Lock-free single-producer single-consumer queues between the control side and the processor | MIT OR Apache-2.0 | `platter-engine`: `rt` and `control` modules | An own ring buffer, which would need `unsafe` |
| `rusqlite` | The library file: collection, playlists and history, with the SQLite it compiles (`bundled`) | MIT; libsqlite3-sys MIT, the rest MIT, Apache-2.0 or Zlib | `platter-library`, module `store` (`docs/decisions/0022-library-store.md`) | Another store behind the trait `Library` |
| `serde` | Deserialises the feature inventory and the render script | MIT OR Apache-2.0 | `xtask` (not distributed); `platter-cli`, module `script` | A hand-written reader for the few structures involved |
| `timestretch` | Key lock and transposition: plays a track at the tempo of the deck and the pitch of the track moved by the shift of its key (`docs/decisions/0031-transposition.md`); brings rustfft and its helpers | MIT; its dependencies MIT OR Apache-2.0 | `platter-engine`, module `stretch`, behind the trait `Stretch` of `platter-dsp` (`docs/decisions/0021-key-lock-stretch.md`); its feature `accelerate` stays off | An own stretch in `platter-dsp` |
| `symphonia` | Decodes MP3, AAC in M4A, WAV, AIFF, FLAC and Ogg Vorbis; reads title, artist, album, genre, tempo and the pictures of the tags | MPL-2.0 | `platter-decode`, behind its own types and a panic boundary (`docs/decisions/0008-decoder-panic-boundary.md`) | Own decoders from the public specifications |
| `toml` | Parses `docs/parity.toml`, the render script, the design tokens, the icons, the translations, the shortcut file, the MIDI mappings, the settings file and the manifest of an exported remix set | MIT OR Apache-2.0 | `xtask` (not distributed); `platter-cli`, module `script`; `platter-ui-egui`, modules `tokens`, `icons`, `i18n`, `keymap` and `set_files`; `platter-control`, module `file`; `platter`, module `config` | A reader for the TOML subset the project files use |
| `zune-jpeg` | Decodes the JPEG cover pictures of the tags (`docs/behavior/cover-art.md`); brings zune-core | MIT OR Apache-2.0 OR Zlib, as zune-core | `platter-decode`, module `cover`; none of its types is public, and it runs behind a panic boundary | An own baseline and progressive JPEG decoder |
| `zune-png` | Decodes the PNG cover pictures of the tags (`docs/behavior/cover-art.md`); brings zune-core, zune-inflate (MIT OR Apache-2.0 OR Zlib) and simd-adler32 (MIT) | MIT OR Apache-2.0 OR Zlib | `platter-decode`, module `cover`; none of its types is public, and it runs behind a panic boundary | An own PNG decoder with its inflate |

Tools that are not dependencies: `cargo-deny` 0.20.2 (licences and advisories), installed
separately; release-plz 0.4.3 (Apache-2.0), approved by the maintainer, which runs only in
`.github/workflows/release.yml` through `release-plz/action` and computes the versions, the
changelog and the releases (`docs/decisions/0027-release-workflow.md`). Replacing it means
writing that computation in `xtask`.

## Approved, not yet in use

Only these may be added without asking the maintainer, in the milestone given. Versions and
licences were read from crates.io on 12 November 2026; add each with `cargo add`, check the
licence again and read the documentation of the version obtained.

| Use | Crate | Version seen | Licence | Milestone | Why it is external |
| --- | --- | --- | --- | --- | --- |
| Audio I/O | cpal | 0.18.2 | Apache-2.0 | M2 | Access to WASAPI, CoreAudio and ALSA |
| Decoding | symphonia | 0.6.1 | MPL-2.0 | M1 | MP3, AAC, FLAC and Vorbis codecs |
| Lock-free queue | rtrb | 0.4.1 | MIT OR Apache-2.0 | M1 | An own queue would need `unsafe` |
| Interface | egui, eframe | 0.37.0 | MIT OR Apache-2.0 | M2 | GPU interface engine |
| Serialisation | serde, toml | 1.0.229, 1.2.1 | MIT OR Apache-2.0 | M1 (in `xtask` since M0) | Base of the Rust ecosystem |
| Property tests | proptest | 1.12.0 | MIT OR Apache-2.0 | M1 | Tests only; not distributed |
| Cargo metadata | cargo_metadata | 0.23.1 | MIT | M0 | `xtask` only; not distributed |
| MIDI | midir | 0.11.1 | MIT | M3 | Access to the MIDI ports of the system |
| Tags | none | - | - | M3 | Not external: tags are written by the project's own code (`platter-decode`, module `tag_write`). lofty 0.25.5 was tried and is not used: it brings `paste`, which `cargo deny check` reports as unmaintained |
| Library | rusqlite | 0.43.0 | MIT | M3 | Temporary, behind a project trait |
| Stems | ort | 2.0.0-rc.15 | MIT OR Apache-2.0 | M4 | ONNX runtime |
| HID | async-hid, futures-lite | 0.5.3, 2.6.1 | MIT; Apache-2.0 OR MIT | M5 | Access to the HID devices of the system. Chosen by the maintainer on 22 November 2026 in the place of hidapi 2.6.7, which compiles a C library and whose build script carries a GPL header (`docs/decisions/0044-hid-devices.md`) |
| Broadcasting | opus | 0.4.0 | MIT OR Apache-2.0; libopus BSD-3-Clause | M5 | A perceptual encoder is a large codec to write and verify; chosen by the maintainer on 22 November 2026 (`docs/decisions/0046-broadcast-encoding.md`) |
| Cover art | zune-jpeg | 0.5.15 | MIT OR Apache-2.0 OR Zlib | M3 | JPEG decoding is a large format to write and verify |
| Cover art | zune-png | 0.5.2 | MIT OR Apache-2.0 OR Zlib | M3 | PNG decoding needs an inflate as well, a large piece to write and verify; it comes from the same family of decoders as zune-jpeg |

Notes:

- symphonia is in the 0.6 series; do not assume the 0.5 API. Enable only the formats Platter
  supports. A DRM-protected or unsupported file returns a clear error.
- On Linux, cpal needs the ALSA development package even when PipeWire is in use.
- No async runtime.

### Community pieces for advanced functions

Allowed and temporary like everything external, each behind a project trait. Before adding one,
check its current licence on crates.io and in its repository; if it differs from this table,
stop and ask. Each gets a row in `ATTRIBUTION.md`.

| Use | Piece | Licence seen | Milestone | Conditions |
| --- | --- | --- | --- | --- |
| Tempo, beatgrid and key | stratum-dsp | MIT OR Apache-2.0 | M3 | Measured on 15 November 2026 and not adopted: Platter detects them itself (`docs/decisions/0020-own-analysis.md`) |
| Key lock | timestretch | MIT | M3 | Measured on 15 November 2026 and in use (`docs/decisions/0021-key-lock-stretch.md`) |
| Key lock | Signalsmith Stretch, through signalsmith-stretch | MIT | M3 | Measured on 15 November 2026 and not adopted (`docs/decisions/0021-key-lock-stretch.md`). C++ with FFI: needs a C++ compiler, libclang and an `unsafe` exception isolated in its crate and written in `AGENTS.md` before use |
| Stems | 4-stem Spleeter model exported to ONNX | See `docs/legal-notes.md` | M4 | Decided in M4; until then only the interface, without a model |
| Effects | Airwindows algorithms, adapted to Rust | MIT | M4 | Adaptation with attribution; Platter's own names |
| Sound kits | CC0 samples | CC0-1.0 | M5 | Each sample with its origin in `ATTRIBUTION.md` |

Never, even when popular: GPL, AGPL or LGPL code (Mixxx, xwax, libKeyFinder, Rubber Band,
SoundTouch, aubio, Essentia, the Ableton Link library) and models or data with a non-commercial
clause.

## Written by the project

No external crate for these:

| Need | Where | Milestone |
| --- | --- | --- |
| Error types, with `Display` and `Error` written by hand | each crate | M1 |
| Argument parser of `render` and `info` | `apps/platter-cli` | M1 |
| Logging to a local file, off the audio thread | `platter-core` | M1 |
| WAV writer for the render | `platter-engine` | M1 |
| Interpolation and resampling | `platter-dsp` | M1 |
| In-app file selector | `platter-ui-egui` | M2 |
| Jog wheels, faders, crossfader, meters and waveforms | `platter-ui-egui` | M2 |
| Drawing the icons of `docs/design/icons/icons.toml` with the egui painter, without an SVG dependency | `platter-ui-egui` or `xtask` | M2 |
| PNG writer for the visual comparison captures | `apps/platter` | M2 |
| Tempo, beatgrid and key analysis, with its FFT | `platter-analysis` | M3 |
| Key lock, if the temporary piece is replaced | `platter-dsp` | M3 or later |
| Decoders from the public specifications, if symphonia is replaced | `platter-decode` | After M3 |
| Own DVS timecode and its decoder | `platter-dsp` | M5 |
