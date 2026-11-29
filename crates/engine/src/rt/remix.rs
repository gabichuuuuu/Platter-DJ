//! The remix player of a deck: four slots of sixteen cells, each cell a sample that starts on
//! a beat of the master clock. Behaviour note: `docs/behavior/remix-deck.md`; the choices:
//! `docs/decisions/0042-remix-deck.md`.
//!
//! Like the decks it runs on the audio thread: it neither allocates nor frees. A sample
//! arrives inside a command and leaves through the retired queue, exactly one item per load
//! or clear; a sample that still fades out when it is replaced leaves once its fade ends.

use platter_core::SampleRate;
use platter_dsp::Frame;
use platter_dsp::filter::OneKnobFilter;
use platter_dsp::smooth::Smoothed;
use platter_dsp::stretch::Source;
use rtrb::Producer;

use super::lock::{KeyLock, Stretcher};
use super::{DeckTrack, Retired, TrackAudio};

pub const SLOTS: usize = 4;
pub const CELLS: usize = 16;
/// The longest sample a cell takes, in seconds.
pub const MAX_SAMPLE_SECONDS: f64 = 64.0;
/// The sizes of the quantize, in beats.
pub const QUANTIZE_BEATS: [u32; 5] = [1, 2, 4, 8, 16];
/// The fade of a cell that stops or gives way to another, and of the volume and the mute.
const FADE_MS: f32 = 5.0;
/// A cell that waits longer than the largest size of the quantize does so because the clock went
/// back, a received clock having started again: it starts at once.
const LONGEST_WAIT: f64 = 17.0;

/// How a cell plays its sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellMode {
    /// Back to its beginning at its end.
    #[default]
    Loop,
    /// Once, then the slot is silent.
    OneShot,
}

impl CellMode {
    pub const ALL: [Self; 2] = [Self::Loop, Self::OneShot];

    pub fn name(self) -> &'static str {
        match self {
            Self::Loop => "loop",
            Self::OneShot => "one_shot",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }
}

/// A place in the grid of a deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellId {
    /// From zero, below [`SLOTS`].
    pub slot: usize,
    /// From zero, below [`CELLS`].
    pub cell: usize,
}

impl CellId {
    pub fn new(slot: usize, cell: usize) -> Option<Self> {
        (slot < SLOTS && cell < CELLS).then_some(Self { slot, cell })
    }
}

/// What sets how a cell plays, apart from its sample.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellSettings {
    pub mode: CellMode,
    /// The tempo of the sample; without one the cell plays at its own speed.
    pub bpm: Option<f64>,
    /// Linear, before the volume of the slot.
    pub gain: f32,
    /// The cell plays only while its key is held, and stops when it is released.
    pub gate: bool,
    /// The cell plays its sample backwards.
    pub reverse: bool,
    /// The pitch key lock plays the cell at, as a ratio of its own; without key lock the pitch
    /// follows the speed.
    pub pitch: f64,
    /// Where the first beat of the sample is, in seconds after its start; before it when
    /// negative. The cell starts on its beat from there.
    pub grid: f64,
}

impl Default for CellSettings {
    fn default() -> Self {
        Self {
            mode: CellMode::Loop,
            bpm: None,
            gain: 1.0,
            gate: false,
            reverse: false,
            pitch: 1.0,
            grid: 0.0,
        }
    }
}

#[derive(Default)]
struct Cell {
    audio: Option<TrackAudio>,
    settings: CellSettings,
}

struct Voice {
    cell: usize,
    /// Play position in frames of the sample.
    position: f64,
    /// Under key lock, frames of the output at the speed of the sample played since its
    /// beginning, counted on through the passes of a loop: the frames of the stretch.
    played: f64,
    /// The speed of the cell against its own, last played: what the stretch plays at.
    tempo: f64,
    /// It fades out what the stretch of its slot went on to play when it stopped.
    tail: bool,
    gain: Smoothed,
    /// The sample of a cell that was loaded again or cleared while this voice played: it is
    /// retired when the fade ends.
    owned: Option<TrackAudio>,
}

/// A cell that waits for its boundary, in beats of the clock; `None` starts on the next frame.
#[derive(Clone, Copy)]
struct Waiting {
    cell: usize,
    at: Option<f64>,
}

struct Slot {
    cells: [Cell; CELLS],
    playing: Option<Voice>,
    fading: Option<Voice>,
    waiting: Option<Waiting>,
    /// The boundary the cell that plays stops on.
    stop_at: Option<Option<f64>>,
    volume: Smoothed,
    mute: Smoothed,
    /// The one-knob filter of the slot, after its volume.
    filter: OneKnobFilter,
    filter_position: Smoothed,
    /// One while the slot goes through the effects of its channel, zero while it goes around
    /// them, between the two while it changes.
    send: Smoothed,
    /// One while the slot is heard in the headphones.
    cue: Smoothed,
    /// A new loop starts where the one before had reached in its beats, not at its beginning.
    punch: bool,
    /// The beat the latest cell of the slot started on, while the slot plays: what a punched
    /// cell counts its place from.
    timeline: Option<f64>,
    /// Key lock of the slot: the cell that plays goes through one stretch, which takes the
    /// sample of each cell that starts.
    lock: KeyLock,
}

/// A frame of the grid: what goes through the effects of the channel, what goes around them,
/// and what the slots send to the headphones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct GridFrame {
    pub(super) sent: Frame,
    pub(super) around: Frame,
    pub(super) cued: Frame,
}

/// The cell a slot plays and the one it waits to start, for the snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotState {
    pub playing: Option<usize>,
    pub waiting: Option<usize>,
}

pub(super) struct RemixPlayer {
    slots: [Slot; SLOTS],
    rate: SampleRate,
    engine_rate: f64,
    /// Beats of the boundary; `None` without quantize.
    quantize: Option<u32>,
}

impl RemixPlayer {
    pub(super) fn new(rate: SampleRate) -> Self {
        let slot = |_| Slot {
            cells: Default::default(),
            playing: None,
            fading: None,
            waiting: None,
            stop_at: None,
            volume: Smoothed::new(1.0, rate, FADE_MS),
            mute: Smoothed::new(1.0, rate, FADE_MS),
            filter: OneKnobFilter::new(rate),
            filter_position: Smoothed::new(0.0, rate, FADE_MS),
            send: Smoothed::new(0.0, rate, FADE_MS),
            cue: Smoothed::new(0.0, rate, FADE_MS),
            punch: false,
            timeline: None,
            lock: KeyLock::new(rate.as_f64()),
        };
        Self {
            slots: std::array::from_fn(slot),
            rate,
            engine_rate: rate.as_f64(),
            quantize: Some(1),
        }
    }

    pub(super) fn set_quantize(&mut self, beats: Option<u32>) {
        if beats.is_none_or(|beats| QUANTIZE_BEATS.contains(&beats)) {
            self.quantize = beats;
        }
    }

    /// Puts a sample in a cell, or empties it; one item goes back through `retired`.
    pub(super) fn load(
        &mut self,
        at: CellId,
        audio: Option<TrackAudio>,
        settings: CellSettings,
        retired: &mut Producer<Retired>,
    ) {
        let Some(slot) = self.slots.get_mut(at.slot) else {
            retire(audio, retired);
            return;
        };
        let Some(cell) = slot.cells.get_mut(at.cell) else {
            retire(audio, retired);
            return;
        };
        let earlier = std::mem::replace(&mut cell.audio, audio);
        cell.settings = settings;
        if slot.waiting.is_some_and(|waiting| waiting.cell == at.cell) {
            slot.waiting = None;
        }
        if slot
            .playing
            .as_ref()
            .is_some_and(|voice| voice.cell == at.cell)
        {
            slot.stop_at = None;
            fade_out(slot, retired);
        }
        // A voice that fades out on the sample replaced keeps it until its fade ends, and the
        // item of this command goes back then.
        if earlier.is_some()
            && let Some(voice) = &mut slot.fading
            && voice.cell == at.cell
            && voice.owned.is_none()
        {
            voice.owned = earlier;
            return;
        }
        retire(earlier, retired);
    }

    /// Changes how a cell plays, keeping its sample. A cell that plays turned around or made a
    /// one-shot goes on from where it is.
    pub(super) fn set_settings(&mut self, at: CellId, settings: CellSettings) {
        let engine_rate = self.engine_rate;
        let Some(slot) = self.slots.get_mut(at.slot) else {
            return;
        };
        let Some(cell) = slot.cells.get_mut(at.cell) else {
            return;
        };
        let read = (cell.settings.mode, cell.settings.reverse) != (settings.mode, settings.reverse);
        cell.settings = settings;
        if read
            && slot
                .playing
                .as_ref()
                .is_some_and(|voice| voice.cell == at.cell)
        {
            slot.restart_lock(engine_rate);
        }
    }

    /// Starts a cell on the next boundary after `beat`, or at once when not `quantized`.
    /// Another cell its slot plays stops at once, with its fade; the same cell plays on until
    /// it starts again. An empty cell does nothing.
    pub(super) fn trigger(
        &mut self,
        at: CellId,
        beat: f64,
        quantized: bool,
        retired: &mut Producer<Retired>,
    ) {
        let boundary = if quantized { self.boundary(beat) } else { None };
        let Some(slot) = self.slots.get_mut(at.slot) else {
            return;
        };
        if slot
            .cells
            .get(at.cell)
            .is_none_or(|cell| cell.audio.is_none())
        {
            return;
        }
        if slot
            .playing
            .as_ref()
            .is_some_and(|voice| voice.cell != at.cell)
        {
            fade_out(slot, retired);
        }
        slot.waiting = Some(Waiting {
            cell: at.cell,
            at: boundary,
        });
        slot.stop_at = None;
    }

    /// Stops the cell of a slot on the next boundary after `beat`, and forgets one that waits.
    pub(super) fn stop(&mut self, slot: usize, beat: f64) {
        let boundary = self.boundary(beat);
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.waiting = None;
            if slot.playing.is_some() {
                slot.stop_at = Some(boundary);
            }
        }
    }

    pub(super) fn set_volume(&mut self, slot: usize, level: f32) {
        if let Some(slot) = self.slots.get_mut(slot)
            && level.is_finite()
        {
            slot.volume.set(level.clamp(0.0, 1.0));
        }
    }

    /// The filter of a slot, `-1.0` the lowest low-pass, `0.0` off, `1.0` the highest
    /// high-pass.
    pub(super) fn set_filter(&mut self, slot: usize, position: f32) {
        if let Some(slot) = self.slots.get_mut(slot)
            && position.is_finite()
        {
            slot.filter_position.set(position.clamp(-1.0, 1.0));
        }
    }

    /// Whether a slot goes through the effects of its channel.
    pub(super) fn set_send(&mut self, slot: usize, on: bool) {
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.send.set(if on { 1.0 } else { 0.0 });
        }
    }

    /// Whether a slot is heard in the headphones.
    pub(super) fn set_cue(&mut self, slot: usize, on: bool) {
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.cue.set(if on { 1.0 } else { 0.0 });
        }
    }

    pub(super) fn set_punch(&mut self, slot: usize, on: bool) {
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.punch = on;
        }
    }

    pub(super) fn set_key_lock(&mut self, slot: usize, on: bool) {
        let engine_rate = self.engine_rate;
        if let Some(slot) = self.slots.get_mut(slot)
            && slot.lock.is_on() != on
        {
            slot.lock.toggle();
            if on {
                slot.restart_lock(engine_rate);
            }
        }
    }

    /// Puts in the stretch of a slot; the one before goes back through `retired`, or the mark
    /// of a swap that freed nothing.
    pub(super) fn set_stretch(
        &mut self,
        slot: usize,
        stretch: Option<Stretcher>,
        retired: &mut Producer<Retired>,
    ) {
        let engine_rate = self.engine_rate;
        let earlier = match self.slots.get_mut(slot) {
            Some(slot) => {
                let earlier = slot.lock.replace(stretch);
                // The cell that plays already is the first the new stretch plays.
                slot.restart_lock(engine_rate);
                earlier
            }
            None => stretch,
        };
        if let Err(rtrb::PushError::Full(item)) =
            retired.push(Retired(None, None, None, None, earlier))
        {
            std::mem::forget(item);
        }
    }

    /// The key of a cell is released: a cell in gate mode stops at once, or does not start.
    pub(super) fn release(&mut self, at: CellId, retired: &mut Producer<Retired>) {
        let Some(slot) = self.slots.get_mut(at.slot) else {
            return;
        };
        if !slot
            .cells
            .get(at.cell)
            .is_some_and(|cell| cell.settings.gate)
        {
            return;
        }
        if slot.waiting.is_some_and(|waiting| waiting.cell == at.cell) {
            slot.waiting = None;
        }
        if slot
            .playing
            .as_ref()
            .is_some_and(|voice| voice.cell == at.cell)
        {
            slot.stop_at = None;
            slot.timeline = None;
            fade_out(slot, retired);
        }
    }

    pub(super) fn set_mute(&mut self, slot: usize, on: bool) {
        if let Some(slot) = self.slots.get_mut(slot) {
            slot.mute.set(if on { 0.0 } else { 1.0 });
        }
    }

    pub(super) fn state(&self, slot: usize) -> SlotState {
        self.slots
            .get(slot)
            .map_or_else(SlotState::default, |slot| SlotState {
                playing: slot.playing.as_ref().map(|voice| voice.cell),
                waiting: slot.waiting.map(|waiting| waiting.cell),
            })
    }

    /// The next frame of the grid. `beat` counts the beats of the clock with the phase of this
    /// frame; `bpm` is its tempo.
    pub(super) fn next(
        &mut self,
        beat: f64,
        bpm: f64,
        retired: &mut Producer<Retired>,
    ) -> GridFrame {
        let rate = self.rate;
        let engine_rate = self.engine_rate;
        let mut out = GridFrame::default();
        for slot in &mut self.slots {
            // A slot with nothing that plays or waits has ended its run: the next cell starts
            // its own, punched or not.
            if slot.playing.is_none() && slot.waiting.is_none() {
                slot.timeline = None;
            }
            if let Some(waiting) = slot.waiting
                && waiting
                    .at
                    .is_none_or(|at| beat >= at || at - beat > LONGEST_WAIT)
            {
                slot.waiting = None;
                fade_out(slot, retired);
                let position = slot.cells.get(waiting.cell).map_or(0.0, |cell| {
                    start_position(
                        cell,
                        slot.punch.then_some(slot.timeline).flatten(),
                        beat,
                        bpm,
                        engine_rate,
                    )
                });
                if !slot.punch || slot.timeline.is_none() {
                    slot.timeline = Some(beat);
                }
                slot.playing = Some(Voice {
                    cell: waiting.cell,
                    position,
                    played: 0.0,
                    tempo: 1.0,
                    tail: false,
                    gain: Smoothed::new(1.0, rate, FADE_MS),
                    owned: None,
                });
                // The stretch starts again with the new cell, from where it starts.
                slot.restart_lock(engine_rate);
            }
            if let Some(at) = slot.stop_at
                && at.is_none_or(|at| beat >= at)
            {
                slot.stop_at = None;
                slot.timeline = None;
                fade_out(slot, retired);
            }
            let level = slot.volume.advance() * slot.mute.advance();
            let mut sum = [0.0f32; 2];
            let cells = &slot.cells;
            let mut ended = false;
            if let Some(voice) = &mut slot.playing {
                // Also with key lock off: the stretch fades out under the plain read.
                ended = play(
                    voice,
                    cells,
                    bpm,
                    engine_rate,
                    Some(&mut slot.lock),
                    &mut sum,
                );
            }
            if ended {
                slot.playing = None;
                slot.timeline = None;
            }
            let mut faded = false;
            if let Some(voice) = &mut slot.fading {
                let tail = voice.tail.then_some(&mut slot.lock);
                faded = fade(voice, cells, bpm, engine_rate, tail, &mut sum)
                    || (voice.gain.target() == 0.0 && voice.gain.is_settled());
            }
            if faded && let Some(voice) = slot.fading.take() {
                finish(voice, retired);
            }
            let position = slot.filter_position.advance();
            let filtered = slot
                .filter
                .process([sum[0] * level, sum[1] * level], position);
            let send = slot.send.advance();
            let cue = slot.cue.advance();
            for (side, sample) in filtered.into_iter().enumerate() {
                out.sent[side] += sample * send;
                out.around[side] += sample * (1.0 - send);
                out.cued[side] += sample * cue;
            }
        }
        out
    }

    /// The beat a cell triggered at `beat` starts on.
    fn boundary(&self, beat: f64) -> Option<f64> {
        let size = f64::from(self.quantize?);
        if !beat.is_finite() {
            return None;
        }
        Some(((beat / size).floor() + 1.0) * size)
    }
}

impl Slot {
    /// Counts the frames of the stretch of the voice that plays from where it is in its sample
    /// now, read with the settings of its cell now, and starts the stretch again there with
    /// that sample.
    fn restart_lock(&mut self, engine_rate: f64) {
        let Self {
            playing,
            cells,
            lock,
            ..
        } = self;
        let Some(voice) = playing else {
            return;
        };
        let Some(cell) = cells.get(voice.cell) else {
            return;
        };
        let Some(audio) = voice.owned.as_ref().or(cell.audio.as_ref()) else {
            return;
        };
        let rate_ratio = audio.rate().as_f64() / engine_rate;
        let end = audio.frames() as f64;
        let along = if cell.settings.reverse {
            end - 1.0 - voice.position
        } else {
            voice.position
        };
        voice.played = along.max(0.0) / rate_ratio;
        lock.choose(Source {
            part: voice.cell,
            looped: cell.settings.mode == CellMode::Loop,
            reverse: cell.settings.reverse,
            rate_ratio,
        });
        lock.start_at(voice.played);
    }
}

/// Moves the voice that plays to the fading one, which fades out; a voice that still faded is
/// let go of at once.
fn fade_out(slot: &mut Slot, retired: &mut Producer<Retired>) {
    let Some(mut voice) = slot.playing.take() else {
        return;
    };
    voice.gain.set(0.0);
    // While the stretch plays, the voice fades out what it goes on to play, not the plain read
    // at another pitch; otherwise there is no tail and the plain read fades.
    voice.tail = true;
    slot.lock.turn_back(&[], voice.tempo);
    if let Some(earlier) = slot.fading.replace(voice) {
        finish(earlier, retired);
    }
}

/// Frames of the sample a voice moves per frame of the output.
fn speed(audio: &TrackAudio, settings: CellSettings, bpm: f64, engine_rate: f64) -> f64 {
    audio.rate().as_f64() / engine_rate * tempo(settings, bpm)
}

/// The speed of a cell against its own: the tempo of the clock over the tempo of the cell.
fn tempo(settings: CellSettings, bpm: f64) -> f64 {
    match settings.bpm {
        Some(own) if own > 0.0 && bpm.is_finite() && bpm > 0.0 => bpm / own,
        _ => 1.0,
    }
}

/// Where a cell starts: at the first beat of its grid, or the same place from its end when it
/// plays backwards; a loop in a punched slot starts where it would be had it started on
/// `timeline`, the beat the cell before it started on. A loop whose grid starts before the
/// sample starts that far before its end, going round; a one-shot cannot, and starts at its
/// beginning.
fn start_position(
    cell: &Cell,
    timeline: Option<f64>,
    beat: f64,
    bpm: f64,
    engine_rate: f64,
) -> f64 {
    let Some(audio) = cell.audio.as_ref() else {
        return 0.0;
    };
    let end = audio.frames() as f64;
    let grid = if cell.settings.grid.is_finite() {
        cell.settings.grid * audio.rate().as_f64()
    } else {
        0.0
    };
    let mut position = grid;
    if let Some(from) = timeline
        && cell.settings.mode == CellMode::Loop
        && bpm.is_finite()
        && bpm > 0.0
        && end > 0.0
    {
        let output_frames = (beat - from).max(0.0) * 60.0 / bpm * engine_rate;
        position += output_frames * speed(audio, cell.settings, bpm, engine_rate);
    }
    position = match cell.settings.mode {
        CellMode::Loop if end > 0.0 => position.rem_euclid(end),
        _ => position.clamp(0.0, (end - 1.0).max(0.0)),
    };
    if cell.settings.reverse {
        (end - 1.0 - position).max(0.0)
    } else {
        position
    }
}

/// Lets go of a voice, retiring the sample it held.
fn finish(voice: Voice, retired: &mut Producer<Retired>) {
    if voice.owned.is_some() {
        retire(voice.owned, retired);
    }
}

/// Adds the next frame of a voice that fades out to `sum`, from the tail of the stretch of its
/// slot while there is one; true when the voice has ended.
fn fade(
    voice: &mut Voice,
    cells: &[Cell; CELLS],
    bpm: f64,
    engine_rate: f64,
    tail: Option<&mut KeyLock>,
    sum: &mut Frame,
) -> bool {
    let Some(frame) = tail.and_then(KeyLock::tail_frame) else {
        voice.tail = false;
        return play(voice, cells, bpm, engine_rate, None, sum);
    };
    let level = cells.get(voice.cell).map_or(0.0, |cell| cell.settings.gain);
    let gain = voice.gain.advance() * level;
    sum[0] += frame[0] * gain;
    sum[1] += frame[1] * gain;
    false
}

/// Adds the next frame of a voice to `sum`, through the stretch of `lock` while key lock plays
/// it; true when the voice has ended.
fn play(
    voice: &mut Voice,
    cells: &[Cell; CELLS],
    bpm: f64,
    engine_rate: f64,
    lock: Option<&mut KeyLock>,
    sum: &mut Frame,
) -> bool {
    let Some(cell) = cells.get(voice.cell) else {
        return true;
    };
    let Some(audio) = voice.owned.as_ref().or(cell.audio.as_ref()) else {
        return true;
    };
    let frames = audio.frames();
    if frames < 2 {
        return true;
    }
    let gain = voice.gain.advance() * cell.settings.gain;
    let index = voice.position.floor();
    let frame = index as usize;
    let fraction = (voice.position - index) as f32;
    let first = audio.frame(frame as i64);
    let second = audio.frame(((frame + 1) % frames) as i64);
    let plain = [
        first[0] + (second[0] - first[0]) * fraction,
        first[1] + (second[1] - first[1]) * fraction,
    ];
    voice.tempo = tempo(cell.settings, bpm);
    if let Some(lock) = lock {
        let rate_ratio = audio.rate().as_f64() / engine_rate;
        let end = frames as f64;
        return locked(
            voice,
            cell.settings,
            end,
            rate_ratio,
            lock,
            plain,
            gain,
            sum,
        );
    }
    sum[0] += plain[0] * gain;
    sum[1] += plain[1] * gain;
    let step = speed(audio, cell.settings, bpm, engine_rate);
    let end = frames as f64;
    if cell.settings.reverse {
        voice.position -= step;
        if voice.position < 0.0 {
            match cell.settings.mode {
                CellMode::Loop => voice.position = voice.position.rem_euclid(end),
                CellMode::OneShot => return true,
            }
        }
    } else {
        voice.position += step;
        if voice.position >= end {
            match cell.settings.mode {
                CellMode::Loop => voice.position %= end,
                CellMode::OneShot => return true,
            }
        }
    }
    false
}

/// The frame of a voice under key lock: the stretch once it is ready, in a crossfade from the
/// plain read `plain`, which plays alone while it gets ready. The place in the sample follows
/// what the stretch plays, so the plain read stays where the stretch is.
#[allow(clippy::too_many_arguments)]
fn locked(
    voice: &mut Voice,
    settings: CellSettings,
    end: f64,
    rate_ratio: f64,
    lock: &mut KeyLock,
    plain: Frame,
    gain: f32,
    sum: &mut Frame,
) -> bool {
    let tempo = voice.tempo;
    lock.set_pitch(settings.pitch);
    let mut out = plain;
    let mut played = voice.played + tempo;
    if let Some(locked) = lock.play(&[], voice.played, tempo, tempo) {
        for side in 0..2 {
            out[side] = plain[side] * (1.0 - locked.level) + locked.frame[side] * locked.level;
        }
        played = locked.position + tempo;
    }
    sum[0] += out[0] * gain;
    sum[1] += out[1] * gain;
    voice.played = played;
    let mut along = played * rate_ratio;
    if along >= end {
        match settings.mode {
            CellMode::Loop => along = along.rem_euclid(end),
            CellMode::OneShot => return true,
        }
    }
    voice.position = if settings.reverse {
        (end - 1.0 - along).max(0.0)
    } else {
        along
    };
    false
}

fn retire(audio: Option<TrackAudio>, retired: &mut Producer<Retired>) {
    let track = audio.map(|audio| DeckTrack {
        audio,
        stretch: None,
        memory: None,
        start: None,
        stems: None,
    });
    if let Err(rtrb::PushError::Full(item)) = retired.push(Retired(track, None, None, None, None)) {
        std::mem::forget(item);
    }
}
