//! The pattern player of an effect unit in the engine: its commands, and the empty deck it
//! plays on.
//!
//! Behaviour note: `docs/behavior/pattern-player.md`.

#![allow(clippy::unwrap_used)]

mod common;

use common::Rig;
use platter_core::DeckId;
use platter_engine::command::{Args, Value};
use platter_engine::{Command, FxUnit, UnitMode};
use platter_testkit::measure::rms;

const UNIT: FxUnit = FxUnit::ALL[0];

/// The command `id` of unit 1, with `numbers` and `texts` as its other parameters.
fn command(id: &str, numbers: &[(&str, f64)], texts: &[(&str, &str)]) -> Option<Command> {
    let mut args: Args = numbers
        .iter()
        .map(|(name, number)| ((*name).to_owned(), Value::Number(*number)))
        .collect();
    for (name, text) in texts {
        args.insert((*name).to_owned(), Value::Text((*text).to_owned()));
    }
    args.insert("unit".to_owned(), Value::Number(1.0));
    Command::from_args(id, &args).ok()
}

#[test]
fn an_empty_deck_through_a_playing_pattern_player_is_heard() {
    let mut rig = Rig::new();
    rig.send(Command::MixerFxAssignToggle {
        deck: DeckId::A,
        unit: UNIT,
    });
    rig.send(command("fx.unit.mode.set", &[], &[("mode", "pattern")]).unwrap());
    let stopped = rig.run(1.0);
    assert!(rms(&stopped) < 1e-6, "{}", rms(&stopped));

    rig.send(Command::FxPatternPlayToggle { unit: UNIT });
    let playing = rig.run(2.5);
    assert!(rms(&playing) > 0.01, "{}", rms(&playing));

    // Stopped, its sounds ring out and the master falls silent again.
    rig.send(Command::FxPatternPlayToggle { unit: UNIT });
    rig.run(4.0);
    let after = rig.run(0.5);
    assert!(rms(&after) < 1e-5, "{}", rms(&after));
}

#[test]
fn the_commands_set_the_pattern_player_and_what_is_out_of_range_is_refused() {
    let mut rig = Rig::new();
    let pattern = |rig: &Rig| rig.engine.snapshot().effects.unit(UNIT).values.pattern;
    let first = pattern(&rig);
    rig.send(command("fx.unit.mode.set", &[], &[("mode", "pattern")]).unwrap());
    assert_eq!(
        rig.engine.snapshot().effects.unit(UNIT).values.mode,
        UnitMode::Pattern
    );

    for (id, numbers) in [
        ("fx.pattern.kit.set", &[("kit", 3.0)][..]),
        ("fx.pattern.select", &[("pattern", 7.0)][..]),
        ("fx.pattern.volume.set", &[("level", 0.25)][..]),
        ("fx.pattern.pitch.set", &[("semitones", -5.0)][..]),
        ("fx.pattern.decay.set", &[("amount", 0.75)][..]),
        ("fx.pattern.duck.set", &[("amount", 0.5)][..]),
        ("fx.pattern.play.toggle", &[][..]),
    ] {
        rig.send(command(id, numbers, &[]).unwrap());
    }
    let loaded = pattern(&rig);
    assert_eq!(rig.engine.snapshot().effects.unit(UNIT).pattern, 6);
    assert_eq!(loaded.kit, 2);
    assert_ne!(loaded.steps, first.steps);
    assert_eq!(loaded.volume, 0.25);
    assert_eq!(loaded.pitch, -5.0);
    assert_eq!(loaded.decay, 0.75);
    assert_eq!(loaded.duck, 0.5);
    assert!(loaded.playing);

    // The last step of the second voice, switched on and off again.
    let step = command(
        "fx.pattern.step.toggle",
        &[("voice", 2.0), ("step", 16.0)],
        &[],
    )
    .unwrap();
    rig.send(step.clone());
    let edited = pattern(&rig);
    assert_eq!(edited.steps[1], loaded.steps[1] ^ (1 << 15));
    assert_eq!(
        [edited.steps[0], edited.steps[2], edited.steps[3]],
        [loaded.steps[0], loaded.steps[2], loaded.steps[3]]
    );
    rig.send(step);
    assert_eq!(pattern(&rig).steps, loaded.steps);

    // Out of range, from text or built in code, nothing changes.
    let refused = [
        ("fx.pattern.kit.set", &[("kit", 5.0)][..]),
        ("fx.pattern.kit.set", &[("kit", 1.5)][..]),
        ("fx.pattern.select", &[("pattern", 0.0)][..]),
        (
            "fx.pattern.step.toggle",
            &[("voice", 5.0), ("step", 1.0)][..],
        ),
        (
            "fx.pattern.step.toggle",
            &[("voice", 1.0), ("step", 17.0)][..],
        ),
        ("fx.pattern.volume.set", &[("level", 1.5)][..]),
        ("fx.pattern.pitch.set", &[("semitones", 12.5)][..]),
        ("fx.pattern.decay.set", &[("amount", f64::NAN)][..]),
        ("fx.pattern.duck.set", &[("amount", -0.1)][..]),
    ];
    for (id, numbers) in refused {
        if let Some(built) = command(id, numbers, &[]) {
            assert!(rig.engine.dispatch(built).is_err(), "{id} {numbers:?}");
        }
    }
    for built in [
        Command::FxPatternKitSet { unit: UNIT, kit: 4 },
        Command::FxPatternSelect {
            unit: UNIT,
            pattern: 8,
        },
        Command::FxPatternStepToggle {
            unit: UNIT,
            voice: 4,
            step: 0,
        },
        Command::FxPatternStepToggle {
            unit: UNIT,
            voice: 0,
            step: 16,
        },
    ] {
        assert!(rig.engine.dispatch(built.clone()).is_err(), "{built:?}");
    }
    assert_eq!(pattern(&rig), loaded);
}
