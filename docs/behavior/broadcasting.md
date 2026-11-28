# Broadcasting

Broadcasting sends the mix, as it plays, to a streaming server the user runs or rents, from
which listeners hear it over the internet. This note covers what the stream holds and how it
reaches the server; its settings page and the Broadcast key come with the next part of the work.

## What the public manual says

*Preferences*, section *Preferences – Broadcasting Page*, and *Advanced Operation*, section
*Broadcasting Your Mix* with its part *Streaming Protocol*, read on 22 November 2026:

- The mix is streamed to a server of the kind of Icecast, which the user sets up first. The
  preferences hold a proxy (none, the one of the system or a custom one), the address, port,
  mount path and password of the server, the format, which sets the quality and so the
  bandwidth, and the metadata listeners see: the address, name, description and genre of the
  stream. Most servers take port 8000.
- The source of the mix recorder must be the internal mix. A Broadcast key starts and stops the
  stream; lit, it is connected, and flashing, it could not connect.
- The manual lists no formats or bitrates and does not say what happens when the connection is
  lost.

## What Platter does

- **The stream.** The mix is coded as Opus in Ogg, after RFC 6716 (the codec,
  <https://www.rfc-editor.org/rfc/rfc6716>), RFC 3533 (the pages,
  <https://www.rfc-editor.org/rfc/rfc3533>) and RFC 7845 (Opus in Ogg,
  <https://www.rfc-editor.org/rfc/rfc7845>): an identification header and a comment header,
  each on a page of its own, then the audio in packets of 20 ms, ten to a page. The comment
  header names Platter as the vendor and holds no other comments.
- **The rate.** Opus codes at 48 kHz. The mix, at the rate of the audio device, is resampled to
  48 kHz with a windowed sinc that keeps its state from one block to the next. The pre-skip of
  the stream counts the delay of the resampler and of the encoder, and its last granule position
  ends it where the mix ended, so a player plays neither the delay nor the padding.
- **The bitrate.** 64, 96, 128, 192 or 256 kilobits per second, stereo; 128 by default.
- **The connection.** `broadcast.toggle` starts a broadcast to the server set for it and,
  pressed again, stops it. The stream goes to an Icecast server, 2.4 or later, with the source
  protocol its documentation describes: one HTTP/1.1 `PUT` to the mount, with Basic
  authentication, `Content-Type: audio/ogg`, `Expect: 100-continue` and the metadata as
  `Ice-Name`, `Ice-Description`, `Ice-Genre`, `Ice-Url` and `Ice-Public` headers
  (`docs/decisions/0047-broadcast-connection.md`). The settings are the address of the server,
  its port (8000 by default), the mount (`/platter.opus` by default), the user (`source` by
  default), the password, the bitrate, the name, description, genre and address of the stream,
  and whether a public directory may list it (off by default).
- **The states.** Off; connecting, from the press until the server takes the stream; on air.
  The mix goes up only once the server has taken the stream, so the wait leaves nothing stale.
  The snapshot gives the time on air, the frames the connection could not take in time and the
  bytes sent; until a new broadcast is on air its time and its dropped frames are zero, not
  those of the broadcast before.
- **The source.** The broadcast always takes the internal mix, after the limiter, whatever the
  mix recorder records.
- **A failure.** A connection that cannot start, or is lost, turns the broadcast off and says
  why: the server was not found or cannot be reached, did not answer within ten seconds,
  refused the user or the password, refused the stream with its status and reason, or the
  connection was lost. Platter does not connect again by itself.
- **The queue.** Four seconds of the mix wait for a slow connection; a frame that finds the
  queue full is dropped and counted, and the audio never waits for the network.

## Differences

- **Opus only.** The manual leaves the formats open; Platter codes Opus, a royalty-free codec
  that the servers and the browsers of today play. MP3 is left out: its free encoder is under the
  LGPL, which Platter does not link (`docs/decisions/0046-broadcast-encoding.md`).
- **No proxy and no TLS.** The manual lists a proxy; Platter connects directly and in plain
  TCP for now (`docs/decisions/0047-broadcast-connection.md`).
- **No reconnection.** The manual does not say what happens when the connection is lost;
  Platter stops and says why rather than opening a connection nobody asked for at that moment.
- **Not yet:** the settings page and the Broadcast key.

## Edge cases

- A device rate that is not 48 kHz, such as 44.1 or 96 kHz, is resampled; at 48 kHz the mix
  passes as it is.
- A tone above 24 kHz of a mix at 96 kHz is removed, not folded back.
- The end of the stream is padded with silence to a whole packet; the last granule position
  leaves the padding out.
- A setting that cannot be sent is refused before any connection: an empty address or one with
  a scheme or a slash, port 0, a mount that does not start with a slash or holds a space, `?`,
  `#` or `%`, a user with a colon, a password with a control character. Line ends in the
  metadata are left out, so no text can add a header. Spaces around the address are left out.
- The reply of the server is read up to 8 KiB and within ten seconds in all, however slowly it
  comes; one without an end, or that is not HTTP, is a reply Platter does not understand.
- An error once the server has been reached, such as a reset while the request goes out, says
  that the connection was lost, not that the server cannot be reached.
- The password appears in no snapshot, event, log or `Debug` output.
- A stop pressed while the server answers wins: the broadcast stays off. The attempt ends at
  the next point where it can: once connected, before the request and so the password go out,
  or once the server has answered, before any page of the stream. A connection already being
  opened finishes opening first, up to ten seconds. Until the attempt has ended, a new start is
  refused as busy.
- Changing the rate of the audio device ends a broadcast on air; its settings stay.

## Tests

`cargo test -p platter-broadcast`: the pages are read back with a CRC computed apart from the
writer, the headers are checked field by field, and the packets are decoded with libopus to a
sine of the right frequency, level, phase between the channels and length, from 44.1, 48 and
96 kHz. The request and the reply are checked against a stand-in server on the loopback
interface, a reply that comes a byte at a time among them. `cargo test -p platter-engine --test
broadcast --test realtime_memory`: the engine on air, a refusal, a stop while the server
answers, a new engine after a change of device and the audio thread free of allocations. A black-box run against Icecast
2.5.0 on the loopback interface is in `docs/decisions/0047-broadcast-connection.md`. Synthesised
signals only; nothing was listened to, and no server on the internet was tried.