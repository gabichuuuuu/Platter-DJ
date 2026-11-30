# 0050. Key lock of a remix slot through one stretch per slot

Status: accepted (M5).

## Context

The public manual gives each slot of a remix deck a key lock that keeps the key of its cells apart
from their speed; it has to be on for the pitch of a cell to be set (`docs/behavior/remix-deck.md`).
ADR 0042 left it for later: a cell plays at the tempo of the clock by plain resampling, its pitch
following its speed.

Key lock plays a deck through a timestretch session on a worker of key lock
(`docs/decisions/0021-key-lock-stretch.md`, `docs/decisions/0039-key-lock-threads.md`). A session
is built for one source, its length and its rate, and needs about 32 ms of work after a seek, which
a deck bridges with the plain read of its track.

Measured on 28 November 2026 in a project outside the repository, timestretch 0.16.0 with the
features of the workspace, release build, Windows x64, 48 kHz, on synthesised sines:

- A session holds 8.6 MB whatever the length of its source, from 1 to 20 seconds; the smallest
  `max_inflight_frames` it takes is the 65 536 Platter uses already.
- A session built without a length of its source plays; after a seek it plays what it is then
  given, so one session can play one sample after another.
- Given the frames of a 200 ms loop over and over, without a seek at its end, it plays on without
  a break: the largest step between two neighbouring samples was that of the sine itself.

## Options

- **A stretch per cell**, built for its sample: 64 per deck, 2.2 GB for four remix decks with key
  lock on in every slot.
- **A stretch per slot**, which takes the sample of each cell that starts: at most one cell of a
  slot plays, so sixteen stretches for four decks, the count of four stem decks with key lock.
- **Building a stretch at each trigger** on a worker: the trigger waits for the worker and the
  32 ms of work on top.

## Choice

- One stretch per slot, built when key lock is first turned on in it and kept while the engine
  runs. Its source has no end and runs at the rate of the engine: the worker reads it from the
  sample of the cell that plays, at the rate of the sample, interpolated between two frames as the
  plain read does, round and round for a loop, from the end for a cell played backwards.
- The audio thread names the cell in the seek that starts it; the samples reach the worker from
  the control side, through a queue of their own, whenever a cell is loaded or emptied, so the
  audio thread never holds the last copy of a sample. A sample the queue has no room for is sent
  again on the next poll.
- A cell that starts plays the plain read for 32 ms and then crossfades into the stretch, as a deck
  does after a jump; a loop does not start again at its end, so it pays this only when it starts. A
  cell that stops fades out what the stretch goes on to play.
- Only on the workers of key lock. Without them, the preference of the Audio page, the key of the
  slot turns on and the cells play at the pitch of their speed: sixteen stretches took 70 to 85 %
  of the audio thread there (ADR 0039).
- A deck that becomes a remix deck pauses the track it holds, whose stretches are then asked for
  nothing, so its four slots are all it plays through: sixteen stretches at most for four decks,
  the case ADR 0039 measured.
- The pitch of a cell in semitones, which the manual sets only under key lock, is the pitch the
  stretch plays that cell at; without key lock it is not heard.

## How it was measured

- The session figures above, from a program outside the repository written for this decision.
- `crates/engine/tests/remix_deck.rs`,
  `with_key_lock_a_slot_keeps_the_pitch_of_a_loop_played_faster`: a loop of a 440 Hz sine of 1 s
  at 100 BPM on a clock at 120 BPM plays at 528 Hz without key lock and at 440 Hz with it, with
  less than 0.05 of 528 Hz left, across two ends of the loop with no step larger than the sine's.
  The workers run pumped between blocks, as in the other tests of key lock. Measured over the
  whole two seconds at once, the correlation with 440 Hz falls to 0.107, the same whether key lock
  was on when the cell started or turned on while it played
  (`key_lock_turned_on_under_a_cell_that_plays_takes_that_cell`): it fits a steady offset of
  about 0.4 Hz in what the stretch plays, which a window of 0.2 to 0.5 s does not see, and no
  window shows 528 Hz. The tests measure in those shorter windows.
- The cost on the audio thread is that of ADR 0039: four stem decks with key lock, the same count
  of stretches, left 10 to 11 % of the audio thread on average. Not measured again with remix
  decks; nobody has listened to a slot with key lock.
