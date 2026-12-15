//! Connections, negotiation and concurrent UDP sessions over rat-core contracts.
//!
//! # Building a session
//!
//! [`session::SessionBuilder`] uses type-state: provide one video backend, one audio backend, and
//! one [`security::Security`] implementation before calling `build`. The build step validates
//! configuration and backend compatibility without opening a socket or constructing codecs.
//! The returned prepared session can then connect as a controller or bind as a host. Network
//! operations are asynchronous; codec traits are synchronous. Use `Session::into_parts` when
//! codec work must run on a separate worker.
//!
//! A host normally uses [`session::HostBuilder`] and registers one or more [`session::Token`]
//! credentials with permission ceilings. The advertised capabilities are intersected with host
//! policy and platform support. A controller authenticates with a [`session::Credential`].
//! `connect_with_selection` can adjust a request after authenticated capabilities arrive and
//! before selection is sent; the result must be supported locally and remotely, preserve the
//! encryption choice, and only reduce requested permissions.
//!
//! Use `PreparedSession::connect_prepared` to also prepare controller-owned media resources
//! after codec initialization and before Ready. Its synchronous hook must finish within the
//! handshake timeout; failure rejects selection. The caller owns resource cleanup on failure
//! or cancellation. Hosts can use `SessionListener::accept_prepared` for asynchronous setup.
//!
//! # Transport policy
//!
//! Use SessionBuilder::transport_config with protocol::TransportConfig to choose downlink
//! (host video/system audio) and uplink (controller microphone) independently. Each direction
//! selects Off/GCC, Off/RS FEC and a receiver assembly deadline. The host advertises and
//! validates TransportCapabilities; Ready confirms the exact selection. FEC defaults off.
//! HostBuilder::transport_capabilities can restrict algorithms and RS shard limits.
//! The effective policy is available through negotiated().transport; no host file is changed.
//!
//! # Session operation
//!
//! Drive `Session::poll` regularly (typically at intervals no longer than 20 ms) to process
//! incoming data, acknowledgements, retransmissions, and heartbeats. USB has its own
//! reliable sequence/ACK/reorder space; control and input share another. Both share
//! media flight accounting, congestion control and pacing. Cross-channel ordering is
//! unspecified; a reliable delivery timeout still fails the whole session. `send_video` accepts raw
//! RGB24 frames and `send_audio` accepts interleaved S16LE samples. These calls encode
//! synchronously before asynchronous network transmission. `decode_video` returns RGB24 and
//! `decode_audio` returns interleaved PCM. `pending_controls` reports unacknowledged reliable
//! messages across both reliable channels so producers can apply backpressure while continuing to poll for ACKs.
//!
//! [`session::CallbackListener`] is the multi-session host API. It owns and continuously drives a
//! shared UDP listener and reports complete, validated events through a synchronous callback.
//! Callbacks must not block or await. Each connected session has independent keys, permissions,
//! codec state, and transport state. Stopping `poll` stops protocol maintenance.
//!
//! # Discovery and security
//!
//! [`discovery`] advertises endpoint metadata over mDNS; discovery is not authentication. The
//! built-in PSK security backends require a random 32-byte out-of-band key and use
//! ChaCha20-Poly1305. Debug output omits key material. Do not log or publish keys.
//!
//! The complete wire contract is documented in the workspace `docs/PROTOCOL.zh-CN.md`.
#![deny(unsafe_code)]
pub use rat_core::{Error, Result, config, input, protocol};
pub mod backend;
pub mod codec;
pub mod congestion;
pub mod discovery;
mod fec;
mod flight;
mod fragment_map;
mod recovery;
mod scheduling;
pub mod session;
mod timing;
pub mod transport;
pub use rat_core::{io, security};
