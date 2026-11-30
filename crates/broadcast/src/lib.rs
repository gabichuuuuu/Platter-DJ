//! Broadcasting of Platter: the mix as an Ogg Opus stream, sent to a streaming server the user
//! configures. This crate turns stereo audio at the rate of the engine into the bytes of the
//! stream and sends them; when and from which thread is the business of the engine.
//!
//! Behaviour note: `docs/behavior/broadcasting.md`; the choices:
//! `docs/decisions/0046-broadcast-encoding.md` and `docs/decisions/0047-broadcast-connection.md`.
//! The Opus library is confined to the module `stream`: none of its types appears in this
//! interface.

mod ogg;
mod resample;
mod session;
mod source;
mod stream;

pub use session::{Broadcast, BroadcastError};
pub use source::{DEFAULT_PORT, DEFAULT_USER, Password, Server, SourceError, StreamInfo};
pub use stream::{BITRATES, EncodeError, OPUS_RATE, OpusStream};
