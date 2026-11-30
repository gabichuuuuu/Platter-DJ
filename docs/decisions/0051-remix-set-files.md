# 0051. A remix set leaves the library as a folder of its samples and a manifest

Status: accepted (M5).

## Context

The public manual exports a remix set from its menu in the list of sets
(`docs/behavior/remix-deck.md`, *Remix sets*) and does not say what the export holds. Platter keeps
a set in the library (`docs/decisions/0049-remix-sets.md`): its name and, for each cell with a
sample, the path of the file and how the cell plays. Those paths name files of one computer, so a
set that leaves it has to take its samples along, and an export is of use only if Platter can
read it back. The format of the documented application is not followed: the format is Platter's.

## Options

- **A folder** with a copy of each sample and a text manifest of the cells, written with the
  `toml` crate the project has already.
- **One archive file** holding the same: easier to pass around, but it needs a compression
  dependency the project does not have.
- **The manifest alone**, with the paths as they are: nothing to copy, and of no use on another
  computer.

## Choice

- A folder named after the set inside the folder the explorer shows, `Peak tools`, then
  `Peak tools (2)` and on when the name is taken: an export never writes over another. Each
  sample is copied into it as `<slot>-<cell> <its file name>`, so two samples with the same name
  do not meet; a cell whose file cannot be copied is left out and counted.
- The manifest `remix-set.toml` beside them: `format = "platter-remix-set"`, `version = 1`, the
  name, and an array `cell` of tables with `slot` 1 to 4, `cell` 1 to 16, `file`, `mode`
  (`loop` or `one_shot`), `bpm` (absent: its own speed), `gain_db`, `trigger` (`latch` or
  `gate`), `play` (`forward` or `reverse`), `semitones` and `grid_ms`, the words of
  `remix.cell.restore`. A manifest without `grid_ms`, written before the grid of a cell could
  move, reads as 0: it is still version 1.
- Import reads the manifest of the folder the explorer shows and keeps the set in the library,
  its cells naming the files in that folder; nothing is copied again. Under its name, or the
  first free one after it, `Peak tools (2)`: an import never replaces a set.
- The manifest is untrusted input. One over 256 KiB, not TOML, of another format or version,
  without a name of 1 to 200 characters, or whose `cell` is not an array is refused. A cell
  outside the grid, a second one in the same place, a `file` that is not a plain file name in
  the folder (no separator, no `..`, no absolute path) or is not there, or a field of the wrong
  type is left out and counted. A gain and a pitch are brought into -12 to 12, a pitch rounded
  to whole semitones, a grid into -1 000 to 1 000 ms, and a tempo outside the range of tempos plays the cell at its own speed.
- Both run on the worker of the library, as the export and import of playlists do, and the
  status line of the browser says what they did.

## How it was measured

`cargo test -p platter-ui-egui --lib set_files`, Windows x64: a set with one sample and one
missing file exports one cell and skips one, a second export goes to `(2)`, the copy holds the
bytes of the sample, and the folder reads back as the same cell with the file of the copy; a
manifest with a gain of 40 dB, a pitch of 6.6, a tempo of 9000, a grid of -4 000 ms, a cell twice, a slot 5, a file
`../a.wav`, an absolute path, a missing file, a mode and a gain of the wrong kind keeps one cell
at 12 dB, 7 semitones, a grid of -1 000 ms and its own speed and skips the other six; another format, version 2, a
blank name, `cell` as a number, text that is not TOML, a manifest over 256 KiB and a folder
without one are refused. `cargo test -p platter-ui-egui --test collection`: a set saved through
the browser is exported, imported back as `Peak tools (2)` beside itself, and deleting the first
leaves the second.
