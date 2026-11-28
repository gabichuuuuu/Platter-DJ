# Pattern player

The pattern player is a drum machine inside an effect unit: a sequence of short sounds, in time
with the master clock, laid over the signal the unit takes, which each kick ducks. It strengthens
a track whose low end is weak, carries a mix through a break or plays on its own on an empty deck.
The sounds are Platter's own, synthesised in code; no sample of any other product is used.

## What the public manual says

*Advanced Usage Tutorials*, section *Using the FX Unit in Pattern Player Mode*, with its parts on
basic operation, applying it to a deck, using it as a single deck, the routing modes and editing
patterns, read on 28 November 2026:

- The pattern player is a mode of an effect unit, chosen in the mode selection of the unit, like
  its group and single modes. It is assigned to decks like any unit.
- Play starts the sequence, in time with the master clock. A volume sets the level of the sounds.
- On a deck the sounds join its signal, which they duck, so a kick can be laid under a track with
  weak lows. Alone on an empty deck the unit has the equaliser and the filter of that channel.
  The units of a channel act in their order, so a later unit processes the sounds of an earlier
  one.
- In post-fader routing the sounds are heard whatever the fader, equaliser and filter of the
  deck do; at the insert point they go through them; in send routing the unit acts as a deck of
  its own.
- The steps of a pattern are switched on and off in its grid, which edits the patterns the unit
  comes with. An edit stays while another pattern is chosen and the first chosen again; a
  snapshot of the unit keeps its settings.
- The manual lists no kits, sounds or patterns, gives no ranges for its controls and does not say
  how the sequence starts or how the ducking behaves.

## What Platter does

- **The mode.** `fx.unit.mode.set` takes `pattern` beside `group` and `single`. The change fades
  as the other changes of mode do. Routing, assignment and the order of the units work as for
  any unit (`docs/behavior/effects.md`).
- **The sequence.** Sixteen steps, each a quarter of a beat, a sixteenth note, make one bar of
  four beats. The step that sounds is the one the master clock is in, counted from its beats, as
  the boundaries of a remix deck are, so the pattern is always in time with the clock.
  `fx.pattern.play.toggle` starts the sequence on the next step and stops it; a sound that rings
  when the sequence stops rings out. Only the step after the last one heard sounds: a clock that
  jumps, a received clock started again, or a unit that was not heard for a while, while no
  channel went through it or another mode was chosen, counts again from where the clock is and
  waits for the next step instead of hitting in the middle of one.
- **The kits.** Four kits of four voices each: *Punch* (kick, snare, closed and open hat),
  *Clap* (kick, clap, closed hat, shaker), *Percussion* (kick, rim, tom, shaker) and *Deep* (the
  kick, clap, closed hat and tom tuned down). The first voice of every kit is its kick. Each voice
  is a small synthesiser: a sine whose pitch falls, for the kick and the tom, or white noise
  through one-pole filters, for the snare, clap, hats and shaker, under an exponential envelope.
- **The patterns.** Eight patterns, the same for every kit: *Four to the floor*, *Open hats*,
  *Half time*, *Broken*, *Rolling*, *Shuffle*, *Kick only* and *Fill*. `fx.pattern.select` loads
  one into the unit; `fx.pattern.step.toggle` switches one step of one voice. The unit shows the
  name of the pattern loaded last, also once its steps have been edited.
- **The controls.** `fx.pattern.volume.set`, 0 to 1, 0.7 by default; `fx.pattern.pitch.set`, -12
  to +12 semitones, for every voice at once; `fx.pattern.decay.set`, 0 to 1, from a quarter of
  the length of each sound through its own length at 0.5 to four times it; `fx.pattern.duck.set`,
  0 to 1, how far each kick lowers the signal the unit takes, which comes back with a time
  constant of 150 ms; off by default.
- **The level.** The sounds are added after the ducked input; the dry/wet knob of the unit does
  not act in this mode, and the panel shows the volume in its place. The four voices are summed
  at 0.4 before the volume, so that the four of a kit hit at once at full volume stay below full
  scale.
- **The panel.** The mode of a unit is a select of *Group*, *Single* and *Pattern*. In pattern
  mode the panel holds the volume knob, the kit and pattern selects over the *Play* key, a row of
  sixteen step keys for each voice with the four beats a little apart, and the knobs of pitch,
  decay and ducking (`EffectUnit` in `docs/design/DESIGN.md`).
- **Not kept.** The mode is kept in the settings file with the other settings of the unit; the
  kit, the steps and the knobs of the pattern player are not, and start from their defaults.

| Command | Effect |
| --- | --- |
| `fx.unit.mode.set` | `mode` `group`, `single` or `pattern` |
| `fx.pattern.play.toggle` | Starts the sequence on the next step, or stops it |
| `fx.pattern.kit.set` | `kit` 1 to 4 |
| `fx.pattern.select` | `pattern` 1 to 8: its steps replace those of the unit |
| `fx.pattern.step.toggle` | `voice` 1 to 4, `step` 1 to 16 |
| `fx.pattern.volume.set` | `level` 0 to 1 |
| `fx.pattern.pitch.set` | `semitones` -12 to 12 |
| `fx.pattern.decay.set` | `amount` 0 to 1 |
| `fx.pattern.duck.set` | `amount` 0 to 1 |

## Differences

- **Platter's own sounds and patterns.** The manual's kits and patterns are not listed and are not
  used; Platter synthesises four kits of its own and writes eight patterns.
- **One pattern per unit.** An edit stays in the unit until another pattern is loaded, which
  replaces it; the manual keeps the edit of each pattern. A snapshot of the unit is not taken in
  this mode yet.
- **The bar counts the clock.** A bar starts on every fourth beat since the engine started, not
  on the downbeat of a deck, as for the remix deck.
- **The ducking follows the kick only**, the first voice of the kit.
- **A player for each channel.** Each channel the unit is assigned to has a pattern player of its
  own, as it has the effects of the unit, and all follow the same clock and the same settings. A
  unit on two channels plays its sounds on both, twice as loud in the mix; the manual does not say
  what it does then.
- **The mode is a select**, not a key for each mode as the panel has for group and single mode:
  three keys do not fit beside the dry/wet knob.

## Edge cases

- A tempo that is not a positive number reads as 120 BPM, as for every effect.
- A kit or a pattern out of range is refused; a step or a voice out of range too.
- Stopped, the unit passes its input untouched once its sounds have rung out.
- Every voice of a kit hit at once at full volume, at the extremes of pitch and decay, stays
  below full scale on one channel; a unit on several channels adds as many copies before the
  limiter of the master.
- On a channel with no track loaded, the sounds are heard alone.

## Tests

- `cargo test -p platter-dsp pattern`: a kick on each beat hits on the beats of the clock, the
  start waits for the next step, a stopped player passes its input, the kick ducks the input and
  lets it back with its release, every sound of every kit at the extremes of pitch and decay
  stays finite, audible and below full scale and falls silent, a clock that goes back hits
  nothing late, and a player left unheard for a while waits for the next step.
- `cargo test -p platter-dsp --test effects`: in pattern mode a chain passes its input untouched
  while stopped and lays the kick over it at a dry/wet of zero.
- `cargo test -p platter-engine --test pattern_player`: a channel with no track through a playing
  pattern player is heard and falls silent once stopped; each command changes the unit, and a
  value out of range, from text or built in code, is refused and changes nothing.
- `cargo test -p platter-engine --test realtime_memory`: the processor neither allocates nor
  frees while a pattern player plays and ducks a deck.
- `cargo test -p platter-ui-egui --test panels`: the panel of a unit in pattern mode holds a
  control for each of its commands, in English and Spanish, with no two overlapping.

Synthesised signals only; nothing was listened to.
