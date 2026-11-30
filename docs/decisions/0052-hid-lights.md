# 0052. The lights of a HID controller: output reports declared in the mapping

Status: accepted (M5).

## Context

A HID controller lights its keys when the computer writes its output reports (Device Class
Definition for HID 1.11, section 5.6). The public manual has outputs beside the inputs of a
mapping, which show the state of the software on the LEDs of a controller, a state that holds or
not as 1 or 0; it gives an output no options of its own and says nothing of HID outputs or of
when the state is sent (`docs/behavior/hid-controllers.md`, *What the public sources say*).
Platter reads no report descriptor (`docs/decisions/0044-hid-devices.md`), so it does not know
how long an output report is or which byte a key lights. `async-hid` 0.5.3, read in its source in
the cargo registry: `write_output_report` takes the report ID first, 0 for a device that numbers
none; on Windows it pads the report to the length the device gives, on Linux it writes the bytes
as they are; `Device::open` opens for reading and writing at once, `open_readable` for reading
alone.

## Options

- **Lights in the mapping, over output reports the mapping declares** by ID and length: the same
  file and the same `bit` and `byte` words as the inputs, and a length Linux can rely on.
- **The length of each report taken from the report descriptor**: one key less in the file, and a
  descriptor parser the project does not have.
- **Output commands of a script per device**: closed out, mappings are declarative
  (`AGENTS.md`, *Controller mappings*).

## Choice

- `[[hid_report]]` declares an output report, `report` and `length`; `[[light]]` puts a `bit` or
  a `byte` of one of them on a state of Platter, with `on` and `off` for a byte. The states are a
  short list of the keys of a deck and of the clock, read from the snapshot of the engine the
  window reads; more come when a mapping needs them.
- Each frame of the window works out every declared report and sends those that changed since
  the last ones sent, all of them once the device opens.
- A device whose mapping has lights is opened once, for reading and writing; one that cannot be
  written is opened for reading alone and its lights stay off, said in the log. A mapping without
  lights opens the device as before, for reading alone.
- A thread of its own, `platter-hid-out`, writes the reports. What waits for it is the last report
  of each ID, not a queue, so a slow device never falls behind the state. A write that fails
  stops it, and the log says so once.
- Nothing is sent when the controller closes: the lights stay as they were.
- The controller manager keeps the tables of a mapping file it does not edit, the lights and the
  reports among them, so an edit or Learn does not lose them.
- The same `light` entries can name a MIDI note or control later; MIDI controllers have no lights
  yet.

## How it was measured

`cargo test -p platter-control --test lights`, Windows x64: a mapping with two reports and four
lights gives each report as its ID and its bytes, with only the lights that hold set; a light on
a report not declared, past its length, on a bit or byte taken, on a 16-bit word, with a state
that is not one, without its deck or slot or with one it does not take, or with a value on a bit
is refused with its number, as are a report declared twice, too long, empty or without a length,
and more than 16 reports; random reports and lights never panic (`--test untrusted`). `cargo test
-p platter-device-io`: of three reports put for the writing thread, two of the same ID, the last
of each waits, a long one is cut at 1 024 bytes, and a halt wakes a waiting thread with nothing
to send. `cargo test -p platter --bin platter`: each state a light follows, read from a snapshot,
and the lights of a file kept through an edit, a Learn and a delete on the Controllers page. No
HID controller was at hand, so writing a real device was not tried (`ROADMAP.md`, checks waiting
for equipment).
