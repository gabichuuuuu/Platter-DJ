//! A remix set as a folder of files: its samples and a manifest, `remix-set.toml`, that says
//! how each cell plays. Behaviour note: `docs/behavior/remix-deck.md`, *Remix sets*; the format
//! is `docs/decisions/0051-remix-set-files.md`.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use platter_core::Bpm;
use platter_library::{MAX_NAME_CHARS, REMIX_CELLS, REMIX_SLOTS, RemixSet, RemixSetCell};

/// The name of the manifest in the folder of a set.
pub const MANIFEST: &str = "remix-set.toml";
/// What the manifest says it is, and the version of its fields this code reads and writes.
const FORMAT: &str = "platter-remix-set";
const VERSION: i64 = 1;
/// A manifest larger than this is not read: 64 cells take a few kilobytes.
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
/// Folders with the same name an export tries before it gives up.
const MAX_FOLDER_NAMES: usize = 100;
/// The gain and the pitch a cell takes, as the engine bounds them.
const MAX_GAIN_DB: f64 = 12.0;
const MAX_SEMITONES: f64 = 12.0;
/// Milliseconds the grid of a cell moves by either way: `platter_engine::MAX_CELL_GRID_MS`.
const MAX_GRID_MS: f64 = 1000.0;

/// Why a set could not be written or read.
#[derive(Debug, PartialEq, Eq)]
pub enum SetFileError {
    /// The folder or a file could not be written or read.
    Io,
    /// The manifest is missing, too large, not TOML, of another format or version, or has no
    /// valid name.
    Manifest,
}

/// A set written into a folder: the name of the folder and how many cells went with it.
#[derive(Debug, PartialEq, Eq)]
pub struct Exported {
    pub folder: String,
    pub cells: usize,
    /// Cells whose sample could not be copied, left out of the manifest.
    pub skipped: usize,
}

/// A set read from a folder: its name, its cells with the files in that folder, and the cells
/// of the manifest left out.
#[derive(Debug, PartialEq)]
pub struct Imported {
    pub name: String,
    pub cells: Vec<RemixSetCell>,
    pub skipped: usize,
}

/// Writes `set` into a new folder inside `folder`, named after the set: each sample copied
/// beside the manifest, named after its place in the grid and its own file name.
pub fn export(set: &RemixSet, folder: &Path) -> Result<Exported, SetFileError> {
    let base = folder_name_of(&set.name);
    let (name, target) = (1..=MAX_FOLDER_NAMES)
        .map(|attempt| {
            if attempt == 1 {
                base.clone()
            } else {
                format!("{base} ({attempt})")
            }
        })
        .find_map(|name| {
            let target = folder.join(&name);
            match std::fs::create_dir(&target) {
                Ok(()) => Some(Ok((name, target))),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => None,
                Err(_) => Some(Err(SetFileError::Io)),
            }
        })
        .ok_or(SetFileError::Io)??;
    let mut cells = Vec::new();
    let mut skipped = 0;
    for cell in &set.cells {
        let Some(own) = cell.path.file_name().and_then(|name| name.to_str()) else {
            skipped += 1;
            continue;
        };
        let file = format!("{}-{} {own}", cell.slot + 1, cell.cell + 1);
        if std::fs::copy(&cell.path, target.join(&file)).is_err() {
            skipped += 1;
            continue;
        }
        cells.push(cell_table(cell, &file));
    }
    let mut root = toml::Table::new();
    root.insert("format".to_owned(), toml::Value::String(FORMAT.to_owned()));
    root.insert("version".to_owned(), toml::Value::Integer(VERSION));
    root.insert("name".to_owned(), toml::Value::String(set.name.clone()));
    let count = cells.len();
    root.insert(
        "cell".to_owned(),
        toml::Value::Array(cells.into_iter().map(toml::Value::Table).collect()),
    );
    std::fs::write(target.join(MANIFEST), root.to_string()).map_err(|_| SetFileError::Io)?;
    Ok(Exported {
        folder: name,
        cells: count,
        skipped,
    })
}

/// Reads the set of `folder`. The manifest is untrusted: a cell outside the grid, twice, with
/// a file that is not a plain name in `folder` or is not there, or with a value of the wrong
/// type is left out and counted; a gain and a pitch are brought into their range, and a tempo
/// outside the range of tempos plays the cell at its own speed.
pub fn import(folder: &Path) -> Result<Imported, SetFileError> {
    let mut text = String::new();
    std::fs::File::open(folder.join(MANIFEST))
        .map_err(|_| SetFileError::Manifest)?
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| SetFileError::Manifest)?;
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(SetFileError::Manifest);
    }
    let root: toml::Table = text.parse().map_err(|_| SetFileError::Manifest)?;
    let format = root.get("format").and_then(toml::Value::as_str);
    let version = root.get("version").and_then(toml::Value::as_integer);
    if format != Some(FORMAT) || version != Some(VERSION) {
        return Err(SetFileError::Manifest);
    }
    let name = root
        .get("name")
        .and_then(toml::Value::as_str)
        .map(str::trim)
        .filter(|name| (1..=MAX_NAME_CHARS).contains(&name.chars().count()))
        .ok_or(SetFileError::Manifest)?
        .to_owned();
    let listed = match root.get("cell") {
        None => &[][..],
        Some(toml::Value::Array(listed)) => listed.as_slice(),
        Some(_) => return Err(SetFileError::Manifest),
    };
    let mut taken = [[false; REMIX_CELLS]; REMIX_SLOTS];
    let mut cells = Vec::new();
    let mut skipped = 0;
    for entry in listed {
        let cell = entry
            .as_table()
            .and_then(|table| read_cell(table, folder))
            .filter(|cell| !taken[cell.slot][cell.cell]);
        match cell {
            Some(cell) => {
                taken[cell.slot][cell.cell] = true;
                cells.push(cell);
            }
            None => skipped += 1,
        }
    }
    Ok(Imported {
        name,
        cells,
        skipped,
    })
}

fn cell_table(cell: &RemixSetCell, file: &str) -> toml::Table {
    let mut table = toml::Table::new();
    let mut put = |key: &str, value| {
        table.insert(key.to_owned(), value);
    };
    put("slot", toml::Value::Integer(cell.slot as i64 + 1));
    put("cell", toml::Value::Integer(cell.cell as i64 + 1));
    put("file", toml::Value::String(file.to_owned()));
    let mode = if cell.one_shot { "one_shot" } else { "loop" };
    put("mode", toml::Value::String(mode.to_owned()));
    if let Some(bpm) = cell.bpm.filter(|bpm| bpm.is_finite()) {
        put("bpm", toml::Value::Float(bpm));
    }
    put("gain_db", toml::Value::Float(finite(cell.gain_db)));
    let trigger = if cell.gate { "gate" } else { "latch" };
    put("trigger", toml::Value::String(trigger.to_owned()));
    let play = if cell.reverse { "reverse" } else { "forward" };
    put("play", toml::Value::String(play.to_owned()));
    put("semitones", toml::Value::Float(finite(cell.pitch)));
    put("grid_ms", toml::Value::Float(finite(cell.grid_ms)));
    table
}

/// A cell of the manifest, or `None` when it cannot be taken.
fn read_cell(table: &toml::Table, folder: &Path) -> Option<RemixSetCell> {
    let place = |key: &str, count: usize| {
        let number = table.get(key)?.as_integer()?;
        let index = usize::try_from(number).ok()?.checked_sub(1)?;
        (index < count).then_some(index)
    };
    let slot = place("slot", REMIX_SLOTS)?;
    let cell = place("cell", REMIX_CELLS)?;
    let file = table.get("file")?.as_str()?;
    let path = plain_file(folder, file)?;
    let choice = |key: &str, off: &str, on: &str| match table.get(key) {
        None => Some(false),
        Some(value) => match value.as_str()? {
            text if text == off => Some(false),
            text if text == on => Some(true),
            _ => None,
        },
    };
    let one_shot = choice("mode", "loop", "one_shot")?;
    let gate = choice("trigger", "latch", "gate")?;
    let reverse = choice("play", "forward", "reverse")?;
    let number = |key: &str| match table.get(key) {
        None => Some(None),
        Some(toml::Value::Float(value)) => Some(Some(*value)),
        Some(toml::Value::Integer(value)) => Some(Some(*value as f64)),
        Some(_) => None,
    };
    let bpm = number("bpm")?
        .and_then(|bpm| Bpm::new(bpm).ok())
        .map(Bpm::value);
    let gain_db = finite(number("gain_db")?.unwrap_or(0.0)).clamp(-MAX_GAIN_DB, MAX_GAIN_DB);
    let pitch = finite(number("semitones")?.unwrap_or(0.0))
        .clamp(-MAX_SEMITONES, MAX_SEMITONES)
        .round();
    // Absent in a manifest of version 1 written before the grid of a cell could move.
    let grid_ms = finite(number("grid_ms")?.unwrap_or(0.0)).clamp(-MAX_GRID_MS, MAX_GRID_MS);
    Some(RemixSetCell {
        slot,
        cell,
        path,
        one_shot,
        bpm,
        gain_db,
        gate,
        reverse,
        pitch,
        grid_ms,
    })
}

/// `file` in `folder` when it is a plain file name there, not a path that leads elsewhere.
fn plain_file(folder: &Path, file: &str) -> Option<PathBuf> {
    let mut components = Path::new(file).components();
    let only = components.next()?;
    if components.next().is_some() || !matches!(only, Component::Normal(_)) {
        return None;
    }
    let path = folder.join(file);
    path.is_file().then_some(path)
}

fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// The name of a set as a folder name: the characters a file system refuses become `_`.
fn folder_name_of(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|character| {
            if character.is_control() || r#"<>:"/\|?*"#.contains(character) {
                '_'
            } else {
                character
            }
        })
        .collect();
    let clean = clean.trim_matches(|character: char| character == ' ' || character == '.');
    if clean.is_empty() {
        "Remix set".to_owned()
    } else {
        clean.to_owned()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::{Exported, MANIFEST, SetFileError, export, import};
    use platter_library::{RemixSet, RemixSetCell, RemixSetId, Timestamp};
    use std::path::PathBuf;

    fn place(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join("platter-set-files")
            .join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cell(slot: usize, cell: usize, path: PathBuf) -> RemixSetCell {
        RemixSetCell {
            slot,
            cell,
            path,
            one_shot: true,
            bpm: Some(124.0),
            gain_db: -3.0,
            gate: true,
            reverse: true,
            pitch: -5.0,
            grid_ms: 12.5,
        }
    }

    #[test]
    fn a_set_written_to_a_folder_is_read_back_with_its_samples_there() {
        let root = place("round-trip");
        let samples = root.join("samples");
        std::fs::create_dir_all(&samples).unwrap();
        std::fs::write(samples.join("kick.wav"), b"kick").unwrap();
        let set = RemixSet {
            id: RemixSetId::new(1),
            name: "Peak: tools".to_owned(),
            saved: Timestamp(0),
            cells: vec![
                cell(3, 15, samples.join("kick.wav")),
                cell(0, 0, samples.join("gone.wav")),
            ],
        };
        let out = root.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let exported = export(&set, &out).unwrap();
        assert_eq!(
            exported,
            Exported {
                folder: "Peak_ tools".to_owned(),
                cells: 1,
                skipped: 1
            }
        );
        // A second export does not write over the first.
        assert_eq!(export(&set, &out).unwrap().folder, "Peak_ tools (2)");
        let folder = out.join("Peak_ tools");
        let file = folder.join("4-16 kick.wav");
        assert_eq!(std::fs::read(&file).unwrap(), b"kick");
        let imported = import(&folder).unwrap();
        assert_eq!(imported.name, "Peak: tools");
        assert_eq!(imported.cells, [cell(3, 15, file)]);
        assert_eq!(imported.skipped, 0);
    }

    #[test]
    fn a_manifest_is_untrusted_input() {
        let folder = place("untrusted");
        std::fs::write(folder.join("a.wav"), b"a").unwrap();
        let write = |text: &str| std::fs::write(folder.join(MANIFEST), text).unwrap();
        let head = "format = \"platter-remix-set\"\nversion = 1\nname = \"Set\"\n";

        write(&format!(
            "{head}\
             [[cell]]\nslot = 1\ncell = 1\nfile = \"a.wav\"\ngain_db = 40.0\nsemitones = 6.6\nbpm = 9000.0\ngrid_ms = -4000\n\
             [[cell]]\nslot = 1\ncell = 1\nfile = \"a.wav\"\n\
             [[cell]]\nslot = 5\ncell = 1\nfile = \"a.wav\"\n\
             [[cell]]\nslot = 1\ncell = 2\nfile = \"../a.wav\"\n\
             [[cell]]\nslot = 1\ncell = 3\nfile = \"missing.wav\"\n\
             [[cell]]\nslot = 1\ncell = 4\nfile = \"a.wav\"\nmode = \"sometimes\"\n\
             [[cell]]\nslot = 1\ncell = 5\nfile = \"a.wav\"\ngain_db = \"loud\"\n"
        ));
        let imported = import(&folder).unwrap();
        assert_eq!(imported.skipped, 6);
        let only = &imported.cells[0];
        assert_eq!((only.slot, only.cell), (0, 0));
        assert_eq!((only.gain_db, only.pitch, only.bpm), (12.0, 7.0, None));
        // A grid past its range is brought to its limit.
        assert_eq!(only.grid_ms, -1000.0);
        let absolute = folder.join("a.wav");
        write(&format!(
            "{head}[[cell]]\nslot = 1\ncell = 1\nfile = {:?}\n",
            absolute.to_str().unwrap()
        ));
        assert_eq!(import(&folder).unwrap().skipped, 1);

        for wrong in [
            "format = \"something else\"\nversion = 1\nname = \"Set\"\n",
            "format = \"platter-remix-set\"\nversion = 2\nname = \"Set\"\n",
            "format = \"platter-remix-set\"\nversion = 1\nname = \"  \"\n",
            "format = \"platter-remix-set\"\nversion = 1\nname = \"Set\"\ncell = 3\n",
            "not toml at all = = =",
        ] {
            write(wrong);
            assert_eq!(import(&folder), Err(SetFileError::Manifest), "{wrong}");
        }
        write(&format!("{head}# {}\n", "x".repeat(300 * 1024)));
        assert_eq!(import(&folder), Err(SetFileError::Manifest));
        assert_eq!(import(&folder.join("absent")), Err(SetFileError::Manifest));
    }
}
