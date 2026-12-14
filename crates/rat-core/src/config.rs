#[cfg(feature = "alloc")]
use crate::protocol::*;
use crate::{Error, Result};
#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// A video format identifier supported by the protocol.
pub enum VideoCodec {
    Hevc,
    Av1,
    PyroWave,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// An audio format identifier supported by the protocol.
pub enum AudioCodec {
    PcmS16Le,
    Opus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
/// The packet protection mode requested for a session.
pub enum Encryption {
    Chacha20Poly1305,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg(feature = "alloc")]
/// Controller-side session configuration and exact media request.
///
/// `name` must contain 1–63 UTF-8 bytes and no control characters. Video dimensions must be even
/// and within 2–8192, frame rate within 1–240, and bitrate within 64–500,000 kbit/s. Audio
/// supports one or two channels and 8, 12, 16, 24, 44.1, 48, or 96 kHz; Opus requires 48 kHz.
/// `validate` checks these values before a session opens a socket.
pub struct Config {
    pub name: String,
    pub bind: core::net::SocketAddr,
    pub encryption: Encryption,
    pub video: VideoFormat,
    pub audio: AudioFormat,
    #[serde(default)]
    pub permissions: Permissions,
}
#[cfg(feature = "alloc")]
impl Config {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 63
            || self.name.chars().any(char::is_control)
        {
            return Err(Error::Config(
                "name must be 1..63 bytes without control characters".into(),
            ));
        }
        self.video.validate()?;
        self.audio.validate()
    }
    pub fn offer(&self, installed_codecs: Vec<VideoCodec>) -> Result<Offer> {
        self.validate()?;
        let offer = Offer {
            version: VERSION,
            transport: Default::default(),
            encryption: self.encryption,
            video_codecs: installed_codecs,
            video: self.video.clone(),
            audio: self.audio.clone(),
            permissions: self.permissions,
        };
        offer.validate()?;
        Ok(offer)
    }
}

/// Native FFmpeg acceleration policy; Auto tries hardware before software.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FfmpegAcceleration {
    #[default]
    Auto,
    HardwareOnly,
    Software,
}

/// PyroWave acceleration policy; Auto tries GPU before the CPU backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PyroWaveAcceleration {
    #[default]
    Auto,
    HardwareOnly,
    Software,
}

/// Host identity and listen address; stream choices belong to the controller.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg(feature = "alloc")]
/// Host identity, listen address, and maximum permissions granted to authenticated controllers.
/// The controller chooses media formats; the host does not store media preferences here.
pub struct HostConfig {
    pub name: String,
    pub bind: core::net::SocketAddr,
    /// Host-authorized session capabilities; the controller selects a subset.
    #[serde(default)]
    pub permissions: Permissions,
}
#[cfg(feature = "alloc")]
impl HostConfig {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty()
            || self.name.len() > 63
            || self.name.chars().any(char::is_control)
        {
            return Err(Error::Config(
                "name must be 1..63 bytes without control characters".into(),
            ));
        }
        Ok(())
    }
}
impl Encryption {
    pub fn wire_tag(self) -> u8 {
        match self {
            Self::Chacha20Poly1305 => 1,
        }
    }
    pub fn from_wire_tag(tag: u8) -> Result<Self> {
        match tag {
            1 => Ok(Self::Chacha20Poly1305),
            _ => Err(Error::Unsupported("unknown encryption mode".into())),
        }
    }
}
