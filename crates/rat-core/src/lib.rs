//! Shared wire types and extension contracts. Default builds require neither std nor alloc.
//!
//! # Configuration
//!
//! [`config::Config`] describes a controller's exact media and permission request. A host uses
//! [`config::HostConfig`] to declare its identity, bind address, and maximum authorized
//! permissions; it does not choose media formats. Video dimensions must be even and in 2..=8192,
//! frame rate in 1..=240, and bitrate in 64..=500_000 kbit/s. Audio supports one or two channels
//! and the sample rates 8, 12, 16, 24, 44.1, 48, or 96 kHz; Opus requires 48 kHz. Configuration
//! validation is also performed by the session builder before network I/O.
//!
//! # Protocol types
//!
//! [`protocol`] contains the versioned wire messages and permission model. Field order and enum
//! discriminants are part of the wire format. See the workspace `docs/PROTOCOL.zh-CN.md` for the
//! complete byte layout and handshake rules. Local acceleration policies in [`config`] do not
//! alter negotiation or the wire format.
//!
//! # Feature levels
//!
//! The default build is `no_std` and does not require allocation. The `alloc` feature enables
//! owned messages, codec contracts, and host abstractions. The `std` feature includes `alloc` and
//! adds UDP and timer contracts. Encoder batches keep one packet inline and spill for larger
//! batches; owned media payloads and decoded buffers can still allocate.
#![cfg_attr(not(feature = "std"), no_std)]
#![deny(unsafe_code)]
#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "alloc")]
pub mod backend;
#[cfg(feature = "alloc")]
pub mod codec;
pub mod config;
pub mod input;
#[cfg(feature = "std")]
pub mod io;
pub mod protocol;
pub mod security;
pub mod transport;

#[cfg(feature = "alloc")]
pub type ErrorMessage = alloc::string::String;
#[cfg(not(feature = "alloc"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorMessage(pub &'static str);
#[cfg(not(feature = "alloc"))]
impl From<&'static str> for ErrorMessage {
    fn from(value: &'static str) -> Self {
        Self(value)
    }
}
#[cfg(not(feature = "alloc"))]
impl core::fmt::Display for ErrorMessage {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(feature = "std")]
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("invalid configuration: {0}")]
    Config(ErrorMessage),
    #[error("protocol error: {0}")]
    Protocol(ErrorMessage),
    #[error("authentication failed")]
    Authentication,
    /// The peer rejected the public credential selector before authentication.
    #[error("credential rejected: unknown token id; check the shared key")]
    CredentialRejected,
    #[error("unsupported capability: {0}")]
    Unsupported(ErrorMessage),
    #[error("backend error: {0}")]
    Backend(ErrorMessage),
    #[error("discovery error: {0}")]
    Discovery(ErrorMessage),
}
pub type Result<T> = core::result::Result<T, Error>;
