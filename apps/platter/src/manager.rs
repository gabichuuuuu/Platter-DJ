//! The controller manager of the preferences: the mapping of a controller as an editable
//! document, the rows of its table, and the control a message names for learn mode.
//!
//! Behaviour note: `docs/behavior/controllers.md`, *The controller manager*.

use std::path::Path;

use platter_control::{MAX_FILE_BYTES, Mapping, Message};
use platter_core::DeckId;
use platter_engine::command::{CommandSpec, ParamKind};
use platter_ui_egui::model::{BindingRow, ControlType};

use crate::midi;

/// A mapping as the page edits it: the tables of its bindings, those waiting for Learn too,
/// and the rest of the file as it was, its lights among them, which the page does not edit.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    bindings: Vec<toml::Table>,
    rest: toml::Table,
}

impl Document {
    /// Reads the mapping file at `path`; a file that is not there is an empty mapping.
    pub fn read(path: &Path) -> Result<Self, String> {
        let source = match std::fs::read(path) {
            Ok(bytes) if bytes.len() > MAX_FILE_BYTES => {
                return Err(format!("larger than {MAX_FILE_BYTES} bytes"));
            }
            Ok(bytes) => String::from_utf8(bytes).map_err(|error| error.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.to_string()),
        };
        Self::parse(&source)
    }

    pub fn parse(source: &str) -> Result<Self, String> {
        let mut rest: toml::Table = source
            .parse()
            .map_err(|error: toml::de::Error| error.to_string())?;
        let bindings = match rest.remove("binding") {
            Some(toml::Value::Array(entries)) => entries
                .iter()
                .filter_map(|entry| entry.as_table().cloned())
                .collect(),
            _ => Vec::new(),
        };
        Ok(Self { bindings, rest })
    }

    /// The text of the mapping file: the bindings that have a control, and the rest of the
    /// file.
    pub fn to_text(&self) -> String {
        let learned: Vec<toml::Value> = self
            .bindings
            .iter()
            .filter(|binding| binding.contains_key("midi") || binding.contains_key("hid"))
            .cloned()
            .map(toml::Value::Table)
            .collect();
        let mut table = self.rest.clone();
        if !learned.is_empty() {
            table.insert("binding".to_owned(), toml::Value::Array(learned));
        }
        toml::to_string(&table).unwrap_or_default()
    }

    /// The mapping the file would hold, checked as the application checks mappings.
    pub fn mapping(&self) -> Result<Mapping, String> {
        let mapping = Mapping::parse(&self.to_text()).map_err(|error| error.to_string())?;
        midi::check(&mapping).map_err(|problem| problem.to_string())?;
        Ok(mapping)
    }

    /// Writes the mapping file, only when the mapping it holds is one the application uses.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        self.mapping()?;
        std::fs::write(path, self.to_text()).map_err(|error| error.to_string())
    }

    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    /// The rows of the table, in the order of the file.
    pub fn rows(&self) -> Vec<BindingRow> {
        self.bindings.iter().map(row_of).collect()
    }

    /// Gives the binding at `index` the control `midi`.
    pub fn learn(&mut self, index: usize, midi: &str) -> bool {
        let Some(binding) = self.bindings.get_mut(index) else {
            return false;
        };
        binding.insert("midi".to_owned(), toml::Value::String(midi.to_owned()));
        binding.remove("hid");
        true
    }

    /// Gives the binding at `index` the part of a HID report that changed: the byte, for a
    /// fader or an encoder, or the bit that went on, for a button. A change that turns no bit
    /// on names no button.
    pub fn learn_hid(&mut self, index: usize, change: HidChange) -> bool {
        let Some(binding) = self.bindings.get_mut(index) else {
            return false;
        };
        let moves = binding.contains_key("param")
            || matches!(
                binding.get("control").and_then(toml::Value::as_str),
                Some("fader" | "encoder")
            );
        let control = match (moves, change.rising) {
            (true, _) => format!("byte {} {}", change.report, change.byte),
            (false, Some(bit)) => format!("bit {} {} {bit}", change.report, change.byte),
            (false, None) => return false,
        };
        binding.insert("hid".to_owned(), toml::Value::String(control));
        binding.remove("midi");
        true
    }

    /// A copy of the binding at `index`, after it and without its control.
    pub fn duplicate(&mut self, index: usize) -> Option<usize> {
        let mut copy = self.bindings.get(index)?.clone();
        copy.remove("midi");
        copy.remove("hid");
        self.bindings.insert(index + 1, copy);
        Some(index + 1)
    }

    pub fn delete(&mut self, index: usize) -> bool {
        if index < self.bindings.len() {
            self.bindings.remove(index);
            true
        } else {
            false
        }
    }

    /// A new binding of `spec` on `deck`, at the end, waiting for its control: a button for a
    /// command whose only parameter is the deck, a fader over the range of its number
    /// otherwise.
    pub fn add(&mut self, spec: &CommandSpec, deck: DeckId) -> Option<usize> {
        let mut binding = toml::Table::new();
        binding.insert(
            "command".to_owned(),
            toml::Value::String(spec.id.to_owned()),
        );
        for param in spec.params {
            match param.kind {
                ParamKind::Deck => {
                    binding.insert(
                        "deck".to_owned(),
                        toml::Value::String(deck.letter().to_ascii_lowercase().to_string()),
                    );
                }
                ParamKind::Number { .. } => {
                    binding.insert(
                        "control".to_owned(),
                        toml::Value::String("fader".to_owned()),
                    );
                    binding.insert(
                        "param".to_owned(),
                        toml::Value::String(param.name.to_owned()),
                    );
                }
                _ => return None,
            }
        }
        self.bindings.push(binding);
        Some(self.bindings.len() - 1)
    }
}

/// The row of the table for one binding of a mapping.
fn row_of(binding: &toml::Table) -> BindingRow {
    let text = |key: &str| binding.get(key).and_then(toml::Value::as_str);
    let integer = |key: &str| {
        binding
            .get(key)
            .and_then(toml::Value::as_integer)
            .and_then(|value| u8::try_from(value).ok())
    };
    let hold = binding
        .get("hold")
        .and_then(toml::Value::as_bool)
        .unwrap_or(false);
    let midi = text("midi").or_else(|| text("hid")).map(str::to_owned);
    let control = match text("control") {
        Some("encoder") => ControlType::Encoder,
        Some("fader") => ControlType::Fader,
        Some("button") => button(hold),
        // A control change is a fader unless it says otherwise, and so are the pitch bend and
        // a byte or a word of a HID report.
        _ if midi.as_deref().is_some_and(|midi| {
            ["cc", "pitch", "byte", "word"]
                .iter()
                .any(|kind| midi.starts_with(kind))
        }) =>
        {
            ControlType::Fader
        }
        _ => button(hold),
    };
    let when = binding
        .get("when")
        .and_then(toml::Value::as_array)
        .map(|conditions| {
            conditions
                .iter()
                .filter_map(|condition| {
                    let (modifier, value) = condition.as_str()?.split_once('=')?;
                    Some((modifier.trim().parse().ok()?, value.trim().parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    BindingRow {
        command: text("command").map(str::to_owned),
        deck: text("deck").and_then(|deck| DeckId::parse(deck).ok()),
        control,
        when,
        sets: integer("modifier").zip(integer("value")),
        midi,
    }
}

fn button(hold: bool) -> ControlType {
    if hold {
        ControlType::ButtonHeld
    } else {
        ControlType::Button
    }
}

/// What changed in an input report of a HID device, for learn mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidChange {
    /// The report ID: the first byte of the report.
    pub report: u8,
    /// The first byte that changed, counted from 0 after the ID.
    pub byte: usize,
    /// The lowest bit of that byte that went on, if one did.
    pub rising: Option<u8>,
}

/// The control a report names for learn mode, against the last report with the same ID:
/// `docs/behavior/hid-controllers.md`, *Learn*. `None` when nothing after the ID changed.
pub fn learned_hid(previous: &[u8], report: &[u8]) -> Option<HidChange> {
    let (&id, data) = report.split_first()?;
    let before = previous.get(1..).unwrap_or_default();
    let (byte, (&now, was)) = data
        .iter()
        .zip(before.iter().copied().chain(std::iter::repeat(0)))
        .enumerate()
        .find(|(_, (now, was))| **now != *was)?;
    let on = now & !was;
    Some(HidChange {
        report: id,
        byte,
        rising: (on != 0).then(|| on.trailing_zeros() as u8),
    })
}

/// What learn mode found: a control of a MIDI message, as a mapping names it, or a change in
/// a HID report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Learned {
    Midi(String),
    Hid(HidChange),
}

/// The control a message comes from, as a mapping names it, for learn mode: a note going
/// down, a control change or a pitch bend. A note coming up names nothing.
pub fn learned(bytes: &[u8]) -> Option<String> {
    match Message::parse(bytes)? {
        Message::NoteOn {
            channel,
            note,
            velocity,
        } if velocity > 0 => Some(format!("note {} {note}", channel + 1)),
        Message::ControlChange {
            channel, number, ..
        } => Some(format!("cc {} {number}", channel + 1)),
        Message::PitchBend { channel, .. } => Some(format!("pitch {}", channel + 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use platter_engine::command::SPECS;

    use super::*;

    const SOURCE: &str = r#"
[[binding]]
midi = "note 1 36"
command = "deck.play_pause"
deck = "a"

[[binding]]
midi = "cc 1 7"
command = "mixer.fader.set"
deck = "a"
param = "position"

[[binding]]
midi = "note 1 40"
modifier = 1
value = 1
hold = true

[[binding]]
midi = "cc 1 20"
command = "deck.beatjump"
deck = "a"
control = "encoder"
up = { direction = "forward" }
down = { direction = "back" }
when = ["1 = 1"]
"#;

    fn spec(id: &str) -> &'static CommandSpec {
        SPECS.iter().find(|spec| spec.id == id).unwrap()
    }

    #[test]
    fn the_rows_say_what_each_binding_is() {
        let document = Document::parse(SOURCE).unwrap();
        let rows = document.rows();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].command.as_deref(), Some("deck.play_pause"));
        assert_eq!(rows[0].deck, Some(DeckId::A));
        assert_eq!(rows[0].control, ControlType::Button);
        assert_eq!(rows[1].control, ControlType::Fader);
        assert_eq!(rows[2].command, None);
        assert_eq!(rows[2].sets, Some((1, 1)));
        assert_eq!(rows[2].control, ControlType::ButtonHeld);
        assert_eq!(rows[3].control, ControlType::Encoder);
        assert_eq!(rows[3].when, [(1, 1)]);
        assert_eq!(rows[3].midi.as_deref(), Some("cc 1 20"));
    }

    /// `docs/behavior/hid-controllers.md`, *Learn*.
    #[test]
    fn a_hid_report_names_the_bit_that_went_on_or_the_byte_that_moved() {
        assert_eq!(
            learned_hid(&[1, 0, 0b0001, 7], &[1, 0, 0b1001, 9]),
            Some(HidChange {
                report: 1,
                byte: 1,
                rising: Some(3)
            })
        );
        // A bit that went off turns none on; a report as it was names nothing.
        assert_eq!(
            learned_hid(&[2, 0b100], &[2, 0]).map(|change| change.rising),
            Some(None)
        );
        assert_eq!(learned_hid(&[2, 5, 6], &[2, 5, 6]), None);
        // A longer report than the last one counts the new bytes from zero.
        assert_eq!(
            learned_hid(&[3], &[3, 0, 4]).map(|change| change.byte),
            Some(1)
        );
        let mut document = Document::default();
        let button = document.add(spec("deck.play_pause"), DeckId::B).unwrap();
        let fader = document
            .add(spec("mixer.crossfader.set"), DeckId::A)
            .unwrap();
        let moved = HidChange {
            report: 1,
            byte: 4,
            rising: None,
        };
        assert!(!document.learn_hid(button, moved));
        assert!(document.learn_hid(
            button,
            HidChange {
                rising: Some(2),
                ..moved
            }
        ));
        assert!(document.learn_hid(fader, moved));
        let rows = document.rows();
        assert_eq!(rows[button].midi.as_deref(), Some("bit 1 4 2"));
        assert_eq!(rows[fader].midi.as_deref(), Some("byte 1 4"));
        assert_eq!(rows[fader].control, ControlType::Fader);
        // The file keeps them, and the mapping reads them.
        let text = document.to_text();
        assert!(text.contains("hid = \"bit 1 4 2\""), "{text}");
        assert!(document.mapping().is_ok());
        // A MIDI control learned after takes the place of the HID one.
        assert!(document.learn(button, "note 1 36"));
        assert!(!document.to_text().contains("bit 1 4 2"));
    }

    #[test]
    fn edits_are_written_only_once_a_binding_has_its_control() {
        let mut document = Document::parse(SOURCE).unwrap();
        // A new button waits for Learn: the file does not hold it yet.
        let added = document.add(spec("deck.sync.toggle"), DeckId::B).unwrap();
        assert_eq!(added, 4);
        assert_eq!(document.rows()[4].midi, None);
        assert_eq!(document.rows()[4].deck, Some(DeckId::B));
        assert_eq!(Document::parse(&document.to_text()).unwrap().len(), 4);
        assert!(document.learn(added, "note 2 50"));
        let written = Document::parse(&document.to_text()).unwrap();
        assert_eq!(written.len(), 5);
        assert_eq!(written.rows()[4].midi.as_deref(), Some("note 2 50"));
        assert!(
            document.mapping().is_ok(),
            "{:?}
{}",
            document.mapping(),
            document.to_text()
        );

        // A fader takes the number of its command as its parameter.
        let fader = document
            .add(spec("mixer.crossfader.set"), DeckId::A)
            .unwrap();
        assert_eq!(document.rows()[fader].control, ControlType::Fader);
        document.learn(fader, "cc 1 8");
        assert!(document.mapping().is_ok(), "{:?}", document.mapping());

        // A copy goes after its original, without a control; Delete removes a row.
        let copy = document.duplicate(0).unwrap();
        assert_eq!(copy, 1);
        assert_eq!(document.rows()[1].midi, None);
        assert_eq!(
            document.rows()[1].command.as_deref(),
            Some("deck.play_pause")
        );
        assert!(document.delete(1));
        assert!(!document.delete(99));
        assert_eq!(document.duplicate(99), None);
    }

    /// `docs/behavior/hid-controllers.md`, *Lights*: the page edits the bindings and keeps the
    /// lights and the output reports of the file.
    #[test]
    fn the_lights_of_a_file_outlast_its_edits_and_learn() {
        let source = "[[hid_report]]\nreport = 128\nlength = 2\n\n[[light]]\n\
                      hid = \"bit 128 0 0\"\nstate = \"deck.playing\"\ndeck = \"a\"\n\n\
                      [[binding]]\nhid = \"bit 1 0 3\"\ncommand = \"deck.play_pause\"\n\
                      deck = \"a\"\n";
        let mut document = Document::parse(source).unwrap();
        let added = document.add(spec("deck.sync.toggle"), DeckId::B).unwrap();
        assert!(document.learn_hid(
            added,
            HidChange {
                report: 1,
                byte: 0,
                rising: Some(4),
            }
        ));
        assert!(document.delete(0));
        let mapping = document.mapping().unwrap();
        assert_eq!(mapping.len(), 1);
        assert_eq!(mapping.lights().len(), 1);
        let again = Document::parse(&document.to_text()).unwrap();
        assert_eq!(again.mapping().unwrap().lights().len(), 1);
        assert_eq!(again, document);
    }

    #[test]
    fn a_command_with_other_parameters_cannot_be_added() {
        let mut document = Document::default();
        assert_eq!(document.add(spec("deck.load"), DeckId::A), None);
        assert_eq!(document.len(), 0);
    }

    #[test]
    fn a_mapping_with_a_mistake_is_not_written() {
        let folder = std::env::temp_dir()
            .join("platter-app-tests")
            .join(format!("manager-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("mapping.toml");
        std::fs::write(&path, SOURCE).unwrap();
        let mut document = Document::read(&path).unwrap();
        // A tempo out of the range of its command.
        document.learn(0, "note 1 36");
        document.bindings[0].insert(
            "command".to_owned(),
            toml::Value::String("deck.tempo.set".to_owned()),
        );
        document.bindings[0].insert("ratio".to_owned(), toml::Value::Float(9.0));
        assert!(document.write(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SOURCE);
        // A file that is not there is an empty mapping.
        assert_eq!(Document::read(&folder.join("none.toml")).unwrap().len(), 0);
    }

    #[test]
    fn learn_takes_the_control_a_message_comes_from() {
        assert_eq!(learned(&[0x90, 36, 100]).as_deref(), Some("note 1 36"));
        assert_eq!(learned(&[0x91, 36, 0]), None);
        assert_eq!(learned(&[0x80, 36, 0]), None);
        assert_eq!(learned(&[0xB2, 14, 64]).as_deref(), Some("cc 3 14"));
        assert_eq!(learned(&[0xE0, 0, 64]).as_deref(), Some("pitch 1"));
        assert_eq!(learned(&[0xF8]), None);
    }
}
