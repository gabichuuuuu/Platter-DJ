//! An effect unit as one channel hears it: three slots in group mode, one slot in single mode,
//! the pattern player in pattern mode (`docs/behavior/pattern-player.md`), and the dry/wet mix
//! (`docs/behavior/effects.md`). The engine keeps one [`Chain`] per channel
//! and unit; every chain of a unit reads the same [`UnitValues`]. The mixer effect of a
//! channel is a [`MixerEffect`].

use platter_core::{SampleRate, ValueError};

use super::pattern::{PatternPlayer, PatternSettings};
use super::{Controls, Effect, EffectKind, Tempo};
use crate::Frame;
use crate::smooth::Smoothed;

/// The slots of a unit in group mode.
pub const SLOTS: usize = 3;
/// How long switching an effect on or off, swapping it or changing the mode fades.
pub const SWITCH_MS: f32 = 10.0;
/// The dry/wet a unit starts from.
pub const DEFAULT_DRY_WET: f32 = 0.5;

/// The mode of a unit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitMode {
    /// Three effects in a chain, one amount knob each.
    #[default]
    Group,
    /// One effect with three knobs and two keys.
    Single,
    /// The pattern player: drum sounds in time with the clock over the signal.
    Pattern,
}

impl UnitMode {
    pub const ALL: [Self; 3] = [Self::Group, Self::Single, Self::Pattern];

    pub fn name(self) -> &'static str {
        match self {
            Self::Group => "group",
            Self::Single => "single",
            Self::Pattern => "pattern",
        }
    }

    pub fn parse(text: &str) -> Result<Self, ValueError> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.name() == text)
            .ok_or(ValueError::UnknownChoice {
                name: "effect unit mode",
                expected: "group, single, pattern",
            })
    }
}

/// The values of one slot of group mode.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlotValues {
    pub amount: f32,
    pub on: bool,
}

impl Default for SlotValues {
    fn default() -> Self {
        Self {
            amount: super::DEFAULT_AMOUNT,
            on: false,
        }
    }
}

/// The values of single mode.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SingleValues {
    pub controls: Controls,
    pub on: bool,
}

/// The values of a unit, shared by the chains of every channel it is assigned to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitValues {
    pub mode: UnitMode,
    pub dry_wet: f32,
    pub slots: [SlotValues; SLOTS],
    pub single: SingleValues,
    pub pattern: PatternSettings,
}

impl Default for UnitValues {
    fn default() -> Self {
        Self {
            mode: UnitMode::Group,
            dry_wet: DEFAULT_DRY_WET,
            slots: [SlotValues::default(); SLOTS],
            single: SingleValues::default(),
            pattern: PatternSettings::default(),
        }
    }
}

/// Which slot of a chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Group(usize),
    Single,
}

/// One effect place: the effect, its on fade, its smoothed knobs, and the effect it replaced
/// while that one fades out.
pub struct Slot {
    effect: Option<Box<Effect>>,
    outgoing: Option<(Box<Effect>, Smoothed)>,
    on: Smoothed,
    was_on: bool,
    knobs: [Smoothed; 3],
    rate: SampleRate,
}

impl Slot {
    pub fn new(rate: SampleRate) -> Self {
        let ramp = |value| Smoothed::new(value, rate, SWITCH_MS);
        Self {
            effect: None,
            outgoing: None,
            on: ramp(0.0),
            was_on: false,
            knobs: [ramp(0.0); 3],
            rate,
        }
    }

    pub fn kind(&self) -> Option<EffectKind> {
        self.effect.as_ref().map(|effect| effect.kind())
    }

    /// Puts `effect` in the slot. The effect it held fades out; one still fading from an
    /// earlier swap is handed back at once, to be freed outside the audio callback.
    pub fn replace(&mut self, effect: Option<Box<Effect>>) -> Option<Box<Effect>> {
        let earlier = self.outgoing.take().map(|(effect, _)| effect);
        if let Some(current) = self.effect.take() {
            let mut fade = Smoothed::new(self.on.target(), self.rate, SWITCH_MS);
            fade.set(0.0);
            self.outgoing = Some((current, fade));
        }
        self.effect = effect;
        // The new effect fades in from silence, and starts its knobs from where they are.
        self.on = Smoothed::new(0.0, self.rate, SWITCH_MS);
        self.was_on = false;
        earlier
    }

    /// The effect that has finished fading out after a swap, to be freed outside the callback.
    pub fn take_finished(&mut self) -> Option<Box<Effect>> {
        let finished = self
            .outgoing
            .as_ref()
            .is_some_and(|(_, fade)| fade.is_settled());
        if finished {
            self.outgoing.take().map(|(effect, _)| effect)
        } else {
            None
        }
    }

    pub fn process(&mut self, input: Frame, controls: &Controls, on: bool, tempo: Tempo) -> Frame {
        self.on.set(if on { 1.0 } else { 0.0 });
        let gain = self.on.advance();
        let mut smoothed = *controls;
        for (knob, target) in self.knobs.iter_mut().zip(smoothed.knobs.iter_mut()) {
            knob.set(*target);
            *target = knob.advance();
        }
        let mut output = input;
        if let Some(effect) = &mut self.effect {
            if on != self.was_on {
                effect.switched(on);
                self.was_on = on;
            }
            if effect.kind().has_tail() {
                // The input closes as the effect switches off; the tail rings on.
                let fed = [input[0] * gain, input[1] * gain];
                let processed = effect.process(fed, &smoothed, tempo);
                for side in 0..2 {
                    output[side] += processed[side] - fed[side];
                }
            } else {
                let processed = effect.process(input, &smoothed, tempo);
                for side in 0..2 {
                    output[side] += gain * (processed[side] - input[side]);
                }
            }
        }
        if let Some((effect, fade)) = &mut self.outgoing {
            let weight = fade.advance();
            let processed = effect.process(input, &smoothed, tempo);
            for side in 0..2 {
                output[side] += weight * (processed[side] - input[side]);
            }
        }
        output
    }
}

/// A unit as one channel goes through it.
pub struct Chain {
    group: [Slot; SLOTS],
    single: Slot,
    dry_wet: Smoothed,
    /// How much of group, single and pattern mode is heard: one of them is one, the others
    /// zero, and they move between while the mode changes.
    weights: [Smoothed; 3],
    /// Boxed with its voices, so the chain stays small.
    pattern: Box<PatternPlayer>,
}

impl Chain {
    pub fn new(rate: SampleRate) -> Self {
        Self {
            group: std::array::from_fn(|_| Slot::new(rate)),
            single: Slot::new(rate),
            dry_wet: Smoothed::new(DEFAULT_DRY_WET, rate, SWITCH_MS),
            weights: [1.0, 0.0, 0.0].map(|weight| Smoothed::new(weight, rate, SWITCH_MS)),
            pattern: Box::new(PatternPlayer::new(rate)),
        }
    }

    /// The slot at `place`; `None` for a group slot out of range.
    pub fn slot_mut(&mut self, place: Place) -> Option<&mut Slot> {
        match place {
            Place::Group(index) => self.group.get_mut(index),
            Place::Single => Some(&mut self.single),
        }
    }

    /// No slot has an effect fading out after a swap.
    pub fn is_idle(&self) -> bool {
        self.group
            .iter()
            .chain(std::iter::once(&self.single))
            .all(|slot| slot.outgoing.is_none())
    }

    /// An effect that has finished fading out, to be freed outside the callback.
    pub fn take_finished(&mut self) -> Option<Box<Effect>> {
        self.group
            .iter_mut()
            .chain(std::iter::once(&mut self.single))
            .find_map(Slot::take_finished)
    }

    pub fn process(&mut self, input: Frame, values: &UnitValues, tempo: Tempo) -> Frame {
        self.dry_wet.set(values.dry_wet);
        let mode = UnitMode::ALL
            .iter()
            .position(|mode| *mode == values.mode)
            .unwrap_or(0);
        for (index, weight) in self.weights.iter_mut().enumerate() {
            weight.set(if index == mode { 1.0 } else { 0.0 });
        }
        let dry_wet = self.dry_wet.advance();
        let weights = self.weights.each_mut().map(|weight| weight.advance());
        // Two changes of mode closer together than a fade leave ramps that do not add up to
        // one; shared out by their sum, they always do.
        let total: f32 = weights.iter().sum();
        let [group, weight, pattern] = if total > 0.0 {
            weights.map(|weight| weight / total)
        } else {
            [1.0, 0.0, 0.0]
        };
        let mut wet = [0.0; 2];
        if group > 0.0 {
            let mut signal = input;
            for (slot, slot_values) in self.group.iter_mut().zip(values.slots.iter()) {
                let controls = slot.kind().map_or_else(Controls::default, |kind| {
                    kind.group_controls(slot_values.amount)
                });
                signal = slot.process(signal, &controls, slot_values.on, tempo);
            }
            for side in 0..2 {
                wet[side] += group * signal[side];
            }
        }
        if weight > 0.0 {
            let single = &values.single;
            let signal = self
                .single
                .process(input, &single.controls, single.on, tempo);
            for side in 0..2 {
                wet[side] += weight * signal[side];
            }
        }
        // The dry/wet mixes group and single mode only; the pattern player sets its own level.
        let mixed = group + weight;
        let mut out = [0.0; 2];
        for side in 0..2 {
            out[side] = mixed * input[side] + dry_wet * (wet[side] - mixed * input[side]);
        }
        if pattern > 0.0 {
            let played = self.pattern.process(input, &values.pattern, tempo);
            for side in 0..2 {
                out[side] += pattern * played[side];
            }
        }
        out
    }
}

/// The one-knob effect of a channel: the knob drives the effect as a group slot does and sets
/// how much of it is heard. At zero it does nothing.
pub struct MixerEffect {
    slot: Slot,
    amount: Smoothed,
}

impl MixerEffect {
    pub fn new(rate: SampleRate) -> Self {
        Self {
            slot: Slot::new(rate),
            amount: Smoothed::new(0.0, rate, SWITCH_MS),
        }
    }

    pub fn kind(&self) -> Option<EffectKind> {
        self.slot.kind()
    }

    /// Puts `effect` behind the knob; see [`Slot::replace`].
    pub fn replace(&mut self, effect: Option<Box<Effect>>) -> Option<Box<Effect>> {
        self.slot.replace(effect)
    }

    pub fn take_finished(&mut self) -> Option<Box<Effect>> {
        self.slot.take_finished()
    }

    pub fn process(&mut self, input: Frame, amount: f32, tempo: Tempo) -> Frame {
        let amount = if amount.is_finite() {
            amount.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.amount.set(amount);
        let heard = self.amount.advance();
        let controls = self
            .slot
            .kind()
            .map_or_else(Controls::default, |kind| kind.group_controls(heard));
        let processed = self.slot.process(input, &controls, amount > 0.0, tempo);
        [
            input[0] + heard * (processed[0] - input[0]),
            input[1] + heard * (processed[1] - input[1]),
        ]
    }
}
