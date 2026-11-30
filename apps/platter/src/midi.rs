//! The MIDI controllers of the settings file at work: their mappings, checked against the
//! commands when they are read, and their inputs, whose messages become actions.
//!
//! Behaviour note: `docs/behavior/controllers.md`, section *In the application*; the
//! choices: `docs/decisions/0026-midi-in-the-application.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use platter_control::{
    Arg, Emit, LightSource, LightState, MAX_FILE_BYTES, Mapper, Mapping, MappingError,
};
use platter_core::{DeckId, HotcueSlot};
use platter_device_io::{
    HidDevice, HidError, HidInput, HidOutput, Input, Messages, PortError, Reports,
};
use platter_engine::Snapshot;
use platter_engine::command::{Args, CommandError, ParamKind, Value};
use platter_ui_egui::command::Action;

use crate::manager::{Learned, learned_hid};

/// Messages an input holds until the window takes them: a few frames of a MIDI cable at
/// full speed, about a thousand messages a second.
const QUEUE: usize = 256;
/// Messages taken from one input in one frame. At 60 frames a second this is more than a
/// cable carries, and it bounds the commands one frame sends to the engine.
pub const PER_FRAME: usize = 64;
/// Most HID devices the Controllers page offers; a system lists one per interface.
pub const MAX_HID_DEVICES: usize = 64;
/// Shortest time between two reports of lost messages in the log.
const REPORT_EVERY: Duration = Duration::from_secs(10);

/// Why a mapping is not used.
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    Read(String),
    Mapping(MappingError),
    Command {
        command: String,
        error: CommandError,
    },
    OutOfRange {
        command: String,
        param: String,
        value: f64,
        min: f64,
        max: f64,
    },
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => write!(f, "cannot read the mapping file: {error}"),
            Self::Mapping(error) => error.fmt(f),
            Self::Command { command, error } => write!(f, "`{command}`: {error}"),
            Self::OutOfRange {
                command,
                param,
                value,
                min,
                max,
            } => write!(
                f,
                "`{command}`: {param} may reach {value}, outside {min} to {max}"
            ),
        }
    }
}

fn args_of(args: &platter_control::Args) -> Args {
    args.iter()
        .map(|(name, arg)| {
            let value = match arg {
                Arg::Number(number) => Value::Number(*number),
                Arg::Text(text) => Value::Text(text.clone()),
            };
            (name.clone(), value)
        })
        .collect()
}

/// The action a binding sends, without checking the ranges of its numbers.
pub fn action_of(emit: &Emit) -> Result<Action, CommandError> {
    Action::from_args(&emit.command, &args_of(&emit.args))
}

/// Checks every command the mapping may send: that it exists, takes the parameters the
/// binding gives it, and that every number is inside the range of its parameter.
pub fn check(mapping: &Mapping) -> Result<(), Problem> {
    for emit in mapping.commands() {
        action_of(&emit).map_err(|error| Problem::Command {
            command: emit.command.clone(),
            error,
        })?;
        let Some(spec) = Action::spec_of(&emit.command) else {
            continue;
        };
        for (name, arg) in &emit.args {
            let Arg::Number(value) = arg else {
                continue;
            };
            let range = spec.params.iter().find_map(|param| match param.kind {
                ParamKind::Number { min, max } if param.name == name => Some((min, max)),
                _ => None,
            });
            if let Some((min, max)) = range
                && !(min..=max).contains(value)
            {
                return Err(Problem::OutOfRange {
                    command: emit.command.clone(),
                    param: name.clone(),
                    value: *value,
                    min,
                    max,
                });
            }
        }
    }
    Ok(())
}

/// Reads a mapping file and checks it. A file larger than a mapping may be is refused
/// without reading it whole.
pub fn read(path: &Path) -> Result<Mapping, Problem> {
    let file = std::fs::File::open(path).map_err(|error| Problem::Read(error.to_string()))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Problem::Read(error.to_string()))?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Problem::Mapping(MappingError::TooLarge));
    }
    let source = String::from_utf8(bytes).map_err(|error| Problem::Read(error.to_string()))?;
    let mapping = Mapping::parse(&source).map_err(Problem::Mapping)?;
    check(&mapping)?;
    Ok(mapping)
}

/// A checked mapping at work: from the bytes of a message to actions.
#[derive(Debug)]
pub struct Translator {
    mapper: Mapper,
}

impl Translator {
    /// `mapping` must have passed [`check`].
    pub fn new(mapping: Mapping) -> Self {
        Self {
            mapper: Mapper::new(mapping),
        }
    }

    /// The actions of one message, in the order of the mapping. Every command was checked
    /// with the mapping and only the numbers change, so none is refused here; the engine
    /// checks their ranges when it carries them out.
    pub fn actions(&mut self, bytes: &[u8]) -> Vec<Action> {
        self.mapper
            .handle(bytes)
            .iter()
            .filter_map(|emit| action_of(emit).ok())
            .collect()
    }

    /// The actions of one input report of a HID device, as [`Self::actions`] does for a
    /// message.
    pub fn report_actions(&mut self, report: &[u8]) -> Vec<Action> {
        self.mapper
            .handle_report(report)
            .iter()
            .filter_map(|emit| action_of(emit).ok())
            .collect()
    }
}

/// How the controller manager names a HID device: its name, vendor and product, and the usage
/// of the interface, since a controller often shows several.
pub fn hid_label(device: &HidDevice) -> String {
    format!(
        "{} (HID {:04x}:{:04x}, {:04x}:{:04x})",
        device.name, device.vendor, device.product, device.usage_page, device.usage
    )
}

/// Why a controller could not be opened.
#[derive(Debug)]
pub enum OpenError {
    Port(PortError),
    Hid(HidError),
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Port(error) => write!(f, "MIDI: {error}"),
            Self::Hid(error) => write!(f, "HID: {error}"),
        }
    }
}

/// What a controller reads: the messages of a MIDI input or the reports of a HID device.
#[derive(Debug)]
enum Source {
    Midi(Input, Messages),
    Hid(HidInput, Reports),
}

/// When to write the messages an input lost in the log.
#[derive(Debug, Default)]
pub struct LossReport {
    reported: (u64, u64),
    last: Option<Instant>,
}

impl LossReport {
    /// The counts of lost and too long messages to write now, if they grew since the last
    /// report and that report is old enough.
    pub fn due(&mut self, dropped: u64, oversized: u64, now: Instant) -> Option<(u64, u64)> {
        let grew = dropped > self.reported.0 || oversized > self.reported.1;
        let rested = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= REPORT_EVERY);
        if !(grew && rested) {
            return None;
        }
        self.reported = (dropped, oversized);
        self.last = Some(now);
        Some((dropped, oversized))
    }
}

/// Whether the state a light follows holds in `snapshot`: `docs/behavior/hid-controllers.md`,
/// *Lights*.
pub fn lit(snapshot: &Snapshot, source: &LightSource) -> bool {
    let deck = source
        .deck
        .and_then(|index| DeckId::ALL.get(index).copied())
        .map(|deck| (deck, &snapshot.decks[deck.index()]));
    match (source.state, deck) {
        (LightState::Quantize, _) => snapshot.clock.quantize,
        (LightState::Snap, _) => snapshot.clock.snap,
        (_, None) => false,
        (LightState::Loaded, Some((_, held))) => held.track.is_some(),
        (LightState::Playing, Some((_, held))) => held.playing,
        (LightState::Sync, Some((_, held))) => held.sync,
        (LightState::KeyLock, Some((_, held))) => held.key_lock,
        (LightState::Loop, Some((_, held))) => held.looping.region.is_some(),
        (LightState::Flux, Some((_, held))) => held.flux,
        (LightState::Reverse, Some((_, held))) => held.reverse,
        (LightState::Beat, Some((_, held))) => held.beat_tick,
        (LightState::PreListen, Some((_, held))) => held.controls.pre_listen,
        (LightState::Master, Some((deck, _))) => snapshot.clock.master == Some(deck),
        (LightState::Hotcue(number), Some((_, held))) => HotcueSlot::ALL
            .get(usize::from(number).wrapping_sub(1))
            .is_some_and(|slot| held.cues.get(*slot).is_some()),
    }
}

/// The lights of a HID controller: its output, what was last sent, and why it has none when
/// its device could not be opened for writing.
#[derive(Debug, Default)]
struct Lights {
    mapping: Mapping,
    output: Option<HidOutput>,
    sent: Vec<Vec<u8>>,
    refused: Option<HidError>,
}

/// An open controller: its input, its mapping and what its log has said.
#[derive(Debug)]
pub struct Controller {
    source: Source,
    lights: Lights,
    /// The last report of each ID a HID device sent while Learn was on.
    learning: BTreeMap<u8, Vec<u8>>,
    translator: Translator,
    /// Commands the engine refused once; they are not written in the log again.
    refused: BTreeSet<&'static str>,
    losses: LossReport,
}

impl Controller {
    /// Opens the input of `entry`, its HID device or else its MIDI input, for a checked
    /// mapping. `wake` is called on the thread that reads it when a message or a report
    /// arrives.
    pub fn open(
        entry: &crate::config::Controller,
        mapping: Mapping,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, OpenError> {
        let mut lights = Lights::default();
        let source = match &entry.hid {
            Some(device) => {
                let output = !mapping.lights().is_empty();
                let opened = platter_device_io::open_hid(device, QUEUE, output, wake)
                    .map_err(OpenError::Hid)?;
                match opened.output {
                    Some(Ok(output)) => {
                        lights.mapping = mapping.clone();
                        lights.output = Some(output);
                    }
                    Some(Err(error)) => lights.refused = Some(error),
                    None => {}
                }
                Source::Hid(opened.input, opened.reports)
            }
            None => {
                let (input, messages) =
                    platter_device_io::open(&entry.input, QUEUE, wake).map_err(OpenError::Port)?;
                Source::Midi(input, messages)
            }
        };
        Ok(Self {
            source,
            lights,
            learning: BTreeMap::new(),
            translator: Translator::new(mapping),
            refused: BTreeSet::new(),
            losses: LossReport::default(),
        })
    }

    pub fn name(&self) -> &str {
        match &self.source {
            Source::Midi(input, _) => input.name(),
            Source::Hid(input, _) => &input.device().name,
        }
    }

    /// The actions of the messages waiting now, at most [`PER_FRAME`] messages, how many
    /// messages were taken, mapped or not, and whether more may be waiting.
    pub fn take(&mut self) -> (Vec<Action>, usize, bool) {
        let mut actions = Vec::new();
        let mut taken = 0;
        match &self.source {
            Source::Midi(_, messages) => {
                for message in messages.take().take(PER_FRAME) {
                    actions.extend(self.translator.actions(message.bytes()));
                    taken += 1;
                }
            }
            Source::Hid(_, reports) => {
                for report in reports.take().take(PER_FRAME) {
                    actions.extend(self.translator.report_actions(&report));
                    taken += 1;
                }
            }
        }
        (actions, taken, taken == PER_FRAME)
    }

    /// The control of the last message waiting now that names one, for learn mode: the
    /// messages are taken without acting.
    pub fn take_learned(&mut self) -> Option<Learned> {
        match &self.source {
            Source::Midi(_, messages) => messages
                .take()
                .take(PER_FRAME)
                .filter_map(|message| crate::manager::learned(message.bytes()))
                .last()
                .map(Learned::Midi),
            Source::Hid(_, reports) => {
                let mut found = None;
                for report in reports.take().take(PER_FRAME) {
                    let Some(&id) = report.first() else {
                        continue;
                    };
                    // The first report of an ID is what the controls stand at, not a move.
                    if let Some(previous) = self.learning.get(&id) {
                        found = learned_hid(previous, &report).or(found);
                    }
                    self.learning.insert(id, report);
                }
                found.map(Learned::Hid)
            }
        }
    }

    /// Why the lights of the device are off: it could not be opened for writing. Once.
    pub fn lights_refused(&mut self) -> Option<HidError> {
        self.lights.refused.take()
    }

    /// Whether the controller has lights to send.
    pub fn has_lights(&self) -> bool {
        self.lights.output.is_some()
    }

    /// Sends the output reports whose lights changed since the last ones sent, all of them the
    /// first time. Returns whether the output has failed, once.
    pub fn show(&mut self, lit: impl Fn(&LightSource) -> bool) -> bool {
        let Some(output) = &self.lights.output else {
            return false;
        };
        if output.gone() {
            self.lights.output = None;
            return true;
        }
        let reports = self.lights.mapping.hid_output(lit);
        for (index, report) in reports.iter().enumerate() {
            if self.lights.sent.get(index) != Some(report) {
                output.send(report);
            }
        }
        self.lights.sent = reports;
        false
    }

    /// Forgets what the controls stood at, so the next Learn starts from them again.
    pub fn end_learning(&mut self) {
        self.learning.clear();
    }

    /// Whether a refusal of `command` by the engine is the first one, and so goes in the log.
    pub fn first_refusal(&mut self, command: &'static str) -> bool {
        self.refused.insert(command)
    }

    /// The counts of lost messages to write in the log now, if any.
    pub fn losses(&mut self, now: Instant) -> Option<(u64, u64)> {
        let (dropped, oversized) = match &self.source {
            Source::Midi(_, messages) => (messages.dropped(), messages.oversized()),
            // A report too long is cut, not lost.
            Source::Hid(_, reports) => (reports.dropped(), 0),
        };
        self.losses.due(dropped, oversized, now)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use platter_control::{MAX_FILE_BYTES, Mapping, MappingError};
    use platter_core::DeckId;
    use platter_engine::Command;
    use platter_engine::command::CommandError;
    use platter_ui_egui::command::{Action, AppCommand};

    use platter_control::{LightSource, LightState};
    use platter_core::{Cue, Cues, HotcueSlot, LoopRegion};
    use platter_engine::Snapshot;

    use super::{LossReport, Problem, REPORT_EVERY, Translator, check, lit, read};

    /// `docs/behavior/hid-controllers.md`, *Lights*: each state a light follows, read from
    /// the snapshot of the engine.
    #[test]
    fn a_light_follows_its_state_in_the_snapshot() {
        let deck = |state, deck| LightSource {
            state,
            deck: Some(deck),
        };
        let mut snapshot = Snapshot::default();
        let all = [
            LightState::Loaded,
            LightState::Playing,
            LightState::Sync,
            LightState::KeyLock,
            LightState::Loop,
            LightState::Flux,
            LightState::Reverse,
            LightState::Beat,
            LightState::PreListen,
            LightState::Master,
            LightState::Hotcue(2),
        ];
        assert!(all.iter().all(|state| !lit(&snapshot, &deck(*state, 1))));
        let held = &mut snapshot.decks[1];
        held.playing = true;
        held.sync = true;
        held.key_lock = true;
        held.looping.region = Some(LoopRegion {
            start: 1.0,
            end: 2.0,
        });
        held.flux = true;
        held.reverse = true;
        held.beat_tick = true;
        held.controls.pre_listen = true;
        let mut slots: [Option<Cue>; HotcueSlot::COUNT] = Default::default();
        slots[1] = Some(Cue::at(4.0));
        held.cues = Cues::from_slots(slots);
        snapshot.clock.master = Some(DeckId::B);
        let on: Vec<_> = all
            .iter()
            .filter(|state| lit(&snapshot, &deck(**state, 1)))
            .collect();
        // Nothing is loaded: the rest of the states are set by hand.
        assert_eq!(on.len(), all.len() - 1);
        assert!(!lit(&snapshot, &deck(LightState::Hotcue(1), 1)));
        assert!(!lit(&snapshot, &deck(LightState::Hotcue(0), 1)));
        assert!(!lit(&snapshot, &deck(LightState::Playing, 0)));
        assert!(!lit(&snapshot, &deck(LightState::Playing, 9)));
        let clock = |state| LightSource { state, deck: None };
        assert!(!lit(&snapshot, &clock(LightState::Quantize)));
        snapshot.clock.quantize = true;
        snapshot.clock.snap = true;
        assert!(lit(&snapshot, &clock(LightState::Quantize)));
        assert!(lit(&snapshot, &clock(LightState::Snap)));
        assert!(!lit(&snapshot, &clock(LightState::Playing)));
    }

    fn mapping(source: &str) -> Mapping {
        Mapping::parse(source).unwrap()
    }

    #[test]
    fn a_mapping_whose_commands_the_application_takes_passes() {
        let source = "[[binding]]\nmidi = \"note 1 36\"\ncommand = \"deck.play_pause\"\n\
                      deck = \"a\"\n\n[[binding]]\nmidi = \"cc 1 7\"\n\
                      command = \"mixer.crossfader.set\"\nparam = \"position\"\n\n\
                      [[binding]]\nmidi = \"note 1 40\"\ncommand = \"app.settings.close\"\n";
        assert_eq!(check(&mapping(source)), Ok(()));
    }

    #[test]
    fn an_unknown_command_or_parameter_stops_the_mapping() {
        let unknown = mapping("[[binding]]\nmidi = \"note 1 36\"\ncommand = \"deck.fly\"\n");
        assert_eq!(
            check(&unknown),
            Err(Problem::Command {
                command: "deck.fly".to_owned(),
                error: CommandError::UnknownCommand("deck.fly".to_owned()),
            })
        );
        let extra = mapping(
            "[[binding]]\nmidi = \"note 1 36\"\ncommand = \"deck.play_pause\"\n\
             deck = \"a\"\nspeed = 2\n",
        );
        assert!(matches!(
            check(&extra),
            Err(Problem::Command {
                error: CommandError::UnknownParam { .. },
                ..
            })
        ));
        // A parameter given only on release is checked too.
        let release = mapping(
            "[[binding]]\nmidi = \"note 1 36\"\ncommand = \"deck.play_pause\"\n\
             deck = \"a\"\nhold = true\nrelease = { deck = \"z\" }\n",
        );
        assert!(matches!(check(&release), Err(Problem::Command { .. })));
    }

    #[test]
    fn a_fader_that_goes_past_its_parameter_stops_the_mapping() {
        let past = mapping(
            "[[binding]]\nmidi = \"cc 1 7\"\ncommand = \"mixer.crossfader.set\"\n\
             param = \"position\"\nrange = [0, 2]\n",
        );
        assert_eq!(
            check(&past),
            Err(Problem::OutOfRange {
                command: "mixer.crossfader.set".to_owned(),
                param: "position".to_owned(),
                value: 2.0,
                min: 0.0,
                max: 1.0,
            })
        );
        let fixed = mapping(
            "[[binding]]\nmidi = \"note 1 36\"\ncommand = \"mixer.crossfader.set\"\n\
             position = -0.5\n",
        );
        assert!(matches!(check(&fixed), Err(Problem::OutOfRange { .. })));
    }

    #[test]
    fn messages_become_actions_of_the_engine_and_of_the_application() {
        let mut translator = Translator::new(mapping(
            "[[binding]]\nmidi = \"note 1 36\"\ncommand = \"deck.play_pause\"\ndeck = \"b\"\n\n\
             [[binding]]\nmidi = \"cc 1 7\"\ncommand = \"mixer.crossfader.set\"\n\
             param = \"position\"\n\n[[binding]]\nmidi = \"note 1 40\"\n\
             command = \"app.settings.close\"\n",
        ));
        assert_eq!(
            translator.actions(&[0x90, 36, 100]),
            [Action::Engine(Command::DeckPlayPause { deck: DeckId::B })]
        );
        assert_eq!(
            translator.actions(&[0xB0, 7, 127]),
            [Action::Engine(Command::MixerCrossfaderSet {
                position: 1.0
            })]
        );
        assert_eq!(
            translator.actions(&[0x90, 40, 1]),
            [Action::App(AppCommand::SettingsClose)]
        );
        assert!(translator.actions(&[0x90, 41, 1]).is_empty());
    }

    /// `docs/behavior/hid-controllers.md`: the reports of a HID device go through the same
    /// mapping as the messages of a MIDI input.
    #[test]
    fn reports_of_a_hid_device_become_actions() {
        let mut translator = Translator::new(mapping(
            "[[binding]]
hid = \"bit 1 0 3\"
command = \"deck.play_pause\"
deck = \"a\"

             [[binding]]
hid = \"byte 1 1\"
command = \"mixer.crossfader.set\"
             param = \"position\"
",
        ));
        assert_eq!(
            translator.report_actions(&[1, 0b1000, 0]),
            [Action::Engine(Command::DeckPlayPause { deck: DeckId::A })]
        );
        assert_eq!(
            translator.report_actions(&[1, 0b1000, 255]),
            [Action::Engine(Command::MixerCrossfaderSet {
                position: 1.0
            })]
        );
        // A report of another ID, and a MIDI message, act on none of the bindings.
        assert!(translator.report_actions(&[2, 0, 0]).is_empty());
        assert!(translator.actions(&[0x90, 36, 100]).is_empty());
    }

    #[test]
    fn a_mapping_file_too_large_is_refused_before_it_is_read_whole() {
        let folder = std::env::temp_dir().join(format!("platter-midi-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let large = folder.join("large.toml");
        std::fs::write(&large, "#".repeat(MAX_FILE_BYTES + 10)).unwrap();
        assert_eq!(
            read(&large).unwrap_err(),
            Problem::Mapping(MappingError::TooLarge)
        );
        let good = folder.join("good.toml");
        std::fs::write(
            &good,
            "[[binding]]\nmidi = \"note 1 36\"\ncommand = \"deck.play_pause\"\ndeck = \"a\"\n",
        )
        .unwrap();
        assert_eq!(read(&good).unwrap().len(), 1);
        assert!(matches!(
            read(&folder.join("missing.toml")),
            Err(Problem::Read(_))
        ));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn lost_messages_are_reported_when_they_grow_and_not_too_often() {
        let start = Instant::now();
        let mut report = LossReport::default();
        assert_eq!(report.due(0, 0, start), None);
        assert_eq!(report.due(3, 0, start), Some((3, 0)));
        assert_eq!(report.due(5, 1, start + Duration::from_secs(1)), None);
        assert_eq!(report.due(5, 1, start + REPORT_EVERY), Some((5, 1)));
        assert_eq!(report.due(5, 1, start + REPORT_EVERY * 3), None);
    }
}
