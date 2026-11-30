# Library: collection, playlists and history

The library remembers the tracks a DJ has imported, the playlists made from them and what was
played in each session. This note covers the store behind it, `platter-library`: what it keeps,
the operations on it and the import of folders. The browser shows the collection and imports
folders into it (`docs/behavior/browser.md`, *The collection*); playlists and history have no
place in the window yet. How the store is kept on disk is in `docs/decisions/0022-library-store.md`,
and how folders are imported in `docs/decisions/0023-folder-import.md`.

## What the public manual says

Sections of the public manual, read on 15 November 2026:

- *Managing your track collection*, sections *About the Track Collection*, *Adding Music from
  Other Folders*, *Checking Consistency of your Track Collection*, *Relocating Missing Tracks*
  *Deleting Tracks from the Track Collection* and *Restoring the Track Collection from an
  Automatic Backup*
- *Working with Playlists*
- *Basic usage tutorials*, section *Performing a Text Search*
- *Overview*, section *Browser*
- *Preferences*, the *File Management* page

The collection holds the imported tracks with their tags and what the application adds to
them. Folders can be added to a list and their music imported, also at start. A track whose
file has moved or gone is shown as missing, and can be pointed at its new place; a consistency
check reports the missing tracks and those still to analyse. A track can be removed from the
collection, which removes it from every playlist.

Playlists are made in a playlists folder and can be grouped in folders of their own; they are
renamed and deleted from their menus. Tracks dragged onto a playlist go at its end, or at the
place they are dropped. A playlist keeps the order tracks were put in; it can be shown sorted by
a column, and reordered by hand only in its own order. A track can be in a playlist more than
once, and a command removes the repeats; another clears the playlist; tracks are removed from it
one by one or as a selection.

The history lists the tracks played in the session, with when each one started, how long it
played and on which deck. It is saved when the application closes and the next session starts
a new one; past sessions are kept, labelled by date and time. A played track is marked as
played, and its played state and play count can be reset. A previewed track does not count.

The search field filters the list shown, or the whole collection, by the tags of the tracks as
the user types.

*Working with Playlists*, the sections on smart playlists: how one is created, used and
edited, read on 20 November 2026: a smart playlist is made from the menu of the
playlists folder and holds the tracks of the collection that pass the filters chosen for it; it
follows the collection as tracks come in. Its filters cover the tags, the tempo, the key, the
colour, the rating, the length, the dates of import and of last play, the play count, the
analysis and whether the file is there. It is used as a playlist, but its tracks cannot be put
in an order of their own: saving it as a playlist gives one that can. Its menu edits,
duplicates, saves as a playlist, exports and deletes it. The section does not say how several
filters combine or which comparisons each one offers.

## What Platter does

### Tracks

- A track is known by the path of its file: one record per path. Importing a path again
  updates its tags and keeps its playlists, history, play count and import date.
- A record keeps title, artist, album, genre, duration, sample rate and tempo, each optional,
  plus the date it was imported, how many times it was played, when it was last played and
  whether its file is missing. It also keeps what a deck learned of the track: its beatgrid,
  its stored cues, and the key and the loudness the analysis found (*Cues, grid and analysis*,
  below).
- A path must be valid Unicode; Platter cannot store one that is not and says so. Paths are
  stored as they are given: the importer gives absolute, canonical paths, so one file has one
  path.
- The consistency check looks for each file and marks the tracks whose file is gone as missing,
  and those whose file came back as present. A missing track can be relocated to another path,
  keeping everything the library knows about it; relocating onto the path of another track is
  refused.
- Removing a track removes it from every playlist. Its history entries stay, with its title
  and artist as they were, since the history tells what was played.
- A track carries a colour tag, 1 to 8 or none, a rating from 0 to 5 and a comment, given by the
  DJ (`docs/behavior/browser.md`, *Colour and rating*). Importing the file again keeps them.

### Cues, grid and analysis

- While a deck holds a track, its beatgrid and its stored cues are kept in the record of the
  track each time they change, and so are the key and the loudness the analysis of the load
  found. A track the collection does not hold yet is taken in as one file (*Importing one
  file*) the first time something is kept for it: when the analysis of its first load
  finishes.
- A change of the grid or the cues is kept once it has stayed as it is for half a second, so
  that dragging the tempo writes once; a change not kept yet is kept when another track is
  loaded into the deck, when the audio device changes its rate and when Platter closes, which
  waits up to two seconds for it.
- When a track is loaded, the deck starts with the beatgrid and the cues kept for it, before
  the analysis of the load finishes. A grid that comes back with a tempo, a marker or its lock
  stays as it is: the analysis does not replace it (`docs/behavior/analysis.md`).
- The tempo of the record becomes the tempo of the grid once the grid has one.
- The slots, positions, types, lengths and names of the cues are kept; which cue is selected
  is not.
- The grid and the cues are kept as a text of Platter's own (*The text of a track*, below),
  the same text Platter writes into the tags of the file. A text that cannot be read, or that
  a newer version of Platter wrote, is left as it is: the deck starts as with a track never
  seen, and the text is replaced only when the deck changes the grid or a cue.
- The key is kept as a number from 0 to 23: the pitch class of the tonic, 0 for C up to 11
  for B, plus 12 for a minor key. The loudness is in LUFS.
- Keeping runs on the worker of the collection, never on the audio thread. A change that cannot
  be written is lost and logged; the deck goes on as it is.

### The text of a track

```text
platter-track 1
bpm 125.5
lock
marker 0.512
cue 1 cue 12.25 0 Intro
cue 5 loop 30 4.8 Drop
```

- The first line names the format and its version. Each other line starts with a word:
  `bpm` and the tempo; `lock` when the grid is locked; `marker` and a place in seconds, one
  line per marker, followed by the tempo of the marker when it has one of its own; `cue`, the slot from 1 to 8, the type (`cue`, `fade_in`, `fade_out`,
  `load` or `loop`), the position and the length in seconds, and the name to the end of the
  line, which may be empty.
- Numbers are written with a full stop and as many digits as they need to read back the same.
- A text longer than 64 KiB, a line with an unknown word, a number that is not finite or out of
  range, a slot used twice, a marker closer than a millisecond to another, or more markers than
  a grid holds is refused whole.

### Importing folders

- A folder is imported with the folders inside it, down to 32 levels. Each folder gives its
  files first, sorted by name with case ignored, then its folders in the same order; the tracks
  get the import date of the pass and enter the collection in that order.
- A file the collection already holds is left as it is: its tags are not read again, so a pass
  over a large folder costs little and keeps what the user changed. Only new files are read.
- Hidden entries, whose name starts with a dot, are not looked at. Links, junctions included,
  are not followed, so a link back up the tree cannot make the import go round. A folder gives
  at most its first 10 000 entries, as in the file list of the browser; the rest are counted as
  left out.
- The reader the application gives decides what each file is: a track with its tags, a file that
  cannot be read, or something that is not audio, which is left out without a word.
- The pass reports how many tracks it added, how many files were already there, how many could
  not be read and how many entries it left out: links, names that are not valid Unicode,
  folders too deep or that cannot be read, entries past the 10 000 of a folder.
- A folder is stored under one path however it was named: the path is made absolute and
  canonical, and on Windows it keeps the form the user knows, `C:\Music`, without the prefix
  `\\?\` of the system.
- Tracks are written in batches of 500, each in one transaction. When the library fails half
  way, the batches written before stay.
- The reader the application gives can stop the pass: before each file it is told how many
  files were looked at so far, and when it says to stop, the files read until then are written
  and the report says the pass was stopped.

### Importing one file

- One file is taken into the collection when the user adds it to a playlist from a folder of
  the explorer. A path the collection already holds, as given or in its canonical form, gives
  that track, without reading the file again.
- Otherwise the file is stored under its canonical path, as a folder import stores it, with the
  tags the reader gives. A file the reader cannot read, one that is not audio, and a path where
  there is no file give no track, and nothing is added.

### Playlists and folders

- Playlists and folders form one tree under the root. A folder holds playlists and folders; a
  playlist holds tracks. Names are from 1 to 200 characters; two items in the same folder may
  have the same name.
- An item can be renamed, moved to another folder and deleted. Deleting a folder deletes what
  it holds. A folder cannot move into itself or into a folder inside it.
- A playlist is an ordered list of entries. Each entry points to a track; the same track can
  have several entries. Tracks are added at the end or at a position, entries are removed one
  by one or as a set, an entry moves to another position, the repeats of a track are removed
  keeping its first entry, and the playlist can be cleared.
- Sorting a playlist by a column is a way of showing it; its own order does not change.
- One playlist at most is the preparation list (`docs/behavior/browser.md`, *Preparation
  list*). Making another playlist the preparation list moves it there; a folder cannot be one;
  deleting the playlist leaves no preparation list.
- Playlists can be kept as favourites, each in a numbered place and in one place at most
  (`docs/behavior/browser.md`, *Favourites*). Deleting a playlist takes it out of the
  favourites.
- Remix sets are kept beside the playlists, each with a name of 1 to 200 characters and the
  cells that hold a sample (`docs/behavior/remix-deck.md`, *Remix sets*). Saving a set under a
  name that is kept already, in any case, replaces it.

### Smart playlists

- A smart playlist is an item of the tree, beside the playlists and the folders, with a name
  and up to 16 rules. It holds no entries: its tracks are those of the collection that pass
  every rule, worked out at each search, so a track imported, tagged or played later comes in
  or goes out at once. A smart playlist without rules holds the whole collection.
- A rule is one of:
  - words that must all be found in the title, the artist, the album or the genre, compared as
    the search compares them;
  - a range of the tempo, the length in seconds, the rating, the play count, the moment of
    import or the moment of last play, with a lower bound, an upper bound or both, each one
    included; a track with no value is out;
  - one colour tag, or one key;
  - whether the file was missing at the last consistency check, or whether the track has been
    analysed.
- Rules combine with "and": a track must pass all of them. Platter has no "or": a second smart
  playlist covers the other case.
- Searching a smart playlist searches the collection through its rules; the search field and the
  sorting work as in a playlist. Its own order is that of the collection, the path. It gives no
  entries: tracks cannot be added, removed, moved or deduplicated in it, and it is neither the
  preparation list nor a favourite. Each of those answers an error and changes nothing.
- It is renamed, moved and deleted as a playlist is. Its rules are read and replaced together.
- A rule the file holds that this version cannot read is left out when the rules are read.

### History

- A session is opened by the application when it starts and holds the tracks played in it, in
  order: the track, its title and artist at that moment, the deck, when it started and how
  long it played. Earlier sessions stay, each with the time it was opened.
- The application decides when a track counts as played (`docs/behavior/browser.md`, *Played
  state*); the store records it and adds one to the play count of the track and sets when it was
  last played.
- The sessions are listed the latest first, each with the number of its tracks still in the
  collection. A search runs over the history of one session as over a playlist; its own order is
  the order the tracks started playing, and a track removed from the collection is left out.
- Resetting the played state of a track sets its play count to zero and forgets when it was
  last played; its history entries stay.

### Search and sorting

- The search text is split into words. A track matches when every word is found, as part of a
  word or whole, in its title, artist, album or genre. Matching ignores case for every
  alphabet, not only for English letters. An empty search matches every track.
- Search runs over the collection or over one playlist, then sorts by one column, ascending or
  descending: title, artist, album, genre, tempo, duration, import date, play count or, in a
  playlist, its own order. Tracks without a value in the column come last. Ties keep the order
  of the path. Text sorts by its letters with case ignored, in the order of their code points:
  "é" comes after "z". Folders and playlists in the tree sort the same way.
- Search ignores case, not accents: "ecole" does not find "école".
- A search returns at most a page of results with how many matched in all.

### M3U files

The public manual (*Working with Playlists*, sections *Exporting Playlists*, *Importing
Playlists* and *Editing Smartlists*) exports a playlist with its tracks for another computer and
imports playlist files into the collection; M3U is one of the formats it names. Platter reads and
writes M3U, the plain list of paths most DJ and media software understands. This part is the
format alone; the commands that import a file as a playlist and export a playlist are in
`docs/behavior/browser.md`, *Playlist files*.

- **Reading.** A file larger than 4 MiB is refused. The text is UTF-8 when it is valid UTF-8,
  with or without a byte order mark, and Latin-1 otherwise, the usual encoding of old `.m3u`
  files. Lines may end in LF, CR LF or CR. Blank lines and lines starting with `#` are not
  entries. An `#EXTINF:<seconds>,<display>` line describes the next entry line, even across
  blank and comment lines, and only that one; a second `#EXTINF` replaces the first. Seconds
  are kept when they are a finite number above zero (`-1` means unknown); attributes after
  the seconds are ignored. The display splits at its first " - " into artist and title, and is
  all title without one.
- **Paths.** An entry is trimmed. A relative path is put under the folder of the playlist file,
  with `/` and `\` both taken as separators on every system. An absolute path (`/...`,
  `\\server\...`, `C:\...` or `C:/...`) is kept as written. A `file://` URL is decoded,
  `%XX` escapes included; another host than `localhost` gives a network path. Lines with
  another URL scheme (`http://` and the like), a broken escape, a drive without a separator
  (`C:a.mp3`), a NUL character or nothing after trimming are skipped and counted. At most
  100 000 entries are read; the entry lines past them are counted as skipped. Whether each file
  exists is for the caller to check.
- **Writing.** The extended form in UTF-8 with LF line ends (the `.m3u8` convention): `#EXTM3U`,
  then for each entry an `#EXTINF` line, with the length in whole seconds or `-1` and
  "artist - title", and its absolute path as the system writes it. A line break inside a title,
  an artist or a path becomes a space, so it cannot split the file.
- **PLS and XSPF.** Two other playlist formats media software writes are read as M3U is, with
  the same limits and the same rules for paths. In a PLS file the `FileN=` lines are the
  entries, in the order of their numbers, and `TitleN=` and `LengthN=` describe them. In an
  XSPF file (<https://xspf.org/spec>) each `track` of the list gives its `location`, a URI, a
  relative one escaped as a file URL is, and its `title`, `creator` and `duration` in
  milliseconds; a track without a location is skipped and counted, and a file that is not XML
  gives nothing and counts once.

### Collection files

The public manual (*Managing Your Track Collection* and *Working with Playlists*, read on 21
November 2026) imports music folders, the library of a media player with its playlists, and
playlist files of the documented application; it names no format of another DJ program.
Moving from another DJ program, a DJ brings the tracks with their beatgrids, cues and
playlists, so Platter reads the XML format for sharing playlists that one DJ program's vendor
publishes for other software (*XML file format for playlists sharing*, the format document
linked from that vendor's page for developers, read on 21 November 2026), which several DJ
programs write.

- **The format.** The root element `DJ_PLAYLISTS` holds `PRODUCT` (the program that wrote the
  file), `COLLECTION` with one `TRACK` per track, and `PLAYLISTS` with a tree of `NODE`s under
  a root folder. A `TRACK` has its location as a `file://localhost/` URI, its tags as
  attributes, `TEMPO` children for its beatgrid (`Inizio`, the start in seconds; `Bpm`;
  `Battito`, the beat of the bar the mark is on) and `POSITION_MARK` children for its cues
  (`Type` 0 cue, 1 fade-in, 2 fade-out, 3 load, 4 loop; `Start` and `End` in seconds; `Num` the
  hot cue from 0, or -1 for a memory cue). A playlist node (`Type` 1) lists its tracks by
  `TrackID` or by location (`KeyType` 0 or 1). The rating goes from 0 to 255 in steps of 51 a
  star. Numbers may use a point or a comma.
- **Reading.** A file larger than 256 MiB is refused, and so is one that is not UTF-8 XML or
  whose root is not `DJ_PLAYLISTS`. The reader is Platter's own (`crates/library/src/xml.rs`):
  it takes elements, attributes, text, the five predefined entities and character references,
  and skips the declaration, comments, processing instructions and the document type; it
  refuses elements that do not nest and nesting deeper than 64. At most 200 000 tracks and
  playlist entries and 10 000 playlists and folders are read; the rest are counted as skipped.
- **Tracks.** A track whose location is not a `file://` URI is skipped and counted. The title,
  artist, album, genre, comment and rating are read; the other attributes are not used.
- **Beatgrid.** Each `TEMPO` gives a marker on its downbeat: a mark on beat 3 is moved back two
  beats, or forward one bar when that falls before the start of the track. The first gives the
  tempo of the grid; a later one with another tempo keeps its own. At most 128 markers.
- **Cues.** Hot cues 0 to 7 go to slots 1 to 8 with their name, kind and, for a loop, length.
  The other marks, memory cues among them, take the free slots in the order of the file, a mark
  at the place and of the kind of a cue already stored excepted.
- **Playlists.** Each folder and playlist keeps its name and its place in the tree; an entry
  naming no track of the collection is skipped and counted.

### The file

- The store is one file. A file that is not a library, is damaged, or was written by a newer
  version of Platter is refused with an error, and is not changed. A file that another program
  holds open for writing is an error after a short wait.
- A file written by an earlier version of Platter is brought up to date when it is opened, in
  one transaction, and keeps everything it held.
- Every change is written at once, in one transaction: a change is all there or not there.

### Backups

The public manual keeps a backup of the collection each time it changed and the application
closes, in a folder of backups, from which an earlier collection can be taken back.

- When the library is opened, before anything is written to it, a copy of the file as the last
  run left it goes into the folder `Backup`, beside it, named by the date and time in UTC, such
  as `library-20261115-201400.sqlite`, unless it is the same, byte for byte, as the newest copy
  there. That copy holds what the documented application would have saved when the last run closed.
- The 20 newest copies are kept; older ones are deleted. Only files named as copies are touched.
- A file that SQLite left with a journal, after a run that did not end, is not copied: SQLite
  finishes or undoes the change when it opens the file, and the next run copies it.
- A copy that cannot be made is written to the log and the library opens as always.
- Taking an earlier collection back is done by hand: with Platter closed, the chosen copy
  replaces `library.sqlite`.

## Differences

- The public manual does not say how several words are searched. Platter asks for all of
  them.
- The public manual sorts the collection into views by artist, release, label and genre.
  Platter gives the same through sorting and search; the views come with the browser.
- The public manual does not say what happens to the history when a track is removed.
  Platter keeps the entries, with the title and artist they were played with.
- The public manual imports music folders from a list in the preferences, also at start.
  Platter keeps the list and the import at start on the Library page of the preferences
  (`docs/behavior/settings.md`, *Library*); each folder of the list is imported by the same
  pass as one folder.
- The public manual includes the folders inside a folder in the import and updates the
  collection, without saying whether the tags of tracks already in it are read again. Platter
  leaves those tracks as they are; importing one file again updates its tags.
- The public manual makes its backup when the application closes; Platter makes it when the
  library opens next, from the same file, so closing waits for nothing and a run that did not
  end cleanly still leaves a copy. There is no command to take a backup back yet.
- The decoder reads title, artist, album, genre and tempo from the tags. A track imported before
  the genre was read keeps none until it is imported again as one file or its details are
  saved: an import leaves known files as they are.
- The public manual also imports and exports playlists in a format of its own. Platter does
  not read or write it: M3U is the format other software shares.
- Smart playlists combine their rules with "and" only, and compare each field one way: words
  for the tags, ranges for numbers and dates, one value for the colour and the key. The comment,
  the bitrate, the file path and the tags Platter does not read (label, remixer, release and
  others) are not rules. Dates are absolute, not "the last 30 days". Commands write the rules as
  text (`parse_rules`): each rule is its field and its value,
  separated by `;`: `title`, `artist`, `album` and `genre` take words; `tempo`, `length`,
  `rating`, `plays`, `imported` and `played` take `low..high`, `low..` or `..high`; `colour` and
  `key` a number; `missing` and `analysed` `yes` or `no`. How the browser shows them is in
  `docs/behavior/browser.md`, *Playlists*.
- An exported M3U holds absolute paths and no copy of the tracks; another computer finds them
  only at the same paths. A track with an artist and no title is written as its artist and
  reads back as a title.

## Edge cases

| Input | Result |
| --- | --- |
| A search with `%`, `_`, quotes or SQL | Matched as text, nothing else |
| A search for "É" | Finds "é" and "É" |
| A tempo, a duration or a sample rate that is not a finite positive number | Stored as none |
| A tag longer than 1000 characters | Cut at 1000 characters |
| The text of a track from a newer version, damaged or out of range | Ignored: the deck starts empty, and the text stays until the deck changes |
| A track loaded from a folder outside the collection gets a cue | Taken into the collection as one file, then kept |
| A track added to a playlist that does not exist, or a track that does not exist | An error; nothing changes |
| Moving an entry to a position past the end | It goes to the end |
| Removing the repeats of a playlist without repeats | Nothing changes |
| Deleting a folder that holds folders | Everything inside goes |
| Relocating a track onto the path of another one | An error; nothing changes |
| Importing a folder that does not exist, or a file | An error; nothing changes |
| Importing a folder twice, or by another spelling of its path | The second pass adds only new files |
| A link to a folder above, inside the folder imported | Left out; the import ends |
| A file that is not a library | An error; the file is left as it is |
| A library from a newer version of Platter | An error; the file is left as it is |
| An M3U file of more than 4 MiB | Refused |
| An M3U entry that is a web address | Skipped and counted |
| An `#EXTINF` line followed by no entry | Ignored |
| A smart playlist with more than 16 rules, a range with no bound or with its bounds reversed, empty words, a colour or key out of range | An error; nothing changes |
| A track added to a smart playlist | An error; nothing changes |
| A smart playlist inside a folder that is deleted | Deleted with it |

## Tests

`crates/library/tests/store.rs` on libraries in temporary directories, with invented tracks:
the records, the consistency check and relocation, playlists and folders, history, search and
sorting, and damaged, foreign and newer files. `crates/library/tests/playlist_model.rs` checks
the operations on a playlist against a list in memory with random sequences.
`crates/library/tests/smart.rs` checks the rules of smart playlists: how they combine, the
bounds of a range, each kind of rule, the search and sorting inside one, the errors, and rules
kept in the file, deleted with their folder or unknown to this version.
`crates/library/tests/folders.rs` imports folders made in a temporary directory, with empty
files and a reader that takes the extension for the format: the order, hidden entries, a second
pass, another spelling of the path, a missing folder, the depth limit, a folder of 1 234 files
and a batch that fails; links on Linux and macOS, and names that are not Unicode on Linux.
`crates/library/tests/m3u.rs` reads and writes M3U text made in the test: paths, encodings,
`#EXTINF`, URLs, the limits and a round trip. `crates/core/tests/track_text.rs` reads and
writes the text of a track; `crates/library/tests/store.rs` keeps it with the key and the
loudness; `crates/engine/tests/recall.rs` starts a loaded deck from what was kept.
