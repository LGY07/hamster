//! Capture chooses one adapter at startup; hardware codecs prefer it.
use crate::{Error, Result};
use rat_backend::{codec::PyroWave, windows_gpu::WindowsGpu};
use rat_core::config::PyroWaveAcceleration;
use windows::Win32::Graphics::Dxgi::*;

/// A desktop spanning adapters has no preferred capture GPU.
pub fn select_capture_gpu() -> Result<Option<WindowsGpu>> {
    let gpu = desktop_gpu()?;
    if let Some(gpu) = &gpu {
        tracing::info!(
            gpu = gpu.name(),
            luid = format_args!("{:016x}", gpu.luid()),
            "capture GPU selected; hardware encoding prefers this GPU"
        );
    } else {
        tracing::warn!("desktop has no single capture GPU; using automatic encoder selection");
    }
    Ok(gpu)
}

fn desktop_gpu() -> Result<Option<WindowsGpu>> {
    let result = (|| -> windows::core::Result<Option<u64>> {
        // SAFETY: Read-only enumeration; interfaces own all returned references.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut selected = None;
            for index in 0.. {
                let adapter = match factory.EnumAdapters1(index) {
                    Ok(adapter) => adapter,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(e),
                };
                let desc = adapter.GetDesc1()?;
                let luid = u64::from(desc.AdapterLuid.LowPart)
                    | ((desc.AdapterLuid.HighPart as u32 as u64) << 32);
                for index in 0.. {
                    let output = match adapter.EnumOutputs(index) {
                        Ok(output) => output,
                        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(e) => return Err(e),
                    };
                    if output.GetDesc()?.AttachedToDesktop.as_bool() {
                        if selected.is_some_and(|previous| previous != luid) {
                            return Ok(None);
                        }
                        selected = Some(luid);
                    }
                }
            }
            Ok(selected)
        }
    })()
    .map_err(|e| Error::Backend(format!("capture GPU enumeration failed: {e}")))?;
    result.map(WindowsGpu::from_luid).transpose()
}

pub(super) fn validate_capture_gpu(gpu: &WindowsGpu) -> Result<()> {
    if desktop_gpu()?.is_some_and(|current| current.luid() == gpu.luid()) {
        return Ok(());
    }
    Err(Error::Backend(
        "desktop moved to another GPU; restart wheel to select a new capture GPU".into(),
    ))
}

pub(super) async fn pyro_backend(gpu: Option<&WindowsGpu>) -> Result<PyroWave> {
    match gpu {
        Some(gpu) => PyroWave::builder().hardware_gpu(gpu).build().await,
        None => {
            PyroWave::builder()
                .acceleration(PyroWaveAcceleration::Auto)
                .build()
                .await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_backend::codec::{
        FfmpegVideo, Hevc, RawVideoFrame, VideoCodecBackend, VideoDecoder, VideoEncoder,
    };
    use rat_core::{
        config::{FfmpegAcceleration, VideoCodec},
        protocol::VideoFormat,
    };

    #[test]
    #[ignore = "requires an interactive desktop and HEVC encoding on its GPU"]
    fn capture_gpu_pins_hevc_and_pyro() {
        let gpu = select_capture_gpu()
            .unwrap()
            .expect("desktop must use one GPU");
        validate_capture_gpu(&gpu).unwrap();
        let format = VideoFormat {
            codec: VideoCodec::Hevc,
            width: 256,
            height: 256,
            fps: 60,
            bitrate_kbps: 4000,
        };
        let backend = FfmpegVideo::<Hevc>::new()
            .hardware_gpu(gpu.clone())
            .acceleration(FfmpegAcceleration::HardwareOnly);
        let mut encoder = backend.create_encoder(format.clone()).unwrap();
        eprintln!(
            "capture_gpu={} luid={:016x} encoder={}",
            gpu.name(),
            gpu.luid(),
            encoder.implementation()
        );
        assert!(encoder.is_hardware());
        let expected_suffix = match gpu.vendor_id() {
            0x8086 => "qsv",
            0x10de => "nvenc",
            0x1002 => "amf",
            _ => panic!("unsupported GPU vendor"),
        };
        assert!(encoder.implementation().ends_with(expected_suffix));
        let mut packets = Vec::new();
        for index in 0..12 {
            let pixels = vec![80 + index as u8; 256 * 256 * 3];
            let encoded = encoder
                .encode(RawVideoFrame {
                    timestamp_us: index * 16667,
                    rgb24: &pixels,
                })
                .unwrap();
            assert_eq!(encoded.len(), 1, "live encoding must not retain a frame");
            packets.extend(encoded);
        }
        packets.extend(encoder.flush().unwrap());
        assert_eq!(packets.len(), 12);
        let mut decoder =
            rat_backend::codec::FfmpegDecoder::<Hevc>::new(format, FfmpegAcceleration::Software)
                .unwrap();
        let mut frames = Vec::new();
        for packet in &packets {
            frames.extend(decoder.decode(packet).unwrap());
        }
        frames.extend(decoder.flush().unwrap());
        assert_eq!(frames.len(), 12);
        for (index, frame) in frames.iter().enumerate() {
            // QSV timestamps pass through the hardware's 90 kHz clock.
            assert!(frame.timestamp_us.abs_diff(index as u64 * 16667) <= 6);
            assert!(
                frame
                    .rgb24
                    .iter()
                    .all(|&v| (i16::from(v) - (80 + index as i16)).abs() < 12)
            );
        }
        futures_lite::future::block_on(async {
            let pyro = PyroWave::builder()
                .hardware_gpu(&gpu)
                .acceleration(PyroWaveAcceleration::HardwareOnly)
                .build()
                .await
                .unwrap();
            assert!(pyro.is_hardware());
            eprintln!("pinned_pyro={:?}", pyro.adapter_info().unwrap());
            let mut encoder = pyro
                .create_encoder(VideoFormat {
                    codec: VideoCodec::PyroWave,
                    width: 256,
                    height: 256,
                    fps: 60,
                    bitrate_kbps: 4000,
                })
                .unwrap();
            assert!(encoder.is_hardware());
            let pixels = vec![120; 256 * 256 * 3];
            assert_eq!(
                encoder
                    .encode(RawVideoFrame {
                        timestamp_us: 0,
                        rgb24: &pixels
                    })
                    .unwrap()
                    .len(),
                1
            );
        });
    }

    #[test]
    #[ignore = "requires a multi-GPU machine and NVENC HEVC encoding"]
    fn preferred_encoder_falls_back_to_another_gpu() {
        use rat_backend::codec::{FfmpegEncoder, FfmpegVideoCodec};
        struct NvencOnly;
        impl FfmpegVideoCodec for NvencOnly {
            const CODEC: VideoCodec = VideoCodec::Hevc;
            const ID: ffmpeg_next::codec::Id = ffmpeg_next::codec::Id::HEVC;
            const HARDWARE_ENCODERS: &'static [&'static str] = &["hevc_nvenc"];
            const SOFTWARE_ENCODERS: &'static [&'static str] = &[];
        }
        let gpu = select_capture_gpu().unwrap().unwrap();
        assert_ne!(
            gpu.vendor_id(),
            0x10de,
            "test requires desktop on a non-NVIDIA GPU"
        );
        let format = VideoFormat {
            codec: VideoCodec::Hevc,
            width: 256,
            height: 256,
            fps: 60,
            bitrate_kbps: 4000,
        };
        // Prove that the other GPU would be usable without the restriction.
        assert!(
            FfmpegEncoder::<NvencOnly>::new(format.clone(), FfmpegAcceleration::HardwareOnly)
                .unwrap()
                .is_hardware()
        );
        let fallback = FfmpegVideo::<NvencOnly>::new()
            .hardware_gpu(gpu)
            .acceleration(FfmpegAcceleration::HardwareOnly)
            .create_encoder(format);
        let encoder = fallback.unwrap();
        assert!(encoder.is_hardware());
        assert_eq!(encoder.implementation(), "hevc_nvenc");
    }
}
