# HID controllers

Many DJ controllers talk to the computer as USB HID devices instead of, or beside, MIDI. This note
covers how a mapping names the controls of a HID device, how Platter reads its reports and how they
become commands. Mappings of MIDI controllers, whose file this extends, are in
`docs/behavior/controllers.md`.

## What the public sources say

- **The public manual**, chapter on configuring a MIDI controller, sections *Device Setup Section*
  and *Device Mapping Section*, and *Preferences*, *Controller Manager page*, read on
  22 November 2026: the controller manager holds mappings for the computer keyboard, MIDI
  controllers and some HID devices, and learn mode works with HID controls such as the keyboard and
  the mouse. It offers no generic HID mapping: the HID devices it maps are those of its own vendor,
  with mappings it ships.
- **Device Class Definition for HID 1.11**, USB Implementers Forum,
  <https://www.usb.org/sites/default/files/hid1_11.pdf>, read on 22 November 2026: a device sends
  its data in input reports (section 5.6, *Reports*); a device that sends several kinds of report
  on one endpoint puts a one-byte report ID before the data of each (section 5.6); multibyte values
  are little-endian (section 5.8, *Format of Multibyte Numeric Values*). The computer sends data
  to the device in output reports, numbered the same way (section 5.6).
- **The public manual**, chapter on configuring a MIDI controller, sections *Assignment Table
  Section* and *Assignable MIDI Controls*, read on 29 November 2026: an assignment is an input
  or an output; outputs, added with their own button, drive the LEDs and meters of a controller
  that takes feedback and show the state of the software, such as a deck that plays, a loop that
  is on or the type of a hotcue; a state that holds or not, such as a loop, is sent as 1 or 0.
  The manual says nothing of HID outputs, gives an output no options of its own, and does not
  say when the state is sent.

## What Platter does

A HID device is mapped by the same TOML file as a MIDI controller, its bindings naming a part of a
report with `hid` in the place of `midi`. Platter reads the raw input reports of the device; it does
not read the report descriptor, so the mapping says where each control is.

```toml
[[binding]]
hid = "bit 1 0 3"
command = "deck.play_pause"
deck = "a"

[[binding]]
hid = "word 1 4"
command = "mixer.fader.set"
deck = "a"
param = "position"

[[binding]]
hid = "byte 1 6"
control = "encoder"
encoding = "counter"
command = "browser.move"
param = "delta"
```

- `hid` names a control by its report, its byte and, for a key, its bit:
  - `bit R B N`: bit `N` (0 the lowest, to 7) of byte `B` of report `R`. A button: set is down.
  - `byte R B`: byte `B`, 0 to 255. A fader, or an encoder with `control = "encoder"`.
  - `word R B`: bytes `B` and `B + 1`, little-endian, 0 to 65 535. A fader.
- `R` is the report ID, 1 to 255, and `B` counts from 0 at the first byte after it. `R` = 0 is a
  device that numbers no report: `B` counts from the first byte of the report. A report whose ID is
  not that of a binding does nothing for it.
- A control acts only when its part of the report changes from the last report with the same ID. The
  first report of a device after it opens counts as a change from all zeros, except for an encoder
  counter, which takes it as its starting value.
- **Buttons** follow the MIDI buttons: `hold`, `release`, modifiers and `when` mean the same.
- **Faders**: the value over its maximum (255 or 65 535) becomes a number from 0 to 1, or from the
  bottom to the top of `range`; `invert` turns it upside down.
- **Encoders** on a byte: `encoding = "7f-01"` (the default) reads 1 to 127 as steps up and 255 down
  to 129 as steps down, 255 being one; `"3f-41"` reads 129 and above as steps up, 129 being one, and
  127 and below as steps down, 127 being one (0 and 128 are no step); `"counter"` reads a position
  that counts up and down and goes round, so a step is the difference from the previous report,
  from -128 to 127. `param`, `step`, `up` and `down` mean the same as for MIDI encoders, with at most
  16 commands for one report.
- A mapping may hold MIDI and HID bindings; the MIDI ones act on MIDI messages and the HID ones on
  reports.

### Devices

- Platter lists the HID devices of the system with their name, vendor and product numbers and
  the usage page and usage of the interface: a controller often shows several interfaces. It
  opens the first one that matches all five.
- The reports of an open device wait in a queue of their own, in the order they arrived; when the
  queue is full a report is counted and lost. A report longer than 1 024 bytes is cut there.
- Reading runs on a thread of its own, never on the audio thread or the interface thread.
- A device that cannot be found or opened is an error naming it. A device that is unplugged while
  open stops sending, and its queue says it is gone.
- A device that is let go stops being read at its next report or error: a read that waits for the
  device cannot be cut short (`docs/decisions/0044-hid-devices.md`).

### In the controller manager

The input of a controller on the Controllers page of the preferences lists the MIDI inputs of the
system and then its HID devices, at most 64, each named by its name, its vendor and product
numbers and the usage page and usage of its interface: `Pad (HID 1234:abcd, ff00:0001)`. Choosing
one (`midi.hid.set`) makes the controller read that device with its mapping, whose `hid` bindings
act on its reports; choosing a MIDI input again (`midi.input.set`) goes back to messages. The
settings file keeps the device under `hid` in the entry of the controller, with its name and its
four numbers, and Platter opens it at start like a MIDI input. A device that is not there, or that
the system keeps, leaves the controller closed with the error on the page and in the log.

### Learn

Learn on a HID controller works as on a MIDI one, as the manual has it work with HID controls: the
selected assignment takes the control that moves next. Platter compares each report with the last
one of the same ID and takes the first byte after the ID that changed: an assignment of a fader or
an encoder (one with a parameter) gets `byte R B`, and a button gets `bit R B N`, the lowest bit of
that byte that went on; a release, which turns no bit on, names no button. The first report of
each ID after Learn is switched on is where the controls stand, not a move. The mapping file keeps
the bindings of either kind, and a control learned of one kind replaces one of the other.

### Lights

A mapping lights the controls of a HID device by writing its output reports. Platter reads no
descriptor, so the mapping declares each output report it writes, by its ID and the number of
bytes after it, and each light says which bit or byte of it follows which state:

```toml
[[hid_report]]
report = 128
length = 32

[[light]]
hid = "bit 128 0 0"
state = "deck.playing"
deck = "a"

[[light]]
hid = "byte 128 5"
state = "deck.hotcue"
deck = "a"
slot = 1
on = 127
off = 0
```

- `hid_report` has `report`, the ID, 0 to 255 (0 for a device that numbers no report), and
  `length`, 1 to 1 023 bytes. At most 16 reports, each declared once.
- `light` has `hid`, a `bit R B N` or a `byte R B` of a declared report, inside its length;
  `state`; and `deck`, `a` to `d`, for a state of a deck. A bit is set while the state holds
  and clear otherwise. A byte takes `on` while it holds and `off` otherwise, 0 to 255, 255 and
  0 when they are not given; a bit takes neither. At most 1 024 lights, and no two on the same
  bit, nor a byte light on a byte another light uses.
- The states: `deck.loaded`, `deck.playing`, `deck.sync`, `deck.key_lock`, `deck.loop` (a loop
  is set), `deck.flux`, `deck.reverse`, `deck.beat` (the beat tick, on for a moment at each
  beat), `deck.pre_listen`, `deck.master` (the deck is the tempo master), `deck.hotcue` with
  `slot` 1 to 8 (the slot keeps a cue), and, without a deck, `clock.quantize` and `clock.snap`.
- A report is sent whole: its ID, then its bytes, those that no light uses at 0. A device that
  numbers no report gets a 0 before its bytes, as the system wants.
- Platter works out the reports at each frame of the window from the state of the engine and
  sends those that changed, and all of them once the device opens. The device is written by a
  thread of its own; when reports of one ID wait, only the last is sent, so a slow device shows
  where the state stands, not each step.
- A device is opened for writing only when its mapping has lights. One that cannot be written
  is read all the same, and the log says its lights stay off. When a write fails, the log says
  so once and nothing more is sent.
- When the controller closes, at exit or when its mapping or device changes, nothing more is
  sent: the lights stay as they were until the device is opened again and gets its reports.
- The controller manager edits the bindings of a file and keeps its reports and lights as they
  are: they are written by hand.

## Differences

- **No shipped mappings.** Platter ships no mapping for any HID device: the layout of the reports of
  a controller is the vendor's, and Platter only maps a device from a public description or from what
  its user finds. Mappings are written by hand.
- **Lights are bits and bytes of output reports, written by hand.** No screens, no feature
  reports, no colours of their own beyond the value of a byte, no blinking, no meters, and no
  modifier conditions on a light: what the documented application sends to a light is not in
  its manual, and these are left for when a device needs them. The report descriptor is not
  read, so the mapping gives the length of each output report.
- **The states a light follows are a short list**, those of the keys of a deck and of the
  clock. The manual has an output for each input; the rest come when a mapping needs them.
- **Learn takes the first byte of a report for its ID.** For a device that numbers no report,
  whose first byte is data, and for a fader of 16 bits (`word`), the binding is written by hand;
  the descriptor would say which, and it is not read. Several controls that change in one report
  give the first of them.
- **The list of devices is read when the Controllers page opens**, like the MIDI inputs: a device
  plugged in later shows the next time.

## Edge cases

- A report shorter than a binding needs leaves that binding as it was.
- A binding with a bit above 7, or `word` on a report ID of 0 at byte 1 023, is a mistake of the
  file and refused with its number.
- An encoder counter that jumps by more than 127 in one report counts the short way round.
- A light on a report not declared, past its length, or on a bit or byte another light uses is
  a mistake of the file and refused with its number, as is a report declared twice.
- Lights in the mapping of a controller that reads a MIDI input do nothing: MIDI controllers
  have no lights yet.
- A light of a deck that is not loaded follows the deck all the same: `deck.playing` is off,
  `deck.loaded` too.
- A fader binding on a `bit` control is a mistake; `encoding` on a `word` is a mistake.

## Tests

`cargo test -p platter-control --test hid` (the bindings and reports),
`cargo test -p platter-control --test lights` (the lights and the output reports they make),
`cargo test -p platter-device-io` (the queue of reports, and the output that keeps the last
report of each ID) and `cargo test -p platter --bins` (a report through the mapping of the
application, the device kept in the settings file, learn from reports, each state a light
follows, and the lights of a file kept through the edits of the page), with synthesised reports
only. Listing the devices was tried on Windows x64; opening, reading and lighting a real
controller was not: no HID DJ controller was at hand (`ROADMAP.md`, checks waiting for
equipment).
