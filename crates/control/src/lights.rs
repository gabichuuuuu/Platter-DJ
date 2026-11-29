//! The lights of a HID device: output reports a mapping declares and the bits and bytes in
//! them that follow a state of Platter. Behaviour note: `docs/behavior/hid-controllers.md`,
//! *Lights*; design: `docs/decisions/0052-hid-lights.md`.

use std::fmt;

use crate::file::{MappingError, read_hid};
use crate::{Control, HidControl, HidPart, MAX_REPORT_BYTES};

/// Most output reports one mapping declares.
pub const MAX_HID_REPORTS: usize = 16;
/// Most lights in one mapping.
pub const MAX_LIGHTS: usize = 1024;
/// Decks a light may name, `a` to `d`.
pub const LIGHT_DECKS: usize = 4;
/// Hotcue slots a light may name, 1 to 8.
const HOTCUES: u8 = 8;

/// An output report of the device: its ID, 0 for a device that numbers none, and the number of
/// bytes after the ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HidReport {
    pub report: u8,
    pub length: usize,
}

/// A state of Platter a light can follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightState {
    Loaded,
    Playing,
    Sync,
    KeyLock,
    /// A loop is set and plays.
    Loop,
    Flux,
    Reverse,
    /// The beat tick of the deck, on for a moment at each beat.
    Beat,
    PreListen,
    /// The deck is the tempo master.
    Master,
    /// A cue is kept in the hotcue slot, 1 to 8.
    Hotcue(u8),
    Quantize,
    Snap,
}

/// What a light follows: a state, of a deck (0 for `a`) for the states of a deck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LightSource {
    pub state: LightState,
    pub deck: Option<usize>,
}

/// A bit or a byte of an output report that follows a state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Light {
    pub source: LightSource,
    place: HidControl,
    /// The values a byte takes when the state holds and when it does not.
    on: u8,
    off: u8,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LightProblem {
    NotATable,
    /// `hid` is missing or is not a bit or a byte of a report.
    BadHid(String),
    BadState(String),
    /// A state of a deck without `deck`, or `deck` on a state that has none.
    BadDeck,
    /// `slot` missing or not from 1 to 8 on `deck.hotcue`, or given to another state.
    BadSlot,
    /// A key whose value has the wrong type or is out of its range.
    BadValue(String),
    /// A key a light or a report does not take.
    Unknown(String),
    /// The report of a light is not declared under `hid_report`.
    Undeclared(u8),
    /// The byte of a light is past the length of its report.
    OutsideReport,
    /// Two lights on the same bit, or a byte light and another light on the same byte.
    SamePlace,
    /// A report declared twice.
    Twice(u8),
    /// The list is not a list of tables, or too long.
    BadList,
}

impl fmt::Display for LightProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotATable => f.write_str("it is not a table"),
            Self::BadHid(text) => write!(f, "`{text}` is not a bit or a byte of a HID report"),
            Self::BadState(text) => write!(f, "`{text}` is not a state a light can follow"),
            Self::BadDeck => f.write_str(
                "a state of a deck needs `deck`, a to d, and the other states take none",
            ),
            Self::BadSlot => {
                write!(
                    f,
                    "`deck.hotcue` needs `slot`, 1 to {HOTCUES}, and only it takes one"
                )
            }
            Self::BadValue(name) => write!(f, "`{name}` has a value of the wrong kind or size"),
            Self::Unknown(name) => write!(f, "`{name}` does not apply here"),
            Self::Undeclared(report) => {
                write!(f, "report {report} is not declared under `hid_report`")
            }
            Self::OutsideReport => f.write_str("its byte is past the length of its report"),
            Self::SamePlace => f.write_str("another light uses the same bit or byte"),
            Self::Twice(report) => write!(f, "report {report} is declared twice"),
            Self::BadList => write!(
                f,
                "it must be a list of tables, at most {MAX_HID_REPORTS} reports and \
                 {MAX_LIGHTS} lights"
            ),
        }
    }
}

const DECK_STATES: [(&str, LightState); 10] = [
    ("deck.loaded", LightState::Loaded),
    ("deck.playing", LightState::Playing),
    ("deck.sync", LightState::Sync),
    ("deck.key_lock", LightState::KeyLock),
    ("deck.loop", LightState::Loop),
    ("deck.flux", LightState::Flux),
    ("deck.reverse", LightState::Reverse),
    ("deck.beat", LightState::Beat),
    ("deck.pre_listen", LightState::PreListen),
    ("deck.master", LightState::Master),
];
const CLOCK_STATES: [(&str, LightState); 2] = [
    ("clock.quantize", LightState::Quantize),
    ("clock.snap", LightState::Snap),
];
const LIGHT_KEYS: [&str; 6] = ["hid", "state", "deck", "slot", "on", "off"];

fn list<'a>(
    root: &'a toml::Table,
    key: &str,
    most: usize,
) -> Result<&'a [toml::Value], LightProblem> {
    match root.get(key) {
        None => Ok(&[]),
        Some(toml::Value::Array(list)) if list.len() <= most => Ok(list),
        Some(_) => Err(LightProblem::BadList),
    }
}

/// The output reports and the lights of a mapping file.
pub(crate) fn parse(root: &toml::Table) -> Result<(Vec<HidReport>, Vec<Light>), MappingError> {
    let reports = list(root, "hid_report", MAX_HID_REPORTS)
        .map_err(|problem| MappingError::HidReport { number: 1, problem })?;
    let mut declared: Vec<HidReport> = Vec::with_capacity(reports.len());
    for (index, value) in reports.iter().enumerate() {
        let report = read_report(value).and_then(|report| {
            if declared.iter().any(|kept| kept.report == report.report) {
                Err(LightProblem::Twice(report.report))
            } else {
                Ok(report)
            }
        });
        declared.push(report.map_err(|problem| MappingError::HidReport {
            number: index + 1,
            problem,
        })?);
    }
    let entries = list(root, "light", MAX_LIGHTS)
        .map_err(|problem| MappingError::Light { number: 1, problem })?;
    let mut lights: Vec<Light> = Vec::with_capacity(entries.len());
    for (index, value) in entries.iter().enumerate() {
        let light = read_light(value)
            .and_then(|light| fits(light, &declared, &lights).map(|()| light))
            .map_err(|problem| MappingError::Light {
                number: index + 1,
                problem,
            })?;
        lights.push(light);
    }
    Ok((declared, lights))
}

fn integer(table: &toml::Table, key: &str, top: usize) -> Result<Option<usize>, LightProblem> {
    match table.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_integer()
            .and_then(|number| usize::try_from(number).ok())
            .filter(|number| *number <= top)
            .map(Some)
            .ok_or_else(|| LightProblem::BadValue(key.to_owned())),
    }
}

fn read_report(value: &toml::Value) -> Result<HidReport, LightProblem> {
    let table = value.as_table().ok_or(LightProblem::NotATable)?;
    if let Some(key) = table
        .keys()
        .find(|key| !["report", "length"].contains(&key.as_str()))
    {
        return Err(LightProblem::Unknown(key.clone()));
    }
    let report = integer(table, "report", usize::from(u8::MAX))?
        .ok_or_else(|| LightProblem::BadValue("report".to_owned()))?;
    // The ID goes before the bytes, so they fit in the longest report with it.
    let length = integer(table, "length", MAX_REPORT_BYTES - 1)?
        .filter(|length| *length > 0)
        .ok_or_else(|| LightProblem::BadValue("length".to_owned()))?;
    Ok(HidReport {
        report: u8::try_from(report).map_err(|_| LightProblem::BadValue("report".to_owned()))?,
        length,
    })
}

fn read_light(value: &toml::Value) -> Result<Light, LightProblem> {
    let table = value.as_table().ok_or(LightProblem::NotATable)?;
    if let Some(key) = table.keys().find(|key| !LIGHT_KEYS.contains(&key.as_str())) {
        return Err(LightProblem::Unknown(key.clone()));
    }
    let text = |key: &str| match table.get(key) {
        None => Ok(None),
        Some(toml::Value::String(text)) => Ok(Some(text.as_str())),
        Some(_) => Err(LightProblem::BadValue(key.to_owned())),
    };
    let hid = text("hid")?.unwrap_or_default();
    let place = match read_hid(hid) {
        Some(Control::Hid(place)) if !matches!(place.part, HidPart::Word) => place,
        _ => return Err(LightProblem::BadHid(hid.to_owned())),
    };
    let name = text("state")?.unwrap_or_default();
    let deck_state = DECK_STATES
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, s)| *s);
    let clock_state = CLOCK_STATES
        .iter()
        .find(|(id, _)| *id == name)
        .map(|(_, s)| *s);
    let slot = integer(table, "slot", usize::from(HOTCUES))?;
    let state = match (name, deck_state.or(clock_state), slot) {
        ("deck.hotcue", _, Some(slot)) if slot > 0 => {
            LightState::Hotcue(u8::try_from(slot).map_err(|_| LightProblem::BadSlot)?)
        }
        ("deck.hotcue", _, _) | (_, Some(_), Some(_)) => return Err(LightProblem::BadSlot),
        (_, Some(state), None) => state,
        (_, None, _) => return Err(LightProblem::BadState(name.to_owned())),
    };
    let of_deck = name.starts_with("deck.");
    let deck = match (text("deck")?, of_deck) {
        (Some(letter), true) => Some(
            ["a", "b", "c", "d"]
                .iter()
                .position(|deck| letter.eq_ignore_ascii_case(deck))
                .ok_or(LightProblem::BadDeck)?,
        ),
        (None, false) => None,
        _ => return Err(LightProblem::BadDeck),
    };
    let value = |key: &str, default: u8| -> Result<u8, LightProblem> {
        match (integer(table, key, usize::from(u8::MAX))?, place.part) {
            (None, _) => Ok(default),
            (Some(value), HidPart::Byte) => {
                u8::try_from(value).map_err(|_| LightProblem::BadValue(key.to_owned()))
            }
            // A bit is on or off; it takes no value.
            (Some(_), _) => Err(LightProblem::Unknown(key.to_owned())),
        }
    };
    Ok(Light {
        source: LightSource { state, deck },
        place,
        on: value("on", u8::MAX)?,
        off: value("off", 0)?,
    })
}

/// Whether `light` fits in its declared report without meeting a light already read.
fn fits(light: Light, reports: &[HidReport], lights: &[Light]) -> Result<(), LightProblem> {
    let report = reports
        .iter()
        .find(|report| report.report == light.place.report)
        .ok_or(LightProblem::Undeclared(light.place.report))?;
    if light.place.byte >= report.length {
        return Err(LightProblem::OutsideReport);
    }
    let meets = lights.iter().any(|other| {
        other.place.report == light.place.report
            && other.place.byte == light.place.byte
            && (other.place.part == light.place.part
                || other.place.part == HidPart::Byte
                || light.place.part == HidPart::Byte)
    });
    if meets {
        return Err(LightProblem::SamePlace);
    }
    Ok(())
}

pub(crate) fn reports(
    declared: &[HidReport],
    lights: &[Light],
    lit: impl Fn(&LightSource) -> bool,
) -> Vec<Vec<u8>> {
    declared
        .iter()
        .map(|report| {
            let mut bytes = vec![0; report.length + 1];
            if let Some(first) = bytes.first_mut() {
                *first = report.report;
            }
            for light in lights
                .iter()
                .filter(|light| light.place.report == report.report)
            {
                let on = lit(&light.source);
                // `fits` keeps the byte inside the report; the ID is the first byte.
                let Some(byte) = bytes.get_mut(light.place.byte + 1) else {
                    continue;
                };
                match light.place.part {
                    HidPart::Bit(bit) if on => *byte |= 1 << bit,
                    HidPart::Bit(_) => {}
                    _ => *byte = if on { light.on } else { light.off },
                }
            }
            bytes
        })
        .collect()
}
