#[cfg(feature = "alloc")]
use super::DeviceId;
#[cfg(feature = "alloc")]
use crate::{Error, Result, protocol::Permissions};
#[cfg(feature = "alloc")]
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

pub const MAX_CONTACTS: usize = 16;

/// Contact coordinates and optional pressure are normalized to 0..=65535.
/// IDs remain stable from Down until Up/Cancel. Frames contain changed contacts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouchContact {
    pub id: u32,
    pub phase: ContactPhase,
    pub x: u16,
    pub y: u16,
    pub pressure: Option<u16>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContactPhase {
    Down,
    Move,
    Up,
    Cancel,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub struct TouchFrame {
    pub device: DeviceId,
    pub contacts: Vec<TouchContact>,
}
#[cfg(feature = "alloc")]
impl TouchFrame {
    pub fn validate(&self) -> Result<()> {
        validate_contacts(&self.contacts)
    }
}
#[cfg(feature = "alloc")]
fn validate_contacts(contacts: &[TouchContact]) -> Result<()> {
    if contacts.is_empty() || contacts.len() > MAX_CONTACTS {
        return Err(Error::Protocol("invalid contact count".into()));
    }
    for (index, contact) in contacts.iter().enumerate() {
        if contacts[..index].iter().any(|c| c.id == contact.id) {
            return Err(Error::Protocol("duplicate contact ID".into()));
        }
    }
    Ok(())
}

/// Retains touchpad origin even when the OS exposes only interpreted motion/scroll.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub enum TouchpadEvent {
    Motion { dx: i32, dy: i32 },
    Scroll { horizontal: i16, vertical: i16 },
    Button { button: u8, pressed: bool },
    Contacts(Vec<TouchContact>),
}

/// Physical keys use USB HID usage page 0x07. Absolute coordinates use 0..=65535.
/// Wheel/scroll units are detents. ReleaseAll cancels all held input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub enum InputEvent {
    Key {
        usage: u16,
        pressed: bool,
    },
    MouseMove {
        dx: i32,
        dy: i32,
    },
    MouseAbsolute {
        x: u16,
        y: u16,
    },
    MouseButton {
        button: u8,
        pressed: bool,
    },
    MouseWheel {
        horizontal: i16,
        vertical: i16,
    },
    Touchpad {
        device: DeviceId,
        event: TouchpadEvent,
    },
    Touchscreen(TouchFrame),
    ReleaseAll,
    /// Committed UTF-8 text, split into at most 256 bytes per reliable message.
    Text(alloc::string::String),
}
#[cfg(feature = "alloc")]
impl InputEvent {
    pub fn allowed(&self, p: Permissions) -> bool {
        match self {
            Self::Key { .. } | Self::Text(_) => p.keyboard,
            Self::MouseMove { .. }
            | Self::MouseAbsolute { .. }
            | Self::MouseButton { .. }
            | Self::MouseWheel { .. } => p.mouse,
            Self::Touchpad { .. } => p.touchpad,
            Self::Touchscreen(_) => p.touchscreen,
            Self::ReleaseAll => true,
        }
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Text(text) if text.is_empty() || text.len() > 256 || text.contains('\0') => {
                Err(Error::Protocol("invalid text input chunk".into()))
            }
            Self::Touchscreen(frame) => frame.validate(),
            Self::Touchpad {
                event: TouchpadEvent::Contacts(contacts),
                ..
            } => validate_contacts(contacts),
            _ => Ok(()),
        }
    }
}
