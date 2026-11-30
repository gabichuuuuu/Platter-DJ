//! The grid of a remix deck as the control side keeps it, and the decoding of a sample on a
//! worker thread. Behaviour note: `docs/behavior/remix-deck.md`; the choices:
//! `docs/decisions/0042-remix-deck.md`.

use std::io::{BufWriter, ErrorKind};
use std::path::Path;
use std::sync::Arc;

use platter_core::{Bpm, SampleRate, TrackMemory};
use platter_decode::{decode_file, probe_file};

use crate::analyser::{Analyser, TrackAnalysis};
use crate::control::TrackInfo;
use crate::rt::{CELLS, CellId, CellMode, CellSettings, MAX_SAMPLE_SECONDS, SLOTS, TrackAudio};
use crate::stretch_pool::Parts;
use crate::wav::WavWriter;

/// A cell that holds a sample, as the snapshot shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct CellInfo {
    /// The title of the file, or its name without the extension.
    pub name: Arc<str>,
    /// The file of the sample: the one loaded, or the one a capture was written to. None for a
    /// capture while no folder of samples is set.
    pub path: Option<Arc<Path>>,
    pub mode: CellMode,
    /// The tempo the cell plays at the tempo of the clock from; none plays at its own speed.
    pub bpm: Option<Bpm>,
    pub gain_db: f64,
    pub seconds: f64,
    /// The cell plays only while its key is held.
    pub gate: bool,
    pub reverse: bool,
    /// Semitones key lock shifts the cell by, -12 to 12; heard only with the key lock of its
    /// slot on.
    pub pitch: f64,
    /// Where the first beat of the sample is, in milliseconds after its start, -1 000 to
    /// 1 000: `remix.cell.grid.set`.
    pub grid_ms: f64,
}

/// How a cell of a saved set plays, given back to it when the set is loaded:
/// `docs/behavior/remix-deck.md`, *Remix sets*.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellRestore {
    pub mode: CellMode,
    pub bpm: Option<Bpm>,
    pub gain_db: f64,
    pub gate: bool,
    pub reverse: bool,
    /// Semitones, -12 to 12; rounded to whole ones when restored.
    pub pitch: f64,
    /// Milliseconds, -1 000 to 1 000.
    pub grid_ms: f64,
}

impl CellInfo {
    /// Takes the settings a set kept in place of those the decode gave.
    pub(crate) fn restore(&mut self, restore: CellRestore) {
        self.mode = restore.mode;
        self.bpm = restore.bpm;
        self.gain_db = restore.gain_db;
        self.gate = restore.gate;
        self.reverse = restore.reverse;
        self.pitch = restore.pitch.round();
        self.grid_ms = restore.grid_ms;
    }

    pub(crate) fn settings(&self) -> CellSettings {
        CellSettings {
            mode: self.mode,
            bpm: self.bpm.map(Bpm::value),
            gain: 10f64.powf(self.gain_db / 20.0) as f32,
            gate: self.gate,
            reverse: self.reverse,
            pitch: 2f64.powf(self.pitch / 12.0),
            grid: self.grid_ms / 1000.0,
        }
    }
}

/// The grid of a deck.
#[derive(Clone, Debug, PartialEq)]
pub struct RemixSnapshot {
    /// Slot by slot, cell by cell.
    pub cells: [[Option<CellInfo>; CELLS]; SLOTS],
    /// A file is being decoded for the cell.
    pub loading: [[bool; CELLS]; SLOTS],
    /// The cell each slot plays and the one it waits to start.
    pub playing: [Option<usize>; SLOTS],
    pub waiting: [Option<usize>; SLOTS],
    pub volume: [f64; SLOTS],
    pub muted: [bool; SLOTS],
    /// The filter of each slot, -1 to 1, off at 0.
    pub filter: [f64; SLOTS],
    /// The slot goes through the effects of its channel; off, it goes around them.
    pub fx_send: [bool; SLOTS],
    /// The slot is heard in the headphones.
    pub cue: [bool; SLOTS],
    /// A new loop of the slot starts where the one before had reached.
    pub punch: [bool; SLOTS],
    /// The slot keeps the pitch of its cells whatever the tempo they play at.
    pub key_lock: [bool; SLOTS],
    /// Beats of the boundary; none starts the cells at once.
    pub quantize: Option<u32>,
}

impl Default for RemixSnapshot {
    fn default() -> Self {
        Self {
            cells: Default::default(),
            loading: [[false; CELLS]; SLOTS],
            playing: [None; SLOTS],
            waiting: [None; SLOTS],
            volume: [1.0; SLOTS],
            muted: [false; SLOTS],
            filter: [0.0; SLOTS],
            fx_send: [false; SLOTS],
            cue: [false; SLOTS],
            punch: [false; SLOTS],
            key_lock: [false; SLOTS],
            quantize: Some(1),
        }
    }
}

/// The grid of a deck on the control side: what the snapshot shows, and the count of loads of
/// each cell, so a decode that finishes late is recognised as stale.
#[derive(Default)]
pub(crate) struct RemixControl {
    pub(crate) shown: RemixSnapshot,
    pub(crate) generations: [[u64; CELLS]; SLOTS],
    /// The sample of each cell, for the stretch of its slot once key lock gives it one.
    pub(crate) audio: [[Option<TrackAudio>; CELLS]; SLOTS],
    /// The samples the stretch of each slot reads, on its worker; none until key lock is first
    /// turned on in the slot.
    pub(crate) parts: [Option<Parts>; SLOTS],
    /// Cells whose sample the worker had no room for yet.
    pub(crate) unsent: [[bool; CELLS]; SLOTS],
}

impl RemixControl {
    /// Hands the stretch of the slot of `at` the sample its cell holds now.
    pub(crate) fn feed(&mut self, at: CellId) {
        if let Some(parts) = &mut self.parts[at.slot] {
            let sent = parts.set(at.cell, self.audio[at.slot][at.cell].clone());
            self.unsent[at.slot][at.cell] = !sent;
        }
    }

    /// Sends again the samples a worker had no room for.
    pub(crate) fn feed_unsent(&mut self) {
        for slot in 0..SLOTS {
            for cell in 0..CELLS {
                if self.unsent[slot][cell]
                    && let Some(at) = CellId::new(slot, cell)
                {
                    self.feed(at);
                }
            }
        }
    }

    pub(crate) fn cell(&mut self, at: CellId) -> Option<&mut CellInfo> {
        self.shown.cells[at.slot][at.cell].as_mut()
    }
}

/// What a worker decoded for a cell.
pub(crate) struct DecodedSample {
    pub(crate) audio: TrackAudio,
    pub(crate) info: CellInfo,
}

/// Copies `seconds` of a track from `start` into a sample for a cell, on the worker of the
/// capture. A part that runs past the end of the track is cut there.
pub(crate) fn capture_sample(
    audio: &TrackAudio,
    info: &TrackInfo,
    start: f64,
    seconds: f64,
    bpm: Option<Bpm>,
    folder: Option<&Path>,
) -> Result<DecodedSample, String> {
    if !seconds.is_finite() || seconds > MAX_SAMPLE_SECONDS || !start.is_finite() {
        return Err(format!(
            "a sample is at most {MAX_SAMPLE_SECONDS:.0} seconds long"
        ));
    }
    let rate = audio.rate();
    let frames = audio.frames();
    let first = (start.max(0.0) * rate.as_f64()).round() as usize;
    let count = (seconds.max(0.0) * rate.as_f64()).round() as usize;
    let last = first.saturating_add(count).min(frames);
    let samples = audio
        .samples()
        .get(first.saturating_mul(2)..last.saturating_mul(2))
        .unwrap_or_default();
    if samples.len() < 4 {
        return Err("the part to capture is empty".to_owned());
    }
    let name = info
        .tags
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            info.path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let seconds = (last - first) as f64 / rate.as_f64();
    let path = write_capture(folder, &name, rate, samples)?;
    Ok(DecodedSample {
        audio: TrackAudio::new(rate, samples.to_vec()),
        info: CellInfo {
            name: name.into(),
            path,
            mode: CellMode::Loop,
            bpm,
            gain_db: 0.0,
            seconds,
            gate: false,
            reverse: false,
            pitch: 0.0,
            grid_ms: 0.0,
        },
    })
}

/// A cell from a whole copy of the loop recorder, at the rate of the engine, in loop mode and
/// at the tempo the loop was recorded at: `docs/behavior/remix-deck.md`, *Capture*.
pub(crate) fn loop_sample(
    rate: SampleRate,
    samples: Vec<f32>,
    bpm: f64,
    folder: Option<&Path>,
) -> Result<DecodedSample, String> {
    if samples.len() < 4 {
        return Err("the loop recorder holds no loop".to_owned());
    }
    let seconds = (samples.len() / 2) as f64 / rate.as_f64();
    let path = write_capture(folder, LOOP_RECORDER_NAME, rate, &samples)?;
    Ok(DecodedSample {
        audio: TrackAudio::new(rate, samples),
        info: CellInfo {
            name: LOOP_RECORDER_NAME.into(),
            path,
            mode: CellMode::Loop,
            bpm: Bpm::new(bpm).ok(),
            gain_db: 0.0,
            seconds,
            gate: false,
            reverse: false,
            pitch: 0.0,
            grid_ms: 0.0,
        },
    })
}

/// The name of a cell captured from the loop recorder. In English in both languages for now,
/// as the engine has no texts of its own.
pub const LOOP_RECORDER_NAME: &str = "Loop recorder";

/// Numbers tried for the file of one capture before the folder counts as full.
const MAX_SAMPLE_FILES: usize = 10_000;
/// Characters of the name of a sample kept in the name of its file.
const MAX_FILE_NAME_CHARS: usize = 60;

/// Writes a captured sample into `folder` as a WAV file of float samples, named after the
/// sample with the first number no file of the folder has: `docs/decisions/0049-remix-sets.md`.
/// Without a folder nothing is written and the cell has no file.
pub(crate) fn write_capture(
    folder: Option<&Path>,
    name: &str,
    rate: SampleRate,
    samples: &[f32],
) -> Result<Option<Arc<Path>>, String> {
    let Some(folder) = folder else {
        return Ok(None);
    };
    let failed = |error: std::io::Error| format!("the sample could not be written: {error}");
    std::fs::create_dir_all(folder).map_err(failed)?;
    let kept: String = name
        .chars()
        .filter(|character| character.is_alphanumeric() || matches!(character, ' ' | '-' | '_'))
        .take(MAX_FILE_NAME_CHARS)
        .collect();
    let stem = match kept.trim() {
        "" => "Sample",
        stem => stem,
    };
    for number in 1..=MAX_SAMPLE_FILES {
        let path = folder.join(format!("{stem} {number}.wav"));
        let file = match std::fs::File::create_new(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(failed(error)),
        };
        let written = WavWriter::new(BufWriter::new(file), rate, 2)
            .and_then(|mut wav| wav.write(samples).map(|()| wav))
            .and_then(WavWriter::finish);
        return match written {
            Ok(_) => Ok(Some(path.into())),
            Err(error) => {
                // Half a file is no sample; what removing it fails at is the same disk.
                let _ = std::fs::remove_file(&path);
                Err(failed(error))
            }
        };
    }
    Err(format!(
        "the folder of samples has {MAX_SAMPLE_FILES} samples named {stem}"
    ))
}

/// Decodes `path` for a cell, on the worker that loads it. The length the file declares is
/// checked before it is decoded, and the decoded length after. With `autogain` the cell gets
/// the gain that brings the sample to the loudness of autogain. Without an analyser nothing is
/// analysed: a cell of a set takes the tempo and the gain the set kept.
pub(crate) fn decode_sample(
    path: &Path,
    memory: Option<TrackMemory>,
    analyser: Option<&dyn Analyser>,
    autogain: bool,
) -> Result<DecodedSample, String> {
    let too_long = || format!("a sample is at most {MAX_SAMPLE_SECONDS:.0} seconds long");
    let declared = probe_file(path).map_err(|error| error.to_string())?;
    if declared
        .seconds
        .is_some_and(|seconds| !seconds.is_finite() || seconds > MAX_SAMPLE_SECONDS)
    {
        return Err(too_long());
    }
    let decoded = decode_file(path).map_err(|error| error.to_string())?;
    let seconds = decoded.seconds();
    if !seconds.is_finite() || seconds > MAX_SAMPLE_SECONDS {
        return Err(too_long());
    }
    let name = decoded
        .tags
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
        .into();
    let rate: SampleRate = decoded.sample_rate;
    let stereo = decoded.into_stereo();
    let stored = memory.and_then(|memory| memory.grid.bpm());
    // One analysis for whatever the memory of the track does not give.
    let analysis = analyser
        .filter(|_| autogain || stored.is_none())
        .map(|analyser| analyser.analyse(&stereo, rate));
    let bpm = stored.or_else(|| {
        analysis
            .as_ref()
            .and_then(|analysis| analysis.tempo.map(|tempo| tempo.bpm))
    });
    let gain_db = analysis
        .as_ref()
        .filter(|_| autogain)
        .and_then(TrackAnalysis::autogain_db)
        .unwrap_or(0.0);
    Ok(DecodedSample {
        audio: TrackAudio::new(rate, stereo),
        info: CellInfo {
            name,
            path: Some(path.into()),
            mode: CellMode::default(),
            bpm,
            gain_db,
            seconds,
            gate: false,
            reverse: false,
            pitch: 0.0,
            grid_ms: 0.0,
        },
    })
}
