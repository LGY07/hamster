//! Persistent native FFmpeg contexts. No subprocesses.
mod decoder;
mod encoder;
// Native hardware and checked frame allocation require a small audited FFI boundary.
#[allow(unsafe_code)]
mod hardware;
use super::VideoCodecBackend;
use crate::{
    Error, Result,
    config::{FfmpegAcceleration, VideoCodec},
    protocol::{MAX_FRAME, VideoFormat},
};
pub use decoder::FfmpegDecoder;
pub use encoder::FfmpegEncoder;
use ffmpeg_next as av;
use hardware::{image, writable};
use std::marker::PhantomData;

/// Wire codec identity and native encoder candidates, selected by static dispatch.
pub trait FfmpegVideoCodec: Send + Sync + 'static {
    const CODEC: VideoCodec;
    const ID: av::codec::Id;
    const HARDWARE_ENCODERS: &'static [&'static str];
    const HARDWARE_DECODERS: &'static [&'static str] = &[];
    const SOFTWARE_ENCODERS: &'static [&'static str];
}
#[derive(Debug, Clone, Copy)]
pub struct Hevc;
impl FfmpegVideoCodec for Hevc {
    const CODEC: VideoCodec = VideoCodec::Hevc;
    const ID: av::codec::Id = av::codec::Id::HEVC;
    const HARDWARE_DECODERS: &'static [&'static str] = &["hevc"];
    const HARDWARE_ENCODERS: &'static [&'static str] = &[
        "hevc_nvenc",
        "hevc_qsv",
        "hevc_amf",
        "hevc_videotoolbox",
        "hevc_vaapi",
    ];
    const SOFTWARE_ENCODERS: &'static [&'static str] = &["libx265"];
}
#[derive(Debug, Clone, Copy)]
pub struct Av1;
impl FfmpegVideoCodec for Av1 {
    const CODEC: VideoCodec = VideoCodec::Av1;
    const ID: av::codec::Id = av::codec::Id::AV1;
    const HARDWARE_DECODERS: &'static [&'static str] = &["av1"];
    const HARDWARE_ENCODERS: &'static [&'static str] =
        &["av1_nvenc", "av1_qsv", "av1_amf", "av1_vaapi"];
    const SOFTWARE_ENCODERS: &'static [&'static str] = &["libsvtav1", "libaom-av1", "librav1e"];
}

/// Auto by default. HardwareOnly never opens a software implementation.
pub struct FfmpegVideo<C: FfmpegVideoCodec> {
    acceleration: FfmpegAcceleration,
    #[cfg(all(windows, feature = "windows-gpu"))]
    gpu: Option<crate::windows_gpu::WindowsGpu>,
    codec: PhantomData<C>,
}
impl<C: FfmpegVideoCodec> Default for FfmpegVideo<C> {
    fn default() -> Self {
        Self::new()
    }
}
impl<C: FfmpegVideoCodec> FfmpegVideo<C> {
    pub fn new() -> Self {
        Self {
            acceleration: FfmpegAcceleration::Auto,
            #[cfg(all(windows, feature = "windows-gpu"))]
            gpu: None,
            codec: PhantomData,
        }
    }
    pub fn acceleration(mut self, policy: FfmpegAcceleration) -> Self {
        self.acceleration = policy;
        self
    }
    /// Prefer this exact adapter, then try other FFmpeg hardware implementations.
    /// Auto may finally use software; HardwareOnly never opens software.
    /// Decoder selection is unaffected.
    #[cfg(all(windows, feature = "windows-gpu"))]
    pub fn hardware_gpu(mut self, gpu: crate::windows_gpu::WindowsGpu) -> Self {
        self.gpu = Some(gpu);
        self
    }
}
impl<C: FfmpegVideoCodec> VideoCodecBackend for FfmpegVideo<C> {
    type Encoder = FfmpegEncoder<C>;
    type Decoder = FfmpegDecoder<C>;
    const CODEC: VideoCodec = C::CODEC;
    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
        #[cfg(all(windows, feature = "windows-gpu"))]
        if let Some(gpu) = &self.gpu {
            return FfmpegEncoder::on_gpu(format, self.acceleration, gpu);
        }
        FfmpegEncoder::new(format, self.acceleration)
    }
    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
        FfmpegDecoder::new(format, self.acceleration)
    }
}
fn validate<C: FfmpegVideoCodec>(format: &VideoFormat) -> Result<()> {
    format.validate()?;
    if format.codec != C::CODEC {
        return Err(Error::Config(
            "video format does not match the FFmpeg codec type".into(),
        ));
    }
    av::init().map_err(backend_error)
}
fn backend_error(e: impl std::fmt::Display) -> Error {
    Error::Backend(e.to_string())
}
fn timestamp(value: u64) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| Error::Config("timestamp exceeds FFmpeg's signed range".into()))
}
fn output_timestamp(value: Option<i64>) -> Result<u64> {
    value
        .and_then(|v| u64::try_from(v).ok())
        .ok_or_else(|| Error::Backend("FFmpeg output timestamp missing or negative".into()))
}
fn is_again(e: av::Error) -> bool {
    matches!(e, av::Error::Other { errno } if errno == av::error::EAGAIN)
}
fn check_size(size: usize) -> Result<()> {
    if size == 0 || size > MAX_FRAME - 1024 {
        return Err(Error::Protocol(
            "empty or oversized video access unit".into(),
        ));
    }
    Ok(())
}
// The scaler stays local: its wrapper is !Send; codec objects remain Send without unsafe impls.
fn convert(source: &av::frame::Video, target: &mut av::frame::Video) -> Result<()> {
    writable(target)?;
    av::software::scaling::Context::get(
        source.format(),
        source.width(),
        source.height(),
        target.format(),
        target.width(),
        target.height(),
        av::software::scaling::Flags::BILINEAR,
    )
    .and_then(|mut scaler| scaler.run(source, target))
    .map_err(backend_error)
}
