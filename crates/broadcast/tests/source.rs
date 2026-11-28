//! The stream going up to a stand-in server on the loopback interface, which reads the request
//! as a server of the protocol in `docs/behavior/broadcasting.md` would and keeps what follows.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use platter_broadcast::{Broadcast, BroadcastError, Password, Server, SourceError};

const TIMEOUT: Duration = Duration::from_secs(5);

/// A server on a free port that answers the head of the request with `reply` and gives back
/// the head and the bytes that came after it, until the source closed or `keep` bytes came.
fn stand_in(reply: &'static str, keep: usize) -> (u16, JoinHandle<(String, Vec<u8>)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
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
        let head = String::from_utf8(received[..end].to_vec()).unwrap();
        let mut body = received[end..].to_vec();
        socket.write_all(reply.as_bytes()).unwrap();
        while body.len() < keep {
            match socket.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => body.extend_from_slice(&buffer[..read]),
            }
        }
        (head, body)
    });
    (port, handle)
}

fn server(port: u16) -> Server {
    Server {
        host: "127.0.0.1".to_owned(),
        port,
        password: Password::new("hackme"),
        ..Server::default()
    }
}

fn sine(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|frame| {
            let value = (frame as f32 * 0.05).sin() * 0.3;
            [value, value]
        })
        .collect()
}

#[test]
fn the_stream_goes_up_after_the_server_takes_it() {
    let (port, handle) = stand_in("HTTP/1.1 100 Continue\r\n\r\n", usize::MAX);
    let mut broadcast = Broadcast::start(&server(port), 44_100, 128, TIMEOUT, &|| false).unwrap();
    for block in sine(44_100).chunks(2 * 512) {
        broadcast.push(block).unwrap();
    }
    let sent = broadcast.finish().unwrap();
    let (head, body) = handle.join().unwrap();
    assert!(head.starts_with("PUT /platter.opus HTTP/1.1\r\n"), "{head}");
    assert!(head.contains("Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n"));
    assert!(head.contains("Content-Type: audio/ogg\r\n"));
    // What came after the head is the whole stream: its headers, then a second of audio.
    assert_eq!(body.len() as u64, sent);
    assert_eq!(&body[..4], b"OggS");
    assert_eq!(&body[28..36], b"OpusHead");
    assert!(body.len() > 10_000, "{} bytes", body.len());
}

#[test]
fn a_wrong_password_is_told_apart() {
    let (port, handle) = stand_in("HTTP/1.1 401 Authentication Required\r\n\r\n", 0);
    let error = Broadcast::start(&server(port), 48_000, 128, TIMEOUT, &|| false).err();
    assert_eq!(
        error,
        Some(BroadcastError::Source(SourceError::WrongPassword))
    );
    handle.join().unwrap();
}

#[test]
fn a_busy_mount_gives_the_reason_of_the_server() {
    let (port, handle) = stand_in("HTTP/1.1 403 Mountpoint in use\r\n\r\n", 0);
    let error = Broadcast::start(&server(port), 48_000, 128, TIMEOUT, &|| false).err();
    assert_eq!(
        error.map(|error| error.to_string()),
        Some("the server refused the stream (403 Mountpoint in use)".to_owned())
    );
    handle.join().unwrap();
}

#[test]
fn a_server_that_does_not_answer_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // The connection is taken by the system and the request read by nobody.
    let error = Broadcast::start(
        &server(port),
        48_000,
        128,
        Duration::from_millis(300),
        &|| false,
    )
    .err();
    assert_eq!(error, Some(BroadcastError::Source(SourceError::TimedOut)));
    drop(listener);
}

#[test]
fn nobody_listening_is_told() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let error = Broadcast::start(&server(port), 48_000, 128, TIMEOUT, &|| false).err();
    assert!(
        matches!(
            error,
            Some(BroadcastError::Source(
                SourceError::Connect(_) | SourceError::TimedOut
            ))
        ),
        "{error:?}"
    );
}

#[test]
fn a_lost_connection_ends_the_stream_with_an_error() {
    let (port, handle) = stand_in("HTTP/1.1 100 Continue\r\n\r\n", 0);
    let mut broadcast = Broadcast::start(&server(port), 48_000, 128, TIMEOUT, &|| false).unwrap();
    // The server has hung up; a write soon finds out.
    handle.join().unwrap();
    let audio = sine(4_800);
    let mut failed = None;
    for _ in 0..200 {
        if let Err(error) = broadcast.push(&audio) {
            failed = Some(error);
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        matches!(
            failed,
            Some(BroadcastError::Source(
                SourceError::Lost(_) | SourceError::TimedOut
            ))
        ),
        "{failed:?}"
    );
}

#[test]
fn a_server_that_answers_a_byte_at_a_time_still_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let dribbling = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        // Each byte comes well within the time of one read, but the reply never ends.
        while socket.write_all(b"H").is_ok() {
            thread::sleep(Duration::from_millis(50));
        }
    });
    let started = Instant::now();
    let error = Broadcast::start(
        &server(port),
        48_000,
        128,
        Duration::from_millis(400),
        &|| false,
    )
    .err();
    assert_eq!(error, Some(BroadcastError::Source(SourceError::TimedOut)));
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
    dribbling.join().unwrap();
}

#[test]
fn spaces_around_the_address_are_left_out() {
    let (port, handle) = stand_in("HTTP/1.1 100 Continue\r\n\r\n", 0);
    let mut spaced = server(port);
    spaced.host = " 127.0.0.1 ".to_owned();
    let broadcast = Broadcast::start(&spaced, 48_000, 128, TIMEOUT, &|| false);
    assert!(broadcast.is_ok(), "{:?}", broadcast.err());
    drop(broadcast);
    let (head, _) = handle.join().unwrap();
    assert!(head.contains("Host: 127.0.0.1:"), "{head}");
}

#[test]
fn a_stop_before_the_server_took_the_stream_sends_no_request_and_no_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let far = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(TIMEOUT)).unwrap();
        let mut received = Vec::new();
        let _ = socket.read_to_end(&mut received);
        received
    });
    let error = Broadcast::start(&server(port), 48_000, 128, TIMEOUT, &|| true).err();
    assert_eq!(error, Some(BroadcastError::Source(SourceError::Cancelled)));
    // The connection closed before the request, and so the password, went out.
    assert!(far.join().unwrap().is_empty());
}
