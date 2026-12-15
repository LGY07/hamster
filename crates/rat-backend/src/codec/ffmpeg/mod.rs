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
// Scalers are !Send. Keep a bounded cache on each blocking worker rather than
// rebuilding filter tables every frame or making codec objects thread-affine.
std::thread_local! {
    static SCALERS: std::cell::RefCell<Vec<av::software::scaling::Context>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn convert(source: &av::frame::Video, target: &mut av::frame::Video) -> Result<()> {
    writable(target)?;
    SCALERS.with_borrow_mut(|scalers| {
        let matching = scalers.iter().position(|scaler| {
            let input = scaler.input();
            let output = scaler.output();
            input.format == source.format()
                && input.width == source.width()
                && input.height == source.height()
                && output.format == target.format()
                && output.width == target.width()
                && output.height == target.height()
        });
        let mut scaler = if let Some(index) = matching {
            scalers.remove(index)
        } else {
            av::software::scaling::Context::get(
                source.format(),
                source.width(),
                source.height(),
                target.format(),
                target.width(),
                target.height(),
                av::software::scaling::Flags::BILINEAR,
            )
            .map_err(backend_error)?
        };
        let result = scaler.run(source, target).map_err(backend_error);
        if result.is_ok() {
            if scalers.len() == 8 {
                scalers.remove(0);
            }
            scalers.push(scaler);
        }
        result
    })
}

#[cfg(test)]
mod conversion_tests {
    use super::*;

    #[test]
    #[ignore = "CPU-only conversion benchmark; no desktop capture"]
    fn device_size_conversion_paths() {
        let mut rgb = image(av::format::Pixel::RGB24, 2944, 1840).unwrap();
        for (i, byte) in rgb.data_mut(0).iter_mut().enumerate() {
            *byte = i.wrapping_mul(37) as u8;
        }
        let mut planar = image(av::format::Pixel::YUV420P, 2944, 1840).unwrap();
        let mut nv12 = image(av::format::Pixel::NV12, 2944, 1840).unwrap();
        for direct in [true, false, false, true] {
            let started = std::time::Instant::now();
            for _ in 0..60 {
                if direct {
                    convert(&rgb, &mut nv12).unwrap();
                } else {
                    convert(&rgb, &mut planar).unwrap();
                    convert(&planar, &mut nv12).unwrap();
                }
            }
            eprintln!(
                "CONVERSION direct={direct} mean_ms={:.3}",
                started.elapsed().as_secs_f64() * 1000.0 / 60.0
            );
        }
    }
    #[test]
    fn cached_conversion_matches_fresh_scaler_across_formats_and_eviction() {
        for index in (0..12).chain(0..12).chain(std::iter::repeat_n(3, 3)) {
            let width = 64 + index * 2;
            let mut source = image(av::format::Pixel::RGB24, width, 48).unwrap();
            for (i, byte) in source.data_mut(0).iter_mut().enumerate() {
                *byte = (i.wrapping_mul(37).wrapping_add(index as usize)) as u8;
            }
            for pixel in [av::format::Pixel::NV12, av::format::Pixel::YUV420P] {
                let mut cached = image(pixel, width, 48).unwrap();
                let mut fresh = image(pixel, width, 48).unwrap();
                convert(&source, &mut cached).unwrap();
                av::software::scaling::Context::get(
                    source.format(),
                    width,
                    48,
                    pixel,
                    width,
                    48,
                    av::software::scaling::Flags::BILINEAR,
                )
                .unwrap()
                .run(&source, &mut fresh)
                .unwrap();
                for plane in 0..fresh.planes() {
                    for row in 0..fresh.plane_height(plane) as usize {
                        let bytes = fresh.plane_width(plane) as usize
                            * if pixel == av::format::Pixel::NV12 && plane == 1 {
                                2
                            } else {
                                1
                            };
                        assert_eq!(
                            &cached.data(plane)[row * cached.stride(plane)..][..bytes],
                            &fresh.data(plane)[row * fresh.stride(plane)..][..bytes],
                        );
                    }
                }
            }
        }
    }
}
