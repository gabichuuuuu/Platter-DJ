//! The pattern player: a step sequencer with drum sounds of its own, the Pattern mode of an
//! effect unit. Behaviour note: `docs/behavior/pattern-player.md`.
//!
//! Sixteen steps, each a quarter of a beat, a sixteenth note, make a bar of four beats. The step
//! that sounds is the one the master clock is in, counted from the beats of the clock, so a
//! pattern is always in time with it, as the boundaries of a remix deck are
//! (`docs/behavior/remix-deck.md`). A kit has four voices; each voice is a small synthesiser of
//! its own design, from sines, some with a pitch that falls, and white noise through one-pole
//! filters, under exponential envelopes. The first voice of every kit is its kick, whose hits
//! duck the signal the unit takes.
//!
//! It runs on the audio thread: its state is fixed in size and nothing is allocated.

use std::f32::consts::TAU;

use platter_core::SampleRate;

use super::Tempo;
use super::shared::flush;
use crate::Frame;
use crate::smooth::Smoothed;

/// Steps in a pattern: one bar of sixteenth notes.
pub const STEPS: usize = 16;
/// Voices in a kit.
pub const VOICES: usize = 4;
const STEPS_PER_BEAT: f64 = 4.0;
/// The pitch control, in semitones either way.
pub const MAX_PITCH: f32 = 12.0;
/// The time constant of the attack of the ducking: the input goes down within a few
/// milliseconds of the kick, without a step.
const DUCK_ATTACK_SECONDS: f32 = 0.001;
/// The depth at which the attack of the ducking ends and its release begins.
const FULL_DUCK: f32 = 0.999;
/// The time constant of the release of the ducking.
const DUCK_RELEASE_SECONDS: f32 = 0.15;
/// How long the volume and the depth of the ducking take to follow their controls.
const SMOOTH_MS: f32 = 10.0;
/// How far into a step, in steps, the clock may be for the step to sound: a few frames at any
/// tempo, never the middle of a step the clock jumped into.
const LATE: f64 = 1.0 / 16.0;
/// The largest change of the clock from one frame to the next, in beats, that is not a jump:
/// a frame at 400 BPM and 44.1 kHz is 1.5e-4 of a beat.
const MAX_ADVANCE: f64 = 0.01;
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
    pub voices: [(Sound, f32); VOICES],
}

pub const KITS: [Kit; 4] = [
    // Punch.
    Kit {
        voices: [
            (Sound::Kick, 0.0),
            (Sound::Snare, 0.0),
            (Sound::ClosedHat, 0.0),
            (Sound::OpenHat, 0.0),
        ],
    },
    // Clap.
    Kit {
        voices: [
            (Sound::Kick, -2.0),
            (Sound::Clap, 0.0),
            (Sound::ClosedHat, 2.0),
            (Sound::Shaker, 0.0),
        ],
    },
    // Percussion.
    Kit {
        voices: [
            (Sound::Kick, 0.0),
            (Sound::Rim, 0.0),
            (Sound::Tom, 0.0),
            (Sound::Shaker, 3.0),
        ],
    },
    // Deep.
    Kit {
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
    // Four to the floor.
    Pattern {
        steps: [
            steps("x...x...x...x..."),
            steps("....x.......x..."),
            steps("..x...x...x...x."),
            steps("................"),
        ],
    },
    // Open hats.
    Pattern {
        steps: [
            steps("x...x...x...x..."),
            steps("................"),
            steps("x.x.x.x.x.x.x.x."),
            steps("..x...x...x...x."),
        ],
    },
    // Half time.
    Pattern {
        steps: [
            steps("x.........x....."),
            steps("........x......."),
            steps("x.x.x.x.x.x.x.x."),
            steps("................"),
        ],
    },
    // Broken.
    Pattern {
        steps: [
            steps("x.....x...x....."),
            steps("....x.......x..."),
            steps("x.xxx.x.x.xxx.x."),
            steps(".......x......x."),
        ],
    },
    // Rolling.
    Pattern {
        steps: [
            steps("x..x..x...x..x.."),
            steps("....x.......x..x"),
            steps("xxxxxxxxxxxxxxxx"),
            steps("................"),
        ],
    },
    // Shuffle.
    Pattern {
        steps: [
            steps("x...x...x...x..."),
            steps("....x..x....x..."),
            steps("x..xx..xx..xx..x"),
            steps("...x.......x...."),
        ],
    },
    // Kick only.
    Pattern {
        steps: [
            steps("x...x...x...x..."),
            steps("................"),
            steps("................"),
            steps("................"),
        ],
    },
    // Fill.
    Pattern {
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
#[derive(Clone, Copy, Debug)]
struct Voice {
    /// Seconds since the hit; `None` while silent.
    age: Option<f32>,
    /// What the voice plays, fixed at its hit: a change of kit, pitch or decay reaches the next
    /// hit, not a sound that rings.
    sound: Sound,
    /// How far its pitch and its filters are scaled.
    ratio: f32,
    /// How far its decay is stretched.
    stretch: f32,
    /// The phase of the oscillator, in turns.
    phase: f32,
    /// The states of its two one-pole filters.
    low: f32,
    high: f32,
    last_noise: f32,
}

const SILENT: Voice = Voice {
    age: None,
    sound: Sound::Kick,
    ratio: 1.0,
    stretch: 1.0,
    phase: 0.0,
    low: 0.0,
    high: 0.0,
    last_noise: 0.0,
};

/// The sequencer and its voices.
pub struct PatternPlayer {
    rate: f32,
    voices: [Voice; VOICES],
    /// The state of the noise generator, never zero.
    noise: u32,
    /// The step the clock was in at the last frame, counted from the start of the clock.
    last_step: Option<i64>,
    /// The beat of the clock at the last frame, which tells a clock that runs on from one that
    /// jumped or a chain that was not processed for a while.
    last_beat: Option<f64>,
    /// How far the kick ducks the input now, from 1 at the end of its attack down to 0.
    duck_level: f32,
    /// A kick has just hit: the ducking deepens towards its full depth.
    ducking_in: bool,
    duck_attack: f32,
    duck_release: f32,
    volume: Smoothed,
    duck: Smoothed,
}

impl PatternPlayer {
    pub fn new(rate: SampleRate) -> Self {
        let defaults = PatternSettings::default();
        let hz = rate.as_f32();
        Self {
            rate: hz,
            voices: [SILENT; VOICES],
            noise: 0x1234_5678,
            last_step: None,
            last_beat: None,
            duck_level: 0.0,
            ducking_in: false,
            duck_attack: (-1.0 / (DUCK_ATTACK_SECONDS * hz)).exp(),
            duck_release: (-1.0 / (DUCK_RELEASE_SECONDS * hz)).exp(),
            volume: Smoothed::new(defaults.volume, rate, SMOOTH_MS),
            duck: Smoothed::new(defaults.duck, rate, SMOOTH_MS),
        }
    }

    /// The input with the sounds of the pattern over it, ducked by the kick.
    pub fn process(&mut self, input: Frame, settings: &PatternSettings, tempo: Tempo) -> Frame {
        let beat = if tempo.beat.is_finite() {
            tempo.beat
        } else {
            0.0
        };
        // What rang before a jump of the clock, or before the chain went unprocessed, would
        // come back out of time: it is cut instead.
        if self
            .last_beat
            .is_some_and(|last| (beat - last).abs() > MAX_ADVANCE)
        {
            self.silence();
        }
        self.last_beat = Some(beat);
        let position = beat * STEPS_PER_BEAT;
        let step = position.floor();
        let into_step = position - step;
        let step = step as i64;
        if settings.playing {
            // A start waits for the next step. Only the step after the last one heard sounds,
            // and only at its start: a clock that jumped into a step counts again from there
            // instead of hitting in its middle.
            if self.last_step == Some(step - 1) && into_step < LATE {
                self.hit(step.rem_euclid(STEPS as i64) as usize, settings);
            }
            self.last_step = Some(step);
        } else {
            self.last_step = None;
        }
        let mut drums = 0.0;
        for voice in &mut self.voices {
            if voice.age.is_some() {
                let noise = next_noise(&mut self.noise);
                drums += voice.sample(noise, self.rate);
            }
        }
        self.duck.set(unit(settings.duck));
        self.volume.set(unit(settings.volume));
        let duck = 1.0 - self.duck.advance() * self.duck_level;
        self.duck_level = if self.ducking_in {
            let level = 1.0 - (1.0 - self.duck_level) * self.duck_attack;
            self.ducking_in = level < FULL_DUCK;
            level
        } else {
            flush(self.duck_level * self.duck_release)
        };
        let level = self.volume.advance() * BUS_GAIN * drums;
        [input[0] * duck + level, input[1] * duck + level]
    }

    fn hit(&mut self, step: usize, settings: &PatternSettings) {
        let kit = KITS.get(settings.kit).copied().unwrap_or(KITS[0]);
        let pitch = if settings.pitch.is_finite() {
            settings.pitch.clamp(-MAX_PITCH, MAX_PITCH)
        } else {
            0.0
        };
        let stretch = 4f32.powf(unit(settings.decay) * 2.0 - 1.0);
        for (index, (voice, (sound, tune))) in self.voices.iter_mut().zip(kit.voices).enumerate() {
            if settings.hits(index, step) {
                *voice = Voice {
                    age: Some(0.0),
                    sound,
                    ratio: 2f32.powf((pitch + tune) / 12.0),
                    stretch,
                    ..SILENT
                };
                if index == 0 {
                    self.ducking_in = true;
                }
            }
        }
    }

    /// Every voice falls silent and the ducking ends; the sequencer waits for the next step.
    fn silence(&mut self) {
        self.voices = [SILENT; VOICES];
        self.duck_level = 0.0;
        self.ducking_in = false;
        self.last_step = None;
    }
}

/// A control from 0 to 1; anything that is not a number counts as 0.
fn unit(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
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

/// An exponential envelope `t` seconds after its start, with the time constant `tau`; its tail
/// becomes zero rather than a subnormal number.
fn fall(t: f32, tau: f32) -> f32 {
    flush((-t / tau).exp())
}

impl Voice {
    /// The next sample of the voice, which falls silent once its envelope has died away.
    fn sample(&mut self, noise: f32, rate: f32) -> f32 {
        let Some(t) = self.age else {
            return 0.0;
        };
        let ratio = self.ratio;
        let stretch = self.stretch;
        let (value, tau) = match self.sound {
            Sound::Kick => {
                let hz = (48.0 + 110.0 * fall(t, 0.03)) * ratio;
                let tau = 0.32 * stretch;
                let click = self.lowpass(noise, 3_000.0 * ratio, rate) * fall(t, 0.002);
                (self.sine(hz, rate) * fall(t, tau) + 0.15 * click, tau)
            }
            Sound::Tom => {
                let hz = (105.0 + 45.0 * fall(t, 0.05)) * ratio;
                let tau = 0.25 * stretch;
                (0.8 * self.sine(hz, rate) * fall(t, tau), tau)
            }
            Sound::Snare => {
                let tau = 0.14 * stretch;
                let tone = self.sine(185.0 * ratio, rate) * fall(t, 0.05);
                let rattle = self.highpass(noise, 1_200.0 * ratio, rate) * fall(t, tau);
                (0.4 * tone + 0.5 * rattle, tau)
            }
            Sound::Clap => {
                let tau = 0.12 * stretch;
                // Three short bursts, then the tail of the room.
                let envelope = if t < 0.03 {
                    fall(t % 0.01, 0.003)
                } else {
                    fall(t - 0.03, tau)
                };
                let high = self.highpass(noise, 800.0 * ratio, rate);
                let band = self.lowpass(high, 2_400.0 * ratio, rate);
                (1.2 * band * envelope, tau + 0.03)
            }
            Sound::ClosedHat => {
                let tau = 0.035 * stretch;
                (
                    0.35 * self.highpass(noise, 7_000.0 * ratio, rate) * fall(t, tau),
                    tau,
                )
            }
            Sound::OpenHat => {
                let tau = 0.25 * stretch;
                (
                    0.3 * self.highpass(noise, 6_500.0 * ratio, rate) * fall(t, tau),
                    tau,
                )
            }
            Sound::Rim => {
                let tau = 0.012 * stretch;
                let tone = self.sine(1_700.0 * ratio, rate);
                (
                    0.5 * tone * fall(t, tau) + 0.2 * noise * fall(t, 0.003),
                    tau,
                )
            }
            Sound::Shaker => {
                let tau = 0.06 * stretch;
                let attack = (t / 0.004).min(1.0);
                let band = self.highpass(noise, 5_000.0 * ratio, rate);
                (0.3 * band * attack * fall(t, tau), tau)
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
        self.low = flush(input * (1.0 - a) + self.low * a);
        self.low
    }

    fn highpass(&mut self, input: f32, hz: f32, rate: f32) -> f32 {
        let a = pole(hz, rate);
        self.high = flush(a * (self.high + input - self.last_noise));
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

    /// Plays `frames` frames at 120 BPM from the start of the clock and gives the left
    /// channel.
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
        // The input goes down within ten milliseconds, without a step.
        assert!(left[96_000 + 480] < 0.05, "{}", left[96_000 + 480]);
        let step = left[95_990..96_500]
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(step < 0.02, "{step}");
        // After eight time constants of the release the input is back.
        assert!((left[96_000 + 8 * 7_200] - 0.5).abs() < 0.01);
    }

    #[test]
    fn every_sound_of_every_kit_is_heard_bounded_and_falls_silent() {
        let rate = SampleRate::HZ_48000;
        for (index, kit) in KITS.iter().enumerate() {
            for voice in 0..VOICES {
                for pitch in [-MAX_PITCH, 0.0, MAX_PITCH] {
                    for decay in [0.0, 1.0] {
                        let mut steps = [0; VOICES];
                        steps[voice] = 1;
                        let settings = PatternSettings {
                            kit: index,
                            steps,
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
                        let sound = kit.voices[voice].0;
                        let name = format!("{sound:?} of kit {index} at {pitch} and {decay}");
                        // One frame before the bar to arm it, the hit, then stopped while its
                        // tail rings out: the longest lasts nine times 1.28 s.
                        let mut silent_at = None;
                        for frame in 95_999..96_000 + 12 * 48_000 {
                            let playing = if frame <= 96_000 { &settings } else { &stopped };
                            let out = player.process([0.0; 2], playing, tempo_at(frame, 120.0));
                            assert!(out[0].is_finite(), "{name}");
                            peak = peak.max(out[0].abs());
                            if frame > 96_000 && player.voices.iter().all(|v| v.age.is_none()) {
                                silent_at = Some(frame);
                                break;
                            }
                        }
                        assert!(peak > 0.02, "{name}: {peak}");
                        assert!(peak < 1.0, "{name}: {peak}");
                        assert!(silent_at.is_some(), "{name} rings on");
                    }
                }
            }
        }
    }

    #[test]
    fn the_ducking_ends_at_zero_not_in_a_subnormal_number() {
        let settings = PatternSettings {
            steps: [1, 0, 0, 0],
            duck: 1.0,
            playing: true,
            ..PatternSettings::default()
        };
        let stopped = PatternSettings {
            playing: false,
            ..settings
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        for frame in 95_999..96_000 + 20 * 48_000 {
            let playing = if frame <= 96_000 { &settings } else { &stopped };
            player.process([0.0; 2], playing, tempo_at(frame, 120.0));
        }
        assert_eq!(player.duck_level, 0.0);
    }

    #[test]
    fn a_change_of_kit_reaches_the_next_hit_not_a_sound_that_rings() {
        let settings = PatternSettings {
            steps: [0, 0, 1, 0],
            decay: 1.0,
            playing: true,
            ..PatternSettings::default()
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        for frame in 95_999..=96_000 {
            player.process([0.0; 2], &settings, tempo_at(frame, 120.0));
        }
        assert_eq!(player.voices[2].sound, Sound::ClosedHat);
        // The third voice of the percussion kit is a tom; the hat that rings stays a hat.
        let percussion = PatternSettings { kit: 2, ..settings };
        for frame in 96_001..96_100 {
            player.process([0.0; 2], &percussion, tempo_at(frame, 120.0));
        }
        assert_eq!(player.voices[2].sound, Sound::ClosedHat);
    }

    #[test]
    fn a_change_of_volume_is_smoothed() {
        let settings = PatternSettings {
            steps: [1, 0, 0, 0],
            volume: 1.0,
            decay: 1.0,
            playing: true,
            ..PatternSettings::default()
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        for frame in 0..=96_000 + 4_800 {
            player.process([0.0; 2], &settings, tempo_at(frame, 120.0));
        }
        let quiet = PatternSettings {
            volume: 0.0,
            ..settings
        };
        let next = player.process([0.0; 2], &quiet, tempo_at(96_000 + 4_801, 120.0));
        assert!(next[0].abs() > 1e-3, "{next:?}");
        let mut last = next;
        for frame in 96_000 + 4_802..96_000 + 4_801 + 480 {
            last = player.process([0.0; 2], &quiet, tempo_at(frame, 120.0));
        }
        assert_eq!(last, [0.0, 0.0]);
    }

    #[test]
    fn a_clock_that_jumps_into_the_middle_of_the_next_step_does_not_hit_there() {
        let settings = PatternSettings {
            steps: [u16::MAX, 0, 0, 0],
            decay: 0.0,
            playing: true,
            ..PatternSettings::default()
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        player.process([0.0; 2], &settings, tempo_at(0, 120.0));
        // Half a step into the next step: a step is 6 000 frames at 120 BPM.
        player.process([0.0; 2], &settings, tempo_at(9_000, 120.0));
        assert!(player.voices[0].age.is_none());
        for frame in 9_001..=12_000 {
            player.process([0.0; 2], &settings, tempo_at(frame, 120.0));
        }
        assert!(player.voices[0].age.is_some());
    }

    #[test]
    fn what_rang_before_a_gap_is_not_heard_after_it() {
        let settings = PatternSettings {
            steps: [1, 0, 0, 0],
            decay: 1.0,
            duck: 1.0,
            playing: true,
            ..PatternSettings::default()
        };
        let rate = SampleRate::HZ_48000;
        let mut player = PatternPlayer::new(rate);
        for frame in 95_999..96_240 {
            player.process([0.0; 2], &settings, tempo_at(frame, 120.0));
        }
        assert!(player.voices[0].age.is_some());
        // Not processed for a second, as while its channel left the unit.
        let back = player.process([0.5; 2], &settings, tempo_at(96_240 + 48_000, 120.0));
        assert!(player.voices.iter().all(|voice| voice.age.is_none()));
        assert_eq!(back, [0.5, 0.5]);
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
