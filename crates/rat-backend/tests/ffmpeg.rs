#![cfg(feature = "ffmpeg")]
use rat_backend::{
    codec::{
        Av1, FfmpegDecoder, FfmpegEncoder, FfmpegVideoCodec, Hevc, RawVideoFrame, VideoDecoder,
        VideoEncoder,
    },
    config::{FfmpegAcceleration, VideoCodec},
    protocol::{Track, VideoFormat},
};
fn format<C: FfmpegVideoCodec>() -> VideoFormat {
    VideoFormat {
        codec: C::CODEC,
        width: 256,
        height: 256,
        fps: 30,
        bitrate_kbps: 4000,
    }
}

#[test]
#[ignore = "requires Intel HEVC and NVIDIA HEVC/AV1 hardware encoding"]
fn dynamic_hardware_bitrate_reduces_output_without_resetting_stream() {
    fn check<C: FfmpegVideoCodec>() {
        let format = VideoFormat {
            codec: C::CODEC,
            width: 512,
            height: 512,
            fps: 30,
            bitrate_kbps: 8000,
        };
        let mut encoder =
            FfmpegEncoder::<C>::new(format, FfmpegAcceleration::HardwareOnly).unwrap();
        let mut state = 0x1234_5678u32;
        let mut pixels = vec![0; 512 * 512 * 3];
        let mut high = 0usize;
        let mut low = 0usize;
        for index in 0..90u64 {
            if index == 45 {
                assert!(encoder.set_bitrate(1000).unwrap());
            }
            for pixel in &mut pixels {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *pixel = state as u8;
            }
            let packets = encoder
                .encode(RawVideoFrame {
                    timestamp_us: index * 33333,
                    rgb24: &pixels,
                })
                .unwrap();
            assert_eq!(packets.len(), 1);
            assert!(packets[0].timestamp_us.abs_diff(index * 33333) <= 6);
            if (15..45).contains(&index) {
                high += packets[0].data.len();
            }
            if index >= 60 {
                low += packets[0].data.len();
            }
        }
        eprintln!(
            "{} high_bytes={high} low_bytes={low}",
            encoder.implementation()
        );
        assert!(
            low * 2 < high,
            "runtime rate change did not reduce encoder output"
        );
        assert!(encoder.flush().unwrap().is_empty());
    }
    macro_rules! codec {
        ($name:ident, $codec:ident, $id:ident, $encoder:literal) => {
            struct $name;
            impl FfmpegVideoCodec for $name {
                const CODEC: VideoCodec = VideoCodec::$codec;
                const ID: ffmpeg_next::codec::Id = ffmpeg_next::codec::Id::$id;
                const HARDWARE_ENCODERS: &'static [&'static str] = &[$encoder];
                const HARDWARE_DECODERS: &'static [&'static str] = &[];
                const SOFTWARE_ENCODERS: &'static [&'static str] = &[];
            }
        };
    }
    codec!(IntelHevc, Hevc, HEVC, "hevc_qsv");
    codec!(NvidiaHevc, Hevc, HEVC, "hevc_nvenc");
    codec!(NvidiaAv1, Av1, AV1, "av1_nvenc");
    check::<IntelHevc>();
    check::<NvidiaHevc>();
    check::<NvidiaAv1>();
}
fn roundtrip<C: FfmpegVideoCodec>(policy: FfmpegAcceleration) {
    let negotiated = format::<C>();
    let mut encoder = FfmpegEncoder::<C>::new(negotiated.clone(), policy).unwrap();
    let mut decoder = FfmpegDecoder::<C>::new(negotiated, policy).unwrap();
    eprintln!(
        "{:?}: encoder={}, hardware={}, decoder={}, hardware={}",
        C::CODEC,
        encoder.implementation(),
        encoder.is_hardware(),
        decoder.implementation(),
        decoder.is_hardware()
    );
    if policy == FfmpegAcceleration::HardwareOnly {
        assert!(encoder.is_hardware() && decoder.is_hardware());
    }
    if policy == FfmpegAcceleration::Software {
        assert!(!encoder.is_hardware() && !decoder.is_hardware());
    }
    assert!(
        encoder
            .encode(RawVideoFrame {
                timestamp_us: 0,
                rgb24: &[0]
            })
            .is_err()
    );
    let mut packets = Vec::new();
    for index in 0..6 {
        let rgb = vec![100 + index as u8 * 5; 256 * 256 * 3];
        if index == 3 {
            encoder.request_keyframe().unwrap();
        }
        packets.extend(
            encoder
                .encode(RawVideoFrame {
                    timestamp_us: 1_000_000 + index * 33_333,
                    rgb24: &rgb,
                })
                .unwrap(),
        );
    }
    packets.extend(encoder.flush().unwrap());
    assert!(encoder.flush().unwrap().is_empty());
    assert_eq!(packets.len(), 6, "each frame must produce one access unit");
    assert!(packets[0].keyframe);
    assert!(
        packets
            .iter()
            .any(|p| p.timestamp_us == 1_099_999 && p.keyframe),
        "requested keyframe not emitted"
    );
    assert!(
        packets
            .iter()
            .all(|p| p.track == Track::Video && !p.data.is_empty())
    );
    let mut bad = packets[0].clone();
    bad.data = Default::default();
    assert!(decoder.decode(&bad).is_err());
    let mut frames = Vec::new();
    for packet in &packets {
        frames.extend(decoder.decode(packet).unwrap());
    }
    frames.extend(decoder.flush().unwrap());
    assert!(decoder.flush().unwrap().is_empty());
    assert_eq!(frames.len(), 6);
    for (index, frame) in frames.iter().enumerate() {
        assert_eq!(frame.timestamp_us, 1_000_000 + index as u64 * 33_333);
        assert_eq!((frame.width, frame.height), (256, 256));
        assert_eq!(frame.rgb24.len(), 256 * 256 * 3);
        let expected = 100 + index as i16 * 5;
        assert!(
            frame
                .rgb24
                .iter()
                .all(|&v| (i16::from(v) - expected).abs() < 12)
        );
    }
    // A requested keyframe must start a new decoder without previous access units.
    let keyframe = packets
        .iter()
        .find(|p| p.timestamp_us == 1_099_999)
        .unwrap();
    let mut fresh = FfmpegDecoder::<C>::new(format::<C>(), policy).unwrap();
    let mut recovered = fresh.decode(keyframe).unwrap();
    recovered.extend(fresh.flush().unwrap());
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].timestamp_us, keyframe.timestamp_us);
    assert!(decoder.decode(&packets[0]).is_err());
    assert!(
        encoder
            .encode(RawVideoFrame {
                timestamp_us: 0,
                rgb24: &vec![0; 256 * 256 * 3]
            })
            .is_err()
    );
}
#[test]
#[ignore = "requires native FFmpeg with libx265 and an AV1 software encoder"]
fn software_hevc_av1_sequence() {
    roundtrip::<Hevc>(FfmpegAcceleration::Software);
    roundtrip::<Av1>(FfmpegAcceleration::Software);
}
#[test]
#[ignore = "requires HEVC and AV1 hardware encoding and decoding"]
fn hardware_hevc_av1_sequence() {
    roundtrip::<Hevc>(FfmpegAcceleration::HardwareOnly);
    roundtrip::<Av1>(FfmpegAcceleration::HardwareOnly);
}
#[test]
#[ignore = "requires usable HEVC and AV1 encoding/decoding backends"]
fn auto_hevc_av1_sequence() {
    roundtrip::<Hevc>(FfmpegAcceleration::Auto);
    roundtrip::<Av1>(FfmpegAcceleration::Auto);
}
struct MissingHardware;
impl FfmpegVideoCodec for MissingHardware {
    const CODEC: VideoCodec = VideoCodec::Hevc;
    const ID: ffmpeg_next::codec::Id = ffmpeg_next::codec::Id::HEVC;
    const HARDWARE_ENCODERS: &'static [&'static str] = &["hamster_nonexistent_encoder"];
    const SOFTWARE_ENCODERS: &'static [&'static str] = &["libx265"];
}
#[test]
fn hardware_only_never_falls_back_to_software() {
    assert!(
        FfmpegEncoder::<MissingHardware>::new(
            format::<MissingHardware>(),
            FfmpegAcceleration::HardwareOnly
        )
        .is_err()
    );
}

#[test]
#[ignore = "requires FFmpeg built with both oneVPL QSV and NVENC"]
fn intel_and_nvidia_hevc_av1_encoders_are_compiled() {
    ffmpeg_next::init().unwrap();
    for (name, id) in [
        ("hevc_qsv", ffmpeg_next::codec::Id::HEVC),
        ("av1_qsv", ffmpeg_next::codec::Id::AV1),
        ("hevc_nvenc", ffmpeg_next::codec::Id::HEVC),
        ("av1_nvenc", ffmpeg_next::codec::Id::AV1),
    ] {
        let codec = ffmpeg_next::encoder::find_by_name(name)
            .unwrap_or_else(|| panic!("{name} is not compiled into FFmpeg"));
        assert_eq!(codec.id(), id);
        eprintln!("compiled_encoder={name}");
    }
}
#[test]
#[ignore = "requires native FFmpeg with libx265"]
fn auto_falls_back_when_no_hardware_encoder_exists() {
    let encoder = FfmpegEncoder::<MissingHardware>::new(
        format::<MissingHardware>(),
        FfmpegAcceleration::Auto,
    )
    .unwrap();
    assert!(!encoder.is_hardware());
    assert_eq!(encoder.implementation(), "libx265");
}

/// Exercise large scene changes and forced IDRs at a realistic desktop preset.
#[test]
#[ignore = "requires NVENC HEVC and AV1 encoding"]
fn nvenc_bounds_desktop_keyframe_bursts_without_buffering() {
    fn check<C: FfmpegVideoCodec>() {
        let format = VideoFormat {
            codec: C::CODEC,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 15000,
        };
        let mut encoder =
            FfmpegEncoder::<C>::new(format.clone(), FfmpegAcceleration::HardwareOnly).unwrap();
        assert!(encoder.implementation().ends_with("nvenc"));
        let mut state = 0x1234_5678_u32;
        let mut pixels = vec![0; 1920 * 1080 * 3];
        for index in 0..8 {
            // Changing noise prevents a static image from hiding an unconstrained keyframe.
            for pixel in &mut pixels {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *pixel = state as u8;
            }
            if index == 4 {
                encoder.request_keyframe().unwrap();
            }
            let timestamp_us = index * 16667;
            let packets = encoder
                .encode(RawVideoFrame {
                    timestamp_us,
                    rgb24: &pixels,
                })
                .unwrap();
            assert_eq!(
                packets.len(),
                1,
                "low-latency encoding must not retain a frame"
            );
            assert_eq!(packets[0].timestamp_us, timestamp_us);
            if index == 0 || index == 4 {
                assert!(packets[0].keyframe);
            }
            let wire_time_ms = packets[0].data.len() as u64 * 8 / u64::from(format.bitrate_kbps);
            assert!(
                wire_time_ms < 100,
                "NVENC burst needs {wire_time_ms} ms at the negotiated pacing rate"
            );
        }
        assert!(encoder.flush().unwrap().is_empty());
    }
    check::<Hevc>();
    check::<Av1>();
}

#[cfg(all(windows, feature = "windows-gpu"))]
#[test]
#[ignore = "requires an NVIDIA GPU with HEVC and AV1 encoding"]
fn pinned_nvidia_hevc_av1_roundtrip() {
    use rat_backend::windows_gpu::WindowsGpu;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    // SAFETY: Enumeration owns its COM references and does not change display state.
    let gpu = unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
        (0..)
            .map_while(|index| factory.EnumAdapters1(index).ok())
            .find_map(|adapter| {
                let desc = adapter.GetDesc1().unwrap();
                (desc.VendorId == 0x10de).then(|| {
                    WindowsGpu::from_luid(
                        u64::from(desc.AdapterLuid.LowPart)
                            | ((desc.AdapterLuid.HighPart as u32 as u64) << 32),
                    )
                    .unwrap()
                })
            })
            .expect("NVIDIA GPU required")
    };
    fn check<C: FfmpegVideoCodec>(gpu: &WindowsGpu) {
        let format = format::<C>();
        let mut encoder =
            FfmpegEncoder::<C>::on_gpu(format.clone(), FfmpegAcceleration::HardwareOnly, gpu)
                .unwrap();
        assert!(encoder.implementation().ends_with("nvenc"));
        eprintln!(
            "pinned_gpu={} encoder={}",
            gpu.name(),
            encoder.implementation()
        );
        let mut packets = Vec::new();
        for index in 0..6 {
            packets.extend(
                encoder
                    .encode(RawVideoFrame {
                        timestamp_us: index * 33333,
                        rgb24: &vec![80 + index as u8; 256 * 256 * 3],
                    })
                    .unwrap(),
            );
        }
        packets.extend(encoder.flush().unwrap());
        assert_eq!(packets.len(), 6);
        let mut decoder = FfmpegDecoder::<C>::new(format, FfmpegAcceleration::Auto).unwrap();
        let mut frames = Vec::new();
        for packet in &packets {
            frames.extend(decoder.decode(packet).unwrap());
        }
        frames.extend(decoder.flush().unwrap());
        assert_eq!(frames.len(), 6);
        for (index, frame) in frames.iter().enumerate() {
            assert_eq!(frame.timestamp_us, index as u64 * 33333);
            assert!(
                frame
                    .rgb24
                    .iter()
                    .all(|&v| (i16::from(v) - (80 + index as i16)).abs() < 12)
            );
        }
    }
    // Native AV1 decoding may select an older DXVA2 configuration first. Use
    // NVDEC here so encoder binding is checked independently of that default.
    struct NvAv1;
    impl FfmpegVideoCodec for NvAv1 {
        const CODEC: VideoCodec = VideoCodec::Av1;
        const ID: ffmpeg_next::codec::Id = ffmpeg_next::codec::Id::AV1;
        const HARDWARE_ENCODERS: &'static [&'static str] = &["av1_nvenc"];
        const HARDWARE_DECODERS: &'static [&'static str] = &["av1_cuvid"];
        const SOFTWARE_ENCODERS: &'static [&'static str] = &[];
    }
    check::<Hevc>(&gpu);
    check::<NvAv1>(&gpu);
}

#[test]
#[ignore = "background Intel QSV diagnostic; consumes encoder resources but does not capture the desktop"]
fn qsv_device_size_timing_and_keyframe_bursts() {
    struct IntelHevc;
    impl FfmpegVideoCodec for IntelHevc {
        const CODEC: VideoCodec = VideoCodec::Hevc;
        const ID: ffmpeg_next::codec::Id = ffmpeg_next::codec::Id::HEVC;
        const HARDWARE_ENCODERS: &'static [&'static str] = &["hevc_qsv"];
        const SOFTWARE_ENCODERS: &'static [&'static str] = &[];
    }
    let format = VideoFormat {
        codec: VideoCodec::Hevc,
        width: 2944,
        height: 1840,
        fps: 60,
        bitrate_kbps: 20_000,
    };
    let mut encoder =
        FfmpegEncoder::<IntelHevc>::new(format.clone(), FfmpegAcceleration::HardwareOnly).unwrap();
    let mut decoder =
        FfmpegDecoder::<IntelHevc>::new(format.clone(), FfmpegAcceleration::Software).unwrap();
    let mut decoded = 0;
    let mut pixels = vec![0u8; format.width as usize * format.height as usize * 3];
    let mut elapsed = std::time::Duration::ZERO;
    let mut largest = 0;
    let mut total = 0;
    let mut count = 0;
    for index in 0..72u64 {
        // Repeatable spatial detail and a moving edge; no desktop or user content.
        for (offset, pixel) in pixels.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let x = offset % format.width as usize;
            let y = offset / format.width as usize;
            pixel[0] = ((x / 8 + y / 8) * 17) as u8;
            pixel[1] = (x ^ y) as u8;
            pixel[2] = if x < index as usize * 40 { 220 } else { 30 };
        }
        if index == 36 {
            encoder.request_keyframe().unwrap();
        }
        if index == 48 {
            assert!(encoder.set_bitrate(10_000).unwrap());
        }
        if index == 60 {
            assert!(encoder.set_bitrate(20_000).unwrap());
        }
        let started = std::time::Instant::now();
        let packets = encoder
            .encode(RawVideoFrame {
                timestamp_us: index * 1_000_000 / 60,
                rgb24: &pixels,
            })
            .unwrap();
        elapsed += started.elapsed();
        for packet in packets {
            assert!(packet.timestamp_us.abs_diff(index * 1_000_000 / 60) <= 6);
            for frame in decoder.decode(&packet).unwrap() {
                assert_eq!((frame.width, frame.height), (format.width, format.height));
                decoded += 1;
            }
            largest = largest.max(packet.data.len());
            total += packet.data.len();
            count += 1;
        }
    }
    for packet in encoder.flush().unwrap() {
        decoded += decoder.decode(&packet).unwrap().len();
        count += 1;
    }
    decoded += decoder.flush().unwrap().len();
    assert_eq!(decoded, 72);
    assert_eq!(count, 72);
    eprintln!(
        "QSV_DIAGNOSTIC encode_mean_ms={:.3} largest_bytes={largest} total_bytes={total}",
        elapsed.as_secs_f64() * 1000.0 / 72.0
    );
}
