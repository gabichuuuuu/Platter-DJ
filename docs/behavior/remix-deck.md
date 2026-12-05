# Remix deck

A remix deck plays short samples, each in a cell of a grid, in time with the master clock: a
loop of drums under a track, a vocal shot on the downbeat. This note covers the deck type, the
grid, how a cell starts and stops and the controls of a slot. How the samples reach the audio
thread, and why the first version leaves parts out, is in `docs/decisions/0042-remix-deck.md`.

## What the public manual says

Sections of the public manual, read on 22 November 2026:

- *Overview*, section *Decks and Deck Types* and section *Remix Deck*, with *Advanced Panel on the
  Remix Deck* (*Remix Deck* again on 28 November 2026, for the key lock of a slot)
- *Advanced Usage Tutorials*, section *Working with Remix Decks* and section *Creating Remix Sets*
- *Preferences*, section *Remix Decks page*
- *Global Concepts*, section *Tempo Master and Tempo Master Assignment*

Any deck can become a remix deck, by its type or by loading a set of samples into it. A remix
deck has four slots, side by side; each slot has sixteen cells, shown four at a time on four
pages, so a set holds up to 64 samples. Loading a sample into a cell that has one replaces it.

A cell plays its sample once (one-shot) or over and over (loop). By default a cell latches: it
plays on after its key is released, until a one-shot ends or something stops it; in gate mode it
plays only while the key is held. A cell follows the tempo of the deck when its sync is on, from
the tempo the sample has; with sync off it plays at its own speed. A cell also has a gain, a pitch
that needs the key lock of its slot, reverse, a colour and a beatgrid that can be moved.

The deck has a quantize, switched on and given a size in its header; the manual shows a size of
one beat and does not list the others. A cell triggered while quantize is on waits, its key
flashing, until the next boundary of that size and starts there. Triggering another cell of the
same slot stops the one that played at once; the new one starts on the boundary. A cell is
stopped on its own by its key with a modifier, also on the quantize. In punch mode a new cell
starts from the place the previous one had reached instead of from its beginning.

Each slot has a volume after the gain of its cells, a filter, a mute, a key lock, a send to the
effect units, a cue to the headphones and the punch mode. Samples are captured from a playing
deck, the length of its loop, or from the loop recorder; a set is saved in the collection and can
be exported.

The preferences choose whether triggering a cell starts the deck when it is stopped, whether
one-shots ignore the quantize or the punch mode, the auto-gain of samples on loading, and whether
an edited set is saved by itself.

The manual does not list the sizes of the quantize, the ranges of gain and pitch or the longest
sample, and does not say what a cell longer or shorter than the quantize does, what an empty cell
does when triggered, or whether stopping the deck stops its cells.

## What Platter does

`deck.type.set` takes `remix` as a third type beside `track` and `live`. A remix deck plays its
grid in the place of its track, which stays loaded and paused until the deck is a track deck again,
as for a live deck (`docs/behavior/live-input.md`). The change of type fades over a few
milliseconds. A remix deck goes through its mixer channel like any deck: gain, equaliser, effects,
fader and crossfader. It has no tempo of its own and is never the tempo master; it follows the
master clock (`docs/behavior/sync.md`).

The grid has four slots of sixteen cells. A cell holds a sample decoded from an audio file in any
format Platter plays, up to 64 seconds; a longer file is refused. The tempo of a cell comes from
the beatgrid kept for the file in the collection, or from the analysis when there is none, and can
be set by hand; a cell without a tempo plays at its own speed. A cell with a tempo plays at the
tempo of the master clock, its speed and so its pitch following it.

The deck has a quantize of 1, 2, 4, 8 or 16 beats, or none; it starts at one beat. Counted from the
beats of the master clock, a boundary of four beats falls on every fourth beat.

- **Trigger.** A cell starts from its beginning on the next boundary, or on the next frame without
  quantize. The cell the slot played stops at once, with a fade of a few milliseconds. A cell that
  waits can be replaced by another one before it starts. Triggering the cell that plays starts it
  again from its beginning on the boundary.
- **Loop and one-shot.** A loop goes back to its beginning when it ends; a one-shot stops at its end.
  A cell starts as a loop. A loop made a one-shot while it plays ends at the end of the pass it
  is in.
- **Stop.** `remix.slot.stop` stops the cell of a slot on the next boundary, with the fade.
- **Slot.** A volume from 0 to 1 and a mute, both smoothed. Commands for a cell that holds no
  sample (its mode, tempo or gain) leave it as it is.
- **Slot filter.** A one-knob filter after the volume, from -1, the lowest low-pass, through 0,
  where it is off and leaves the slot untouched, to 1, the highest high-pass: the filter of the
  mixer channel (`docs/behavior/mixer.md`), one per slot. Its position is smoothed.
- **Effect send.** A slot with its FX key on goes through the effect units assigned to its
  channel and through the mixer effect, as a track does. With the key off, the default, the slot
  takes the path that stems use around the effects (`docs/behavior/stems.md`): gain, equaliser,
  channel filter and fader, no effect. The change crossfades over a few milliseconds.
- **Cue.** A cued slot is heard in the headphones after its filter and before the strip of its
  channel, so the channel fader and the crossfader do not close it; it is added to what the
  pre-listened channels send there. It comes after the volume and the mute of the slot, so a muted
  slot is silent in the headphones too. While its channel is pre-listened, the channel already
  brings the slot to the headphones and the cue of the slot adds nothing, so it is never heard
  twice. It reaches the headphones only on a device with a second pair of outputs, as
  pre-listening does.
- **Cell gain.** -12 to +12 dB, before the volume of the slot.
- **Latch and gate.** A cell latches by default: it plays on after its key is released. In gate
  mode it plays only while the key is held: `remix.cell.release` stops it at once, with the fade,
  or forgets it while it waits for its boundary. Releasing a latched cell does nothing.
- **Reverse.** A reversed cell plays its sample backwards, from its end: a one-shot stops at its
  beginning, a loop goes back to its end. The change takes effect from the next frame: a cell
  turned around while it plays goes back from where it is.
- **Punch.** In a punched slot a new loop does not start at its beginning but where it would be had
  it started on the beat the first cell of that run started on, counted in beats at the tempo of the
  clock. The run ends when the slot stops or its cell ends. A one-shot always starts at its
  beginning, as the manual lets a preference ask.
- **Capture.** `remix.cell.capture` copies part of the track of another deck into a cell, on a
  worker thread: the loop that is on or, without one, the size of a new loop of that deck from
  where it plays, at the tempo of its beatgrid. The cell takes that tempo, the name of the track
  and the loop mode. A deck without a track, or with neither a loop nor a tempo, is refused; a part
  that runs past the end of the track is cut there. The track is copied as it is, without its
  stems, its key lock or the effects of its channel.
  The manual names the loop recorder as a source of samples beside the track decks (*Advanced
  Usage Tutorials*, *Working with Remix Decks*, read 28 Nov 2026) and says no more: how the
  capture starts, what it takes and what the cell gets are Platter's own, under *Differences*.
  `remix.cell.capture.recorder` copies the loop of the loop recorder into a cell: the whole loop,
  in loop mode, at the tempo of the clock when it was recorded, named *Loop recorder*. The
  processor copies it a chunk per block into room the control side allocated, so the audio thread
  neither allocates nor waits; a bar at 48 kHz takes two blocks. It is refused while the recorder
  has no finished loop: empty, waiting for the beat, in its first pass or in an overdub. An
  overdub, an undo, a redo or a delete that comes before the copy is done changes the loop under
  it, and the copy is dropped with a message rather than give a cell half of each loop.

### Preferences

The Remix Decks page of the preferences, after Decks, holds the preferences of the manual that
apply to Platter, two in a section *Samples* and one in a section *Sets*; all start off and are
kept under `[remix]` in the settings file, and they act on every remix deck.

- **One-shots start at once** (`remix.one_shot_quantize.toggle`): a one-shot ignores the quantize
  of its deck and starts with the next block; a loop still waits for the boundary. The mode is the
  one the cell has when it is triggered.
- **Autogain on loading** (`remix.autogain.toggle`): a sample loaded from a file into a cell gets
  the gain that brings it to the loudness autogain gives a track, at most 12 dB either way, from
  the same analysis that finds its tempo; a sample whose loudness is not found keeps 0 dB. The
  gain is set once, on loading: the switch does not change the cells already loaded, and a
  capture keeps 0 dB, since it is not loaded from a file.
- **Auto-save** (`remix.set.auto_save.toggle`, `auto_save` in the settings file): the set a deck
  saved or loaded last is saved again under its name when its cells change (*Remix sets*).

Every action is a command:

| Command | Effect |
| --- | --- |
| `deck.type.set` | `type` `track`, `live` or `remix`; also chosen on the Input page of the preferences |
| `remix.cell.load` | `deck`, `slot` 1 to 4, `cell` 1 to 16, `path`: decodes the file into the cell |
| `remix.cell.restore` | `deck`, `slot`, `cell`, `path`, `mode` `loop` or `one_shot`, `bpm` 0 (its own speed) or 20 to 400, `db` -12 to 12, `trigger` `latch` or `gate`, `play` `forward` or `reverse`, `semitones` -12 to 12, `grid_ms` -1 000 to 1 000: decodes a file of a saved set with the settings the set kept |
| `remix.cell.clear` | Empties the cell, stopping it first |
| `remix.cell.trigger` | Starts the cell on the next boundary |
| `remix.cell.mode.set` | `mode` `loop` or `one_shot` |
| `remix.cell.bpm.set` | `bpm` 20 to 400 |
| `remix.cell.bpm.clear` | The cell plays at its own speed |
| `remix.cell.gain.set` | `db` -12 to 12 |
| `remix.slot.stop` | Stops the cell of the slot on the next boundary |
| `remix.slot.volume.set` | `level` 0 to 1 |
| `remix.slot.mute.toggle` | Mutes the slot, or lets it be heard again |
| `remix.slot.filter.set` | `position` -1 to 1, off at 0 |
| `remix.slot.fx_send.toggle` | Sends the slot through the effects of its channel, or around them |
| `remix.slot.cue.toggle` | Sends the slot to the headphones, or takes it out |
| `remix.cell.trigger_mode.set` | `mode` `latch` or `gate` |
| `remix.cell.release` | The key of the cell is released: a cell in gate mode stops |
| `remix.cell.reverse.toggle` | Plays the cell backwards, or forwards again |
| `remix.cell.capture` | `from`: the deck whose loop is copied into the cell |
| `remix.cell.capture.recorder` | Copies the loop of the loop recorder into the cell |
| `remix.one_shot_quantize.toggle` | One-shots of every remix deck start at once, or on the quantize again |
| `remix.autogain.toggle` | Samples loaded from now on get the gain of autogain, or keep 0 dB |
| `remix.slot.punch.toggle` | Switches the punch mode of the slot |
| `remix.slot.keylock.toggle` | Switches the key lock of the slot |
| `remix.cell.pitch.set` | `semitones` -12 to 12, rounded to whole semitones: the pitch of the cell under key lock |
| `remix.cell.grid.set` | `ms` -1 000 to 1 000: where the first beat of the sample is, after its start or, negative, before it (*Grid of a cell*) |
| `remix.quantize.set` | `beats` `none`, `1`, `2`, `4`, `8` or `16` |
| `remix.page.set` | `page` 1 to 4: the four cells of each slot the face shows; kept for the session |
| `remix.set.name` | `deck`: opens the field that names the set to save |
| `remix.set.save` | `deck`, `name` of 1 to 200 characters: keeps the cells with a file as that set |
| `remix.set.load` | `deck`, `set`: the identifier of a set of the library |
| `remix.set.delete` | `set`: deletes the set from the library; the files of its samples stay |
| `remix.set.export` | `set`, `path`: writes the set as a folder of its samples and a manifest inside the folder `path` |
| `remix.set.import` | `path`: keeps the set written as files in the folder `path` |
| `browser.remix_sets.toggle` | Shows the sets under *Remix sets* in the tree of the browser, or hides them |

The snapshot holds, for each deck, the name, mode, tempo, gain, trigger mode and direction of each
cell, the cell each slot plays and the one it waits to start, and the volume, mute, filter,
effect send, cue and punch of each slot.

### Remix sets

The manual, *Creating Remix Sets* (read again 28 Nov 2026, with *Preferences*, *Remix Decks page*),
saves a set by renaming it in the header of the deck from *New Remix Set* and dragging the title
into the list of all remix sets of the collection; the samples of the set are then kept as samples
of the collection as well. A set is loaded by dragging it onto a deck, which becomes a remix deck,
and exported from its menu in that list. The preference of auto-save saves the set on any change,
overwriting the one kept before, and with it off the changes are dropped; the manual does not say
what a second save by hand under the same name does, what a set holds besides its samples, or where
a captured sample is written.

Platter keeps a set in the library (`docs/decisions/0049-remix-sets.md`): its name and, for
each cell with a sample, the file, one-shot or loop, the tempo, the gain, gate, reverse and the
pitch. The
controls of the slots and the quantize are not part of a set, so loading one leaves them where
the DJ has them. A save under a name kept already, compared without case, replaces that set. A
sample captured from a deck or from the loop recorder is written as a WAV file into the folder
`Samples` beside the library when it is captured, named after the sample with the first number
free (*Loop recorder 1.wav*); the snapshot gives each cell its file. A capture that cannot be
written fails with the error, as one that cannot be read does, rather than leave a cell no set
can keep. `remix.cell.restore` empties the cell first and loads into it a sample of a set with
the settings the set kept, in place of those the decode would give; the sample is not analysed,
since the set gives its tempo and its gain.

The header of a remix deck saves and loads its set where the manual drags titles between the
header and the browser. *Save* opens a field for the name (`remix.set.name`); Enter saves the
cells with a file under it (`remix.set.save`), and Escape or a press elsewhere closes the field
and saves nothing. A cell whose capture has no file, while no folder of samples is set, and a
cell whose file is still being decoded are left out, and the log says how many. *Set* lists the sets of the library by name; picking one
(`remix.set.load`) makes the deck a remix deck, loads each cell of the set with its settings and
empties every other cell, stopping what played there. The title of the header is the set the
deck saved or loaded last, for the session; a deck that has neither is *Remix deck*. A file of
the set that was moved or cannot be read leaves its cell empty with the error, and the rest of
the set loads.

The tree of the browser lists the sets of the library under *Remix sets*, below *History*, by
name and with the number of cells that hold a sample; the heading has a chevron that shows and
hides them (`browser.remix_sets.toggle`), and they start hidden, since a library may keep many.
The menu of a set, with the right button or Shift+F10, loads it into each deck of the layout,
*Load into deck A* and on (`remix.set.load`), or deletes it after a question that names it
(`remix.set.delete`). Deleting a set leaves the files of its samples where they are, and a deck
whose header named it goes back to *Remix deck*. As in the manual, a set dragged from the tree and
released on a deck of any type loads into it (`remix.set.load`), and the deck under the pointer is
outlined while the set is held; a set released anywhere else does nothing.

The menu of a set also exports it into the folder the explorer shows, *Export to Sets*
(`remix.set.export`), and the menu of the heading imports the set of that folder, *Import a remix
set from Peak tools* (`remix.set.import`); the status line of the browser says how many cells went
and how many were left out. An export is a new folder named after the set, with a copy of each
sample and the manifest `remix-set.toml`; an import keeps the set under its name, or the first free
one after it, its cells naming the files in that folder. The manual exports a set and does not say
what the export holds or how it is read back; the folder and its manifest are Platter's
(`docs/decisions/0051-remix-set-files.md`), and the import is Platter's too, since an export no
Platter can read would be of no use.

With **auto-save** on, the set a deck saved or loaded last, during this run, is saved again under
its name whenever what it would keep changes: a sample loaded into a cell or taken out, a mode, a
tempo, a gain, gate, reverse, a pitch or the grid. The save waits until the cells have stayed as they are
for a second and no cell is still loading, so a gain turned over a second is saved once, at its
end; a set just loaded is not saved again until something in it changes. A change that has not
settled when Platter closes is saved as it closes. A deck that neither saved nor loaded a set has
nothing to save, nor has one that stopped being a remix deck since, and a set deleted from the
browser is forgotten by every deck that held it, so a later change does not bring it back. A cell
whose file could not be read when the set was loaded is empty on the deck, and the first change
saves the set without it. With auto-save off the manual drops the changes; in
Platter they stay on the deck, as the DJ left them, until a save by hand.

### Samples

The manual, *Advanced Usage Tutorials*, *Creating Remix Sets* (read again 29 Nov 2026), keeps each
sample of a saved set in the collection as well, under *All Samples*, a folder of the collection
beside *All Remix Sets*, where the tracks shorter than ten seconds are counted as samples too; a
sample dragged from that list onto a cell loads into it, replacing what the cell held. It does not
say whether the samples are also among the tracks of the collection, nor what happens to them when
a set is deleted.

Saving a set, by hand, by auto-save or by importing one, takes the files it names into the
collection, as an import of a file does: a file already there is left as it is, so a set saved
again adds nothing twice, and a file that is gone or holds no music is left out of the collection
and stays in the set. *Samples* (`browser.node.select` with `samples`), the last node of the tree,
lists the tracks of the collection that a kept set names, or that are shorter than ten seconds,
with the search and the sorting of any list; a row dragged onto a cell loads into it, as a file
of the explorer does. The samples stay among the tracks of the collection, since the manual does
not take them out. Deleting a set leaves its files in the collection; they leave *Samples* unless
another set names them or they are short.

## Differences

- **The grid on the screen.** A remix deck shows its grid in the place of everything under its
  header (`RemixGrid` in `docs/design/DESIGN.md`): four cells of each slot at a time on four pages,
  the quantize, and the mute, punch, stop, effect send, cue, filter and volume of each slot. A cell acts while it is pressed,
  Shift and a press on the cell a slot plays stops the slot, a track dropped on a cell loads into it
  and the context menu of a cell sets its mode, latch or gate and direction, captures from another
  deck or the loop recorder and clears it, and moves its gain, pitch, grid and tempo. An empty
  cell takes no keyboard focus, so its menu, which offers the captures, opens with the pointer
  only.
- **The master clock is the tempo of the deck.** The manual gives a remix deck a tempo of its own and
  sync to the tempo master; Platter's remix deck has no tempo control and follows the clock, which a
  deck that is the tempo master drives. A remix deck is never the tempo master.
- **No transport.** A triggered cell plays: the deck has no play key to switch on first, which the
  manual makes optional with a preference.
- **Key lock of a slot.** The manual, *Overview*, *Remix Deck* (read again 28 Nov 2026), gives each
  slot a key lock that separates the key of its cells from their speed and that has to be on to set
  the pitch of a cell; off, the pitch follows the tempo of the deck. `remix.slot.keylock.toggle`
  plays the cells of the slot through one stretch (`docs/decisions/0050-remix-slot-key-lock.md`),
  which keeps their pitch at any tempo. A cell that starts plays at the pitch of its speed for its
  first 32 ms, while the stretch gets ready, and then crossfades into it, as a deck after a jump
  (`docs/behavior/keylock.md`); a loop goes round without that bridge. A cell that stops fades out
  what the stretch goes on to play. Key lock turned on under a cell that plays, or a cell of it
  turned around or made a one-shot, starts the stretch again from where the cell is, with the
  same bridge. Key lock needs the key lock threads of the Audio page: without
  them the key turns on and the cells keep the pitch of their speed. It starts off in every slot
  and is not part of a set.
- **Pitch of a cell.** The manual sets the pitch of a cell in semitone steps in the Advanced panel,
  with the key lock of its slot on. `remix.cell.pitch.set` takes -12 to 12 semitones and rounds to
  the nearest whole one; the menu of the cell moves it a semitone up or down. It is kept with the
  cell and heard only while the key lock of its slot is on; off, the cell plays at the pitch of its
  speed. A set keeps it; the key lock of the slot is not part of a set, so a cell loaded with a
  pitch plays at the pitch of its speed until the key lock of its slot is on.
- **Gain of a cell.** The manual, *Overview*, *Advanced Panel on the Remix Deck*, and *Advanced
  Usage Tutorials*, *Creating Remix Sets* (read again 3 Dec 2026), sets the gain of a sample with a
  knob of the Advanced panel, so that samples recorded at different levels sound alike, and names
  no range or step. Platter has no Advanced panel: the menu of a cell takes its gain to the next
  whole decibel up or down, within -12 to 12 dB (`remix.cell.gain.set`), so a gain that autogain
  gave on loading, such as -3.7 dB, goes to -3 or -4 and on to 0. Each item names the gain it sets;
  the cell shows no reading of it.
- **The effect send starts off.** The manual gives each slot a send to the effect units and does
  not say how it starts. Platter keeps a slot out of the effects until its FX key is on, so an
  effect switched on for a track does not reach a sample by surprise; before this key existed every
  slot went through the effects.
- **Grid of a cell.** The manual, *Overview*, *Advanced Panel on the Remix Deck*, and *Advanced
  Usage Tutorials*, *Creating Remix Sets*, *Correcting Sample Beatgrid* (read 29 Nov 2026), moves
  the beatgrid of a sample left and right and gives its tempo minor steps, which stretch or narrow
  the grid; it names no step and no unit. `remix.cell.grid.set` puts the first beat of the sample
  -1 000 to 1 000 ms after its start, and the menu of the cell moves it 10 ms left or right, finer
  than a sixteenth at any tempo a DJ plays. A cell starts on the beat of the clock from that place:
  later in the sample when it is positive, so a sample with silence or an upbeat before its first
  beat lands on the beat; when it is negative a loop starts that far before its end and goes round,
  and a one-shot, which cannot start before its sample, starts at its beginning. Reversed, the
  same place is counted from the end. Under punch the place counts the run from there. The tempo
  of a cell is set by `remix.cell.bpm.set`, any tempo from 20 to 400, and the menu of a cell
  with a tempo moves it a tenth of a beat per minute up or down, or plays it at its own speed
  (`remix.cell.bpm.clear`): a tempo a tenth off drifts less than a sixteenth in 64 bars at 125
  BPM. A cell at its own speed has no tempo for the menu to step from; its tempo comes back with
  `remix.cell.bpm.set` or a new load. A set keeps the grid and the tempo.
- **Not yet:** colours. A capture is
  chosen in the menu of the cell, where the manual drags the title of the deck onto the cell. The grid is empty when Platter starts and the type of a remix deck is
  not kept in the settings: it starts as a track deck. A restart of the engine, on a change of
  audio device, empties the grid too; the deck stays a remix deck.
- **Punch counts the run, not the loop before.** The manual starts a punched cell from the place
  the previous sample had reached, fixed to the timeline of the deck. Platter counts the beats since
  the first cell of the run started: the same place while the samples are as long as each other, and
  a place in time with the run when they are not, where the place inside a shorter loop that went
  round would jump back. A run ends when nothing in the slot plays or waits.
- **A boundary counts the beats of the clock**, not bars of a track: with four beats the boundary is
  every fourth beat since the engine started, which is not tied to the downbeat of a deck.

- **The capture from the loop recorder** follows the capture from a deck, as the manual gives no
  steps for it: it is chosen in the menu of the cell, takes the whole loop in loop mode at the
  tempo it was recorded at, and is refused while a pass or an overdub runs rather than wait for
  its end, so a cell never holds half a pass. The loop recorder goes on as it was.
- **The name of a cell from the loop recorder** is *Loop recorder* in English in both languages
  for now: the engine names cells, and it has no texts of its own.

- **Two preferences of the manual are left out.** Starting the deck on a trigger does not apply,
  as a remix deck has no transport; one-shots ignoring the punch mode is how Platter always plays
  them. Saving an edited set by itself is the preference of auto-save, under *Sets*.

## Edge cases

- The same file in two sets is one track of the collection and one row of *Samples*; deleting one
  of the sets keeps it listed.
- A file that was a track of the collection before a set named it stays the track it was, with its
  tags, grid and play count.
- A capture written into `Samples` is taken into the collection when a set that holds it is saved,
  not when it is captured.

- Triggering an empty cell does nothing; the slot keeps playing what it played.
- A filter position outside -1 to 1, or not a number, is refused and the slot keeps the one it
  had.
- The effect send, the cue and the filter of a slot act on the cell it plays and the one that
  fades out of it alike, and stay as they are while the slot is silent.
- A file that cannot be decoded, or is longer than 64 seconds, leaves the cell as it was and
  reports the error.
- Loading into a cell that plays or waits stops it with the fade, then replaces its sample; the
  new sample starts when the cell is triggered again.
- A one-shot that ends while another cell of its slot waits leaves the slot silent until the
  boundary.
- A tempo of the clock that cannot be used (not finite, zero) plays a synced cell at its own speed.
- The grid of a deck of another type runs on unheard, as the preview player does: a cell started
  before the change of type is in its place, in time, when the deck is a remix deck again.
