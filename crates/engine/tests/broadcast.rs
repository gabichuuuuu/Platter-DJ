//! The broadcast: `docs/behavior/broadcasting.md`. A stand-in server on the loopback interface
//! takes the stream as a server of the protocol would and keeps what it receives.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use common::{RATE, Rig, sine_file};
use platter_core::DeckId;
use platter_engine::{
    BroadcastSettings, BroadcastState, Command, EngineError, Event, Password, Server, Snapshot,
};

const WAIT: Duration = Duration::from_secs(10);

/// A server on a free port that answers the head of the request with `reply` and gives back
/// the bytes that came after it until the source closed.
fn stand_in(reply: &'static str) -> (u16, JoinHandle<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(WAIT)).unwrap();
        let mut received = Vec::new();
        let mut buffer = [0u8; 4096];
        let end = loop {
            let read = socket.read(&mut buffer).unwrap();
            assert!(read > 0, "the request ended before its head");
            received.extend_from_slice(&buffer[..read]);
            if let Some(at) = received.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let mut body = received[end..].to_vec();
        socket.write_all(reply.as_bytes()).unwrap();
        loop {
            match socket.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => body.extend_from_slice(&buffer[..read]),
            }
        }
        body
    });
    (port, handle)
}

fn settings(port: u16) -> BroadcastSettings {
    BroadcastSettings {
        server: Server {
            host: "127.0.0.1".to_owned(),
            port,
            password: Password::new("hackme"),
            ..Server::default()
        },
        ..BroadcastSettings::default()
    }
}

fn playing_rig(name: &str) -> Rig {
    let mut rig = Rig::with_deck_a(sine_file(name, 440.0, 3.0, 0.5, RATE));
    rig.send(Command::DeckPlay { deck: DeckId::A });
    rig
}

/// Polls the engine, rendering a little between polls, until `done` holds for its snapshot,
/// and returns the events seen.
fn poll_until(rig: &mut Rig, done: impl Fn(&Snapshot) -> bool) -> Vec<Event> {
    let deadline = Instant::now() + WAIT;
    let mut events = Vec::new();
    loop {
        events.extend(rig.engine.poll());
        if done(&rig.engine.snapshot()) {
            return events;
        }
        assert!(Instant::now() < deadline, "the broadcast did not answer");
        rig.run(0.01);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn the_mix_goes_up_once_the_server_takes_it_and_ends_with_the_stop() {
    let (port, server) = stand_in("HTTP/1.1 100 Continue\r\n\r\n");
    let mut rig = playing_rig("broadcast-on-air");
    rig.engine.set_broadcast(settings(port)).unwrap();
    rig.send(Command::BroadcastToggle);
    assert_eq!(
        rig.engine.snapshot().broadcast.state,
        BroadcastState::Connecting
    );
    poll_until(&mut rig, |s| s.broadcast.state == BroadcastState::OnAir);
    // The processor sends the master from the poll that saw the server take the stream.
    rig.engine.poll();
    rig.run(1.0);
    rig.engine.poll();
    let on_air = rig.engine.snapshot().broadcast;
    assert!((on_air.seconds - 1.0).abs() < 0.1, "{on_air:?}");
    assert_eq!(on_air.dropped_frames, 0);
    rig.send(Command::BroadcastToggle);
    assert_eq!(rig.engine.snapshot().broadcast.state, BroadcastState::Off);
    // The worker ends when the end of the broadcast reaches it through the queue.
    rig.run(0.05);
    let body = server.join().unwrap();
    // Everything the server took was counted, the last page included.
    let events = poll_until(&mut rig, |s| s.broadcast.bytes_sent == body.len() as u64);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, Event::BroadcastFailed { .. })),
        "{events:?}"
    );
    let sent = rig.engine.snapshot().broadcast.bytes_sent;
    assert_eq!(&body[..4], b"OggS");
    // A second of Opus at 128 kbit/s is some 16 kB; less means the audio did not go up.
    assert!(sent > 12_000, "{sent} bytes");
}

#[test]
fn a_refused_stream_says_why_and_turns_the_broadcast_off() {
    let (port, server) = stand_in("HTTP/1.1 401 Authentication Required\r\n\r\n");
    let mut rig = playing_rig("broadcast-refused");
    rig.engine.set_broadcast(settings(port)).unwrap();
    rig.send(Command::BroadcastToggle);
    let events = poll_until(&mut rig, |s| s.broadcast.state == BroadcastState::Off);
    let message = events.iter().find_map(|event| match event {
        Event::BroadcastFailed { message } => Some(message.clone()),
        _ => None,
    });
    assert_eq!(
        message.as_deref(),
        Some("the server refused the user or the password")
    );
    let snapshot = rig.engine.snapshot().broadcast;
    assert_eq!(snapshot.failure, message);
    assert!(!format!("{snapshot:?}").contains("hackme"));
    server.join().unwrap();
    // Once the worker hands the queue back, a new broadcast may start.
    let (port, server) = stand_in("HTTP/1.1 100 Continue\r\n\r\n");
    rig.engine.set_broadcast(settings(port)).unwrap();
    let deadline = Instant::now() + WAIT;
    while rig.engine.dispatch(Command::BroadcastToggle).is_err() {
        assert!(Instant::now() < deadline, "the queue did not come back");
        rig.engine.poll();
        thread::sleep(Duration::from_millis(5));
    }
    poll_until(&mut rig, |s| s.broadcast.state == BroadcastState::OnAir);
    assert_eq!(rig.engine.snapshot().broadcast.failure, None);
    rig.send(Command::BroadcastToggle);
    rig.run(0.05);
    assert_eq!(&server.join().unwrap()[..4], b"OggS");
}

#[test]
fn without_a_server_or_with_an_offered_bitrate_only() {
    let mut rig = Rig::new();
    assert!(matches!(
        rig.engine.dispatch(Command::BroadcastToggle),
        Err(EngineError::NoBroadcastServer)
    ));
    let mut odd = settings(8000);
    odd.kbps = 100;
    assert!(matches!(
        rig.engine.set_broadcast(odd),
        Err(EngineError::Value(_))
    ));
    assert_eq!(rig.engine.snapshot().broadcast.state, BroadcastState::Off);
}
