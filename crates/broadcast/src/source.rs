//! The source side of the protocol of an Icecast server: the stream goes up in the body of one
//! HTTP/1.1 `PUT` request to its mount, with Basic authentication (RFC 7617,
//! <https://www.rfc-editor.org/rfc/rfc7617>). Taken from the documentation that comes with the
//! server, its NEWS file of version 2.4.0: sources use `PUT`, must give a `Content-Type`, may
//! not send a chunked body, may ask for `Expect: 100-continue`, and the user of a source is
//! `source` unless the server says otherwise. `Ice-Public` and the metadata of the stream go as
//! request headers; `docs/behavior/broadcasting.md` says how they were checked.
//!
//! The server is untrusted: its reply is read up to a bound, within a time limit, and nothing of
//! it but the status and a cleaned reason reaches the user. The password is written into the
//! `Authorization` header and nowhere else: no `Debug` output or error shows it.

use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// The default port of a streaming server.
pub const DEFAULT_PORT: u16 = 8000;
/// The user of a source when the server sets no other.
pub const DEFAULT_USER: &str = "source";
/// The longest reply head read from the server.
const MAX_REPLY: usize = 8 * 1024;
/// The longest reason of the server shown to the user.
const MAX_REASON: usize = 80;
/// The longest mount, host, user, password or text of the metadata taken.
const MAX_FIELD: usize = 256;

/// A password, kept out of every `Debug` and `Display`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub fn new(password: impl Into<String>) -> Self {
        Self(password.into())
    }

    /// The password itself, for the request that sends it.
    pub(crate) fn reveal(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(hidden)")
    }
}

/// What listeners see of the stream. Empty texts are not sent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamInfo {
    pub name: String,
    pub description: String,
    pub genre: String,
    /// The address of a web page of the stream.
    pub url: String,
    /// The server may list the stream in a public directory.
    pub public: bool,
}

/// The server a stream goes to, as the user sets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
    /// A name or an address, without the scheme.
    pub host: String,
    pub port: u16,
    /// The path the stream is heard at, starting with a slash.
    pub mount: String,
    pub user: String,
    pub password: Password,
    pub info: StreamInfo,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: DEFAULT_PORT,
            mount: "/platter.opus".to_owned(),
            user: DEFAULT_USER.to_owned(),
            password: Password::default(),
            info: StreamInfo::default(),
        }
    }
}

/// Why a connection to the server could not start or went on no longer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceError {
    /// A setting cannot be sent as it is; the name of the setting.
    Setting(&'static str),
    /// The name of the server gives no address.
    UnknownHost,
    /// No address of the server took the connection, with the reason of the last one.
    Connect(String),
    /// The server did not answer, or stopped taking the stream, within the time given.
    TimedOut,
    /// The server refused the user or the password.
    WrongPassword,
    /// The server refused the stream, with its status and its reason.
    Refused { status: u16, reason: String },
    /// The server replied with something that is not HTTP.
    BadReply,
    /// The connection was lost once the server had been reached.
    Lost(String),
    /// The broadcast was stopped before the server took the stream.
    Cancelled,
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setting(name) => write!(f, "the {name} of the server is not valid"),
            Self::UnknownHost => f.write_str("the server was not found"),
            Self::Connect(reason) => write!(f, "the server cannot be reached: {reason}"),
            Self::TimedOut => f.write_str("the server did not answer in time"),
            Self::WrongPassword => f.write_str("the server refused the user or the password"),
            Self::Refused { status, reason } if reason.is_empty() => {
                write!(f, "the server refused the stream ({status})")
            }
            Self::Refused { status, reason } => {
                write!(f, "the server refused the stream ({status} {reason})")
            }
            Self::BadReply => f.write_str("the server gave a reply Platter does not understand"),
            Self::Lost(reason) => write!(f, "the connection to the server was lost: {reason}"),
            Self::Cancelled => f.write_str("the broadcast was stopped before it started"),
        }
    }
}

impl std::error::Error for SourceError {}

/// A stream going up to a server.
pub struct Source {
    socket: TcpStream,
    sent: u64,
}

impl Source {
    /// Connects to `server`, sends the request and waits for the server to take the stream.
    /// `timeout` bounds the connection to each address, the whole reply and, later, each
    /// write. `cancelled` is asked once connected, before the request goes out, and once the
    /// server has answered: a stop pressed in the meantime ends the attempt there.
    pub fn connect(
        server: &Server,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, SourceError> {
        let request = request(server)?;
        // The address the request was checked with, without the spaces around it.
        let addresses: Vec<SocketAddr> = (server.host.trim(), server.port)
            .to_socket_addrs()
            .map_err(|_| SourceError::UnknownHost)?
            .collect();
        let mut last = SourceError::UnknownHost;
        let mut socket = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, timeout) {
                Ok(connected) => {
                    socket = Some(connected);
                    break;
                }
                Err(error) => last = connect_error(&error),
            }
        }
        let mut socket = socket.ok_or(last)?;
        if cancelled() {
            return Err(SourceError::Cancelled);
        }
        let setup = |error: io::Error| lost_error(&error);
        socket.set_write_timeout(Some(timeout)).map_err(setup)?;
        socket.set_nodelay(true).map_err(setup)?;
        socket.write_all(request.as_bytes()).map_err(setup)?;
        let head = read_head(&mut socket, Instant::now() + timeout)?;
        accepted(&head)?;
        if cancelled() {
            return Err(SourceError::Cancelled);
        }
        Ok(Self { socket, sent: 0 })
    }

    /// Sends bytes of the stream.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), SourceError> {
        self.socket
            .write_all(bytes)
            .map_err(|error| lost_error(&error))?;
        self.sent = self.sent.saturating_add(bytes.len() as u64);
        Ok(())
    }

    /// Bytes of the stream sent so far.
    pub fn sent(&self) -> u64 {
        self.sent
    }
}

/// An error of opening the connection: the server could not be reached.
fn connect_error(error: &io::Error) -> SourceError {
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => SourceError::TimedOut,
        kind => SourceError::Connect(kind.to_string()),
    }
}

/// An error of a connection that is open: the server was reached.
fn lost_error(error: &io::Error) -> SourceError {
    match error.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => SourceError::TimedOut,
        kind => SourceError::Lost(kind.to_string()),
    }
}

/// The head of the request, checked field by field.
pub(crate) fn request(server: &Server) -> Result<String, SourceError> {
    let host = server.host.trim();
    if host.is_empty()
        || host.len() > MAX_FIELD
        || !host
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '/' && c != '@')
    {
        return Err(SourceError::Setting("address"));
    }
    if server.port == 0 {
        return Err(SourceError::Setting("port"));
    }
    let mount = server.mount.trim();
    if !mount.starts_with('/')
        || mount.len() > MAX_FIELD
        || !mount
            .chars()
            .all(|c| c.is_ascii_graphic() && !matches!(c, '?' | '#' | '%'))
    {
        return Err(SourceError::Setting("mount"));
    }
    let user = server.user.trim();
    if user.is_empty() || user.len() > MAX_FIELD || user.contains(':') || has_control(user) {
        return Err(SourceError::Setting("user"));
    }
    let password = server.password.reveal();
    if password.len() > MAX_FIELD || has_control(password) {
        return Err(SourceError::Setting("password"));
    }
    // An address of IPv6 goes in brackets in the Host header (RFC 9110, section 7.2).
    let host_header = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{}", server.port)
    } else {
        format!("{host}:{}", server.port)
    };
    let credentials = base64(format!("{user}:{password}").as_bytes());
    let mut head = format!(
        "PUT {mount} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Authorization: Basic {credentials}\r\n\
         User-Agent: Platter/{version}\r\n\
         Content-Type: audio/ogg\r\n\
         Ice-Public: {public}\r\n",
        version = env!("CARGO_PKG_VERSION"),
        public = u8::from(server.info.public),
    );
    let info = &server.info;
    for (name, value) in [
        ("Ice-Name", &info.name),
        ("Ice-Description", &info.description),
        ("Ice-Genre", &info.genre),
        ("Ice-Url", &info.url),
    ] {
        let value = header_value(value);
        if !value.is_empty() {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    head.push_str("Expect: 100-continue\r\n\r\n");
    Ok(head)
}

fn has_control(text: &str) -> bool {
    text.chars().any(char::is_control)
}

/// A text as a header value: control characters, line ends among them, are left out so no
/// text can add a header, and it is cut to a bound.
fn header_value(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_FIELD)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Reads the head of the reply, up to its blank line, within [`MAX_REPLY`] bytes and before
/// `deadline`: a server that answers a byte at a time cannot hold the attempt longer.
fn read_head(socket: &mut TcpStream, deadline: Instant) -> Result<Vec<u8>, SourceError> {
    let mut head = Vec::with_capacity(256);
    let mut buffer = [0u8; 512];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(SourceError::TimedOut);
        }
        socket
            .set_read_timeout(Some(left))
            .map_err(|error| lost_error(&error))?;
        let read = match socket.read(&mut buffer) {
            Ok(0) => return Err(SourceError::BadReply),
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(lost_error(&error)),
        };
        head.extend_from_slice(&buffer[..read]);
        if let Some(end) = find(&head, b"\r\n\r\n") {
            head.truncate(end);
            return Ok(head);
        }
        if head.len() > MAX_REPLY {
            return Err(SourceError::BadReply);
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Whether the status line of `head` lets the stream go up: 100 Continue, or a 2xx.
pub(crate) fn accepted(head: &[u8]) -> Result<(), SourceError> {
    let line = head.split(|byte| *byte == b'\n').next().unwrap_or_default();
    let line = String::from_utf8_lossy(line);
    let mut parts = line.trim_end().splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/") {
        return Err(SourceError::BadReply);
    }
    let status: u16 = parts
        .next()
        .and_then(|status| status.parse().ok())
        .ok_or(SourceError::BadReply)?;
    let reason: String = parts
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_graphic() || *c == ' ')
        .take(MAX_REASON)
        .collect();
    match status {
        100 | 200..=299 => Ok(()),
        401 => Err(SourceError::WrongPassword),
        _ => Err(SourceError::Refused {
            status,
            reason: reason.trim().to_owned(),
        }),
    }
}

/// Base64 with padding (RFC 4648, section 4, <https://www.rfc-editor.org/rfc/rfc4648>).
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let b = [
            group[0],
            group.get(1).copied().unwrap_or(0),
            group.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (index, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if index <= group.len() {
                out.push(char::from(ALPHABET[(n >> shift) as usize & 63]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server {
            host: "radio.example".to_owned(),
            password: Password::new("hackme"),
            ..Server::default()
        }
    }

    #[test]
    fn base64_matches_the_test_vectors_of_rfc_4648() {
        for (plain, coded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }

    #[test]
    fn the_request_names_the_mount_the_credentials_and_the_type() {
        let mut server = server();
        server.info.name = "Late set".to_owned();
        server.info.genre = "House".to_owned();
        let head = request(&server).unwrap_or_default();
        assert!(head.starts_with("PUT /platter.opus HTTP/1.1\r\n"));
        assert!(head.contains("Host: radio.example:8000\r\n"));
        // source:hackme
        assert!(head.contains("Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n"));
        assert!(head.contains("Content-Type: audio/ogg\r\n"));
        assert!(head.contains("Ice-Public: 0\r\n"));
        assert!(head.contains("Ice-Name: Late set\r\n"));
        assert!(head.contains("Ice-Genre: House\r\n"));
        assert!(!head.contains("Ice-Description"));
        assert!(head.ends_with("Expect: 100-continue\r\n\r\n"));
        assert!(!head.contains("hackme"));
    }

    #[test]
    fn no_text_of_the_user_adds_a_header() {
        let mut server = server();
        server.info.name = "Set\r\nIce-Public: 1".to_owned();
        let head = request(&server).unwrap_or_default();
        assert!(head.contains("Ice-Name: SetIce-Public: 1\r\n"));
        assert_eq!(head.matches("Ice-Public").count(), 2);
        // The request line, six headers, Expect and the blank line.
        assert_eq!(head.matches("\r\n").count(), 9);
    }

    #[test]
    fn settings_that_cannot_be_sent_are_refused() {
        type Change = fn(&mut Server);
        let cases: [(&str, Change); 7] = [
            ("address", |s| s.host.clear()),
            ("address", |s| s.host = "http://radio".to_owned()),
            ("port", |s| s.port = 0),
            ("mount", |s| s.mount = "live".to_owned()),
            ("mount", |s| s.mount = "/a b".to_owned()),
            ("user", |s| s.user = "a:b".to_owned()),
            ("password", |s| s.password = Password::new("a\nb")),
        ];
        for (name, change) in cases {
            let mut server = server();
            change(&mut server);
            assert_eq!(request(&server), Err(SourceError::Setting(name)));
        }
    }

    #[test]
    fn an_address_of_ipv6_goes_in_brackets() {
        let mut server = server();
        server.host = "::1".to_owned();
        let head = request(&server).unwrap_or_default();
        assert!(head.contains("Host: [::1]:8000\r\n"));
    }

    #[test]
    fn the_reply_lets_the_stream_go_up_or_says_why_not() {
        assert_eq!(accepted(b"HTTP/1.1 100 Continue"), Ok(()));
        assert_eq!(accepted(b"HTTP/1.0 200 OK\r\nServer: x"), Ok(()));
        assert_eq!(
            accepted(b"HTTP/1.1 401 Authentication Required"),
            Err(SourceError::WrongPassword)
        );
        assert_eq!(
            accepted(b"HTTP/1.1 403 Mountpoint in use"),
            Err(SourceError::Refused {
                status: 403,
                reason: "Mountpoint in use".to_owned()
            })
        );
        assert_eq!(accepted(b"ICY 200 OK"), Err(SourceError::BadReply));
        assert_eq!(accepted(b"HTTP/1.1 abc"), Err(SourceError::BadReply));
        // Control characters and letters outside ASCII are left out of a reason, which is cut.
        assert_eq!(
            accepted("HTTP/1.1 403 Mount\u{7}point in\u{1b} use \u{e9}".as_bytes()),
            Err(SourceError::Refused {
                status: 403,
                reason: "Mountpoint in use".to_owned()
            })
        );
        let long = format!("HTTP/1.1 500 {}", "x".repeat(500));
        let Err(SourceError::Refused { reason, .. }) = accepted(long.as_bytes()) else {
            panic!("refused");
        };
        assert_eq!(reason.len(), MAX_REASON);
    }

    /// The near end of a connection on the loopback interface whose far end sends `reply`.
    fn replying(reply: Vec<u8>) -> TcpStream {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let far = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.write_all(&reply);
        });
        let socket = TcpStream::connect(address).unwrap();
        far.join().unwrap();
        socket
    }

    #[test]
    fn a_reply_without_an_end_is_not_read_for_ever() {
        let deadline = || Instant::now() + Duration::from_secs(5);
        let mut endless = replying(vec![b'x'; MAX_REPLY * 2]);
        assert_eq!(
            read_head(&mut endless, deadline()),
            Err(SourceError::BadReply)
        );
        let mut short = replying(b"HTTP/1.1 100 Continue\r\n\r\nrest".to_vec());
        assert_eq!(
            read_head(&mut short, deadline()).unwrap_or_default(),
            b"HTTP/1.1 100 Continue"
        );
    }

    #[test]
    fn an_error_once_connected_says_the_connection_was_lost() {
        let reset = io::Error::from(ErrorKind::ConnectionReset);
        assert!(matches!(lost_error(&reset), SourceError::Lost(_)));
        assert!(matches!(connect_error(&reset), SourceError::Connect(_)));
        let late = io::Error::from(ErrorKind::TimedOut);
        assert_eq!(lost_error(&late), SourceError::TimedOut);
    }

    #[test]
    fn the_password_is_never_printed() {
        let server = server();
        let printed = format!("{server:?}");
        assert!(!printed.contains("hackme"));
        assert!(printed.contains("Password(hidden)"));
        assert_eq!(server.password.reveal(), "hackme");
    }
}
