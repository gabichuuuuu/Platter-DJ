# 0047. Broadcast connection: the source protocol of Icecast over plain TCP

Status: accepted (M5).

## Context

The coded mix (`docs/decisions/0046-broadcast-encoding.md`) has to reach the streaming server
the user runs or rents (`docs/behavior/broadcasting.md`). The public manual names a server of the
kind of Icecast and lists its address, port, mount, password and metadata, but not the protocol.
The application opens no connection without an explicit user action (`AGENTS.md`, *Privacy*),
and no new dependency enters without the maintainer.

## Options

- **The source protocol of Icecast 2.4 and later**, as its documentation describes it (the NEWS
  file of version 2.4.0 that comes with the server): one HTTP/1.1 `PUT` to the mount, Basic
  authentication, a `Content-Type`, no chunked body, `Expect: 100-continue` allowed. Written on
  `std::net` alone: a request head, a reply head and base64.
- **The older `SOURCE` method** of the same server, or the protocol of the other common server,
  which need a password line before HTTP and are kept by newer servers for old clients only.
- **A client library**: the one of the server project, libshout, is under the LGPL, which
  Platter does not link; an HTTP crate would be a new dependency for a request of a few lines.
- **TLS** to the server, which needs a TLS crate; a proxy, which the manual lists, needs the
  CONNECT method and a setting of its own.

## Choice

The `PUT` of Icecast, over plain TCP, in the module `source` of `platter-broadcast`; the module
`session` joins it to the encoder. No TLS and no proxy for now: both wait for a decision of the
maintainer, the first on a dependency.

On the engine side the broadcast copies the mix recorder (`docs/decisions/0035-mix-recorder.md`):
the processor hands each frame of the master to a queue of four seconds, a full queue drops and
counts the frame, and a worker thread of its own connects, codes and sends. The processor starts
sending only when the worker reports that the server took the stream, so the wait for the server
leaves nothing stale in the queue. A connection that fails or is lost stops the broadcast and
says why; Platter does not connect again by itself, since that would open a connection nobody
asked for at that moment.

The connection to each address, the reply of the server and each write are bounded by ten
seconds. The reply is read up to 8 KiB, and only its status and a cleaned reason of up to 80
characters reach the user. The password is kept in a type whose `Debug` hides it, and is sent
only inside the `Authorization` header.

## How it was measured

`cargo test -p platter-broadcast`: the request is checked header by header, the texts of the
user cannot add a header, settings that cannot be sent are refused, and the reply is parsed with
100, 2xx, 401, 403 and replies that are not HTTP or never end. A stand-in server on the loopback
interface takes a second of stream, refuses a password, reports a busy mount, never answers or is
not there, and hangs up while the stream goes up.

`cargo test -p platter-engine --test broadcast --test realtime_memory`: the engine goes on air
against the stand-in, sends a second of the mix with no frame dropped, counts every byte the
server received, and turns itself off with the reason of a refusal; the processor neither
allocates nor frees while the broadcast takes the master.

A black-box run against Icecast 2.5.0 on the loopback interface, 28 November 2026, with its own
configuration and nothing else touched: the stream was taken and listed as Opus at 44.1 kHz in
two channels; the name, description, genre and address sent in the `Ice-Name`,
`Ice-Description`, `Ice-Genre` and `Ice-Url` headers showed on its status page; a listener
received the Ogg Opus headers and the audio; a wrong password got 401 and a second source on the
same mount 409. Nothing was listened to.
