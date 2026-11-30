//! The library in one SQLite file: `docs/decisions/0022-library-store.md`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use platter_core::{DeckId, Stem, TrackMemory};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Row, Transaction, params, params_from_iter,
};

use crate::text::{contains, fold, positive, tag};
use crate::{
    CheckReport, Column, Entry, EntryId, Hit, Library, LibraryError, MAX_COLOUR, MAX_KEY,
    MAX_NAME_CHARS, MAX_PAGE, MAX_RATING, MAX_RULES, Node, NodeId, NodeKind, Page, Played, Query,
    REMIX_CELLS, REMIX_SLOTS, RemixSet, RemixSetCell, RemixSetId, RemixSetSummary, Rule,
    SAMPLE_SECONDS, Session, SessionId, Source, StemPaths, Timestamp, Track, TrackId, TrackTags,
};

/// Marks the file as a library of Platter: "PLTR".
const APPLICATION_ID: i64 = 0x504C_5452;
/// The version of the tables this code writes. A file at a higher one is refused.
const SCHEMA_VERSION: i64 = 10;
/// How long a call waits for a file another program is writing.
const BUSY_WAIT: Duration = Duration::from_secs(2);

const SCHEMA: &str = "
CREATE TABLE track (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    title TEXT, artist TEXT, album TEXT, genre TEXT,
    title_key TEXT, artist_key TEXT, album_key TEXT, genre_key TEXT,
    seconds REAL, sample_rate INTEGER, bpm REAL,
    imported INTEGER NOT NULL,
    play_count INTEGER NOT NULL DEFAULT 0,
    last_played INTEGER,
    missing INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE node (
    id INTEGER PRIMARY KEY,
    parent INTEGER REFERENCES node(id) ON DELETE CASCADE,
    kind INTEGER NOT NULL,
    name TEXT NOT NULL
);
CREATE INDEX node_parent ON node(parent);
CREATE TABLE entry (
    id INTEGER PRIMARY KEY,
    playlist INTEGER NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    track INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
    position INTEGER NOT NULL
);
CREATE INDEX entry_playlist ON entry(playlist, position);
CREATE INDEX entry_track ON entry(track);
CREATE TABLE session (
    id INTEGER PRIMARY KEY,
    opened INTEGER NOT NULL
);
CREATE TABLE played (
    id INTEGER PRIMARY KEY,
    session INTEGER NOT NULL REFERENCES session(id) ON DELETE CASCADE,
    track INTEGER REFERENCES track(id) ON DELETE SET NULL,
    title TEXT, artist TEXT,
    deck INTEGER NOT NULL,
    started INTEGER NOT NULL,
    seconds REAL NOT NULL
);
CREATE INDEX played_session ON played(session);
";

/// What each version adds to the one before, from version 2 on: the preparation list, the
/// favourites, the colour, rating and comment of a track, what a deck learned of it, the rules
/// of the smart playlists, the stems of a track, the remix sets, then the pitch of their cells
/// and the grid of their samples.
const UPGRADES: [&str; 9] = [
    "
CREATE TABLE preparation (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    playlist INTEGER REFERENCES node(id) ON DELETE SET NULL
);
",
    "
CREATE TABLE favourite (
    place INTEGER PRIMARY KEY,
    playlist INTEGER NOT NULL UNIQUE REFERENCES node(id) ON DELETE CASCADE
);
",
    "
ALTER TABLE track ADD COLUMN colour INTEGER NOT NULL DEFAULT 0;
ALTER TABLE track ADD COLUMN rating INTEGER NOT NULL DEFAULT 0;
ALTER TABLE track ADD COLUMN comment TEXT;
",
    "
ALTER TABLE track ADD COLUMN memory TEXT;
ALTER TABLE track ADD COLUMN key INTEGER;
ALTER TABLE track ADD COLUMN loudness REAL;
ALTER TABLE track ADD COLUMN analysed INTEGER NOT NULL DEFAULT 0;
",
    "
CREATE TABLE rule (
    id INTEGER PRIMARY KEY,
    smart INTEGER NOT NULL REFERENCES node(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    field INTEGER NOT NULL,
    low REAL, high REAL, words TEXT
);
CREATE INDEX rule_smart ON rule(smart, position);
",
    "
CREATE TABLE stem (
    track INTEGER NOT NULL REFERENCES track(id) ON DELETE CASCADE,
    part INTEGER NOT NULL,
    path TEXT NOT NULL,
    PRIMARY KEY (track, part)
);
",
    "
CREATE TABLE remix_set (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    folded TEXT NOT NULL UNIQUE,
    saved INTEGER NOT NULL
);
CREATE TABLE remix_cell (
    remix_set INTEGER NOT NULL REFERENCES remix_set(id) ON DELETE CASCADE,
    slot INTEGER NOT NULL,
    cell INTEGER NOT NULL,
    path TEXT NOT NULL,
    one_shot INTEGER NOT NULL,
    bpm REAL,
    gain REAL NOT NULL,
    gate INTEGER NOT NULL,
    reverse INTEGER NOT NULL,
    PRIMARY KEY (remix_set, slot, cell)
);
",
    "
ALTER TABLE remix_cell ADD COLUMN pitch REAL NOT NULL DEFAULT 0;
",
    "
ALTER TABLE remix_cell ADD COLUMN grid_ms REAL NOT NULL DEFAULT 0;
",
];

const TRACK_COLUMNS: &str = "t.id, t.path, t.title, t.artist, t.album, t.genre, t.seconds, \
     t.sample_rate, t.bpm, t.imported, t.play_count, t.last_played, t.missing, t.colour, t.rating, \
     t.comment, t.key, t.loudness, EXISTS (SELECT 1 FROM stem s WHERE s.track = t.id)";

/// The library in one SQLite file.
pub struct SqliteLibrary {
    connection: Connection,
}

impl SqliteLibrary {
    /// Opens the library at `path`, creating it when the file does not exist or is empty. A
    /// file that is not a library, or one written by a newer version, is refused unchanged.
    pub fn open(path: &Path) -> Result<Self, LibraryError> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        connection.busy_timeout(BUSY_WAIT)?;
        // Reading these writes nothing; a file that is not a database fails here.
        let application: i64 =
            connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let objects: i64 =
            connection.query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))?;
        match (application, version) {
            (0, 0) if objects == 0 => create(&connection)?,
            (APPLICATION_ID, SCHEMA_VERSION) => {}
            (APPLICATION_ID, older) if (1..SCHEMA_VERSION).contains(&older) => {
                upgrade(&connection, older)?;
            }
            (APPLICATION_ID, newer) if newer > SCHEMA_VERSION => {
                return Err(LibraryError::Newer { version: newer });
            }
            _ => return Err(LibraryError::NotALibrary),
        }
        connection.pragma_update(None, "foreign_keys", true)?;
        Ok(Self { connection })
    }

    fn node(&self, id: NodeId) -> Result<Node, LibraryError> {
        self.connection
            .query_row(
                "SELECT id, parent, kind, name FROM node WHERE id = ?1",
                [id.0],
                node_from,
            )
            .optional()?
            .ok_or(LibraryError::NoSuchNode)
    }

    fn playlist(&self, id: NodeId) -> Result<(), LibraryError> {
        match self.node(id)?.kind {
            NodeKind::Playlist => Ok(()),
            NodeKind::Folder | NodeKind::Smart => Err(LibraryError::WrongKind),
        }
    }

    fn smart(&self, id: NodeId) -> Result<(), LibraryError> {
        match self.node(id)?.kind {
            NodeKind::Smart => Ok(()),
            NodeKind::Folder | NodeKind::Playlist => Err(LibraryError::WrongKind),
        }
    }

    /// Sets one value of a track; `column` is one of the names written in this file.
    fn set_track_value(
        &mut self,
        track: TrackId,
        column: &'static str,
        value: rusqlite::types::Value,
    ) -> Result<(), LibraryError> {
        let changed = self.connection.execute(
            &format!("UPDATE track SET {column} = ?1 WHERE id = ?2"),
            params![value, track.0],
        )?;
        if changed == 0 {
            return Err(LibraryError::NoSuchTrack);
        }
        Ok(())
    }

    fn has_track(&self, id: TrackId) -> Result<bool, LibraryError> {
        Ok(self
            .connection
            .query_row("SELECT 1 FROM track WHERE id = ?1", [id.0], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// Rewrites the playlist with `order`, its entries in their new order.
    fn renumber(transaction: &Transaction<'_>, order: &[i64]) -> Result<(), LibraryError> {
        let mut update = transaction.prepare("UPDATE entry SET position = ?1 WHERE id = ?2")?;
        for (position, id) in order.iter().enumerate() {
            update.execute(params![position as i64, id])?;
        }
        Ok(())
    }

    fn entry_ids(
        transaction: &Transaction<'_>,
        playlist: NodeId,
    ) -> Result<Vec<i64>, LibraryError> {
        let mut select = transaction
            .prepare("SELECT id FROM entry WHERE playlist = ?1 ORDER BY position, id")?;
        let ids = select
            .query_map([playlist.0], |row| row.get(0))?
            .collect::<Result<Vec<i64>, _>>()?;
        Ok(ids)
    }
}

fn create(connection: &Connection) -> Result<(), LibraryError> {
    connection.execute_batch(&format!(
        "BEGIN; {SCHEMA} {} PRAGMA application_id = {APPLICATION_ID}; \
         PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;",
        UPGRADES.concat()
    ))?;
    Ok(())
}

/// Brings a library of version `from` up to [`SCHEMA_VERSION`], in one transaction.
fn upgrade(connection: &Connection, from: i64) -> Result<(), LibraryError> {
    let skip = usize::try_from(from - 1).unwrap_or(UPGRADES.len());
    let tables: String = UPGRADES.iter().skip(skip).copied().collect();
    connection.execute_batch(&format!(
        "BEGIN; {tables} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
    ))?;
    Ok(())
}

fn text_of(path: &Path) -> Result<&str, LibraryError> {
    path.to_str().ok_or(LibraryError::NotUnicode)
}

fn valid_name(name: &str) -> Result<(), LibraryError> {
    let length = name.chars().count();
    if (1..=MAX_NAME_CHARS).contains(&length) {
        Ok(())
    } else {
        Err(LibraryError::InvalidName)
    }
}

fn kind_code(kind: NodeKind) -> i64 {
    match kind {
        NodeKind::Folder => 0,
        NodeKind::Playlist => 1,
        NodeKind::Smart => 2,
    }
}

fn node_from(row: &Row<'_>) -> rusqlite::Result<Node> {
    let kind: i64 = row.get(2)?;
    Ok(Node {
        id: NodeId(row.get(0)?),
        parent: row.get::<_, Option<i64>>(1)?.map(NodeId),
        kind: match kind {
            0 => NodeKind::Folder,
            2 => NodeKind::Smart,
            _ => NodeKind::Playlist,
        },
        name: row.get(3)?,
    })
}

/// A track from the columns of [`TRACK_COLUMNS`], starting at `first`.
fn track_from(row: &Row<'_>, first: usize) -> rusqlite::Result<Track> {
    let column = |offset: usize| first + offset;
    let path: String = row.get(column(1))?;
    let play_count: i64 = row.get(column(10))?;
    let missing: i64 = row.get(column(12))?;
    let colour: i64 = row.get(column(13))?;
    let rating: i64 = row.get(column(14))?;
    Ok(Track {
        id: TrackId(row.get(column(0))?),
        path: PathBuf::from(path),
        tags: TrackTags {
            title: row.get(column(2))?,
            artist: row.get(column(3))?,
            album: row.get(column(4))?,
            genre: row.get(column(5))?,
            seconds: positive(row.get(column(6))?),
            sample_rate: row
                .get::<_, Option<i64>>(column(7))?
                .and_then(|rate| u32::try_from(rate).ok()),
            bpm: positive(row.get(column(8))?),
        },
        imported: Timestamp(row.get(column(9))?),
        play_count: u32::try_from(play_count).unwrap_or(u32::MAX),
        last_played: row.get::<_, Option<i64>>(column(11))?.map(Timestamp),
        missing: missing != 0,
        // Values out of range, written by hand, read as none.
        colour: u8::try_from(colour)
            .ok()
            .filter(|colour| *colour <= MAX_COLOUR)
            .unwrap_or(0),
        rating: u8::try_from(rating)
            .ok()
            .filter(|rating| *rating <= MAX_RATING)
            .unwrap_or(0),
        comment: row.get(column(15))?,
        key: row
            .get::<_, Option<i64>>(column(16))?
            .and_then(|key| u8::try_from(key).ok())
            .filter(|key| *key <= MAX_KEY),
        loudness: row
            .get::<_, Option<f64>>(column(17))?
            .filter(|lufs| lufs.is_finite()),
        stems: row.get(column(18))?,
    })
}

fn sort_expression(column: Column, source: Source) -> &'static str {
    match column {
        Column::Title => "t.title_key",
        Column::Artist => "t.artist_key",
        Column::Album => "t.album_key",
        Column::Genre => "t.genre_key",
        Column::Tempo => "t.bpm",
        Column::Duration => "t.seconds",
        // The Open Key number round the circle of fifths, twice, plus one for minor.
        Column::Key => {
            "CASE WHEN t.key BETWEEN 0 AND 11 THEN ((t.key * 7) % 12) * 2 \
             WHEN t.key BETWEEN 12 AND 23 THEN (((t.key - 9) * 7) % 12) * 2 + 1 END"
        }
        Column::Imported => "t.imported",
        Column::Rating => "NULLIF(t.rating, 0)",
        Column::Colour => "NULLIF(t.colour, 0)",
        Column::PlayCount => "t.play_count",
        Column::Order => match source {
            Source::Collection | Source::Samples => "t.path",
            Source::Playlist(_) => "e.position",
            Source::History(_) => "h.started",
        },
    }
}

/// Adds the track at `path`, or updates the tags of the one already there.
fn upsert(
    connection: &Connection,
    path: &Path,
    tags: &TrackTags,
    at: Timestamp,
) -> Result<TrackId, LibraryError> {
    let path = text_of(path)?;
    let title = tag(tags.title.as_deref());
    let artist = tag(tags.artist.as_deref());
    let album = tag(tags.album.as_deref());
    let genre = tag(tags.genre.as_deref());
    let key = |value: &Option<String>| value.as_deref().map(fold);
    let id = connection.query_row(
        "INSERT INTO track (path, title, artist, album, genre, title_key, artist_key, \
                 album_key, genre_key, seconds, sample_rate, bpm, imported) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
             ON CONFLICT (path) DO UPDATE SET title = excluded.title, artist = excluded.artist, \
                 album = excluded.album, genre = excluded.genre, title_key = excluded.title_key, \
                 artist_key = excluded.artist_key, album_key = excluded.album_key, \
                 genre_key = excluded.genre_key, seconds = excluded.seconds, \
                 sample_rate = excluded.sample_rate, \n                 bpm = CASE WHEN track.memory IS NULL OR track.bpm IS NULL \n                     THEN excluded.bpm ELSE track.bpm END \
             RETURNING id",
        params![
            path,
            title,
            artist,
            album,
            genre,
            key(&title),
            key(&artist),
            key(&album),
            key(&genre),
            positive(tags.seconds),
            tags.sample_rate.filter(|rate| *rate > 0),
            positive(tags.bpm),
            at.0,
        ],
        |row| row.get(0),
    )?;
    Ok(TrackId(id))
}

impl Library for SqliteLibrary {
    fn import(
        &mut self,
        path: &Path,
        tags: &TrackTags,
        at: Timestamp,
    ) -> Result<TrackId, LibraryError> {
        upsert(&self.connection, path, tags, at)
    }

    fn import_all(
        &mut self,
        tracks: &[(PathBuf, TrackTags)],
        at: Timestamp,
    ) -> Result<Vec<TrackId>, LibraryError> {
        let transaction = self.connection.transaction()?;
        let ids = tracks
            .iter()
            .map(|(path, tags)| upsert(&transaction, path, tags, at))
            .collect::<Result<Vec<_>, _>>()?;
        transaction.commit()?;
        Ok(ids)
    }

    fn track(&self, id: TrackId) -> Result<Option<Track>, LibraryError> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {TRACK_COLUMNS} FROM track t WHERE t.id = ?1"),
                [id.0],
                |row| track_from(row, 0),
            )
            .optional()?)
    }

    fn track_at(&self, path: &Path) -> Result<Option<Track>, LibraryError> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {TRACK_COLUMNS} FROM track t WHERE t.path = ?1"),
                [text_of(path)?],
                |row| track_from(row, 0),
            )
            .optional()?)
    }

    fn set_colour(&mut self, track: TrackId, colour: u8) -> Result<(), LibraryError> {
        if colour > MAX_COLOUR {
            return Err(LibraryError::OutOfRange);
        }
        self.set_track_value(
            track,
            "colour",
            rusqlite::types::Value::from(i64::from(colour)),
        )
    }

    fn set_rating(&mut self, track: TrackId, rating: u8) -> Result<(), LibraryError> {
        if rating > MAX_RATING {
            return Err(LibraryError::OutOfRange);
        }
        self.set_track_value(
            track,
            "rating",
            rusqlite::types::Value::from(i64::from(rating)),
        )
    }

    fn set_comment(&mut self, track: TrackId, comment: Option<&str>) -> Result<(), LibraryError> {
        let value = tag(comment).map_or(rusqlite::types::Value::Null, rusqlite::types::Value::from);
        self.set_track_value(track, "comment", value)
    }

    fn memory_at(&self, path: &Path) -> Result<Option<TrackMemory>, LibraryError> {
        let text: Option<Option<String>> = self
            .connection
            .query_row(
                "SELECT memory FROM track WHERE path = ?1",
                [text_of(path)?],
                |row| row.get(0),
            )
            .optional()?;
        // A text this version cannot read is left as it is, as if nothing were kept.
        Ok(text
            .flatten()
            .and_then(|text| TrackMemory::parse(&text).ok()))
    }

    fn has_memory(&self, path: &Path) -> Result<bool, LibraryError> {
        Ok(self
            .connection
            .query_row(
                "SELECT memory IS NOT NULL FROM track WHERE path = ?1",
                [text_of(path)?],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false))
    }

    fn set_memory(&mut self, track: TrackId, memory: &TrackMemory) -> Result<(), LibraryError> {
        let text = memory.to_text();
        let changed = match memory.grid.bpm() {
            Some(bpm) => self.connection.execute(
                "UPDATE track SET memory = ?1, bpm = ?2 WHERE id = ?3",
                params![text, bpm.value(), track.0],
            )?,
            None => self.connection.execute(
                "UPDATE track SET memory = ?1 WHERE id = ?2",
                params![text, track.0],
            )?,
        };
        if changed == 0 {
            return Err(LibraryError::NoSuchTrack);
        }
        Ok(())
    }

    fn set_analysis(
        &mut self,
        track: TrackId,
        key: Option<u8>,
        loudness: Option<f64>,
    ) -> Result<(), LibraryError> {
        if key.is_some_and(|key| key > MAX_KEY) || loudness.is_some_and(|lufs| !lufs.is_finite()) {
            return Err(LibraryError::OutOfRange);
        }
        let changed = self.connection.execute(
            "UPDATE track SET key = ?1, loudness = ?2, analysed = 1 WHERE id = ?3",
            params![key.map(i64::from), loudness, track.0],
        )?;
        if changed == 0 {
            return Err(LibraryError::NoSuchTrack);
        }
        Ok(())
    }

    fn unanalysed(&self, limit: usize) -> Result<Vec<Track>, LibraryError> {
        let limit = i64::try_from(limit.min(MAX_PAGE)).unwrap_or(0);
        let mut select = self.connection.prepare(&format!(
            "SELECT {TRACK_COLUMNS} FROM track t WHERE t.analysed = 0 AND t.missing = 0              ORDER BY t.imported DESC, t.id DESC LIMIT ?1"
        ))?;
        let tracks = select
            .query_map([limit], |row| track_from(row, 0))?
            .collect::<Result<_, _>>()?;
        Ok(tracks)
    }

    fn count_unanalysed(&self) -> Result<usize, LibraryError> {
        let count: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM track WHERE analysed = 0 AND missing = 0",
            [],
            |row| row.get(0),
        )?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    fn missing(&self) -> Result<Vec<Track>, LibraryError> {
        let mut select = self.connection.prepare(&format!(
            "SELECT {TRACK_COLUMNS} FROM track t WHERE t.missing = 1 ORDER BY t.path"
        ))?;
        let tracks = select
            .query_map([], |row| track_from(row, 0))?
            .collect::<Result<_, _>>()?;
        Ok(tracks)
    }

    fn remove_track(&mut self, id: TrackId) -> Result<(), LibraryError> {
        let transaction = self.connection.transaction()?;
        let playlists: Vec<i64> = transaction
            .prepare("SELECT DISTINCT playlist FROM entry WHERE track = ?1")?
            .query_map([id.0], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        if transaction.execute("DELETE FROM track WHERE id = ?1", [id.0])? == 0 {
            return Err(LibraryError::NoSuchTrack);
        }
        for playlist in playlists {
            let order = Self::entry_ids(&transaction, NodeId(playlist))?;
            Self::renumber(&transaction, &order)?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn check_files(&mut self) -> Result<CheckReport, LibraryError> {
        let tracks: Vec<(i64, String, bool)> = self
            .connection
            .prepare("SELECT id, path, missing FROM track ORDER BY id")?
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get::<_, i64>(2)? != 0))
            })?
            .collect::<Result<_, _>>()?;
        let mut report = CheckReport::default();
        let transaction = self.connection.transaction()?;
        for (id, path, was_missing) in tracks {
            let missing = !Path::new(&path).is_file();
            if missing != was_missing {
                transaction.execute(
                    "UPDATE track SET missing = ?1 WHERE id = ?2",
                    params![missing, id],
                )?;
                let list = if missing {
                    &mut report.missing
                } else {
                    &mut report.found
                };
                list.push(TrackId(id));
            }
        }
        transaction.commit()?;
        Ok(report)
    }

    fn relocate(&mut self, id: TrackId, path: &Path) -> Result<(), LibraryError> {
        let text = text_of(path)?;
        if let Some(other) = self.track_at(path)? {
            return if other.id == id {
                Ok(())
            } else {
                Err(LibraryError::PathTaken)
            };
        }
        let missing = !path.is_file();
        let changed = self.connection.execute(
            "UPDATE track SET path = ?1, missing = ?2 WHERE id = ?3",
            params![text, missing, id.0],
        )?;
        if changed == 0 {
            return Err(LibraryError::NoSuchTrack);
        }
        Ok(())
    }

    fn stems(&self, track: TrackId) -> Result<Option<StemPaths>, LibraryError> {
        let mut select = self
            .connection
            .prepare("SELECT part, path FROM stem WHERE track = ?1")?;
        let rows = select
            .query_map([track.0], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut paths: [Option<PathBuf>; Stem::COUNT] = Default::default();
        for (part, path) in rows {
            if let Some(slot) = usize::try_from(part)
                .ok()
                .and_then(|part| paths.get_mut(part))
            {
                *slot = Some(PathBuf::from(path));
            }
        }
        // A set written by hand with a part missing is no set.
        let [Some(drums), Some(bass), Some(other), Some(vocals)] = paths else {
            return Ok(None);
        };
        Ok(Some([drums, bass, other, vocals]))
    }

    fn set_stems(&mut self, track: TrackId, stems: Option<&StemPaths>) -> Result<(), LibraryError> {
        let texts = match stems {
            Some(paths) => Some(
                paths
                    .iter()
                    .map(|path| text_of(path))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            None => None,
        };
        if !self.has_track(track)? {
            return Err(LibraryError::NoSuchTrack);
        }
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM stem WHERE track = ?1", [track.0])?;
        for (part, path) in texts.iter().flatten().enumerate() {
            transaction.execute(
                "INSERT INTO stem (track, part, path) VALUES (?1, ?2, ?3)",
                params![track.0, part as i64, path],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn save_remix_set(
        &mut self,
        name: &str,
        at: Timestamp,
        cells: &[RemixSetCell],
    ) -> Result<RemixSetId, LibraryError> {
        valid_name(name)?;
        let mut taken = [[false; REMIX_CELLS]; REMIX_SLOTS];
        let mut texts = Vec::with_capacity(cells.len());
        for each in cells {
            let place = taken
                .get_mut(each.slot)
                .and_then(|slot| slot.get_mut(each.cell))
                .ok_or(LibraryError::InvalidCell)?;
            let numbers = each.gain_db.is_finite()
                && each.pitch.is_finite()
                && each.grid_ms.is_finite()
                && each.bpm.is_none_or(f64::is_finite);
            if *place || !numbers {
                return Err(LibraryError::InvalidCell);
            }
            *place = true;
            texts.push(text_of(&each.path)?);
        }
        let transaction = self.connection.transaction()?;
        let folded = fold(name);
        let kept: Option<i64> = transaction
            .query_row(
                "SELECT id FROM remix_set WHERE folded = ?1",
                [&folded],
                |row| row.get(0),
            )
            .optional()?;
        let id = match kept {
            Some(id) => {
                transaction.execute(
                    "UPDATE remix_set SET name = ?1, saved = ?2 WHERE id = ?3",
                    params![name, at.0, id],
                )?;
                transaction.execute("DELETE FROM remix_cell WHERE remix_set = ?1", [id])?;
                id
            }
            None => {
                transaction.execute(
                    "INSERT INTO remix_set (name, folded, saved) VALUES (?1, ?2, ?3)",
                    params![name, folded, at.0],
                )?;
                transaction.last_insert_rowid()
            }
        };
        for (each, path) in cells.iter().zip(texts) {
            transaction.execute(
                "INSERT INTO remix_cell (remix_set, slot, cell, path, one_shot, bpm, gain, gate, \
                 reverse, pitch, grid_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    id,
                    each.slot as i64,
                    each.cell as i64,
                    path,
                    each.one_shot,
                    positive(each.bpm),
                    each.gain_db,
                    each.gate,
                    each.reverse,
                    each.pitch,
                    each.grid_ms
                ],
            )?;
        }
        transaction.commit()?;
        Ok(RemixSetId(id))
    }

    fn remix_sets(&self) -> Result<Vec<RemixSetSummary>, LibraryError> {
        let mut select = self.connection.prepare(
            "SELECT s.id, s.name, s.saved, \
             (SELECT count(*) FROM remix_cell c WHERE c.remix_set = s.id) \
             FROM remix_set s ORDER BY s.folded, s.id",
        )?;
        let sets = select
            .query_map([], |row| {
                Ok(RemixSetSummary {
                    id: RemixSetId(row.get(0)?),
                    name: row.get(1)?,
                    saved: Timestamp(row.get(2)?),
                    cells: usize::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(sets)
    }

    fn remix_set(&self, id: RemixSetId) -> Result<RemixSet, LibraryError> {
        let (name, saved) = self
            .connection
            .query_row(
                "SELECT name, saved FROM remix_set WHERE id = ?1",
                [id.0],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
            .ok_or(LibraryError::NoSuchSet)?;
        let mut select = self.connection.prepare(
            "SELECT slot, cell, path, one_shot, bpm, gain, gate, reverse, pitch, grid_ms FROM remix_cell \
             WHERE remix_set = ?1 ORDER BY slot, cell",
        )?;
        let rows = select.query_map([id.0], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                RemixSetCell {
                    slot: 0,
                    cell: 0,
                    path: PathBuf::from(row.get::<_, String>(2)?),
                    one_shot: row.get(3)?,
                    bpm: positive(row.get(4)?),
                    gain_db: row.get(5)?,
                    gate: row.get(6)?,
                    reverse: row.get(7)?,
                    pitch: row.get(8)?,
                    grid_ms: row.get(9)?,
                },
            ))
        })?;
        let mut cells = Vec::new();
        for row in rows {
            let (slot, cell, mut each) = row?;
            // A row written by hand outside the grid is left out; the key keeps them unique.
            let (Ok(slot), Ok(cell)) = (usize::try_from(slot), usize::try_from(cell)) else {
                continue;
            };
            if slot >= REMIX_SLOTS || cell >= REMIX_CELLS {
                continue;
            }
            each.slot = slot;
            each.cell = cell;
            if !each.gain_db.is_finite() {
                each.gain_db = 0.0;
            }
            if !each.pitch.is_finite() {
                each.pitch = 0.0;
            }
            if !each.grid_ms.is_finite() {
                each.grid_ms = 0.0;
            }
            cells.push(each);
        }
        Ok(RemixSet {
            id,
            name,
            saved: Timestamp(saved),
            cells,
        })
    }

    fn delete_remix_set(&mut self, id: RemixSetId) -> Result<(), LibraryError> {
        let changed = self
            .connection
            .execute("DELETE FROM remix_set WHERE id = ?1", [id.0])?;
        if changed == 0 {
            return Err(LibraryError::NoSuchSet);
        }
        Ok(())
    }

    fn create(
        &mut self,
        parent: Option<NodeId>,
        kind: NodeKind,
        name: &str,
    ) -> Result<NodeId, LibraryError> {
        valid_name(name)?;
        if let Some(parent) = parent
            && self.node(parent)?.kind != NodeKind::Folder
        {
            return Err(LibraryError::WrongKind);
        }
        self.connection.execute(
            "INSERT INTO node (parent, kind, name) VALUES (?1, ?2, ?3)",
            params![parent.map(|parent| parent.0), kind_code(kind), name],
        )?;
        Ok(NodeId(self.connection.last_insert_rowid()))
    }

    fn rename(&mut self, id: NodeId, name: &str) -> Result<(), LibraryError> {
        valid_name(name)?;
        if self.connection.execute(
            "UPDATE node SET name = ?1 WHERE id = ?2",
            params![name, id.0],
        )? == 0
        {
            return Err(LibraryError::NoSuchNode);
        }
        Ok(())
    }

    fn move_node(&mut self, id: NodeId, parent: Option<NodeId>) -> Result<(), LibraryError> {
        self.node(id)?;
        if let Some(target) = parent {
            if self.node(target)?.kind != NodeKind::Folder {
                return Err(LibraryError::WrongKind);
            }
            // Walk up from the target: meeting the node means it would go inside itself.
            let mut at = Some(target);
            while let Some(current) = at {
                if current == id {
                    return Err(LibraryError::Cycle);
                }
                at = self.node(current)?.parent;
            }
        }
        self.connection.execute(
            "UPDATE node SET parent = ?1 WHERE id = ?2",
            params![parent.map(|parent| parent.0), id.0],
        )?;
        Ok(())
    }

    fn delete_node(&mut self, id: NodeId) -> Result<(), LibraryError> {
        if self
            .connection
            .execute("DELETE FROM node WHERE id = ?1", [id.0])?
            == 0
        {
            return Err(LibraryError::NoSuchNode);
        }
        Ok(())
    }

    fn children(&self, parent: Option<NodeId>) -> Result<Vec<Node>, LibraryError> {
        if let Some(parent) = parent {
            self.node(parent)?;
        }
        let mut select = self.connection.prepare(
            "SELECT id, parent, kind, name FROM node WHERE parent IS ?1 ORDER BY name, id",
        )?;
        let mut nodes = select
            .query_map([parent.map(|parent| parent.0)], node_from)?
            .collect::<Result<Vec<_>, _>>()?;
        // SQLite orders English letters only; the order of a name is that of its folded form.
        nodes.sort_by(|a, b| fold(&a.name).cmp(&fold(&b.name)).then(a.id.cmp(&b.id)));
        Ok(nodes)
    }

    fn rules(&self, smart: NodeId) -> Result<Vec<Rule>, LibraryError> {
        self.smart(smart)?;
        let mut select = self.connection.prepare(
            "SELECT field, low, high, words FROM rule WHERE smart = ?1 ORDER BY position, id",
        )?;
        let rows = select
            .query_map([smart.0], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|(field, low, high, words)| Rule::from_row(field, low, high, words))
            .take(MAX_RULES)
            .collect())
    }

    fn set_rules(&mut self, smart: NodeId, rules: &[Rule]) -> Result<(), LibraryError> {
        self.smart(smart)?;
        if rules.len() > MAX_RULES {
            return Err(LibraryError::InvalidRule);
        }
        for rule in rules {
            rule.validate()?;
        }
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM rule WHERE smart = ?1", [smart.0])?;
        {
            let mut insert = transaction.prepare(
                "INSERT INTO rule (smart, position, field, low, high, words) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (position, rule) in rules.iter().enumerate() {
                let (field, low, high, words) = rule.to_row();
                insert.execute(params![smart.0, position as i64, field, low, high, words])?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    fn add(
        &mut self,
        playlist: NodeId,
        tracks: &[TrackId],
        at: Option<usize>,
    ) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        for track in tracks {
            if !self.has_track(*track)? {
                return Err(LibraryError::NoSuchTrack);
            }
        }
        let transaction = self.connection.transaction()?;
        let mut order = Self::entry_ids(&transaction, playlist)?;
        let at = at.unwrap_or(order.len()).min(order.len());
        let mut added = Vec::with_capacity(tracks.len());
        for track in tracks {
            transaction.execute(
                "INSERT INTO entry (playlist, track, position) VALUES (?1, ?2, 0)",
                params![playlist.0, track.0],
            )?;
            added.push(transaction.last_insert_rowid());
        }
        order.splice(at..at, added);
        Self::renumber(&transaction, &order)?;
        transaction.commit()?;
        Ok(())
    }

    fn entries(&self, playlist: NodeId) -> Result<Vec<Entry>, LibraryError> {
        self.playlist(playlist)?;
        let mut select = self
            .connection
            .prepare("SELECT id, track FROM entry WHERE playlist = ?1 ORDER BY position, id")?;
        let entries = select
            .query_map([playlist.0], |row| {
                Ok(Entry {
                    id: EntryId(row.get(0)?),
                    track: TrackId(row.get(1)?),
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(entries)
    }

    fn remove_entries(
        &mut self,
        playlist: NodeId,
        entries: &[EntryId],
    ) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        let transaction = self.connection.transaction()?;
        for entry in entries {
            transaction.execute(
                "DELETE FROM entry WHERE id = ?1 AND playlist = ?2",
                params![entry.0, playlist.0],
            )?;
        }
        let order = Self::entry_ids(&transaction, playlist)?;
        Self::renumber(&transaction, &order)?;
        transaction.commit()?;
        Ok(())
    }

    fn move_entry(
        &mut self,
        playlist: NodeId,
        entry: EntryId,
        to: usize,
    ) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        let transaction = self.connection.transaction()?;
        let mut order = Self::entry_ids(&transaction, playlist)?;
        let Some(from) = order.iter().position(|id| *id == entry.0) else {
            return Err(LibraryError::NoSuchEntry);
        };
        let moved = order.remove(from);
        order.insert(to.min(order.len()), moved);
        Self::renumber(&transaction, &order)?;
        transaction.commit()?;
        Ok(())
    }

    fn remove_repeats(&mut self, playlist: NodeId) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        let transaction = self.connection.transaction()?;
        transaction.execute(
            "DELETE FROM entry WHERE playlist = ?1 AND id NOT IN ( \
                 SELECT id FROM ( \
                     SELECT id, row_number() OVER ( \
                         PARTITION BY track ORDER BY position, id) AS rank \
                     FROM entry WHERE playlist = ?1) \
                 WHERE rank = 1)",
            [playlist.0],
        )?;
        let order = Self::entry_ids(&transaction, playlist)?;
        Self::renumber(&transaction, &order)?;
        transaction.commit()?;
        Ok(())
    }

    fn clear(&mut self, playlist: NodeId) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        self.connection
            .execute("DELETE FROM entry WHERE playlist = ?1", [playlist.0])?;
        Ok(())
    }

    fn preparation(&self) -> Result<Option<NodeId>, LibraryError> {
        let playlist: Option<Option<i64>> = self
            .connection
            .query_row("SELECT playlist FROM preparation WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        Ok(playlist.flatten().map(NodeId))
    }

    fn set_preparation(&mut self, playlist: NodeId) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        self.connection.execute(
            "INSERT INTO preparation (id, playlist) VALUES (1, ?1)              ON CONFLICT (id) DO UPDATE SET playlist = excluded.playlist",
            [playlist.0],
        )?;
        Ok(())
    }

    fn favourites(&self) -> Result<Vec<(usize, NodeId)>, LibraryError> {
        let mut select = self
            .connection
            .prepare("SELECT place, playlist FROM favourite ORDER BY place")?;
        let favourites = select
            .query_map([], |row| {
                let place: i64 = row.get(0)?;
                Ok((usize::try_from(place).unwrap_or(0), NodeId(row.get(1)?)))
            })?
            .collect::<Result<_, _>>()?;
        Ok(favourites)
    }

    fn set_favourite(&mut self, place: usize, playlist: NodeId) -> Result<(), LibraryError> {
        self.playlist(playlist)?;
        let place = i64::try_from(place).unwrap_or(i64::MAX);
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM favourite WHERE playlist = ?1", [playlist.0])?;
        transaction.execute(
            "INSERT INTO favourite (place, playlist) VALUES (?1, ?2) \
             ON CONFLICT (place) DO UPDATE SET playlist = excluded.playlist",
            [place, playlist.0],
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn clear_favourite(&mut self, place: usize) -> Result<(), LibraryError> {
        if let Ok(place) = i64::try_from(place) {
            self.connection
                .execute("DELETE FROM favourite WHERE place = ?1", [place])?;
        }
        Ok(())
    }

    fn open_session(&mut self, at: Timestamp) -> Result<SessionId, LibraryError> {
        self.connection
            .execute("INSERT INTO session (opened) VALUES (?1)", [at.0])?;
        Ok(SessionId(self.connection.last_insert_rowid()))
    }

    fn sessions(&self) -> Result<Vec<Session>, LibraryError> {
        let mut select = self.connection.prepare(
            "SELECT s.id, s.opened, (SELECT count(*) FROM played p JOIN track t ON t.id = p.track              WHERE p.session = s.id) FROM session s ORDER BY s.opened DESC, s.id DESC",
        )?;
        let sessions = select
            .query_map([], |row| {
                let played: i64 = row.get(2)?;
                Ok(Session {
                    id: SessionId(row.get(0)?),
                    opened: Timestamp(row.get(1)?),
                    played: usize::try_from(played).unwrap_or(0),
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(sessions)
    }

    fn record_played(
        &mut self,
        session: SessionId,
        track: TrackId,
        deck: DeckId,
        started: Timestamp,
        seconds: f64,
    ) -> Result<(), LibraryError> {
        let seconds = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        let transaction = self.connection.transaction()?;
        let known = transaction
            .query_row("SELECT 1 FROM session WHERE id = ?1", [session.0], |_| {
                Ok(())
            })
            .optional()?;
        if known.is_none() {
            return Err(LibraryError::NoSuchSession);
        }
        let inserted = transaction.execute(
            "INSERT INTO played (session, track, title, artist, deck, started, seconds) \
             SELECT ?1, id, title, artist, ?3, ?4, ?5 FROM track WHERE id = ?2",
            params![session.0, track.0, deck.index() as i64, started.0, seconds],
        )?;
        if inserted == 0 {
            return Err(LibraryError::NoSuchTrack);
        }
        transaction.execute(
            "UPDATE track SET play_count = play_count + 1, last_played = ?1 WHERE id = ?2",
            params![started.0, track.0],
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn history(&self, session: SessionId) -> Result<Vec<Played>, LibraryError> {
        let mut select = self.connection.prepare(
            "SELECT track, title, artist, deck, started, seconds FROM played \
             WHERE session = ?1 ORDER BY started, id",
        )?;
        let played = select
            .query_map([session.0], |row| {
                let deck: i64 = row.get(3)?;
                let seconds: f64 = row.get(5)?;
                Ok(Played {
                    track: row.get::<_, Option<i64>>(0)?.map(TrackId),
                    title: row.get(1)?,
                    artist: row.get(2)?,
                    deck: usize::try_from(deck)
                        .ok()
                        .and_then(|index| DeckId::ALL.get(index).copied())
                        .unwrap_or(DeckId::A),
                    started: Timestamp(row.get(4)?),
                    seconds: if seconds.is_finite() { seconds } else { 0.0 },
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(played)
    }

    fn delete_session(&mut self, session: SessionId) -> Result<(), LibraryError> {
        // The entries of its history go with it: `played` cascades on `session`.
        self.connection
            .execute("DELETE FROM session WHERE id = ?1", [session.0])?;
        Ok(())
    }

    fn reset_played(&mut self, track: TrackId) -> Result<(), LibraryError> {
        if self.connection.execute(
            "UPDATE track SET play_count = 0, last_played = NULL WHERE id = ?1",
            [track.0],
        )? == 0
        {
            return Err(LibraryError::NoSuchTrack);
        }
        Ok(())
    }

    fn search(&self, query: &Query) -> Result<Page, LibraryError> {
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        let mut from = String::from("FROM track t");
        let mut filter = String::from(" WHERE 1");
        // A smart playlist is searched as the collection, through its rules.
        let mut order = query.source;
        match query.source {
            Source::Collection => {}
            Source::Playlist(playlist) => match self.node(playlist)?.kind {
                NodeKind::Playlist => {
                    from.push_str(" JOIN entry e ON e.track = t.id AND e.playlist = ?1");
                    values.push(playlist.0.into());
                }
                NodeKind::Smart => {
                    order = Source::Collection;
                    for rule in self.rules(playlist)? {
                        rule.push_sql(&mut filter, &mut values);
                    }
                }
                NodeKind::Folder => return Err(LibraryError::WrongKind),
            },
            Source::History(session) => {
                from.push_str(" JOIN played h ON h.track = t.id AND h.session = ?1");
                values.push(session.0.into());
            }
            Source::Samples => {
                values.push(SAMPLE_SECONDS.into());
                filter.push_str(&format!(
                    " AND (t.seconds < ?{} OR t.path IN (SELECT path FROM remix_cell))",
                    values.len()
                ));
            }
        }
        for word in query.text.split_whitespace() {
            values.push(contains(word).into());
            let n = values.len();
            filter.push_str(&format!(
                " AND (t.title_key LIKE ?{n} ESCAPE '\\' OR t.artist_key LIKE ?{n} ESCAPE '\\' \
                 OR t.album_key LIKE ?{n} ESCAPE '\\' OR t.genre_key LIKE ?{n} ESCAPE '\\')"
            ));
        }
        let total: i64 = self.connection.query_row(
            &format!("SELECT count(*) {from}{filter}"),
            params_from_iter(values.iter()),
            |row| row.get(0),
        )?;
        let sort = sort_expression(query.column, order);
        let direction = if query.descending { "DESC" } else { "ASC" };
        let entry = match order {
            Source::Playlist(_) => "e.id",
            Source::Collection | Source::History(_) | Source::Samples => "NULL",
        };
        // In a history, ties keep the order the tracks were recorded in: two tracks can start
        // in the same second, and one track can be there twice.
        let tie = match order {
            Source::History(_) => format!("h.id {direction}, "),
            Source::Collection | Source::Playlist(_) | Source::Samples => String::new(),
        };
        let limit = query.limit.min(MAX_PAGE) as i64;
        let offset = i64::try_from(query.offset).unwrap_or(i64::MAX);
        let sql = format!(
            "SELECT {entry}, {TRACK_COLUMNS} {from}{filter} \
             ORDER BY ({sort} IS NULL), {sort} {direction}, {tie}t.path LIMIT {limit} OFFSET {offset}"
        );
        let mut select = self.connection.prepare(&sql)?;
        let hits = select
            .query_map(params_from_iter(values.iter()), |row| {
                Ok(Hit {
                    entry: row.get::<_, Option<i64>>(0)?.map(EntryId),
                    track: track_from(row, 1)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        Ok(Page {
            hits,
            total: usize::try_from(total).unwrap_or(0),
        })
    }
}
