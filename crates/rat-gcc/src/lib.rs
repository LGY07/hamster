// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
//! WebRTC Google congestion control translated into runtime-independent Rust.
//! Source revision and per-module coverage are recorded in README.md.
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;
pub mod aimd;
pub mod alr;
pub mod bitrate;
mod controller;
pub mod inter_arrival;
pub mod loss;
mod math;
pub mod probe;
pub mod throughput;
pub mod trendline;
pub use controller::*;
