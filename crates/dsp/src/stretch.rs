//! What a key-locked deck asks of a time stretch: the track at a tempo, at the pitch it is
//! given.
//!
//! Behaviour note: `docs/behavior/keylock.md`; the choice of the stretch behind it:
//! `docs/decisions/0021-key-lock-stretch.md`.

use crate::Frame;

/// Plays one track at a tempo and a pitch set apart from each other. It is built for that track off the
/// audio thread and from then on runs inside the audio callback: no call allocates, locks or
/// takes unbounded time.
///
/// `track` is the whole track as interleaved stereo samples, the same slice on every call.
pub trait Stretch: Send {
    /// Starts again at `frame` of the track, at `tempo` and `pitch` as in [`Self::next`].
    /// Nothing is ready until [`Self::prepare`] has done the work for it.
    fn seek(&mut self, frame: f64, tempo: f64, pitch: f64);

    /// Does one bounded step of the work the next frame needs and says whether it is ready.
    fn prepare(&mut self, track: &[f32]) -> bool;

    /// The next frame at `tempo`, a ratio of the original speed, and at `pitch`, a ratio of
    /// the original pitch, with the frame of the track it plays. A pitch the stretch cannot
    /// play against that tempo is brought to the nearest it can; the tempo is kept. `None`
    /// when it is not ready, past the end of the track or at a tempo it cannot play.
    fn next(&mut self, track: &[f32], tempo: f64, pitch: f64) -> Option<(Frame, f64)>;

    /// For a stretch that serves several samples in turn, the sample the next [`Self::seek`]
    /// plays and how it reads it. A stretch of one track has nothing to choose.
    fn choose(&mut self, _source: Source) {}
}

/// A sample a stretch that serves several plays, as the slot of a remix deck asks for it: the
/// frames of the stretch are frames of the output, read from the sample at `rate_ratio` frames
/// of the sample each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    /// Which of the samples.
    pub part: usize,
    /// Starts again at its beginning when it ends.
    pub looped: bool,
    /// Read from its end to its beginning.
    pub reverse: bool,
    /// Rate of the sample over the rate of the output.
    pub rate_ratio: f64,
}
