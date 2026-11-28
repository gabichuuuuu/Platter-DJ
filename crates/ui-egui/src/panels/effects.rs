//! The effect row: effect units 1 and 2 over the deck columns, and the panel over the mixer
//! that holds the mix recorder (`super::recorder`).
//!
//! Components: `EffectUnit` and *Effect row* in `docs/design/DESIGN.md`; placement measured on
//! `docs/design/screens/M4-effects.html`. Behaviour notes: `docs/behavior/effects.md` and
//! `docs/behavior/pattern-player.md`.

use egui::{Align2, Rect};
use platter_dsp::effects::pattern::{KITS, MAX_PITCH, PATTERNS, PatternSettings, STEPS, VOICES};
use platter_engine::{Command, EffectKind, FxUnit, UnitControls, UnitMode};

use crate::command::{Action, AppCommand, EffectUnits};
use crate::cx::{Cx, id};
use crate::model::View;
use crate::paint;
use crate::widgets::choice::{self, Choice, SelectSpec};
use crate::widgets::key::{self, KeySpec, Press};
use crate::widgets::value::{self, KnobSpec, Steps, ValueSpec};

/// The height of the effect row.
pub const ROW_HEIGHT: f32 = 72.0;
const PADDING: f32 = 12.0;
const KNOB: f32 = 36.0;
const SLOT_LEFT: f32 = 144.0;
const SLOT_STEP: f32 = 124.0;
const SELECTOR: egui::Vec2 = egui::vec2(74.0, 20.0);
const ON_KEY: egui::Vec2 = egui::vec2(74.0, 18.0);
const COLUMN: f32 = 52.0;
/// The column of the dry/wet knob, or of the volume in pattern mode, starts where the mode
/// select of the header ends: the knob, centred in it, stands 8px from the select.
const DRY_WET_LEFT: f32 = PADDING + SELECTOR.x;
/// With four units: the width of the shortened title and the keys that switch the unit.
const SWITCH_TITLE: f32 = 20.0;
const SWITCH_KEY: egui::Vec2 = egui::vec2(20.0, 16.0);
/// Pattern mode: the kit, the pattern and the play key stacked, the step keys, and the
/// columns of its knobs.
const STACKED: egui::Vec2 = egui::vec2(74.0, 18.0);
const STEP: egui::Vec2 = egui::vec2(8.0, 10.0);
const STEP_GRID_WIDTH: f32 = STEPS as f32 * (STEP.x + 1.0) - 1.0 + 3.0 * 2.0;
const PATTERN_COLUMN: f32 = 40.0;

/// The modes of a unit and the keys of their names.
const MODES: [(UnitMode, &str); 3] = [
    (UnitMode::Group, "effects.group"),
    (UnitMode::Single, "effects.single"),
    (UnitMode::Pattern, "effects.pattern"),
];

/// The names of the kits and of the patterns of the pattern player, in their order.
const KIT_KEYS: [&str; KITS.len()] = [
    "effects.kit_punch",
    "effects.kit_clap",
    "effects.kit_percussion",
    "effects.kit_deep",
];
const PATTERN_KEYS: [&str; PATTERNS.len()] = [
    "effects.pattern_four_to_the_floor",
    "effects.pattern_open_hats",
    "effects.pattern_half_time",
    "effects.pattern_broken",
    "effects.pattern_rolling",
    "effects.pattern_shuffle",
    "effects.pattern_kick_only",
    "effects.pattern_fill",
];

/// The effects a selector of a unit offers, `None` first.
const OFFERED: [Option<EffectKind>; 9] = [
    None,
    Some(EffectKind::Delay),
    Some(EffectKind::Reverb),
    Some(EffectKind::Flanger),
    Some(EffectKind::Phaser),
    Some(EffectKind::Filter),
    Some(EffectKind::Gater),
    Some(EffectKind::Slicer),
    Some(EffectKind::Bitcrusher),
];

/// The translation key of the name of an effect.
pub fn effect_key(kind: Option<EffectKind>) -> &'static str {
    match kind {
        None => "effects.none",
        Some(EffectKind::Delay) => "effects.delay",
        Some(EffectKind::Reverb) => "effects.reverb",
        Some(EffectKind::Flanger) => "effects.flanger",
        Some(EffectKind::Phaser) => "effects.phaser",
        Some(EffectKind::Filter) => "effects.filter",
        Some(EffectKind::Gater) => "effects.gater",
        Some(EffectKind::Slicer) => "effects.slicer",
        Some(EffectKind::Bitcrusher) => "effects.bitcrusher",
    }
}

/// The row: `left` and `right` hold units 1 and 2, `middle` is over the mixer.
pub fn row(cx: &mut Cx<'_>, [left, middle, right]: [Rect; 3], view: &View<'_>) {
    let theme = cx.theme;
    let fill = theme.tokens.color.surface_panel;
    for rect in [left, middle, right] {
        cx.painter().rect_filled(rect, 0.0, fill);
    }
    let [shown_left, shown_right] = view.settings.fx_panels;
    unit(cx, left, shown_left, view);
    let mix = super::recorder::panel(cx, middle, &view.engine.recorder);
    let looper = egui::Rect::from_min_max(
        egui::pos2(middle.left() + super::loop_recorder::PADDING, middle.top()),
        egui::pos2(
            mix.left() - super::loop_recorder::GAP_TO_MIX,
            middle.bottom(),
        ),
    );
    super::loop_recorder::panel(cx, looper, view);
    unit(cx, right, shown_right, view);
}

fn unit(cx: &mut Cx<'_>, panel: Rect, unit: FxUnit, view: &View<'_>) {
    let controls = view.engine.effects.unit(unit);
    let number = unit.number().to_string();
    let salt = unit.index();
    let at = |x: f32, y: f32| panel.min + egui::vec2(x, y);
    let theme = cx.theme;
    let tokens = &theme.tokens;
    let texts = cx.texts;

    // Header: the title over the choice of mode.
    let title = texts.format("effects.unit", &[("unit", &number)]);
    let assigned = view.engine.effects.decks_of(unit).next().is_some();
    // The title opens the menu of the unit: *Save snapshot* keeps the values of the effect of
    // single mode, so it waits for single mode with an effect.
    let save = texts.get("effects.save_snapshot");
    let menu_name = texts.format("effects.menu_name", &[("unit", &number)]);
    // With four units the title is shortened to `FX`, and the two keys after it choose the
    // unit the panel shows.
    let four = view.settings.effect_units == EffectUnits::Four;
    let short = texts.get("effects.short_title");
    let (title, title_width) = if four {
        (short.to_owned(), SWITCH_TITLE)
    } else {
        (title, 64.0)
    };
    if four {
        let pair = [unit.index() % 2, unit.index() % 2 + 2].map(|index| FxUnit::ALL[index]);
        for (place, each) in pair.into_iter().enumerate() {
            let number = each.number().to_string();
            let name = texts.format("effects.show_name", &[("unit", &number)]);
            let mut spec = KeySpec::text(&number);
            spec.name = &name;
            spec.text = Some(tokens.text.label);
            spec.lit = (each == unit).then_some(tokens.color.text_primary);
            key::key(
                cx,
                Rect::from_min_size(
                    at(
                        PADDING + SWITCH_TITLE + 2.0 + place as f32 * (SWITCH_KEY.x + 2.0),
                        16.0,
                    ),
                    SWITCH_KEY,
                ),
                id(("fx-show", unit.index() % 2, place)),
                spec,
                Press::Click(AppCommand::FxPanelShow { unit: each }.into()),
            );
        }
    }
    choice::title_menu(
        cx,
        Rect::from_min_size(at(PADDING, 16.0), egui::vec2(title_width, 16.0)),
        id(("fx-title", salt)),
        choice::Title {
            text: &title,
            ink: if assigned {
                tokens.color.text_primary
            } else {
                tokens.color.text_secondary
            },
        },
        SelectSpec {
            name: &menu_name,
            choices: &[Choice {
                label: save,
                enabled: true,
            }],
            current: None,
            enabled: controls.values.mode == UnitMode::Single && controls.single.is_some(),
        },
        |_| Command::FxUnitSnapshotSave { unit }.into(),
    );
    // Three modes do not fit as keys beside the dry/wet knob, so the mode is a select.
    let modes: Vec<Choice<'_>> = MODES
        .iter()
        .map(|(_, label)| Choice {
            label: texts.get(label),
            enabled: true,
        })
        .collect();
    let mode_name = texts.format("effects.mode_select_name", &[("unit", &number)]);
    choice::small_select(
        cx,
        Rect::from_min_size(at(PADDING, 36.0), SELECTOR),
        id(("fx-mode", salt)),
        SelectSpec {
            name: &mode_name,
            choices: &modes,
            current: MODES
                .iter()
                .position(|(mode, _)| *mode == controls.values.mode),
            enabled: true,
        },
        |index| {
            let mode = MODES.get(index).map_or(UnitMode::Group, |(mode, _)| *mode);
            Command::FxUnitModeSet { unit, mode }.into()
        },
    );

    // Dry / wet, or the volume of the sounds in pattern mode, where the dry/wet does not act.
    if controls.values.mode == UnitMode::Pattern {
        let label = texts.get("effects.volume");
        labelled_knob(
            cx,
            at(DRY_WET_LEFT, 11.0),
            id(("fx-pattern-volume", salt)),
            KnobCell {
                label: label.to_owned(),
                name: texts.format(
                    "effects.parameter_name",
                    &[("parameter", label), ("unit", &number)],
                ),
                position: f64::from(controls.values.pattern.volume),
                default: f64::from(PatternSettings::default().volume),
                enabled: true,
                semitones: false,
            },
            |level| Command::FxPatternVolumeSet { unit, level }.into(),
        );
    } else {
        labelled_knob(
            cx,
            at(DRY_WET_LEFT, 11.0),
            id(("fx-dry-wet", salt)),
            KnobCell {
                label: texts.get("effects.dry_wet").to_owned(),
                name: texts.format("effects.dry_wet_name", &[("unit", &number)]),
                position: f64::from(controls.values.dry_wet),
                default: f64::from(platter_dsp::effects::unit::DEFAULT_DRY_WET),
                enabled: true,
                semitones: false,
            },
            |position| Command::FxUnitDryWetSet { unit, position }.into(),
        );
    }

    match controls.values.mode {
        UnitMode::Group => group(cx, panel, unit, controls),
        UnitMode::Single => single(cx, panel, unit, controls),
        UnitMode::Pattern => pattern(cx, panel, unit, controls),
    }
}

/// A knob in a column of 52 points with its label under it.
struct KnobCell {
    label: String,
    name: String,
    position: f64,
    default: f64,
    enabled: bool,
    /// The knob sets semitones either way from its middle: it has a centre detent, and its
    /// keys step a semitone.
    semitones: bool,
}

/// The keys of a knob of ±12 semitones: a semitone, a tenth of one with Shift, four with Page
/// Up and Page Down.
const SEMITONE_STEPS: Steps = Steps {
    small: 1.0 / 24.0,
    fine: 0.1 / 24.0,
    large: 4.0 / 24.0,
};

fn labelled_knob(
    cx: &mut Cx<'_>,
    column: egui::Pos2,
    knob_id: egui::Id,
    cell: KnobCell,
    make: impl FnOnce(f64) -> Action,
) {
    labelled_knob_in(cx, (column, COLUMN), knob_id, cell, make);
}

/// [`labelled_knob`] in a column of `width` points.
fn labelled_knob_in(
    cx: &mut Cx<'_>,
    (column, width): (egui::Pos2, f32),
    knob_id: egui::Id,
    cell: KnobCell,
    make: impl FnOnce(f64) -> Action,
) {
    let rect = Rect::from_min_size(
        column + egui::vec2((width - KNOB) / 2.0, 0.0),
        egui::vec2(KNOB, KNOB),
    );
    knob(cx, rect, knob_id, &cell, make);
    let tokens = &cx.theme.tokens;
    paint::text(
        cx.painter(),
        cx.theme,
        Rect::from_min_size(column + egui::vec2(0.0, 37.0), egui::vec2(width, 14.0)),
        Align2::CENTER_CENTER,
        &cell.label,
        tokens.text.label,
        if cell.enabled {
            tokens.color.text_secondary
        } else {
            tokens.color.text_disabled
        },
    );
}

fn knob(
    cx: &mut Cx<'_>,
    rect: Rect,
    knob_id: egui::Id,
    cell: &KnobCell,
    make: impl FnOnce(f64) -> Action,
) {
    value::knob(
        cx,
        rect,
        knob_id,
        KnobSpec {
            value: ValueSpec {
                name: &cell.name,
                position: cell.position,
                default: cell.default,
                steps: if cell.semitones {
                    SEMITONE_STEPS
                } else {
                    Steps::PERCENT
                },
                enabled: cell.enabled,
            },
            size: KNOB,
            centre_detent: cell.semitones,
            hide_arc: false,
        },
        make,
    );
}

/// The selector of the effect of a place, and its on key under it.
fn selector(
    cx: &mut Cx<'_>,
    origin: egui::Pos2,
    salt: (usize, usize),
    (kind, on): (Option<EffectKind>, bool),
    names: (&str, &str),
    actions: (impl Fn(Option<EffectKind>) -> Action, Action),
) {
    let texts = cx.texts;
    let tokens = &cx.theme.tokens;
    let labels: Vec<&str> = OFFERED
        .iter()
        .map(|kind| texts.get(effect_key(*kind)))
        .collect();
    let choices: Vec<Choice<'_>> = labels
        .iter()
        .map(|label| Choice {
            label,
            enabled: true,
        })
        .collect();
    let (pick, toggle) = actions;
    choice::small_select(
        cx,
        Rect::from_min_size(origin, SELECTOR),
        id(("fx-select", salt.0, salt.1)),
        SelectSpec {
            name: names.0,
            choices: &choices,
            current: OFFERED.iter().position(|offered| *offered == kind),
            enabled: true,
        },
        |index| pick(OFFERED.get(index).copied().flatten()),
    );
    let label = texts.get("effects.on");
    let mut spec = KeySpec::text(label);
    spec.name = names.1;
    spec.text = Some(tokens.text.label);
    spec.enabled = kind.is_some();
    spec.lit = on.then_some(tokens.color.text_primary);
    key::key(
        cx,
        Rect::from_min_size(origin + egui::vec2(0.0, 24.0), ON_KEY),
        id(("fx-on", salt.0, salt.1)),
        spec,
        Press::Click(toggle),
    );
}

fn group(cx: &mut Cx<'_>, panel: Rect, unit: FxUnit, controls: &UnitControls) {
    let texts = cx.texts;
    let number = unit.number().to_string();
    for (slot, (kind, values)) in controls
        .slots
        .iter()
        .zip(controls.values.slots.iter())
        .enumerate()
    {
        let left = panel.left() + SLOT_LEFT + SLOT_STEP * slot as f32;
        let effect = texts.get(effect_key(*kind));
        let slot_number = (slot + 1).to_string();
        let amount_name = texts.format(
            "effects.amount_name",
            &[("effect", effect), ("unit", &number)],
        );
        knob(
            cx,
            Rect::from_min_size(egui::pos2(left, panel.top() + 18.0), egui::vec2(KNOB, KNOB)),
            id(("fx-amount", unit.index(), slot)),
            &KnobCell {
                label: String::new(),
                name: amount_name,
                position: f64::from(values.amount),
                default: f64::from(platter_dsp::effects::DEFAULT_AMOUNT),
                enabled: kind.is_some(),
                semitones: false,
            },
            |position| {
                Command::FxSlotAmountSet {
                    unit,
                    slot,
                    position,
                }
                .into()
            },
        );
        let select_name = texts.format(
            "effects.select_name",
            &[("slot", &slot_number), ("unit", &number)],
        );
        let on_name = texts.format("effects.on_name", &[("effect", effect), ("unit", &number)]);
        selector(
            cx,
            egui::pos2(left + KNOB + 6.0, panel.top() + 15.0),
            (unit.index(), slot),
            (*kind, values.on),
            (&select_name, &on_name),
            (
                |effect| Command::FxSlotEffectSet { unit, slot, effect }.into(),
                Command::FxSlotToggle { unit, slot }.into(),
            ),
        );
    }
}

/// The names of the three knobs and the two keys of an effect in single mode; an empty name
/// for a control the effect does not use.
fn parameter_keys(kind: EffectKind) -> [&'static str; 5] {
    match kind {
        EffectKind::Delay => [
            "effects.tone",
            "effects.feedback",
            "effects.time",
            "effects.freeze",
            "effects.ping_pong",
        ],
        EffectKind::Reverb => [
            "effects.low_cut",
            "effects.high_cut",
            "effects.size",
            "effects.freeze",
            "",
        ],
        EffectKind::Flanger | EffectKind::Phaser => [
            "effects.spread",
            "effects.feedback",
            "effects.rate",
            "effects.down",
            "effects.free",
        ],
        EffectKind::Filter => [
            "effects.low_cut",
            "effects.resonance",
            "effects.high_cut",
            "effects.reject",
            "effects.one_knob",
        ],
        EffectKind::Gater => [
            "effects.noise",
            "effects.shape",
            "effects.rate",
            "effects.mute",
            "effects.stutter",
        ],
        EffectKind::Slicer => [
            "effects.mix",
            "effects.rotate",
            "effects.length",
            "effects.reverse",
            "effects.resync",
        ],
        EffectKind::Bitcrusher => [
            "effects.bits",
            "effects.rate",
            "effects.spread",
            "effects.smooth",
            "",
        ],
    }
}

fn single(cx: &mut Cx<'_>, panel: Rect, unit: FxUnit, controls: &UnitControls) {
    let texts = cx.texts;
    let tokens = &cx.theme.tokens;
    let number = unit.number().to_string();
    let kind = controls.single;
    let values = &controls.values.single;
    let effect = texts.get(effect_key(kind));
    let select_name = texts.format("effects.single_select_name", &[("unit", &number)]);
    let on_name = texts.format("effects.on_name", &[("effect", effect), ("unit", &number)]);
    selector(
        cx,
        egui::pos2(panel.left() + SLOT_LEFT, panel.top() + 15.0),
        (unit.index(), 9),
        (kind, values.on),
        (&select_name, &on_name),
        (
            |effect| Command::FxSingleEffectSet { unit, effect }.into(),
            Command::FxSingleToggle { unit }.into(),
        ),
    );
    let names = kind.map_or([""; 5], parameter_keys);
    let defaults = kind.map_or_else(Default::default, EffectKind::defaults);
    for (knob_index, key_name) in names.iter().take(3).enumerate() {
        let label = if key_name.is_empty() {
            String::new()
        } else {
            texts.get(key_name).to_owned()
        };
        let name = texts.format(
            "effects.parameter_name",
            &[("parameter", &label), ("unit", &number)],
        );
        labelled_knob(
            cx,
            egui::pos2(
                panel.left() + 226.0 + COLUMN * knob_index as f32,
                panel.top() + 11.0,
            ),
            id(("fx-knob", unit.index(), knob_index)),
            KnobCell {
                label,
                name,
                position: f64::from(values.controls.knobs[knob_index]),
                default: f64::from(defaults.knobs[knob_index]),
                enabled: kind.is_some(),
                semitones: false,
            },
            |position| {
                Command::FxSingleKnobSet {
                    unit,
                    knob: knob_index,
                    position,
                }
                .into()
            },
        );
    }
    for key_index in 0..2 {
        let used = kind.is_some() && !names[3 + key_index].is_empty();
        let label = if used {
            texts.get(names[3 + key_index])
        } else {
            ""
        };
        let name = texts.format(
            "effects.parameter_name",
            &[("parameter", label), ("unit", &number)],
        );
        let mut spec = KeySpec::text(label);
        spec.name = &name;
        spec.text = Some(tokens.text.label);
        spec.enabled = used;
        spec.lit = values.controls.keys[key_index].then_some(tokens.color.text_primary);
        key::key(
            cx,
            Rect::from_min_size(
                egui::pos2(
                    panel.left() + 390.0,
                    panel.top() + 15.0 + 22.0 * key_index as f32,
                ),
                egui::vec2(COLUMN, 20.0),
            ),
            id(("fx-key", unit.index(), key_index)),
            spec,
            Press::Click(
                Command::FxSingleKeyToggle {
                    unit,
                    key: key_index,
                }
                .into(),
            ),
        );
    }
    let label = texts.get("effects.reset");
    let name = texts.format("effects.reset_name", &[("unit", &number)]);
    let mut spec = KeySpec::text(label);
    spec.name = &name;
    spec.text = Some(tokens.text.label);
    spec.enabled = kind.is_some();
    key::key(
        cx,
        Rect::from_min_size(
            egui::pos2(panel.right() - PADDING - 40.0, panel.top() + 26.0),
            egui::vec2(40.0, 20.0),
        ),
        id(("fx-reset", unit.index())),
        spec,
        Press::Click(Command::FxUnitReset { unit }.into()),
    );
}

/// Pattern mode: the kit and the pattern over the play key, a row of sixteen step keys for
/// each voice, and the knobs of pitch, decay and ducking (`docs/behavior/pattern-player.md`).
fn pattern(cx: &mut Cx<'_>, panel: Rect, unit: FxUnit, controls: &UnitControls) {
    let texts = cx.texts;
    let tokens = &cx.theme.tokens;
    let number = unit.number().to_string();
    let values = &controls.values.pattern;
    let left = panel.left() + SLOT_LEFT;
    let top = panel.top();

    let kits: Vec<Choice<'_>> = KIT_KEYS
        .iter()
        .map(|key| Choice {
            label: texts.get(key),
            enabled: true,
        })
        .collect();
    let kit_name = texts.format("effects.kit_select_name", &[("unit", &number)]);
    choice::small_select(
        cx,
        Rect::from_min_size(egui::pos2(left, top + 8.0), STACKED),
        id(("fx-kit", unit.index())),
        SelectSpec {
            name: &kit_name,
            choices: &kits,
            current: Some(values.kit),
            enabled: true,
        },
        |kit| Command::FxPatternKitSet { unit, kit }.into(),
    );
    let patterns: Vec<Choice<'_>> = PATTERN_KEYS
        .iter()
        .map(|key| Choice {
            label: texts.get(key),
            enabled: true,
        })
        .collect();
    let pattern_name = texts.format("effects.pattern_select_name", &[("unit", &number)]);
    choice::small_select(
        cx,
        Rect::from_min_size(egui::pos2(left, top + 28.0), STACKED),
        id(("fx-pattern", unit.index())),
        SelectSpec {
            name: &pattern_name,
            choices: &patterns,
            current: Some(controls.pattern),
            enabled: true,
        },
        |pattern| Command::FxPatternSelect { unit, pattern }.into(),
    );
    let label = texts.get("effects.play");
    let play_name = texts.format("effects.play_name", &[("unit", &number)]);
    let mut spec = KeySpec::text(label);
    spec.name = &play_name;
    spec.text = Some(tokens.text.label);
    spec.lit = values.playing.then_some(tokens.color.text_primary);
    key::key(
        cx,
        Rect::from_min_size(egui::pos2(left, top + 48.0), STACKED),
        id(("fx-play", unit.index())),
        spec,
        Press::Click(Command::FxPatternPlayToggle { unit }.into()),
    );

    // The steps: a row for each voice, the four beats of the bar a little apart.
    let grid_left = left + STACKED.x + 8.0;
    for voice in 0..VOICES {
        let voice_number = (voice + 1).to_string();
        for step in 0..STEPS {
            let x = grid_left + step as f32 * (STEP.x + 1.0) + (step / 4) as f32 * 2.0;
            let y = top + 13.0 + voice as f32 * (STEP.y + 2.0);
            let name = texts.format(
                "effects.step_name",
                &[
                    ("step", &(step + 1).to_string()),
                    ("voice", &voice_number),
                    ("unit", &number),
                ],
            );
            let mut spec = KeySpec::text("");
            spec.name = &name;
            spec.lit = values
                .hits(voice, step)
                .then_some(tokens.color.text_primary);
            key::key(
                cx,
                Rect::from_min_size(egui::pos2(x, y), STEP),
                id(("fx-step", unit.index(), voice * STEPS + step)),
                spec,
                Press::Click(Command::FxPatternStepToggle { unit, voice, step }.into()),
            );
        }
    }

    // Pitch, from -12 to +12 semitones across the knob; decay; ducking.
    let defaults = PatternSettings::default();
    let max = f64::from(MAX_PITCH);
    let knobs = [
        (
            "effects.pitch",
            (f64::from(values.pitch) / max + 1.0) / 2.0,
            (f64::from(defaults.pitch) / max + 1.0) / 2.0,
        ),
        (
            "effects.decay",
            f64::from(values.decay),
            f64::from(defaults.decay),
        ),
        (
            "effects.duck",
            f64::from(values.duck),
            f64::from(defaults.duck),
        ),
    ];
    let knobs_left = grid_left + STEP_GRID_WIDTH + 8.0;
    for (index, (key_name, position, default)) in knobs.into_iter().enumerate() {
        let label = texts.get(key_name);
        labelled_knob_in(
            cx,
            (
                egui::pos2(knobs_left + PATTERN_COLUMN * index as f32, top + 11.0),
                PATTERN_COLUMN,
            ),
            id(("fx-pattern-knob", unit.index(), index)),
            KnobCell {
                label: label.to_owned(),
                name: texts.format(
                    "effects.parameter_name",
                    &[("parameter", label), ("unit", &number)],
                ),
                position,
                default,
                enabled: true,
                semitones: index == 0,
            },
            move |position| {
                match index {
                    0 => Command::FxPatternPitchSet {
                        unit,
                        semitones: (position * 2.0 - 1.0) * max,
                    },
                    1 => Command::FxPatternDecaySet {
                        unit,
                        amount: position,
                    },
                    _ => Command::FxPatternDuckSet {
                        unit,
                        amount: position,
                    },
                }
                .into()
            },
        );
    }
}
