#![cfg(any(
    feature = "emberwave-cpu",
    all(feature = "emberwave", not(target_arch = "wasm32"))
))]
use rat_backend::{
    codec::{RawVideoFrame, VideoCodecBackend, VideoDecoder, VideoEncoder},
    config::VideoCodec,
    protocol::VideoFormat,
};
fn format() -> VideoFormat {
    VideoFormat {
        codec: VideoCodec::PyroWave,
        width: 64,
        height: 64,
        fps: 60,
        bitrate_kbps: 4000,
    }
}
fn roundtrip<B: VideoCodecBackend>(backend: B) {
    let mut encoder = backend.create_encoder(format()).unwrap();
    let mut decoder = backend.create_decoder(format()).unwrap();
    assert!(
        encoder
            .encode(RawVideoFrame {
                timestamp_us: 0,
                rgb24: &[0]
            })
            .is_err()
    );
    let rgb: Vec<u8> = (0..4096).flat_map(|_| [100, 140, 180]).collect();
    let packets = encoder
        .encode(RawVideoFrame {
            timestamp_us: 123,
            rgb24: &rgb,
        })
        .unwrap();
    assert_eq!(packets.len(), 1);
    let packet = &packets[0];
    assert!(packet.keyframe);
    let decoded = decoder.decode(packet).unwrap();
    assert_eq!(decoded.len(), 1);
    assert_eq!(decoded[0].timestamp_us, 123);
    assert_eq!((decoded[0].width, decoded[0].height), (64, 64));
    assert_eq!(decoded[0].rgb24.len(), rgb.len());
    let error: u64 = rgb
        .iter()
        .zip(&decoded[0].rgb24)
        .map(|(&a, &b)| u64::from(a.abs_diff(b)))
        .sum();
    assert!(
        error < rgb.len() as u64 * 12,
        "flat picture color error {error}"
    );
    let mut invalid = packet.clone();
    invalid.data.truncate(invalid.data.len() - 1);
    assert!(decoder.decode(&invalid).is_err());
    let mut joined = packet.data.to_vec();
    joined.extend_from_slice(&packet.data);
    invalid.data = joined.into();
    assert!(decoder.decode(&invalid).is_err());
    invalid = packet.clone();
    invalid.keyframe = false;
    assert!(decoder.decode(&invalid).is_err());
    let mut other = format();
    other.width = 128;
    assert!(
        backend
            .create_decoder(other)
            .unwrap()
            .decode(packet)
            .is_err()
    );
    // Repeating an access unit and recovery after rejected input must work.
    assert_eq!(decoder.decode(packet).unwrap()[0].rgb24.len(), rgb.len());
    encoder.request_keyframe().unwrap();
    assert!(encoder.flush().unwrap().is_empty());
}
#[cfg(feature = "emberwave-cpu")]
#[test]
fn cpu_roundtrip_and_reject_malformed() {
    roundtrip(rat_backend::codec::EmberWaveCpu);
}
#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires a native GPU adapter; run explicitly"]
fn gpu_roundtrip_and_texture_paths() {
    use rat_backend::codec::{
        EmberWave,
        emberwave::{GpuContext, GpuOptions, TexturePicture, wgpu},
    };
    let context = std::sync::Arc::new(GpuContext::new(&GpuOptions::default()).unwrap());
    eprintln!("adapter: {:?}", context.adapter_info());
    let backend = EmberWave::new(context.clone());
    roundtrip(backend.clone());
    let mut encoder = backend.create_encoder(format()).unwrap();
    let mut decoder = backend.create_decoder(format()).unwrap();
    let texture = decoder
        .create_texture(wgpu::TextureFormat::Rgba8Unorm)
        .unwrap();
    let view = texture.create_view(&Default::default());
    let rgb: Vec<u8> = (0..4096).flat_map(|_| [100, 140, 180]).collect();
    let packet = encoder
        .encode(RawVideoFrame {
            timestamp_us: 12,
            rgb24: &rgb,
        })
        .unwrap()
        .remove(0);
    let mut commands = context.device().create_command_encoder(&Default::default());
    decoder
        .record_to_texture(&packet, &view, &mut commands)
        .unwrap();
    context.queue().submit([commands.finish()]);
    let packet = encoder
        .encode_textures(13, TexturePicture::Rgb(&view))
        .unwrap()
        .remove(0);
    assert_eq!(decoder.decode(&packet).unwrap()[0].timestamp_us, 13);
    #[cfg(feature = "emberwave-cpu")]
    {
        let mut cpu = rat_backend::codec::EmberWaveCpu
            .create_decoder(format())
            .unwrap();
        assert_eq!(cpu.decode(&packet).unwrap()[0].rgb24.len(), rgb.len());
        let packet = rat_backend::codec::EmberWaveCpu
            .create_encoder(format())
            .unwrap()
            .encode(RawVideoFrame {
                timestamp_us: 14,
                rgb24: &rgb,
            })
            .unwrap()
            .remove(0);
        assert_eq!(decoder.decode(&packet).unwrap()[0].timestamp_us, 14);
    }
}

#[cfg(all(feature = "emberwave-cpu", not(feature = "emberwave")))]
#[test]
fn auto_without_gpu_feature_uses_cpu_and_hardware_only_fails() {
    use rat_backend::codec::PyroWave;
    let backend = futures_lite::future::block_on(PyroWave::new()).unwrap();
    assert!(!backend.is_hardware());
    assert_eq!(
        backend.acceleration(),
        rat_backend::config::PyroWaveAcceleration::Auto
    );
    assert!(!backend.create_encoder(format()).unwrap().is_hardware());
    assert!(!backend.create_decoder(format()).unwrap().is_hardware());
    roundtrip(backend);
    assert!(
        futures_lite::future::block_on(
            PyroWave::builder()
                .acceleration(rat_backend::config::PyroWaveAcceleration::HardwareOnly)
                .build()
        )
        .is_err()
    );
}

#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires a native GPU adapter; run explicitly"]
fn auto_prefers_gpu_roundtrip() {
    use rat_backend::codec::PyroWave;
    let backend = futures_lite::future::block_on(PyroWave::new()).unwrap();
    assert!(backend.is_hardware());
    assert!(backend.create_encoder(format()).unwrap().is_hardware());
    assert!(backend.create_decoder(format()).unwrap().is_hardware());
    roundtrip(backend);
}

#[cfg(feature = "emberwave-cpu")]
#[test]
fn software_policy_skips_gpu_and_roundtrips() {
    use rat_backend::{codec::PyroWave, config::PyroWaveAcceleration};
    let backend = futures_lite::future::block_on(
        PyroWave::builder()
            .acceleration(PyroWaveAcceleration::Software)
            .build(),
    )
    .unwrap();
    assert_eq!(backend.acceleration(), PyroWaveAcceleration::Software);
    assert!(!backend.is_hardware());
    assert!(!backend.create_encoder(format()).unwrap().is_hardware());
    assert!(!backend.create_decoder(format()).unwrap().is_hardware());
    roundtrip(backend);
}

#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
#[test]
#[ignore = "requires a native GPU adapter; run explicitly"]
fn hardware_only_uses_gpu_and_roundtrips() {
    use rat_backend::{codec::PyroWave, config::PyroWaveAcceleration};
    let backend = futures_lite::future::block_on(
        PyroWave::builder()
            .acceleration(PyroWaveAcceleration::HardwareOnly)
            .build(),
    )
    .unwrap();
    assert_eq!(backend.acceleration(), PyroWaveAcceleration::HardwareOnly);
    assert!(backend.is_hardware());
    assert!(backend.create_encoder(format()).unwrap().is_hardware());
    assert!(backend.create_decoder(format()).unwrap().is_hardware());
    roundtrip(backend);
}
