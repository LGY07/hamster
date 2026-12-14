//! Headless host policy, platform integration and rat-session orchestration.
pub mod backend;
pub mod config;
pub mod daemon;
mod discovery;
pub mod service;
pub mod usb_driver;

pub use rat_core::{Error, Result};
