#[cfg(feature = "test-pcm")]
use rat_backend::codec::PcmS16;
#[cfg(feature = "test-ffmpeg")]
use rat_backend::codec::{FfmpegEncoder, Hevc};
#[cfg(all(feature = "test-ffmpeg", feature = "test-pcm"))]
use rat_backend::codec::{FfmpegVideo, PcmS16Backend};
use rat_backend::security::Chacha20Psk;
#[cfg(feature = "test-pcm")]
use rat_core::codec::{AudioDecoder, AudioEncoder};
#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
use rat_core::io::UdpSocket;
use rat_core::{
    Result,
    backend::HostBackend,
    config::{AudioCodec, Config, VideoCodec},
    protocol::*,
    security::Security,
};
use rat_session::backend::HostRuntime;
#[cfg(all(feature = "test-ffmpeg", feature = "test-pcm"))]
use rat_session::session::SessionBuilder;
use std::sync::{Arc, Mutex};
#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
use std::time::Duration;

fn offer() -> Offer {
    Offer {
        version: VERSION,
        transport: Default::default(),
        encryption: rat_core::config::Encryption::Chacha20Poly1305,
        video_codecs: vec![VideoCodec::Hevc, VideoCodec::Av1],
        video: VideoFormat {
            codec: VideoCodec::Hevc,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 20000,
        },
        audio: AudioFormat {
            codec: AudioCodec::PcmS16Le,
            sample_rate: 48000,
            channels: 2,
        },
        permissions: Permissions {
            keyboard: true,
            mouse: true,
            touchpad: true,
            touchscreen: true,
            usb: true,
            microphone: true,
            privacy: true,
        },
    }
}
fn config<S: Security>() -> Config {
    let offer = offer();
    Config {
        name: "sdk-test".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        encryption: S::MODE,
        video: offer.video,
        audio: offer.audio,
        permissions: offer.permissions,
    }
}
#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
fn builder<S: Security>(security: S) -> SessionBuilder<FfmpegVideo<Hevc>, PcmS16Backend, S> {
    SessionBuilder::new(config::<S>())
        .video(FfmpegVideo::<Hevc>::new())
        .audio(PcmS16Backend)
        .security(security)
}
#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
async fn check_udp_session<S: Security, U: UdpSocket>(host_security: S, security: S) {
    let listener = builder(host_security).bind::<U>().await.unwrap();
    let peer = listener.local_addr().unwrap();
    let host = async move {
        let mut session = listener.accept(Duration::from_secs(2)).await.unwrap();
        assert!(session.codecs().video_decoder().is_err());
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut got_input = false;
        let mut got_mic = false;
        while std::time::Instant::now() < deadline {
            match session.poll(Duration::from_millis(10)).await.unwrap() {
                Some(Message::Input(InputEvent::Key {
                    usage: 4,
                    pressed: true,
                })) => got_input = true,
                Some(Message::Media(packet)) if packet.track == Track::Microphone => {
                    assert_eq!(packet.data, vec![17; 2200]);
                    assert_eq!(session.decode_audio(&packet).unwrap(), vec![0x1111; 1100]);
                    got_mic = true;
                }
                _ => (),
            }
            if got_input && got_mic {
                break;
            }
        }
        assert!(got_input && got_mic);
        session
            .send(Message::Media(MediaPacket {
                track: Track::Video,
                timestamp_us: 1,
                keyframe: true,
                data: vec![35; 5000].into(),
            }))
            .await
            .unwrap();
        session
            .send(Message::PrivacyApplied(PrivacyState {
                black_screen: true,
                mute_local_audio: true,
            }))
            .await
            .unwrap();
        session.close("finished").await.unwrap();
    };
    let controller = async move {
        let mut session = builder(security)
            .connect_host::<U>(&format!("localhost:{}", peer.port()))
            .await
            .unwrap();
        assert!(session.codecs().video_encoder().is_err());
        assert_eq!(session.negotiated().video.codec, VideoCodec::Hevc);
        session
            .send(Message::Input(InputEvent::Key {
                usage: 4,
                pressed: true,
            }))
            .await
            .unwrap();
        session.send_audio(0, &vec![17; 2200]).await.unwrap();
        assert!(
            session
                .send(Message::PrivacyApplied(PrivacyState::default()))
                .await
                .is_err()
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut got_video = false;
        let mut got_privacy = false;
        let mut got_close = false;
        while std::time::Instant::now() < deadline {
            match session.poll(Duration::from_millis(10)).await.unwrap() {
                Some(Message::Media(packet)) => {
                    assert_eq!(packet.data, vec![35; 5000]);
                    got_video = true;
                }
                Some(Message::PrivacyApplied(_)) => got_privacy = true,
                Some(Message::Close { reason }) => {
                    assert_eq!(reason, "finished");
                    got_close = true;
                }
                _ => (),
            }
            if got_video && got_privacy && got_close {
                break;
            }
        }
        assert!(got_video && got_privacy && got_close);
    };
    futures_lite::future::zip(host, controller).await;
}

#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
async fn check_runtime<U: UdpSocket>() {
    check_udp_session::<_, U>(Chacha20Psk::new([9; 32]), Chacha20Psk::new([9; 32])).await;
    check_microphone_permission::<U>().await;
}
#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    feature = "test-async-net"
))]
#[test]
fn async_net_sessions() {
    futures_lite::future::block_on(check_runtime::<rat_backend::io::AsyncNetUdpSocket>());
}
#[cfg(all(feature = "test-ffmpeg", feature = "test-pcm", feature = "test-tokio"))]
#[test]
fn tokio_sessions() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(check_runtime::<rat_backend::io::TokioUdpSocket>());
}
#[cfg(all(feature = "test-ffmpeg", feature = "test-pcm", feature = "test-compio"))]
#[test]
fn compio_sessions() {
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(check_runtime::<rat_backend::io::CompioUdpSocket>());
}
#[derive(Default)]
struct State {
    privacy: PrivacyState,
    released: bool,
    usb_released: bool,
    inputs: usize,
}
struct Backend(Arc<Mutex<State>>);
impl HostBackend for Backend {
    fn privacy_state(&mut self) -> Result<PrivacyState> {
        Ok(self.0.lock().unwrap().privacy)
    }
    fn set_privacy(&mut self, state: PrivacyState) -> Result<()> {
        self.0.lock().unwrap().privacy = state;
        Ok(())
    }
    fn inject_input(&mut self, _: &InputEvent) -> Result<()> {
        self.0.lock().unwrap().inputs += 1;
        Ok(())
    }
    fn play_microphone(&mut self, _: &AudioFormat, _: &MediaPacket) -> Result<()> {
        Ok(())
    }
    fn release_usb(&mut self) -> Result<()> {
        self.0.lock().unwrap().usb_released = true;
        Ok(())
    }
    fn release_all(&mut self) -> Result<()> {
        self.0.lock().unwrap().released = true;
        Ok(())
    }
}
#[test]
fn privacy_restores_original_state_and_releases_input_on_drop() {
    let state = Arc::new(Mutex::new(State::default()));
    state.lock().unwrap().privacy.mute_local_audio = true;
    {
        let offer = offer();
        let mut runtime = HostRuntime::new(
            Backend(state.clone()),
            Negotiated::select(&offer, &offer).unwrap(),
        )
        .unwrap();
        assert_eq!(
            runtime
                .dispatch(&Message::SetPrivacy(PrivacyState {
                    black_screen: true,
                    mute_local_audio: true
                }))
                .unwrap(),
            Some(Message::PrivacyApplied(PrivacyState {
                black_screen: true,
                mute_local_audio: true
            }))
        );
        runtime
            .dispatch(&Message::Input(InputEvent::Key {
                usage: 4,
                pressed: true,
            }))
            .unwrap();
    }
    let state = state.lock().unwrap();
    assert_eq!(
        state.privacy,
        PrivacyState {
            black_screen: false,
            mute_local_audio: true
        }
    );
    assert!(state.released);
    assert_eq!(state.inputs, 1);
}
#[test]
fn config_negotiation_permissions_and_uninstalled_codecs() {
    let config = config::<Chacha20Psk>();
    // Config stays format-agnostic; use an existing Serde format to check its derives.
    let encoded = postcard::to_allocvec(&config).unwrap();
    let restored: Config = postcard::from_bytes(&encoded).unwrap();
    assert_eq!(restored.name, config.name);
    assert_eq!(restored.video, config.video);
    assert_eq!(restored.audio, config.audio);
    assert_eq!(restored.encryption, config.encryption);
    restored.validate().unwrap();
    let a = offer();
    let mut b = offer();
    b.video_codecs = vec![VideoCodec::Av1];
    b.video.codec = VideoCodec::Av1;
    b.permissions = Permissions::default();
    let selected = Negotiated::select(&a, &b).unwrap();
    assert_eq!(selected.video.codec, VideoCodec::Av1);
    assert!(!selected.permissions.keyboard);
    let state = Arc::new(Mutex::new(State::default()));
    let mut runtime = HostRuntime::new(Backend(state.clone()), selected).unwrap();
    assert!(
        runtime
            .dispatch(&Message::Input(InputEvent::MouseMove { dx: 1, dy: 1 }))
            .is_err()
    );
    assert!(
        runtime
            .dispatch(&Message::SetPrivacy(PrivacyState::default()))
            .is_err()
    );
    #[cfg(feature = "test-ffmpeg")]
    {
        let mut invalid = a.video;
        invalid.codec = VideoCodec::PyroWave;
        assert!(
            FfmpegEncoder::<Hevc>::new(invalid, rat_core::config::FfmpegAcceleration::Software)
                .is_err()
        );
    }
}
#[cfg(feature = "test-pcm")]
#[test]
fn pcm_preserves_signed_samples_and_rejects_channel_misalignment() {
    let mut codec = PcmS16::new(offer().audio, Track::Microphone).unwrap();
    let packet = codec.encode(123, &[0, 128, 255, 127]).unwrap().remove(0);
    assert_eq!(codec.decode(&packet).unwrap(), vec![i16::MIN, i16::MAX]);
    assert!(codec.encode(123, &[1, 2]).is_err());
}

#[test]
fn cleanup_attempts_privacy_restore_even_when_input_release_fails() {
    struct FailingRelease(Arc<Mutex<State>>);
    impl HostBackend for FailingRelease {
        fn privacy_state(&mut self) -> Result<PrivacyState> {
            Ok(PrivacyState::default())
        }
        fn set_privacy(&mut self, state: PrivacyState) -> Result<()> {
            self.0.lock().unwrap().privacy = state;
            Ok(())
        }
        fn inject_input(&mut self, _: &InputEvent) -> Result<()> {
            Ok(())
        }
        fn play_microphone(&mut self, _: &AudioFormat, _: &MediaPacket) -> Result<()> {
            Ok(())
        }
        fn release_usb(&mut self) -> Result<()> {
            self.0.lock().unwrap().usb_released = true;
            Ok(())
        }
        fn release_all(&mut self) -> Result<()> {
            Err(rat_core::Error::Backend("input device disconnected".into()))
        }
    }
    let state = Arc::new(Mutex::new(State::default()));
    let offer = offer();
    let mut runtime = HostRuntime::new(
        FailingRelease(state.clone()),
        Negotiated::select(&offer, &offer).unwrap(),
    )
    .unwrap();
    runtime
        .dispatch(&Message::SetPrivacy(PrivacyState {
            black_screen: true,
            mute_local_audio: true,
        }))
        .unwrap();
    assert!(runtime.finish().is_err());
    assert_eq!(state.lock().unwrap().privacy, PrivacyState::default());
    assert!(state.lock().unwrap().usb_released);
}

#[cfg(all(feature = "test-ffmpeg", feature = "test-pcm"))]
#[test]
fn typed_builder_validates_config_without_network_io() {
    use rat_core::Error;
    // Even an occupied local UDP port cannot affect build: it must not bind anything.
    let occupied = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut valid = config::<Chacha20Psk>();
    valid.bind = occupied.local_addr().unwrap();
    let prepared = SessionBuilder::new(valid.clone())
        .security(Chacha20Psk::new([9; 32]))
        .audio(PcmS16Backend)
        .video(FfmpegVideo::<Hevc>::new())
        .build()
        .unwrap();
    assert_eq!(prepared.config().bind, valid.bind);
    let mut invalid = valid.clone();
    invalid.video.codec = VideoCodec::Av1;
    assert!(matches!(
        SessionBuilder::new(invalid)
            .video(FfmpegVideo::<Hevc>::new())
            .audio(PcmS16Backend)
            .security(Chacha20Psk::new([9; 32]))
            .build(),
        Err(Error::Config(_))
    ));
    let mut invalid = valid.clone();
    invalid.audio.codec = AudioCodec::Opus;
    assert!(matches!(
        SessionBuilder::new(invalid)
            .video(FfmpegVideo::<Hevc>::new())
            .audio(PcmS16Backend)
            .security(Chacha20Psk::new([9; 32]))
            .build(),
        Err(Error::Config(_))
    ));
    let mut invalid = valid;
    invalid.video.width = 1279;
    assert!(matches!(
        SessionBuilder::new(invalid)
            .video(FfmpegVideo::<Hevc>::new())
            .audio(PcmS16Backend)
            .security(Chacha20Psk::new([9; 32]))
            .build(),
        Err(Error::Config(_))
    ));
}
#[cfg(all(feature = "test-ffmpeg", feature = "test-pcm"))]
#[test]
fn typed_builder_rejects_inconsistent_associated_codec_types() {
    use rat_backend::codec::FfmpegDecoder;
    use rat_core::codec::VideoCodecBackend;
    struct IncorrectBackend;
    impl VideoCodecBackend for IncorrectBackend {
        type Encoder = FfmpegEncoder<Hevc>;
        type Decoder = FfmpegDecoder<Hevc>;
        const CODEC: VideoCodec = VideoCodec::Av1;
        fn create_encoder(&self, _: VideoFormat) -> Result<Self::Encoder> {
            panic!("must reject before constructing codecs")
        }
        fn create_decoder(&self, _: VideoFormat) -> Result<Self::Decoder> {
            panic!("must reject before constructing codecs")
        }
    }
    let mut cfg = config::<Chacha20Psk>();
    cfg.video.codec = VideoCodec::Av1;
    assert!(matches!(
        SessionBuilder::new(cfg)
            .video(IncorrectBackend)
            .audio(PcmS16Backend)
            .security(Chacha20Psk::new([9; 32]))
            .build(),
        Err(rat_core::Error::Config(_))
    ));
}
#[cfg(all(
    feature = "test-ffmpeg",
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
async fn check_microphone_permission<U: UdpSocket>() {
    let mut cfg = config::<Chacha20Psk>();
    cfg.permissions.microphone = false;
    let listener = SessionBuilder::new(cfg.clone())
        .video(FfmpegVideo::<Hevc>::new())
        .audio(PcmS16Backend)
        .security(Chacha20Psk::new([9; 32]))
        .bind::<U>()
        .await
        .unwrap();
    let peer = listener.local_addr().unwrap();
    let host = async move {
        let mut session = listener.accept(Duration::from_secs(2)).await.unwrap();
        assert!(session.codecs().audio_decoder().is_err());
        assert!(session.codecs().audio_encoder().is_ok());
        session.flush(Duration::from_secs(1)).await.unwrap();
    };
    let controller = async move {
        let mut session = SessionBuilder::new(cfg)
            .video(FfmpegVideo::<Hevc>::new())
            .audio(PcmS16Backend)
            .security(Chacha20Psk::new([9; 32]))
            .connect::<U>(peer)
            .await
            .unwrap();
        assert!(session.send_audio(0, &[0; 4]).await.is_err());
        assert!(session.codecs().audio_decoder().is_ok());
    };
    futures_lite::future::zip(host, controller).await;
}

#[test]
fn releasing_input_keeps_usb_attached_until_session_cleanup() {
    let state = Arc::new(Mutex::new(State::default()));
    let offer = offer();
    let mut runtime = HostRuntime::new(Backend(state.clone()), Negotiated::from(&offer)).unwrap();
    runtime
        .dispatch(&Message::Input(InputEvent::ReleaseAll))
        .unwrap();
    assert!(state.lock().unwrap().released);
    assert!(!state.lock().unwrap().usb_released);
    runtime.finish().unwrap();
    assert!(state.lock().unwrap().usb_released);
    runtime.finish().unwrap();
}
