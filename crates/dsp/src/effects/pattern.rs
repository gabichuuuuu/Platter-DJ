//! The pattern player: a step sequencer with drum sounds of its own, the Pattern mode of an
//! effect unit. Behaviour note: `docs/behavior/pattern-player.md`.
//!
//! Sixteen steps of a sixteenth of a beat make a bar of four beats. The step that sounds is the
//! one the master clock is in, counted from the beats of the clock, so a pattern is always in
//! time with it, as the boundaries of a remix deck are (`docs/behavior/remix-deck.md`). A kit
//! has four voices; each voice is a small synthesiser of its own design: an oscillator whose
//! pitch falls, or white noise through a one-pole filter, under an exponential envelope. The
//! first voice of every kit is its kick, whose hits duck the signal the unit takes.
//!
//! It runs on the audio thread: its state is fixed in size and nothing is allocated.

use std::f32::consts::TAU;

use platter_core::SampleRate;

use super::Tempo;
use crate::Frame;

/// Steps in a pattern: one bar of sixteenth notes.
pub const STEPS: usize = 16;
/// Voices in a kit.
pub const VOICES: usize = 4;
const STEPS_PER_BEAT: f64 = 4.0;
/// The pitch control, in semitones either way.
pub const MAX_PITCH: f32 = 12.0;
/// The time constant of the release of the ducking.
const DUCK_RELEASE_SECONDS: f32 = 0.15;
/// A voice is silent once its envelope has fallen this many time constants.
const SILENT_AFTER: f32 = 9.0;
/// The gain of the sum of the voices: the four of a kit hit at once at full volume, at any pitch
/// and decay, stay below full scale.
const BUS_GAIN: f32 = 0.4;

/// The sounds the voices are made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    Kick,
    Snare,
    Clap,
    ClosedHat,
    OpenHat,
    Rim,
    Tom,
    Shaker,
}

/// A kit: four sounds, each with a tuning in semitones, the first one the kick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kit {
    pub name: &'static str,
    pub voices: [(Sound, f32); VOICES],
}

pub const KITS: [Kit; 4] = [
    Kit {
        name: "Punch",
        voices: [
            (Sound::Kick, 0.0),
            (Sound::Snare, 0.0),
            (Sound::ClosedHat, 0.0),
            (Sound::OpenHat, 0.0),
        ],
    },
    Kit {
        name: "Clap",
        voices: [
            (Sound::Kick, -2.0),
            (Sound::Clap, 0.0),
            (Sound::ClosedHat, 2.0),
            (Sound::Shaker, 0.0),
        ],
    },
    Kit {
        name: "Percussion",
        voices: [
            (Sound::Kick, 0.0),
            (Sound::Rim, 0.0),
            (Sound::Tom, 0.0),
            (Sound::Shaker, 3.0),
        ],
    },
    Kit {
        name: "Deep",
        voices: [
            (Sound::Kick, -5.0),
            (Sound::Clap, -4.0),
            (Sound::ClosedHat, -3.0),
            (Sound::Tom, -7.0),
        ],
    },
];

/// The steps of one voice: bit `n` is step `n`, the first step of the bar being bit 0.
pub type Steps = u16;

/// A pattern: the steps of each voice of a kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pattern {
    pub name: &'static str,
    pub steps: [Steps; VOICES],
}

/// The steps written as sixteen characters, `x` for a hit.
const fn steps(text: &str) -> Steps {
    let bytes = text.as_bytes();
    let mut steps = 0;
    let mut index = 0;
    while index < bytes.len() && index < STEPS {
        if bytes[index] == b'x' {
            steps |= 1 << index;
        }
        index += 1;
    }
    steps
}

/// The patterns every kit starts from, its voices in the order of the kit.
pub const PATTERNS: [Pattern; 8] = [
    Pattern {
        name: "Four to the floor",
        steps: [
            steps("x...x...x...x..."),
            steps("....x.......x..."),
            steps("..x...x...x...x."),
            steps("................"),
        ],
    },
    Pattern {
        name: "Open hats",
        steps: [
            steps("x...x...x...x..."),
            steps("................"),
            steps("x.x.x.x.x.x.x.x."),
            steps("..x...x...x...x."),
        ],
    },
    Pattern {
        name: "Half time",
        steps: [
            steps("x.........x....."),
            steps("........x......."),
            steps("x.x.x.x.x.x.x.x."),
            steps("................"),
        ],
    },
    Pattern {
        name: "Broken",
        steps: [
            steps("x.....x...x....."),
            steps("....x.......x..."),
            steps("x.xxx.x.x.xxx.x."),
            steps(".......x......x."),
        ],
    },
    Pattern {
        name: "Rolling",
        steps: [
            steps("x..x..x...x..x.."),
            steps("....x.......x..x"),
            steps("xxxxxxxxxxxxxxxx"),
            steps("................"),
        ],
    },
    Pattern {
        name: "Shuffle",
        steps: [
            steps("x...x...x...x..."),
            steps("....x..x....x..."),
            steps("x..xx..xx..xx..x"),
            steps("...x.......x...."),
        ],
    },
    Pattern {
        name: "Kick only",
        steps: [
            steps("x...x...x...x..."),
            steps("................"),
            steps("................"),
            steps("................"),
        ],
    },
    Pattern {
        name: "Fill",
        steps: [
            steps("x...x...x.x.x.xx"),
            steps("....x...x.xx.xxx"),
            steps("x.x.x.x.xxxxxxxx"),
            steps("..............x."),
        ],
    },
];

/// How the pattern player plays, set by the controls of its unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PatternSettings {
    /// Below [`KITS`]`.len()`.
    pub kit: usize,
    pub steps: [Steps; VOICES],
    /// The level of the sounds, 0 to 1.
    pub volume: f32,
    /// Semitones, -[`MAX_PITCH`] to [`MAX_PITCH`].
    pub pitch: f32,
    /// How long the sounds ring, 0 to 1: a quarter, once and four times their own length at 0,
    /// one half and 1.
    pub decay: f32,
    /// How deep a hit of the kick ducks the signal the unit takes, 0 to 1.
    pub duck: f32,
    pub playing: bool,
}

impl Default for PatternSettings {
    fn default() -> Self {
        Self {
            kit: 0,
            steps: PATTERNS[0].steps,
            volume: 0.7,
            pitch: 0.0,
            decay: 0.5,
            duck: 0.0,
            playing: false,
        }
    }
}

impl PatternSettings {
    /// Whether `voice` hits on `step`.
    pub fn hits(&self, voice: usize, step: usize) -> bool {
        step < STEPS
            && self
                .steps
                .get(voice)
                .is_some_and(|steps| steps >> step & 1 == 1)
    }
}

/// One voice of the kit while it sounds.
#[derive(Clone, Copy, Debug, Default)]
struct Voice {
    /// Seconds since the hit; `None` while silent.
    age: Option<f32>,
    /// The phase of the oscillator, in turns.
    phase: f32,
    /// The states of its two one-pole filters.
    low: f32,
    high: f32,
    last_noise: f32,
}

/// The sequencer and its voices.
pub struct PatternPlayer {
    rate: f32,
    voices: [Voice; VOICES],
    /// The state of the noise generator, never zero.
    noise: u32,
    /// The step the clock was in at the last frame, counted from the start of the clock.
    last_step: Option<i64>,
    /// How far the kick ducks the input now, from 1 at a hit down to 0.
    duck_level: f32,
    duck_release: f32,
}

impl PatternPlayer {
    pub fn new(rate: SampleRate) -> Self {
        let rate = rate.as_f32();
        Self {
            rate,
            voices: [Voice::default(); VOICES],
            noise: 0x1234_5678,
            last_step: None,
            duck_level: 0.0,
            duck_release: (-1.0 / (DUCK_RELEASE_SECONDS * rate)).exp(),
        }
    }

    /// Whether any voice still sounds.
    pub fn is_silent(&self) -> bool {
        self.voices.iter().all(|voice| voice.age.is_none()) && self.duck_level < 1e-4
    }

    /// The input with the sounds of the pattern over it, ducked by the kick.
    pub fn process(&mut self, input: Frame, settings: &PatternSettings, tempo: Tempo) -> Frame {
        let step = (tempo.beat * STEPS_PER_BEAT).floor();
        let step = if step.is_finite() { step as i64 } else { 0 };
        if settings.playing {
            // A start waits for the next step. Only the step after the last one heard sounds: a
            // clock that jumped, or a chain that was not processed for a while, counts again
            // from where the clock is instead of hitting in the middle of a step.
            if self.last_step == Some(step - 1) {
                self.hit(step.rem_euclid(STEPS as i64) as usize, settings);
            }
            self.last_step = Some(step);
        } else {
            self.last_step = None;
        }
        let kit = KITS.get(settings.kit).copied().unwrap_or(KITS[0]);
        let pitch = settings.pitch.clamp(-MAX_PITCH, MAX_PITCH);
        let stretch = 4f32.powf(settings.decay.clamp(0.0, 1.0) * 2.0 - 1.0);
        let mut drums = 0.0;
        for (voice, (sound, tune)) in self.voices.iter_mut().zip(kit.voices) {
            if voice.age.is_some() {
                let noise = next_noise(&mut self.noise);
                let ratio = 2f32.powf((pitch + tune) / 12.0);
                drums += voice.sample(sound, noise, ratio, stretch, self.rate);
            }
        }
        let duck = 1.0 - settings.duck.clamp(0.0, 1.0) * self.duck_level;
        self.duck_level *= self.duck_release;
        let level = settings.volume.clamp(0.0, 1.0) * BUS_GAIN * drums;
        [input[0] * duck + level, input[1] * duck + level]
    }

    fn hit(&mut self, step: usize, settings: &PatternSettings) {
        for (index, voice) in self.voices.iter_mut().enumerate() {
            if settings.hits(index, step) {
                *voice = Voice {
                    age: Some(0.0),
                    ..Voice::default()
                };
                if index == 0 {
                    self.duck_level = 1.0;
                }
            }
        }
    }
}

/// White noise from -1 to 1: a 32-bit xorshift.
fn next_noise(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32 / u32::MAX as f32) * 2.0 - 1.0
}

/// The coefficient of a one-pole filter with its corner at `hz`.
fn pole(hz: f32, rate: f32) -> f32 {
    (-TAU * hz.min(rate * 0.45) / rate).exp()
}

impl Voice {
    /// The next sample of the voice, which falls silent once its envelope has died away.
    /// `ratio` scales its pitch and its filters; `stretch` its decay.
    fn sample(&mut self, sound: Sound, noise: f32, ratio: f32, stretch: f32, rate: f32) -> f32 {
        let Some(t) = self.age else {
            return 0.0;
        };
        let (value, tau) = match sound {
            Sound::Kick => {
                let hz = (48.0 + 110.0 * (-t / 0.03).exp()) * ratio;
                let tau = 0.32 * stretch;
                let click = self.lowpass(noise, 3_000.0 * ratio, rate) * (-t / 0.002).exp();
                (self.sine(hz, rate) * (-t / tau).exp() + 0.15 * click, tau)
            }
            Sound::Tom => {
                let hz = (105.0 + 45.0 * (-t / 0.05).exp()) * ratio;
                let tau = 0.25 * stretch;
                (0.8 * self.sine(hz, rate) * (-t / tau).exp(), tau)
            }
            Sound::Snare => {
                let tau = 0.14 * stretch;
                let tone = self.sine(185.0 * ratio, rate) * (-t / 0.05).exp();
                let rattle = self.highpass(noise, 1_200.0 * ratio, rate) * (-t / tau).exp();
                (0.4 * tone + 0.5 * rattle, tau)
            }
            Sound::Clap => {
                let tau = 0.12 * stretch;
                // Three short bursts, then the tail of the room.
                let envelope = if t < 0.03 {
                    (-(t % 0.01) / 0.003).exp()
                } else {
                    (-(t - 0.03) / tau).exp()
                };
                let high = self.highpass(noise, 800.0 * ratio, rate);
                let band = self.lowpass(high, 2_400.0 * ratio, rate);
                (1.2 * band * envelope, tau + 0.03)
            }
            Sound::ClosedHat => {
                let tau = 0.035 * stretch;
                (
                    0.35 * self.highpass(noise, 7_000.0 * ratio, rate) * (-t / tau).exp(),
                    tau,
                )
            }
            Sound::OpenHat => {
                let tau = 0.25 * stretch;
                (
                    0.3 * self.highpass(noise, 6_500.0 * ratio, rate) * (-t / tau).exp(),
                    tau,
                )
            }
            Sound::Rim => {
                let tau = 0.012 * stretch;
                let tone = self.sine(1_700.0 * ratio, rate);
                (
                    0.5 * tone * (-t / tau).exp() + 0.2 * noise * (-t / 0.003).exp(),
                    tau,
                )
            }
            Sound::Shaker => {
                let tau = 0.06 * stretch;
                let attack = (t / 0.004).min(1.0);
                let band = self.highpass(noise, 5_000.0 * ratio, rate);
                (0.3 * band * attack * (-t / tau).exp(), tau)
            }
        };
        let t = t + 1.0 / rate;
        self.age = (t < SILENT_AFTER * tau).then_some(t);
        value
    }

    fn sine(&mut self, hz: f32, rate: f32) -> f32 {
        self.phase = (self.phase + hz / rate).fract();
        (TAU * self.phase).sin()
    }

    fn lowpass(&mut self, input: f32, hz: f32, rate: f32) -> f32 {
        let a = pole(hz, rate);
        self.low = input * (1.0 - a) + self.low * a;
        self.low
    }

    fn highpass(&mut self, input: f32, hz: f32, rate: f32) -> f32 {
        let a = pole(hz, rate);
        self.high = a * (self.high + input - self.last_noise);
        self.last_noise = input;
        self.high
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn tempo_at(frame: usize, bpm: f64) -> Tempo {
        let rate = SampleRate::HZ_48000;
        Tempo::new(bpm, rate, frame as f64 * bpm / 60.0 / f64::from(RATE))
    }

    /// Plays `bars` bars at 120 BPM and gives the left channel.
    fn play(settings: &PatternSettings, input: f32, frames: usize) -> Vec<f32> {
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        (0..frames)
            .map(|frame| player.process([input; 2], settings, tempo_at(frame, 120.0))[0])
            .collect()
    }

    #[test]
    fn the_steps_are_read_from_their_text() {
        assert_eq!(steps("x..............."), 1);
        assert_eq!(steps("...............x"), 1 << 15);
        assert_eq!(steps("x...x...x...x..."), 0b0001_0001_0001_0001);
        let settings = PatternSettings::default();
        assert!(settings.hits(0, 4));
        assert!(!settings.hits(0, 5));
        assert!(!settings.hits(VOICES, 0));
        assert!(!settings.hits(0, STEPS));
    }

    #[test]
    fn a_kick_on_each_beat_sounds_on_the_beats_of_the_clock() {
        let settings = PatternSettings {
            steps: PATTERNS[6].steps,
            decay: 0.0,
            playing: true,
            ..PatternSettings::default()
        };
        // Two bars at 120 BPM: a beat is 24 000 frames. A hit leaves the kick one frame old.
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        let just_hit = Some(1.0 / RATE as f32);
        let found: Vec<usize> = (0..8 * 24_000)
            .filter(|frame| {
                player.process([0.0; 2], &settings, tempo_at(*frame, 120.0));
                player.voices[0].age == just_hit
            })
            .collect();
        // The start waits for the next step, so the first beat is not heard.
        let expected: Vec<usize> = (1..8).map(|beat| beat * 24_000).collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn stopped_it_passes_the_input_and_adds_nothing() {
        let settings = PatternSettings::default();
        let left = play(&settings, 0.25, 48_000);
        assert!(left.iter().all(|sample| (*sample - 0.25).abs() < 1e-6));
    }

    #[test]
    fn the_kick_ducks_the_input_and_lets_it_back() {
        let settings = PatternSettings {
            steps: [steps("x..............."), 0, 0, 0],
            volume: 0.0,
            duck: 1.0,
            playing: true,
            ..PatternSettings::default()
        };
        // The bar starts again at frame 96 000 (four beats at 120 BPM).
        let left = play(&settings, 0.5, 96_000 + 60_000);
        assert!((left[95_000] - 0.5).abs() < 1e-3);
        assert!(left[96_001] < 0.05, "{}", left[96_001]);
        // After eight time constants of the release the input is back.
        assert!((left[96_000 + 8 * 7_200] - 0.5).abs() < 0.01);
    }

    #[test]
    fn every_sound_of_every_kit_rings_out_bounded_and_falls_silent() {
        let rate = SampleRate::HZ_48000;
        for (index, kit) in KITS.iter().enumerate() {
            for pitch in [-MAX_PITCH, 0.0, MAX_PITCH] {
                for decay in [0.0, 1.0] {
                    let settings = PatternSettings {
                        kit: index,
                        steps: [steps("x..............."); VOICES],
                        pitch,
                        decay,
                        volume: 1.0,
                        playing: true,
                        ..PatternSettings::default()
                    };
                    let stopped = PatternSettings {
                        playing: false,
                        ..settings
                    };
                    let mut player = PatternPlayer::new(rate);
                    let mut peak = 0.0f32;
                    // One frame before the bar to arm it, the hit, then stopped while its
                    // tail rings out: the longest lasts nine times 1.28 s.
                    for frame in 95_999..96_000 + 12 * 48_000 {
                        let playing = if frame <= 96_000 { &settings } else { &stopped };
                        let out = player.process([0.0; 2], playing, tempo_at(frame, 120.0));
                        assert!(out[0].is_finite());
                        peak = peak.max(out[0].abs());
                    }
                    assert!(peak > 0.05, "{} at {pitch} and {decay}: {peak}", kit.name);
                    assert!(peak < 1.0, "{} at {pitch} and {decay}: {peak}", kit.name);
                    assert!(player.is_silent(), "{} rings on", kit.name);
                }
            }
        }
    }

    #[test]
    fn a_player_left_unheard_for_a_while_waits_for_the_next_step() {
        let settings = PatternSettings {
            steps: [u16::MAX, 0, 0, 0],
            decay: 0.0,
            playing: true,
            ..PatternSettings::default()
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        player.process([0.0; 2], &settings, tempo_at(0, 120.0));
        // Not processed for a second and a quarter, then back in the middle of a step.
        let out = player.process([0.0; 2], &settings, tempo_at(60_000 + 3_000, 120.0));
        assert_eq!(out, [0.0, 0.0]);
        assert!(player.voices[0].age.is_none());
        // The next step, 6 000 frames on, sounds.
        let next = 66_000;
        for frame in 63_001..next {
            player.process([0.0; 2], &settings, tempo_at(frame, 120.0));
        }
        assert!(player.voices[0].age.is_none());
        player.process([0.0; 2], &settings, tempo_at(next, 120.0));
        assert!(player.voices[0].age.is_some());
    }

    #[test]
    fn a_clock_that_goes_back_does_not_hit_at_once() {
        let settings = PatternSettings {
            steps: [u16::MAX, 0, 0, 0],
            decay: 0.0,
            playing: true,
            ..PatternSettings::default()
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        player.process([0.0; 2], &settings, tempo_at(240_000, 120.0));
        // The clock starts again from its first beat: the step before is not played late.
        let out = player.process([0.0; 2], &settings, tempo_at(0, 120.0));
        assert_eq!(out, [0.0, 0.0]);
    }
}
