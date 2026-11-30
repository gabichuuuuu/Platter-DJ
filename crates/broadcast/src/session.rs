//! A broadcast: the mix coded by [`OpusStream`] and sent by [`Source`] page by page, as it is
//! coded.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::source::{Server, Source, SourceError};
use crate::stream::{EncodeError, OpusStream};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BroadcastError {
    Source(SourceError),
    Encode(EncodeError),
}

impl fmt::Display for BroadcastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Source(error) => error.fmt(f),
            Self::Encode(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for BroadcastError {}

impl From<SourceError> for BroadcastError {
    fn from(error: SourceError) -> Self {
        Self::Source(error)
    }
}

impl From<EncodeError> for BroadcastError {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

/// The stream of one broadcast, from the connection to its end.
pub struct Broadcast {
    source: Source,
    stream: OpusStream,
    /// The pages coded and not sent yet; empty between calls.
    out: Vec<u8>,
}

impl Broadcast {
    /// Connects to `server` and sends the headers of a stream of stereo audio at `rate`, coded
    /// at `kbps`. `timeout` bounds the connection, the reply and each write; `cancelled` ends
    /// the attempt before the request or the stream goes out ([`Source::connect`]).
    pub fn start(
        server: &Server,
        rate: u32,
        kbps: u32,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self, BroadcastError> {
        let mut source = Source::connect(server, timeout, cancelled)?;
        let mut out = Vec::new();
        let stream = OpusStream::new(rate, kbps, serial(), &mut out)?;
        source.send(&out)?;
        out.clear();
        Ok(Self {
            source,
            stream,
            out,
        })
    }

    /// Codes the interleaved stereo `input` and sends the pages it completes.
    pub fn push(&mut self, input: &[f32]) -> Result<(), BroadcastError> {
        self.stream.push(input, &mut self.out)?;
        if !self.out.is_empty() {
            let sent = self.source.send(&self.out);
            self.out.clear();
            sent?;
        }
        Ok(())
    }

    /// Ends the stream with its last page and gives the bytes sent in all.
    pub fn finish(self) -> Result<u64, BroadcastError> {
        let Self {
            mut source,
            stream,
            mut out,
        } = self;
        stream.finish(&mut out)?;
        source.send(&out)?;
        Ok(source.sent())
    }

    /// Bytes of the stream sent so far.
    pub fn sent(&self) -> u64 {
        self.source.sent()
    }
}

/// The serial number of the pages: RFC 3533, section 6, asks for one chosen at random, so that
/// streams joined into one file can be told apart. The clock is random enough for that.
fn serial() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.subsec_nanos() ^ since.as_secs() as u32)
        .unwrap_or(0x504c_4154)
}
