# 0047. Desk templates

Status: proposed. The milestone is the maintainer's choice.

## Context

DJs learn on club hardware: two or four players at the sides, a mixer between them with one
vertical strip per channel, effect units beside or above the mixer. Other desks are built round
a rotary mixer, a two-channel battle mixer or an all-in-one controller. A DJ who moves from one to
another looks for each control where that kind of hardware puts it.

Platter's layouts (`docs/behavior/interface.md`, *Layouts*) choose what the window shows, not
where. `Arrangement` in `crates/ui-egui/src/layout.rs` holds the number of decks, the deck size
and four switches; `crates/ui-egui/src/shell.rs` places every zone at fixed sizes: a window
designed 1440 by 900 points, deck columns of 520, the mixer of 396 between them, A over C on the
left and B over D on the right.

Part of what such a desk does already exists: the equaliser and filter models
(`docs/decisions/0032-mixer-models.md`), the crossfader curves (`mixer.crossfader.curve.set`) and
the insert, post-fader and send routing of the effect units (`docs/behavior/effects.md`).

`AGENTS.md` admits the public user manual of DJ hardware as a source: a layout may follow the
arrangement and the functions of a documented device control for control, and its look, its name
and the name of its maker stay out of Platter.

## Options

- **More built-in layouts in code.** Each desk written in `shell.rs`. Enough for one or two;
  every further desk is a change of the application, and a user cannot add one.
- **Templates as declarative files.** A template names the units of a desk, places them on a
  grid, picks the variant of each and sets the functions of the mixer. Platter ships some and a
  user loads others from a file, as with controller mappings: TOML, no scripting.
- **Skins with images.** A file brings its own pictures, colours or fonts. Rejected: the closed
  decision on the interface keeps Platter's look on every screen, and a skin would let a
  template turn into a picture of a product.

## Choice

Templates as declarative TOML files.

- **What a template holds.** Its name; the units of the desk (decks, mixer, effect units,
  parallel lanes, browser), each on a cell of a grid and with a variant; the functions of the
  mixer it sets: equaliser model, filter model, crossfader curve and effect routing. Columns and
  rows have a size in points or a share of the rest, so the rule of a wider window (the decks
  share the extra width, the mixer keeps its own) is something a template states. The status
  header stays at the top of every template.
- **Nothing that changes the look.** No image, colour, font or text shown in the interface other
  than the template's name. Every variant is a component of `docs/design/`, drawn with its
  tokens: a template moves controls and sets what they do, never how they look.
- **Built-in templates follow documented devices and are named by kind.** A built-in template
  may follow one documented device control for control: its players, its mixer and its effect
  units where its public manual puts them, with the functions the manual describes. Its name says
  what kind of desk it is, never which product: working names `Club booth`, `Rotary`, `Battle`,
  `All-in-one`, with the number of channels where two templates share a kind. Today's four
  layouts (`Mixing`, `Parallel`, `Preparation`, `Browser`) become the first built-in templates
  and keep their rectangles.
- **Personal templates.** Today's personal layouts become templates and the settings file
  keeps reading them; a template can be loaded from a file and saved to one. `Ctrl+1` to `Ctrl+9`
  keep choosing the first nine of the list. The commands are named in the behaviour note before
  they are built.
- **A template file is untrusted input.** The size of the file and the number of units and of
  cells are bounded before anything is allocated. Unknown units or variants, overlapping cells, a
  unit below its smallest size, a grid that does not fit the window, or a function the engine
  does not have (a fourth equaliser band) refuse the file with a notice that names the line; the
  active layout stays.
- **Sources.** The arrangement and the functions of each built-in template come from the public
  manual of its documented device, cited by section in its behaviour note. Where the manual does
  not describe a function, such as the exact curve of a fader, the template leaves Platter's own
  in place.

## Steps

1. **Zones as data.** `shell.rs` reads its geometry from a template; the four layouts of today
   are written as templates. Nothing visible changes.
2. **The file.** Format, loading, limits and commands, after the behaviour note.
3. **The variants**, each after its section in `docs/design/DESIGN.md`: a channel strip with four
   bands (`docs/decisions/0032-mixer-models.md` leaves the fourth band waiting for it), a channel
   level set by a rotary knob, effect units beside the mixer, a deck face built round a platter,
   and more than four mixer channels, which first needs a decision on what feeds the channels
   beyond the decks.
4. **Built-in templates**, one per documented device the maintainer chooses, each with its
   behaviour note.

## How it was measured

Not measured: nothing is built. The steps are checked this way:

- Step 1: the rectangles of every built-in layout, at 1440 by 900 and in a wider window, equal
  to today's (the zone tests of `crates/ui-egui/src/shell.rs`).
- Step 2: the loader refuses a file over each limit, with overlapping cells or with unknown keys;
  the check that no panel paints a colour outside the tokens runs over every built-in template.

## Consequences

- `shell.rs` loses its fixed sizes; the 1440-point design becomes the default template.
- Before the manual of a device is first cited, the names of the device and its maker join
  `cargo xtask cleanroom`.
- Several variants have no component in the design system yet; each waits for its section.
- Which documented devices come first, and in which milestone, is the maintainer's choice.
