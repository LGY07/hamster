//! Concrete codec, packet security and runtime I/O providers.
//!
//! This crate supplies optional implementations of the contracts in `rat-core`; features select
//! concrete codecs, security providers, and runtime adapters. It depends on `rat-core` and does
//! not depend on `rat-session`.
//!
//! # Codecs
//!
//! The `ffmpeg` feature provides persistent FFmpeg video contexts for HEVC and AV1. Its
//! `FfmpegAcceleration` policy supports automatic hardware-first selection, hardware-only
//! operation, or software-only operation. The `emberwave` feature provides PyroWave and the
//! explicit GPU `EmberWave` backend; `emberwave-cpu` enables the CPU reference backend. Automatic
//! PyroWave fallback occurs during initialization only. Runtime errors are returned to the caller
//! and do not silently replace the active backend. The `pcm` and `opus` features provide audio
//! backends; Opus uses 48 kHz mono or stereo and consumes complete supported PCM frames.
//!
//! Codec interfaces are synchronous. Applications should move potentially expensive codec work
//! off their network event loop. Backend registration and successful compilation do not guarantee
//! that a particular machine has a usable hardware encoder or decoder.
//!
//! # Security and I/O
//!
//! The security module provides PSK-based ChaCha20-Poly1305 implementations. No plaintext
//! fallback is provided. Runtime features expose statically dispatched UDP socket and timer
//! adapters for compio, async-net, and Tokio. The selected runtime must be driven according to its
//! own requirements. See `rat-core` and `rat-session` crate documentation for the shared contracts
//! and session lifecycle.
#![deny(unsafe_code)]
pub use rat_core::{Error, Result, config, protocol};
pub mod codec;
#[cfg(feature = "std")]
pub mod io;
pub mod security;
#[cfg(all(windows, feature = "windows-gpu"))]
#[allow(unsafe_code)]
pub mod windows_gpu;
