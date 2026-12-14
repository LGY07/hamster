//! OS input acquisition and physical USB access; shared contracts live in rat-core.
#![deny(unsafe_code)]
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
pub mod android;
#[cfg(target_os = "android")]
pub mod android_usb;
pub mod capture;
mod hub;
mod keys;
#[cfg(target_os = "linux")]
pub mod linux;
pub mod nusb;
pub mod usb;
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub mod windows;
pub use nusb::NusbCapture;
pub use rat_core::input::{DeviceId, InputEvent};
