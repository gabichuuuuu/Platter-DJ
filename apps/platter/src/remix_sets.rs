//! What a remix set keeps of a remix deck and the commands that give it back:
//! `docs/behavior/remix-deck.md`, *Remix sets*.

use std::time::{Duration, Instant};

use platter_core::{Bpm, DeckId};
use platter_engine::{
    CellId, CellMode, CellRestore, Command, DeckKind, MAX_CELL_GAIN_DB, MAX_CELL_GRID_MS,
    MAX_CELL_PITCH, RemixSnapshot,
};
use platter_library::{REMIX_CELLS, REMIX_SLOTS, RemixSet, RemixSetCell};

/// The cells of a deck a set keeps, and how many it leaves out.
#[derive(Debug, Default, PartialEq)]
pub struct Kept {
    pub cells: Vec<RemixSetCell>,
    /// Captured samples written to no file, because no folder of samples was set.
    pub without_file: usize,
    /// Cells whose file is still being decoded: what they will hold is not known yet.
    pub loading: usize,
}

/// How long the cells of a deck stay as they are before auto-save keeps them, so a knob turned
/// over a second is saved once at its end and not at every frame.
pub const SETTLE: Duration = Duration::from_secs(1);

/// The auto-save of the set a deck saved or loaded last: `docs/behavior/remix-deck.md`,
/// *Remix sets*. It compares what the set would keep with what was kept last.
#[derive(Debug, Default)]
pub struct AutoSave {
    /// The cells as the set holds them; `None` until the cells of a set just loaded settle.
    kept: Option<Vec<RemixSetCell>>,
    /// Cells that differ from the kept ones, and since when they are as they are.
    changed: Option<(Vec<RemixSetCell>, Instant)>,
}

impl AutoSave {
    /// A set was just loaded: what its cells hold once loaded is what the set holds.
    pub fn loaded(&mut self) {
        self.kept = None;
        self.changed = None;
    }

    /// The set was just saved with `cells`.
    pub fn saved(&mut self, cells: Vec<RemixSetCell>) {
        self.kept = Some(cells);
        self.changed = None;
    }

    /// The cells that differ from the kept ones, settled or not, to save as Platter closes.
    pub fn pending(&mut self, kept: &Kept) -> Option<Vec<RemixSetCell>> {
        let before = self.kept.as_ref()?;
        if kept.loading > 0 || *before == kept.cells {
            return None;
        }
        self.saved(kept.cells.clone());
        Some(kept.cells.clone())
    }

    /// The cells to save now, when they differ from the kept ones and have settled. Nothing is
    /// saved while a cell still loads.
    pub fn observe(&mut self, kept: &Kept, now: Instant) -> Option<Vec<RemixSetCell>> {
        if kept.loading > 0 {
            self.changed = None;
            return None;
        }
        let Some(before) = &self.kept else {
            self.kept = Some(kept.cells.clone());
            return None;
        };
        if *before == kept.cells {
            self.changed = None;
            return None;
        }
        match &self.changed {
            Some((cells, since)) if *cells == kept.cells => {
                if now.saturating_duration_since(*since) < SETTLE {
                    return None;
                }
                self.saved(kept.cells.clone());
                Some(kept.cells.clone())
            }
            _ => {
                self.changed = Some((kept.cells.clone(), now));
                None
            }
        }
    }
}

/// The set each deck saved or loaded last in this run, by name, with its auto-save.
#[derive(Debug, Default)]
pub struct DeckSets([(Option<String>, AutoSave); DeckId::COUNT]);

impl DeckSets {
    /// `deck` saved its cells as the set `name`.
    pub fn saved(&mut self, deck: DeckId, name: &str, cells: Vec<RemixSetCell>) {
        let (named, auto) = &mut self.0[deck.index()];
        *named = Some(name.to_owned());
        auto.saved(cells);
    }

    /// `deck` loaded the set `name`.
    pub fn loaded(&mut self, deck: DeckId, name: &str) {
        let (named, auto) = &mut self.0[deck.index()];
        *named = Some(name.to_owned());
        auto.loaded();
    }

    /// `deck` stopped being a remix deck: what it holds next is no part of the set.
    pub fn left(&mut self, deck: DeckId) {
        self.0[deck.index()] = Default::default();
    }

    /// The set `name` was deleted: no deck saves it again. Names compare without case, as the
    /// library compares them.
    pub fn deleted(&mut self, name: &str) {
        let name = name.to_lowercase();
        for kept in &mut self.0 {
            if kept
                .0
                .as_ref()
                .is_some_and(|named| named.to_lowercase() == name)
            {
                *kept = Default::default();
            }
        }
    }

    /// The set of `deck` to save now with the cells `kept` gives, by its name: once they
    /// settled, or at once when Platter is `closing`.
    pub fn due(
        &mut self,
        deck: DeckId,
        kept: &Kept,
        now: Instant,
        closing: bool,
    ) -> Option<(String, Vec<RemixSetCell>)> {
        let (named, auto) = &mut self.0[deck.index()];
        let name = named.as_ref()?;
        let cells = if closing {
            auto.pending(kept)
        } else {
            auto.observe(kept, now)
        }?;
        Some((name.clone(), cells))
    }
}

/// The cells of `remix` that have a file, with the way each plays.
pub fn kept_cells(remix: &RemixSnapshot) -> Kept {
    let mut kept = Kept::default();
    for (slot, column) in remix.cells.iter().enumerate() {
        for (cell, info) in column.iter().enumerate() {
            if remix.loading[slot][cell] {
                kept.loading += 1;
                continue;
            }
            let Some(info) = info else {
                continue;
            };
            let Some(path) = &info.path else {
                kept.without_file += 1;
                continue;
            };
            kept.cells.push(RemixSetCell {
                slot,
                cell,
                path: path.to_path_buf(),
                one_shot: info.mode == CellMode::OneShot,
                bpm: info.bpm.map(Bpm::value),
                gain_db: info.gain_db,
                gate: info.gate,
                reverse: info.reverse,
                pitch: info.pitch,
                grid_ms: info.grid_ms,
            });
        }
    }
    kept
}

/// The commands that load `set` into `deck`: the deck becomes a remix deck, each cell of the
/// set takes its file with the settings kept, and every other cell is emptied. The library
/// checked the set when it was saved; a gain beyond what a cell takes is brought to its limit and
/// a tempo outside the range of tempos plays the cell at its own speed.
pub fn load_commands(deck: DeckId, set: &RemixSet) -> Vec<Command> {
    let mut commands = Vec::with_capacity(1 + REMIX_SLOTS * REMIX_CELLS);
    commands.push(Command::DeckTypeSet {
        deck,
        kind: DeckKind::Remix,
    });
    for slot in 0..REMIX_SLOTS {
        for cell in 0..REMIX_CELLS {
            let Some(at) = CellId::new(slot, cell) else {
                continue;
            };
            let kept = set
                .cells
                .iter()
                .find(|kept| kept.slot == slot && kept.cell == cell);
            commands.push(match kept {
                Some(kept) => Command::RemixCellRestore {
                    deck,
                    at,
                    path: kept.path.clone(),
                    restore: CellRestore {
                        mode: if kept.one_shot {
                            CellMode::OneShot
                        } else {
                            CellMode::Loop
                        },
                        bpm: kept.bpm.and_then(|bpm| Bpm::new(bpm).ok()),
                        gain_db: kept.gain_db.clamp(-MAX_CELL_GAIN_DB, MAX_CELL_GAIN_DB),
                        gate: kept.gate,
                        reverse: kept.reverse,
                        pitch: kept.pitch.clamp(-MAX_CELL_PITCH, MAX_CELL_PITCH),
                        grid_ms: kept.grid_ms.clamp(-MAX_CELL_GRID_MS, MAX_CELL_GRID_MS),
                    },
                },
                None => Command::RemixCellClear { deck, at },
            });
        }
    }
    commands
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use platter_engine::CellInfo;
    use platter_library::{RemixSetId, Timestamp};

    use super::*;

    fn info(path: Option<&str>) -> CellInfo {
        CellInfo {
            name: "kick".into(),
            path: path.map(|path| Arc::from(Path::new(path))),
            mode: CellMode::OneShot,
            bpm: Some(Bpm::new(124.0).unwrap()),
            gain_db: -2.5,
            seconds: 1.0,
            gate: true,
            reverse: false,
            pitch: 0.0,
            grid_ms: 0.0,
        }
    }

    #[test]
    fn a_set_keeps_the_cells_with_a_file_and_counts_the_ones_it_leaves_out() {
        let mut remix = RemixSnapshot::default();
        remix.cells[0][0] = Some(info(Some("kick.wav")));
        remix.cells[1][4] = Some(info(None));
        // A cell still decoding is counted whether or not it held a sample before.
        remix.cells[2][2] = Some(info(Some("old.wav")));
        remix.loading[2][2] = true;
        remix.loading[3][15] = true;
        let kept = kept_cells(&remix);
        assert_eq!((kept.without_file, kept.loading), (1, 2));
        assert_eq!(
            kept.cells,
            vec![RemixSetCell {
                slot: 0,
                cell: 0,
                path: PathBuf::from("kick.wav"),
                one_shot: true,
                bpm: Some(124.0),
                gain_db: -2.5,
                gate: true,
                reverse: false,
                pitch: 0.0,
                grid_ms: 0.0,
            }]
        );
    }

    #[test]
    fn loading_a_set_restores_its_cells_and_empties_the_others() {
        let cell = |slot, cell, bpm, gain_db| RemixSetCell {
            slot,
            cell,
            path: PathBuf::from("loop.wav"),
            one_shot: false,
            bpm,
            gain_db,
            gate: false,
            reverse: true,
            pitch: 14.0,
            grid_ms: -2500.0,
        };
        let set = RemixSet {
            id: RemixSetId::new(1),
            name: "Set".to_owned(),
            saved: Timestamp(0),
            cells: vec![cell(0, 1, Some(5.0), 30.0), cell(3, 15, Some(128.0), -1.0)],
        };
        let commands = load_commands(DeckId::B, &set);
        assert_eq!(commands.len(), 1 + 64);
        assert!(matches!(
            commands[0],
            Command::DeckTypeSet {
                deck: DeckId::B,
                kind: DeckKind::Remix
            }
        ));
        let restored: Vec<_> = commands
            .iter()
            .filter_map(|command| match command {
                Command::RemixCellRestore { at, restore, .. } => Some((*at, *restore)),
                _ => None,
            })
            .collect();
        assert_eq!(restored.len(), 2);
        // A tempo outside the range plays at its own speed, a gain beyond the limit is brought to it.
        assert_eq!(restored[0].0, CellId::new(0, 1).unwrap());
        assert_eq!(
            (restored[0].1.bpm, restored[0].1.gain_db, restored[0].1.mode),
            (None, MAX_CELL_GAIN_DB, CellMode::Loop)
        );
        assert_eq!(restored[1].1.bpm, Some(Bpm::new(128.0).unwrap()));
        assert!(restored[1].1.reverse);
        // A pitch beyond what a cell takes is brought to its limit.
        assert_eq!(restored[1].1.pitch, MAX_CELL_PITCH);
        assert_eq!(restored[1].1.grid_ms, -MAX_CELL_GRID_MS);
        let cleared = commands
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    Command::RemixCellClear {
                        deck: DeckId::B,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(cleared, 62);
    }

    #[test]
    fn auto_save_keeps_cells_that_changed_once_they_settle() {
        let cells = |gain_db| Kept {
            cells: vec![RemixSetCell {
                slot: 0,
                cell: 0,
                path: PathBuf::from("loop.wav"),
                one_shot: false,
                bpm: None,
                gain_db,
                gate: false,
                reverse: false,
                pitch: 0.0,
                grid_ms: 0.0,
            }],
            ..Kept::default()
        };
        let start = Instant::now();
        let mut auto = AutoSave::default();
        // A set just loaded: its first settled cells are what it holds, and nothing is saved.
        auto.loaded();
        let loading = Kept {
            loading: 1,
            ..Kept::default()
        };
        assert_eq!(auto.observe(&loading, start), None);
        assert_eq!(auto.observe(&cells(0.0), start), None);
        assert_eq!(auto.observe(&cells(0.0), start + SETTLE * 2), None);
        // A gain turned: saved once it stays a second, and once only.
        let later = start + SETTLE * 3;
        assert_eq!(auto.observe(&cells(-1.0), later), None);
        assert_eq!(auto.observe(&cells(-2.0), later + SETTLE / 2), None);
        assert_eq!(auto.observe(&cells(-2.0), later + SETTLE), None);
        assert_eq!(
            auto.observe(&cells(-2.0), later + SETTLE * 2),
            Some(cells(-2.0).cells)
        );
        assert_eq!(auto.observe(&cells(-2.0), later + SETTLE * 4), None);
        // A save by hand is what the set holds from then on.
        auto.saved(cells(3.0).cells);
        assert_eq!(auto.observe(&cells(3.0), later + SETTLE * 8), None);
        // A change Platter closes on before it settled is saved as it closes, once.
        assert_eq!(auto.observe(&cells(4.0), later + SETTLE * 9), None);
        assert_eq!(auto.pending(&cells(4.0)), Some(cells(4.0).cells));
        assert_eq!(auto.pending(&cells(4.0)), None);
        // A set just loaded has nothing pending.
        auto.loaded();
        assert_eq!(auto.pending(&cells(5.0)), None);
    }

    #[test]
    fn a_deck_forgets_its_set_when_the_set_is_deleted_or_the_deck_is_no_longer_a_remix_deck() {
        let one = |gain_db| Kept {
            cells: vec![RemixSetCell {
                slot: 0,
                cell: 0,
                path: PathBuf::from("loop.wav"),
                one_shot: false,
                bpm: None,
                gain_db,
                gate: false,
                reverse: false,
                pitch: 0.0,
                grid_ms: 0.0,
            }],
            ..Kept::default()
        };
        let start = Instant::now();
        let changed = |sets: &mut DeckSets, deck| {
            assert_eq!(sets.due(deck, &one(-6.0), start, false), None);
            sets.due(deck, &one(-6.0), start + SETTLE, false)
        };
        let mut sets = DeckSets::default();
        sets.saved(DeckId::A, "Warm up", one(0.0).cells);
        sets.saved(DeckId::B, "Peak", one(0.0).cells);
        sets.saved(DeckId::C, "Afters", one(0.0).cells);
        assert_eq!(
            changed(&mut sets, DeckId::C),
            Some(("Afters".to_owned(), one(-6.0).cells))
        );
        // Deleted under another case: deck A does not bring it back.
        sets.deleted("WARM UP");
        assert_eq!(changed(&mut sets, DeckId::A), None);
        // Deck B became a track deck and a remix deck again, its grid emptied.
        sets.left(DeckId::B);
        assert_eq!(changed(&mut sets, DeckId::B), None);
        assert_eq!(sets.due(DeckId::B, &Kept::default(), start, true), None);
    }
}
