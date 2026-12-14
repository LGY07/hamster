//! Platform-neutral input wire types. OS capture belongs to hamster-input.
//! USB uses a separate bidirectional request/completion protocol, not parsed gamepad state.
mod event;
pub mod usb;
pub use event::*;

use serde::{Deserialize, Serialize};

/// Session-local identity. Never reuse an ID after detach within the same session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub u64);
