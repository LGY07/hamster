use crate::{
    Error, Result,
    config::{AudioCodec, Encryption, VideoCodec},
};
#[cfg(feature = "alloc")]
use alloc::{string::String, vec::Vec};
#[cfg(feature = "alloc")]
use bytes::Bytes;
use serde::{Deserialize, Serialize};

pub use crate::transport::{
    CongestionAlgorithm, DirectionConfig, FecConfig, TransportCapabilities, TransportConfig,
};

pub const VERSION: u16 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Controller,
    Host,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Track {
    Video,
    SystemAudio,
    Microphone,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VideoFormat {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}
impl VideoFormat {
    pub fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > 8192
            || self.height > 8192
            || self.width % 2 != 0
            || self.height % 2 != 0
            || !(1..=240).contains(&self.fps)
            || !(64..=500_000).contains(&self.bitrate_kbps)
        {
            return Err(Error::Config(
                "invalid video dimensions, fps or bitrate".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioFormat {
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u8,
}
impl AudioFormat {
    pub fn validate(&self) -> Result<()> {
        if ![8000, 12000, 16000, 24000, 44100, 48000, 96000].contains(&self.sample_rate)
            || !(1..=2).contains(&self.channels)
            || (self.codec == AudioCodec::Opus && self.sample_rate != 48000)
        {
            return Err(Error::Config(
                "invalid audio format (Opus requires 48 kHz)".into(),
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    pub keyboard: bool,
    pub mouse: bool,
    pub touchpad: bool,
    pub touchscreen: bool,
    pub usb: bool,
    pub microphone: bool,
    pub privacy: bool,
}
impl Permissions {
    pub fn intersect(self, other: Self) -> Self {
        Self {
            keyboard: self.keyboard && other.keyboard,
            mouse: self.mouse && other.mouse,
            touchpad: self.touchpad && other.touchpad,
            touchscreen: self.touchscreen && other.touchscreen,
            usb: self.usb && other.usb,
            microphone: self.microphone && other.microphone,
            privacy: self.privacy && other.privacy,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub struct Offer {
    pub version: u16,
    pub encryption: Encryption,
    /// Installed controller decoders; video.codec is the exact requested codec.
    pub video_codecs: Vec<VideoCodec>,
    pub video: VideoFormat,
    pub audio: AudioFormat,
    pub permissions: Permissions,
    pub transport: crate::transport::TransportConfig,
}
#[cfg(feature = "alloc")]
impl Offer {
    pub fn validate(&self) -> Result<()> {
        if self.version != VERSION
            || self.video_codecs.is_empty()
            || self.video_codecs.len() > 16
            || !self.video_codecs.contains(&self.video.codec)
        {
            return Err(Error::Protocol(
                "version or video capabilities invalid".into(),
            ));
        }
        self.transport.validate()?;
        self.video.validate()?;
        self.audio.validate()
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Negotiated {
    pub transport: crate::transport::TransportConfig,
    pub encryption: Encryption,
    pub video: VideoFormat,
    pub audio: AudioFormat,
    pub permissions: Permissions,
}
impl Negotiated {
    #[cfg(feature = "alloc")]
    pub fn select(host: &Offer, controller: &Offer) -> Result<Self> {
        host.validate()?;
        controller.validate()?;
        if !host.video_codecs.contains(&controller.video.codec)
            || host.audio.codec != controller.audio.codec
            || controller.permissions.intersect(host.permissions) != controller.permissions
        {
            return Err(Error::Unsupported(
                "requested codec or permission unavailable".into(),
            ));
        }
        Ok(Self::from(controller))
    }
}
#[cfg(feature = "alloc")]
impl From<&Offer> for Negotiated {
    fn from(request: &Offer) -> Self {
        Self {
            encryption: request.encryption,
            video: request.video.clone(),
            audio: request.audio.clone(),
            permissions: request.permissions,
            transport: request.transport,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub struct Capabilities {
    pub version: u16,
    pub video_codecs: Vec<VideoCodec>,
    pub audio_codecs: Vec<AudioCodec>,
    pub encryption_modes: Vec<Encryption>,
    /// Effective host-authorized capabilities, limited by actual device/backend support.
    pub input: Permissions,
    pub transport: crate::transport::TransportCapabilities,
}
#[cfg(feature = "alloc")]
impl Capabilities {
    pub fn validate(&self) -> Result<()> {
        if self.version != VERSION
            || self.video_codecs.is_empty()
            || self.video_codecs.len() > 16
            || self.audio_codecs.is_empty()
            || self.audio_codecs.len() > 16
            || self.encryption_modes.is_empty()
            || self.encryption_modes.len() > 16
        {
            return Err(Error::Protocol("invalid host capabilities".into()));
        }
        self.transport.validate()
    }
    pub fn select(&self, request: &Offer) -> Result<Negotiated> {
        self.validate()?;
        request.validate()?;
        self.transport.select(&request.transport)?;
        if !self.video_codecs.contains(&request.video.codec)
            || !self.audio_codecs.contains(&request.audio.codec)
            || !self.encryption_modes.contains(&request.encryption)
            || request.permissions.intersect(self.input) != request.permissions
        {
            return Err(Error::Unsupported(
                "requested stream or input capability unavailable".into(),
            ));
        }
        Ok(Negotiated::from(request))
    }
}

#[cfg(feature = "alloc")]
pub use crate::input::InputEvent;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyState {
    pub black_screen: bool,
    pub mute_local_audio: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub struct MediaPacket {
    pub track: Track,
    /// Microseconds since this track started; strictly monotonic per track is recommended.
    pub timestamp_us: u64,
    pub keyframe: bool,
    /// One complete encoded access unit / audio packet, not a container file.
    pub data: Bytes,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub enum Message {
    Media(MediaPacket),
    Input(InputEvent),
    SetPrivacy(PrivacyState),
    PrivacyApplied(PrivacyState),
    RequestKeyframe,
    Ping(u64),
    Pong(u64),
    Close { reason: String },
    Usb(crate::input::usb::UsbMessage),
}
#[derive(Debug, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
/// Encrypted handshake/control envelope. Its variant order is part of the wire format.
#[doc(hidden)]
pub enum WireMessage {
    Authenticate,
    Capabilities(Capabilities),
    Selection(Offer),
    Ready,
    Data(Message),

    Rejected,
}
