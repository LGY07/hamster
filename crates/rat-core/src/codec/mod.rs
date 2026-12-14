//! Codec extension contracts and static composition.
use alloc::vec::Vec;
mod registry;
use crate::{
    Error, Result,
    config::{AudioCodec, VideoCodec},
    protocol::{AudioFormat, MediaPacket, Track, VideoFormat},
};
pub use registry::{Backends, SelectedCodec};

pub struct RawVideoFrame<'a> {
    pub timestamp_us: u64,
    pub rgb24: &'a [u8],
}
pub trait VideoEncoder: Send {
    const CODEC: VideoCodec;
    fn supports(codec: VideoCodec) -> bool {
        codec == Self::CODEC
    }
    fn format(&self) -> &VideoFormat;
    /// Adjust the target without resetting references. Returns false when unsupported.
    /// Call between frames; a successful target is not a strict per-frame size bound.
    fn set_bitrate(&mut self, _bitrate_kbps: u32) -> Result<bool> {
        Ok(false)
    }
    /// Returns complete elementary-stream access units. Backends may buffer frames.
    fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<Vec<MediaPacket>>;
    fn request_keyframe(&mut self) -> Result<()>;
    fn flush(&mut self) -> Result<Vec<MediaPacket>>;
}
pub trait VideoDecoder: Send {
    const CODEC: VideoCodec;
    fn supports(codec: VideoCodec) -> bool {
        codec == Self::CODEC
    }
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>>;
    /// Drains buffered frames at end of stream. Stateless backends return no frames.
    fn flush(&mut self) -> Result<Vec<DecodedVideoFrame>> {
        Ok(Vec::new())
    }
}
pub struct DecodedVideoFrame {
    pub timestamp_us: u64,
    pub width: u32,
    pub height: u32,
    pub rgb24: Vec<u8>,
}

/// Sources must continue capturing while local output privacy is enabled.
pub trait VideoSource: Send {
    fn next_frame(&mut self) -> Result<DecodedVideoFrame>;
}

/// A video backend binds its wire codec identity to concrete encoder and decoder types.
pub trait VideoCodecBackend: Send {
    type Encoder: VideoEncoder;
    type Decoder: VideoDecoder;
    const CODEC: VideoCodec;
    fn supports(codec: VideoCodec) -> bool {
        codec == Self::CODEC
    }
    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder>;
    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder>;
}

pub trait AudioEncoder: Send {
    const CODEC: AudioCodec;
    fn supports(codec: AudioCodec) -> bool {
        codec == Self::CODEC
    }
    fn format(&self) -> &AudioFormat;
    fn encode(&mut self, timestamp_us: u64, pcm_s16le: &[u8]) -> Result<Vec<MediaPacket>>;
}
pub trait AudioDecoder: Send {
    const CODEC: AudioCodec;
    fn supports(codec: AudioCodec) -> bool {
        codec == Self::CODEC
    }
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<i16>>;
}

pub trait AudioSource: Send {
    fn next_packet(&mut self) -> Result<MediaPacket>;
}

/// Audio uses the same negotiated codec in both directions, with independent track state.
pub trait AudioCodecBackend: Send {
    type Encoder: AudioEncoder;
    type Decoder: AudioDecoder;
    const CODEC: AudioCodec;
    fn supports(codec: AudioCodec) -> bool {
        codec == Self::CODEC
    }
    fn create_encoder(&self, format: AudioFormat, track: Track) -> Result<Self::Encoder>;
    fn create_decoder(&self, format: AudioFormat, track: Track) -> Result<Self::Decoder>;
}

/// Statically composed video/audio encoding pair, with no trait objects or codec enum dispatch.
pub struct MediaEncoder<V: VideoEncoder, A: AudioEncoder> {
    video: V,
    audio: A,
}
impl<V: VideoEncoder, A: AudioEncoder> MediaEncoder<V, A> {
    pub fn new(video: V, audio: A) -> Self {
        Self { video, audio }
    }
    pub fn video(&mut self) -> &mut V {
        &mut self.video
    }
    pub fn audio(&mut self) -> &mut A {
        &mut self.audio
    }
    pub fn encode_video(&mut self, frame: RawVideoFrame<'_>) -> Result<Vec<MediaPacket>> {
        self.video.encode(frame)
    }
    pub fn encode_audio(&mut self, timestamp_us: u64, samples: &[u8]) -> Result<Vec<MediaPacket>> {
        self.audio.encode(timestamp_us, samples)
    }
}
