# 0049. A remix set is kept in the library, its captured samples as files

Status: accepted (M5).

## Context

The public manual saves a remix set into the collection by dragging the title of the deck into
the list of sets, and keeps every sample of it as a sample of the collection as well
(`docs/behavior/remix-deck.md`, *Remix sets*). It does not say what a set holds besides its
samples, what a second save under the same name does, or where a sample captured from a deck or
from the loop recorder, which has no file, is written. The grid of a deck holds up to 64
samples, each with its mode, tempo, gain, gate and reverse; a slot has its volume, filter, mute,
effect send, cue and punch.

## Options

What a set holds:

1. The cells only: the file of each sample and how it plays.
2. The cells and the controls of the slots and the quantize of the deck.

Where a set is kept:

1. In the library file, in tables of their own, beside the tracks and the playlists.
2. In a file per set in a folder, with the library listing the folder.

A sample with no file:

1. Written as a WAV file into a folder of samples beside the library when the set is saved.
2. Written as a WAV file into that folder when it is captured.
3. Kept inside the library file as a blob.

## Choice

- **The cells only.** The manual has the samples and their settings edited "until final" and
  then saved; the controls of a slot are what a DJ plays with during the mix, so loading a set
  does not move a fader the DJ left somewhere. A cell keeps its file, one-shot or loop, its tempo
  (none plays it at its own speed), its gain in dB, gate and reverse; from version 9 of the
  library file also its pitch in semitones (ADR 0050), 0 for a set saved before, and from
  version 10 where the first beat of its sample is, in milliseconds, 0 for a set saved before.
- **In the library file**, version 8: `remix_set` (id, name, the name folded for comparison,
  the moment it was saved) and `remix_cell` (set, slot, cell, path and the settings above), one
  row per cell with a sample. Deleting a set deletes its cells; a set references files, not
  tracks, so removing a track from the collection leaves the sets as they are.
- **A save under a name that is kept already replaces that set**, compared without case, and
  keeps its identifier: the manual's auto-save overwrites the older version, and a save by hand
  does the same, so the list never holds two sets the browser shows alike.
- **A captured sample is written as a WAV file when it is captured**, of 32-bit float stereo
  samples at the rate of the engine, with the writer of the mix recorder, into the folder
  `Samples` beside the library file, on the worker that makes the sample. Every cell then has a
  file, the snapshot names it, and saving a set is one write to the library with nothing to wait
  for; writing on save would need the engine to hand its audio out and the save to wait for the
  files. The cost is a file for each capture, kept when no set uses it: up to about 25 MB for a
  sample of 64 s at 48 kHz. A blob would make the library file grow by up to 64 such samples
  per set and hide them from every other program.
- The library checks what it is given: a name of 1 to 200 characters, cells inside the grid of
  4 by 16 and each once, a gain and a tempo that are numbers. What it reads back is checked
  again: a row outside the grid is left out and a gain that is not a number reads as 0 dB.

## How it was checked

`cargo test -p platter-library`, Windows x64: a set is kept with its cells and read back, a save
under the same name in another case replaces it and keeps its identifier, the list is sorted by
name, deleting a set twice reports the second time, cells outside the grid, twice, or with a
gain or a tempo that is not a number are refused, and a file of version 7 gains the tables and
keeps its stems; a file of version 8 keeps its sets, their cells at a pitch of 0, and a pitch
that is not a number is refused; a file of version 9 keeps its sets, their cells on a grid of 0,
and a grid that is not a number is refused. `cargo test -p platter-engine --test remix_deck --test loop_recorder`: a cell
restored from a set takes its mode, tempo, gain, gate, reverse, pitch and grid and names its file, a plain
load names its file too, a gain above 12 dB is refused, and two captures of the loop recorder are
written as `Loop recorder 1.wav` and `Loop recorder 2.wav`, the first decoding to the length of
the loop. `cargo test -p platter-ui-egui --test panels --test collection`: the header offers the
sets and *Save*, Enter in the name field sends the save with the name typed, and a set saved
through the browser is listed and read back for the deck that asked.

## Known limits

- The tree of the browser lists the sets, a set dragged onto a deck loads into it, saving one takes
  its files into the collection, listed under *Samples* (`docs/behavior/remix-deck.md`, *Samples*), and their menu loads one into a
  deck, deletes it or exports it as a folder (ADR 0051), which the heading imports back; the preference of auto-save saves the set of a
  deck again a second after its cells last changed (`apps/platter/src/remix_sets.rs`).
- A file a set names that was moved or deleted is found missing only when the set is loaded.
- Captures no set uses stay in the folder of samples until the user deletes them.
