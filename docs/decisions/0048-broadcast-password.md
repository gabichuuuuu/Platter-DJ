# 0048. The broadcast password is not written to disk

Status: accepted (M5).

## Context

The Broadcasting page of the preferences sets where the mix goes: the address, port, mount and
user of the server, the password, the bitrate and what listeners see of the stream. Every other
preference is kept in the settings file, a plain TOML file in the folder of the settings. The
password opens the server to anyone who has it; written there, it is readable by any program and
any backup that reads the folder.

## Options

1. **Write it to the settings file**, like the other settings. Simple, and the user types it
   once; but it sits in plain text beside settings people copy, share and attach to reports.
2. **Keep it in the credential store of the system** (Windows Credential Manager, the macOS
   keychain, the Secret Service on Linux). Safe at rest, but it needs a dependency for each
   system, or `unsafe` FFI, and neither is approved.
3. **Keep it in memory only**, for as long as Platter runs, and ask for it again each session.

## Choice

Option 3. The password is held by the application while it runs and handed to the engine with
the other settings of the broadcast; it is never written to the settings file, the log, a
snapshot or any `Debug` output, and the page shows only whether one is set. Every other setting
of the page is kept under `[broadcast]`. A credential store can replace this later without
changing the page: it would fill the same field at start-up.

The connection has no TLS yet (`docs/decisions/0047-broadcast-connection.md`), so the password
crosses the network in plain text inside the Basic authentication of the request; the page says
so under its field.

## How it was measured

`cargo test -p platter --bins config`: a password found in the settings file is not read, and
the file written back holds no trace of it. `cargo test -p platter-ui-egui
--lib command`: the `Debug` text of the command that sets it does not hold it.
