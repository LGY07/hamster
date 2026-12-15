use crate::media_socket::MediaUdpSocket;
use crate::video::{Av1, Hevc, PlatformVideo, Pyro};
use hamster_input::InputEvent;
use rat_backend::codec::{OpusBackend, PcmS16Backend};
use rat_backend::io::AsyncNetTimer;
use rat_backend::security::Psk;
use rat_core::Error;
use rat_core::Result;
use rat_core::codec::Backends;
use rat_core::config::AudioCodec;
use rat_core::config::Config;
use rat_core::config::Encryption;
use rat_core::config::VideoCodec;
use rat_core::io::Timer;
use rat_core::protocol::AudioFormat;
use rat_core::protocol::MediaPacket;
use rat_core::protocol::Message;
use rat_core::protocol::Negotiated;
use rat_core::protocol::Track;
use rat_core::protocol::VideoFormat;
use rat_core::protocol::{Permissions, PrivacyState};
use rat_session::session::{Credential, SessionBuilder};
use rat_session::transport::Stats;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::VecDeque,
    marker::PhantomData,
    net::SocketAddr,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub endpoint: String,
    pub codec: String,
    pub audio_codec: AudioCodec,
    pub encryption: Encryption,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    #[serde(default = "default_permissions")]
    pub permissions: Permissions,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_channels")]
    pub channels: u8,
    #[serde(default)]
    pub privacy: PrivacyState,
    #[serde(default = "default_video_codecs")]
    pub video_codecs: Vec<VideoCodec>,
    #[serde(default)]
    pub strict_preset: bool,
    #[serde(default)]
    pub transport: rat_core::transport::TransportConfig,
}
fn default_video_codecs() -> Vec<VideoCodec> {
    vec![VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::PyroWave]
}
fn select_stream(
    host: &rat_core::protocol::Capabilities,
    mut offer: rat_core::protocol::Offer,
    local_video: &[VideoCodec],
    strict: bool,
) -> Result<rat_core::protocol::Offer> {
    if strict {
        if !local_video.contains(&offer.video.codec) {
            return Err(Error::Unsupported(
                "Preset video codec is unavailable locally".into(),
            ));
        }
        offer
            .video_codecs
            .retain(|codec| local_video.contains(codec));
        host.select(&offer)?;
        return Ok(offer);
    }
    let candidates: &[VideoCodec] = match offer.video.codec {
        VideoCodec::Hevc => &[VideoCodec::Hevc, VideoCodec::Av1],
        VideoCodec::Av1 => &[VideoCodec::Av1, VideoCodec::Hevc],
        VideoCodec::PyroWave => &[VideoCodec::PyroWave, VideoCodec::Av1, VideoCodec::Hevc],
        _ => return Err(Error::Unsupported("Unsupported video preference".into())),
    };
    offer.video.codec = candidates
        .iter()
        .copied()
        .find(|codec| local_video.contains(codec) && host.video_codecs.contains(codec))
        .ok_or_else(|| {
            Error::Unsupported("No compatible AV1/HEVC video codec for this preference".into())
        })?;
    offer
        .video_codecs
        .retain(|codec| local_video.contains(codec));
    if !host.audio_codecs.contains(&offer.audio.codec) {
        offer.audio.codec = match offer.audio.codec {
            AudioCodec::Opus => AudioCodec::PcmS16Le,
            AudioCodec::PcmS16Le => AudioCodec::Opus,
            _ => return Err(Error::Unsupported("Unsupported audio preference".into())),
        };
    }
    if offer.audio.codec == AudioCodec::Opus {
        offer.audio.sample_rate = 48000;
    }
    offer.permissions = offer.permissions.intersect(host.input);
    host.select(&offer)?;
    Ok(offer)
}
fn default_sample_rate() -> u32 {
    48000
}
fn default_channels() -> u8 {
    2
}
fn default_permissions() -> Permissions {
    Permissions {
        mouse: true,
        keyboard: true,
        ..Permissions::default()
    }
}
#[derive(Default)]
pub struct Control {
    pub stopped: AtomicBool,
    pub keyframe: AtomicBool,
    pub input_error: Mutex<Option<String>>,
    pub inputs: Mutex<VecDeque<InputEvent>>,
    wake: event_listener::Event,
    pub usb_revision: AtomicU64,
    #[cfg(target_os = "android")]
    pub usb_binding: Mutex<Option<crate::usb::Binding>>,
    pub microphone_enabled: AtomicBool,
    pub microphone: Mutex<VecDeque<(u64, Vec<u8>)>>,
}
impl Control {
    pub fn enqueue_microphone(&self, timestamp: u64, pcm: Vec<u8>) -> bool {
        if self.stopped.load(Ordering::Acquire)
            || !self.microphone_enabled.load(Ordering::Acquire)
            || pcm.is_empty()
            || pcm.len() > 7680
            || pcm.len() % 2 != 0
        {
            return false;
        }
        let mut queue = self.microphone.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() == 3 {
            queue.pop_front();
        }
        queue.push_back((timestamp, pcm));
        self.wake.notify(1);
        true
    }
    pub fn enqueue(&self, event: InputEvent) -> bool {
        if self.stopped.load(Ordering::Acquire) {
            return false;
        }
        let mut inputs = self.inputs.lock().unwrap_or_else(|e| e.into_inner());
        if inputs
            .back_mut()
            .is_some_and(|last| crate::input_queue::merge(last, &event))
        {
            return true;
        }
        if inputs.len() >= 128 {
            return false;
        }
        inputs.push_back(event);
        self.wake.notify(1);
        true
    }
    async fn cancelled(&self) {
        while !self.stopped.load(Ordering::Acquire) {
            async_io::Timer::after(Duration::from_millis(10)).await;
        }
    }
}
pub trait Sink {
    /// Capture age in the local clock and its estimated synchronization uncertainty.
    fn video_timing(&mut self, _age: Option<(u64, u64)>) {}
    fn prepare(&mut self, _: &Negotiated) -> Result<()> {
        Ok(())
    }
    fn connected(&mut self, negotiated: &Negotiated) -> Result<()>;
    fn media(&mut self, packet: &MediaPacket) -> Result<()>;
    fn stats(&mut self, stats: Stats) -> Result<()>;
}
pub fn parse_key(text: &str) -> Result<Zeroizing<[u8; 32]>> {
    let text = text.trim();
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Config("共享密钥必须是 64 位十六进制字符".into()));
    }
    let mut key = Zeroizing::new([0; 32]);
    for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let digit = |b: u8| {
            if b.is_ascii_digit() {
                b - b'0'
            } else {
                b.to_ascii_lowercase() - b'a' + 10
            }
        };
        key[index] = digit(pair[0]) * 16 + digit(pair[1]);
    }
    Ok(key)
}
impl Request {
    #[cfg(test)]
    fn config(&self) -> Result<(Config, SocketAddr)> {
        let peers = futures_lite::future::block_on(rat_session::session::address::resolve::<
            AsyncNetTimer,
        >(&self.endpoint))?;
        self.config_for(peers[0])
    }
    fn config_for(&self, peer: SocketAddr) -> Result<(Config, SocketAddr)> {
        let codec = match self.codec.as_str() {
            "hevc" => VideoCodec::Hevc,
            "av1" => VideoCodec::Av1,
            "pyro_wave" => VideoCodec::PyroWave,
            _ => return Err(Error::Unsupported("不支持的视频编码".into())),
        };
        if self.privacy != PrivacyState::default() && !self.permissions.privacy {
            return Err(Error::Config(
                "Privacy protection requires privacy permission".into(),
            ));
        }
        let config = Config {
            name: "hamster-android".into(),
            bind: if peer.is_ipv4() {
                "0.0.0.0:0"
            } else {
                "[::]:0"
            }
            .parse()
            .expect("constant socket address"),
            encryption: self.encryption,
            video: VideoFormat {
                codec,
                width: self.width,
                height: self.height,
                fps: self.fps,
                bitrate_kbps: self.bitrate_kbps,
            },
            audio: AudioFormat {
                codec: self.audio_codec,
                sample_rate: self.sample_rate,
                channels: self.channels,
            },
            permissions: self.permissions,
        };
        self.transport.validate()?;
        config.validate()?;
        Ok((config, peer))
    }
}
pub async fn run(
    request: Request,
    key: Zeroizing<[u8; 32]>,
    control: &Control,
    sink: &mut impl Sink,
) -> Result<()> {
    if control.stopped.load(Ordering::Acquire) {
        return Ok(());
    }
    let resolved = futures_lite::future::race(
        async {
            Some(rat_session::session::address::resolve::<AsyncNetTimer>(&request.endpoint).await)
        },
        async {
            control.cancelled().await;
            None
        },
    )
    .await;
    let Some(peers) = resolved else {
        return Ok(());
    };
    let peers = peers?;
    let (config, peer) = request.config_for(peers[0])?;
    drive(config, peer, key, request, control, sink).await
}
async fn drive(
    config: Config,
    peer: SocketAddr,
    mut key: Zeroizing<[u8; 32]>,
    request: Request,
    control: &Control,
    sink: &mut impl Sink,
) -> Result<()> {
    let Request {
        privacy,
        video_codecs: local_video,
        strict_preset,
        transport,
        ..
    } = request;
    let digest = Sha256::digest(&key[..]);
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    let security = Credential::new(id, Psk::new(*key));
    key.zeroize();
    let prepared = SessionBuilder::new(config)
        .transport_config(transport)
        .video(Backends(
            PlatformVideo::<Hevc>(PhantomData),
            Backends(
                PlatformVideo::<Av1>(PhantomData),
                PlatformVideo::<Pyro>(PhantomData),
            ),
        ))
        .audio(Backends(OpusBackend, PcmS16Backend))
        .security(security)
        .build()?;
    let mut usb = crate::usb::SessionUsb::new();
    let connect = async {
        AsyncNetTimer::timeout(
            Duration::from_secs(8),
            prepared.connect_prepared::<MediaUdpSocket>(
                peer,
                |host, offer| select_stream(host, offer, &local_video, strict_preset),
                |selected| {
                    usb.prepare(selected.permissions.usb, control)?;
                    sink.prepare(selected)
                },
            ),
        )
        .await?
    };
    let result = futures_lite::future::race(async { Some(connect.await) }, async {
        control.cancelled().await;
        None
    })
    .await;
    let Some(result) = result else {
        return Ok(());
    };
    let mut session = result?;
    if privacy != PrivacyState::default() && session.negotiated().permissions.privacy {
        // Do not expose media or announce a connected session until the host confirms protection.
        session.send(Message::SetPrivacy(privacy)).await?;
        let apply = AsyncNetTimer::timeout(Duration::from_secs(5), async {
            loop {
                match session.poll(Duration::from_millis(20)).await? {
                    Some(Message::PrivacyApplied(applied)) if applied == privacy => return Ok(()),
                    Some(Message::PrivacyApplied(_)) => {
                        return Err(Error::Backend(
                            "Privacy protection was not applied as requested".into(),
                        ));
                    }
                    Some(Message::Close { reason }) => return Err(Error::Backend(reason)),
                    _ => (),
                }
            }
        });
        let applied = futures_lite::future::race(async { Some(apply.await) }, async {
            control.cancelled().await;
            None
        })
        .await;
        match applied {
            Some(Ok(Ok(()))) => (),
            result => {
                let _ = AsyncNetTimer::timeout(
                    Duration::from_secs(1),
                    session.close("Privacy setup did not complete"),
                )
                .await;
                return match result {
                    None => Ok(()),
                    Some(Err(error)) => Err(error.into()),
                    Some(Ok(Err(error))) => Err(error),
                    _ => unreachable!(),
                };
            }
        }
    }
    control.microphone_enabled.store(
        session.negotiated().permissions.microphone,
        Ordering::Release,
    );
    sink.connected(session.negotiated())?;
    session.send(Message::RequestKeyframe).await?;
    let permissions = session.negotiated().permissions;
    let mut last_stats = Instant::now();
    let result = async {
        while !control.stopped.load(Ordering::Acquire) {
            // Register before draining producers so a concurrent enqueue cannot lose its wake.
            let notified = control.wake.listen();
            // Bound reliable backlog and keep polling media/ACKs under input load.
            let input_limit = if permissions.usb { 3usize } else { 4usize };
            let budget = input_limit
                .saturating_sub(session.pending_inputs())
                .min(32usize.saturating_sub(session.pending_controls()));
            let inputs: arrayvec::ArrayVec<_, 4> = {
                let mut queue = control.inputs.lock().unwrap_or_else(|e| e.into_inner());
                let count = budget.min(queue.len());
                queue.drain(..count).collect()
            };
            for input in inputs {
                if input.allowed(permissions) {
                    session.send(Message::Input(input)).await?;
                }
            }
            if permissions.usb {
                usb.synchronize(control).await?;
                for _ in 0..16usize.min(28usize.saturating_sub(session.pending_controls())) {
                    let Some(message) = futures_lite::future::poll_once(usb.next())
                        .await
                        .transpose()?
                        .flatten()
                    else {
                        break;
                    };
                    session.send(Message::Usb(message)).await?;
                }
            }
            if permissions.microphone {
                let pcm = control
                    .microphone
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .pop_front();
                if let Some((timestamp, pcm)) = pcm {
                    let expected = session.negotiated().audio.sample_rate as usize / 50
                        * session.negotiated().audio.channels as usize
                        * 2;
                    if pcm.len() != expected {
                        return Err(Error::Config(
                            "Microphone frame must contain 20 ms of negotiated PCM".into(),
                        ));
                    }
                    session.send_audio(timestamp, &pcm).await?;
                }
            }
            if session.pending_controls() < 8 && control.keyframe.swap(false, Ordering::AcqRel) {
                session.send(Message::RequestKeyframe).await?;
            }
            enum Incoming {
                Network(Option<Message>),
                Wake,
                Usb(hamster_input::usb::UsbMessage),
            }
            let usb_budget = permissions.usb && session.pending_controls() < 28;
            let incoming = futures_lite::future::race(
                async {
                    notified.await;
                    Ok(Incoming::Wake)
                },
                futures_lite::future::race(
                    async {
                        session
                            .poll(Duration::from_millis(10))
                            .await
                            .map(Incoming::Network)
                    },
                    async {
                        if usb_budget && let Some(message) = usb.next().await? {
                            return Ok(Incoming::Usb(message));
                        }
                        std::future::pending().await
                    },
                ),
            )
            .await?;
            let message = match incoming {
                Incoming::Network(message) => message,
                Incoming::Wake => None,
                Incoming::Usb(message) => {
                    session.send(Message::Usb(message)).await?;
                    None
                }
            };
            match message {
                Some(Message::Media(packet)) if packet.track != Track::Microphone => {
                    if packet.track == Track::SystemAudio {
                        let samples = session.decode_audio(&packet)?;
                        let pcm = samples
                            .iter()
                            .flat_map(|sample| sample.to_le_bytes())
                            .collect::<Vec<_>>();
                        sink.media(&MediaPacket {
                            data: pcm.into(),
                            ..packet
                        })?;
                    } else {
                        sink.video_timing(session.peer_timestamp_age(packet.timestamp_us));
                        sink.media(&packet)?;
                    }
                }
                Some(Message::Usb(message)) if permissions.usb => usb.receive(message).await?,
                Some(Message::Close { reason }) => {
                    return Err(Error::Backend(format!("主机关闭连接：{reason}")));
                }
                _ => (),
            }
            if last_stats.elapsed() >= Duration::from_secs(1) {
                sink.stats(session.stats())?;
                last_stats = Instant::now();
            }
        }
        if let Some(error) = control
            .input_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            return Err(Error::Backend(error));
        }
        Ok(())
    }
    .await;
    let cleanup = usb.close().await;
    control.microphone_enabled.store(false, Ordering::Release);
    // A bounded shutdown keeps Activity teardown responsive even if the peer disappears.
    let _ = AsyncNetTimer::timeout(Duration::from_secs(1), async {
        session.send(Message::Input(InputEvent::ReleaseAll)).await?;
        session.close("Android client disconnected").await
    })
    .await;
    result.and(cleanup)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_intersects_local_and_host_codecs_without_entering_pyrowave() {
        use rat_core::protocol::{Capabilities, VERSION};
        let codecs = [VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::PyroWave];
        for preferred in codecs {
            for host_mask in 1..8 {
                for local_mask in 0..8 {
                    let supported = |mask: usize| {
                        codecs
                            .iter()
                            .enumerate()
                            .filter_map(|(i, c)| ((mask & (1 << i)) != 0).then_some(*c))
                            .collect::<Vec<_>>()
                    };
                    let host = Capabilities {
                        version: VERSION,
                        transport: Default::default(),
                        video_codecs: supported(host_mask),
                        audio_codecs: vec![AudioCodec::Opus],
                        encryption_modes: vec![Encryption::Chacha20Poly1305],
                        input: Permissions::default(),
                    };
                    let config = request("127.0.0.1:9").config().unwrap().0;
                    let mut offer = config.offer(codecs.to_vec()).unwrap();
                    offer.video.codec = preferred;
                    let order = match preferred {
                        VideoCodec::Hevc => vec![VideoCodec::Hevc, VideoCodec::Av1],
                        VideoCodec::Av1 => vec![VideoCodec::Av1, VideoCodec::Hevc],
                        _ => vec![VideoCodec::PyroWave, VideoCodec::Av1, VideoCodec::Hevc],
                    };
                    let local = supported(local_mask);
                    let expected = order
                        .into_iter()
                        .find(|c| host.video_codecs.contains(c) && local.contains(c));
                    let actual = select_stream(&host, offer, &local, false);
                    match expected {
                        Some(codec) => {
                            let actual = actual.unwrap();
                            assert_eq!(actual.video.codec, codec);
                            assert_eq!(actual.video.width, config.video.width);
                            assert_eq!(actual.video.bitrate_kbps, config.video.bitrate_kbps);
                            assert_eq!(actual.permissions, Permissions::default());
                        }
                        None => assert!(actual.is_err()),
                    }
                }
            }
        }
    }

    #[test]
    fn strict_preset_preserves_exact_offer_or_rejects_unavailable_requirements() {
        use rat_core::protocol::{Capabilities, VERSION};
        let mut req = request("127.0.0.1:9");
        req.permissions.privacy = true;
        req.privacy.black_screen = true;
        let config = req.config().unwrap().0;
        let offer = config.offer(default_video_codecs()).unwrap();
        for missing in 0..=6 {
            let mut host = Capabilities {
                version: VERSION,
                transport: Default::default(),
                video_codecs: default_video_codecs(),
                audio_codecs: vec![AudioCodec::Opus, AudioCodec::PcmS16Le],
                encryption_modes: vec![Encryption::Chacha20Poly1305],
                input: Permissions {
                    usb: true,
                    ..req.permissions
                },
            };
            let mut local = default_video_codecs();
            match missing {
                1 => host.video_codecs.retain(|c| *c != offer.video.codec),
                2 => host.audio_codecs.retain(|c| *c != offer.audio.codec),
                3 => host.input.privacy = false,
                4 => host.input.keyboard = false,
                5 => local.retain(|c| *c != offer.video.codec),
                6 => host.input.mouse = false,
                _ => (),
            }
            let strict = select_stream(&host, offer.clone(), &local, true);
            if missing == 0 {
                let actual = strict.unwrap();
                assert_eq!(actual.video, offer.video);
                assert_eq!(actual.audio, offer.audio);
                assert_eq!(actual.permissions, offer.permissions);
                assert!(!actual.permissions.usb);
            } else {
                assert!(
                    strict.is_err(),
                    "Missing requirement {missing} must reject strict preset"
                );
                assert!(select_stream(&host, offer.clone(), &local, false).is_ok());
            }
        }
    }

    #[test]
    fn audio_fallback_is_bidirectional_and_permissions_only_decrease() {
        use rat_core::protocol::{Capabilities, VERSION};
        for requested in [AudioCodec::Opus, AudioCodec::PcmS16Le] {
            for available in [AudioCodec::Opus, AudioCodec::PcmS16Le] {
                let mut req = request("127.0.0.1:9");
                req.audio_codec = requested;
                req.sample_rate = if requested == AudioCodec::Opus {
                    48000
                } else {
                    96000
                };
                req.channels = 1;
                req.permissions.privacy = true;
                let host = Capabilities {
                    version: VERSION,
                    transport: Default::default(),
                    video_codecs: vec![VideoCodec::Hevc],
                    audio_codecs: vec![available],
                    encryption_modes: vec![Encryption::Chacha20Poly1305],
                    input: Permissions {
                        keyboard: true,
                        usb: true,
                        ..Permissions::default()
                    },
                };
                let config = req.config().unwrap().0;
                let offer = config.offer(default_video_codecs()).unwrap();
                let actual = select_stream(&host, offer, &default_video_codecs(), false).unwrap();
                assert_eq!(actual.audio.codec, available);
                assert_eq!(actual.audio.channels, 1);
                assert_eq!(
                    actual.audio.sample_rate,
                    if available == AudioCodec::Opus {
                        48000
                    } else {
                        req.sample_rate
                    }
                );
                assert!(actual.permissions.keyboard);
                assert!(!actual.permissions.usb);
                assert!(!actual.permissions.privacy);
                assert!(!actual.permissions.mouse);
            }
        }
    }

    #[test]
    fn key_is_exactly_32_hex_bytes_and_errors_do_not_echo_it() {
        assert_eq!(*parse_key(&"aF".repeat(32)).unwrap(), [0xaf; 32]);
        for key in ["deadbeef".to_string(), "zz".repeat(32), "é".repeat(32)] {
            assert!(parse_key(&key).is_err());
            assert!(!parse_key(&key).unwrap_err().to_string().contains(&key));
        }
    }
    fn request(endpoint: &str) -> Request {
        Request {
            transport: Default::default(),
            endpoint: endpoint.into(),
            codec: "hevc".into(),
            audio_codec: AudioCodec::Opus,
            encryption: Encryption::Chacha20Poly1305,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8000,
            permissions: default_permissions(),
            sample_rate: 48000,
            channels: 2,
            privacy: PrivacyState::default(),
            video_codecs: default_video_codecs(),
            strict_preset: false,
        }
    }
    #[test]
    fn endpoint_validation_and_address_family() {
        let (config, peer) = request("localhost:24800").config().unwrap();
        assert!(peer.ip().is_loopback());
        assert_eq!(config.bind.is_ipv4(), peer.is_ipv4());
        assert!(
            request("192.168.1.2:24800")
                .config()
                .unwrap()
                .0
                .bind
                .is_ipv4()
        );
        assert!(request("[::1]:24800").config().unwrap().0.bind.is_ipv6());
        for endpoint in ["0.0.0.0:24800", "224.0.0.1:24800", "127.0.0.1:0", "bad"] {
            assert!(request(endpoint).config().is_err());
        }
    }
    #[test]
    fn input_enqueue_wakes_a_registered_sender() {
        let control = Control::default();
        let listener = control.wake.listen();
        assert!(control.enqueue(InputEvent::MouseMove { dx: 1, dy: 2 }));
        assert!(
            futures_lite::future::block_on(futures_lite::future::poll_once(listener)).is_some()
        );
    }
    #[test]
    fn control_queue_is_bounded_without_losing_releases_silently() {
        let control = Control::default();
        for _ in 0..128 {
            assert!(control.enqueue(InputEvent::ReleaseAll));
        }
        assert!(!control.enqueue(InputEvent::ReleaseAll));
        control.stopped.store(true, Ordering::Release);
        assert!(!control.enqueue(InputEvent::MouseMove { dx: 1, dy: 1 }));
    }
    #[test]
    fn encrypted_async_net_session_delivers_media_and_releases_input() {
        roundtrip(AudioCodec::Opus, false);
        roundtrip(AudioCodec::PcmS16Le, false);
    }
    #[test]
    fn unsupported_encryption_is_rejected_at_request_boundary() {
        let valid = r#"{"endpoint":"127.0.0.1:9","codec":"hevc","audio_codec":"opus","encryption":"chacha20_poly1305","width":1280,"height":720,"fps":60,"bitrate_kbps":8000}"#;
        assert!(serde_json::from_str::<Request>(valid).is_ok());
        for mode in ["none", "unknown"] {
            assert!(
                serde_json::from_str::<Request>(&valid.replace("chacha20_poly1305", mode)).is_err()
            );
        }
    }
    #[test]
    fn pyro_and_full_protocol_parameter_range_are_accepted() {
        let mut req = request("127.0.0.1:24800");
        req.codec = "pyro_wave".into();
        req.width = 8192;
        req.height = 8192;
        req.fps = 240;
        req.bitrate_kbps = 500_000;
        let config = req.config().unwrap().0;
        assert_eq!(config.video.codec, VideoCodec::PyroWave);
        assert_eq!(config.encryption, Encryption::Chacha20Poly1305);
        req.bitrate_kbps = 500_001;
        assert!(req.config().is_err());
        req.bitrate_kbps = 64;
        req.fps = 1;
        req.width = 2;
        req.height = 2;
        assert!(req.config().is_ok());
        req.encryption = Encryption::Chacha20Poly1305;
        req.width = 3;
        assert!(req.config().is_err());
        req.width = 2;
        req.fps = 241;
        assert!(req.config().is_err());
    }
    #[test]
    fn full_input_burst_delivers_ordered_keys_and_unicode_text_without_filling_transport() {
        roundtrip(AudioCodec::Opus, true);
    }
    #[test]
    fn high_rate_motion_is_coalesced_before_lifecycle_barriers() {
        let control = Control::default();
        for _ in 0..10_000 {
            assert!(control.enqueue(InputEvent::MouseMove { dx: 1, dy: -1 }));
        }
        assert!(control.enqueue(InputEvent::MouseButton {
            button: 0,
            pressed: true
        }));
        assert!(control.enqueue(InputEvent::MouseMove { dx: 7, dy: 8 }));
        assert!(control.enqueue(InputEvent::MouseButton {
            button: 0,
            pressed: false
        }));
        let queue = control.inputs.lock().unwrap();
        assert_eq!(queue.len(), 4);
        assert_eq!(
            queue[0],
            InputEvent::MouseMove {
                dx: 10_000,
                dy: -10_000
            }
        );
        assert_eq!(queue[2], InputEvent::MouseMove { dx: 7, dy: 8 });
    }
    #[test]
    fn privacy_confirmation_precedes_connected_and_media_callbacks() {
        roundtrip_with_privacy(AudioCodec::Opus, false, true);
    }
    #[test]
    fn audio_and_privacy_preferences_are_validated_and_preserved() {
        let mut req = request("127.0.0.1:24800");
        req.audio_codec = AudioCodec::PcmS16Le;
        req.sample_rate = 96000;
        req.channels = 1;
        let config = req.config().unwrap().0;
        assert_eq!(config.audio.sample_rate, 96000);
        assert_eq!(config.audio.channels, 1);
        req.audio_codec = AudioCodec::Opus;
        assert!(req.config().is_err());
        req.sample_rate = 48000;
        req.privacy.black_screen = true;
        assert!(req.config().is_err());
        req.permissions.privacy = true;
        assert!(req.config().is_ok());
    }

    #[test]
    fn microphone_pcm_is_encoded_and_delivered_on_the_microphone_track() {
        for codec in [AudioCodec::Opus, AudioCodec::PcmS16Le] {
            roundtrip_with_privacy_grant(codec, false, false, false, false, true);
        }
    }
    #[test]
    fn microphone_queue_is_bounded_and_requires_a_live_granted_session() {
        let control = Control::default();
        assert!(!control.enqueue_microphone(0, vec![0; 3840]));
        control.microphone_enabled.store(true, Ordering::Release);
        for i in 0..100 {
            assert!(control.enqueue_microphone(i * 20_000, vec![0; 3840]));
        }
        let queue = control.microphone.lock().unwrap();
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.front().unwrap().0, 97 * 20_000);
        drop(queue);
        assert!(!control.enqueue_microphone(0, vec![0; 7682]));
        control.stopped.store(true, Ordering::Release);
        assert!(!control.enqueue_microphone(0, vec![0; 3840]));
    }

    fn roundtrip(audio_codec: AudioCodec, input_burst: bool) {
        roundtrip_with_privacy(audio_codec, input_burst, false);
    }
    #[test]
    fn unavailable_privacy_permission_connects_without_requesting_protection() {
        roundtrip_with_privacy_grant(AudioCodec::Opus, false, true, false, false, false);
    }
    fn roundtrip_with_privacy(audio_codec: AudioCodec, input_burst: bool, privacy: bool) {
        roundtrip_with_privacy_grant(audio_codec, input_burst, privacy, privacy, false, false);
    }
    #[test]
    fn media_preparation_failure_rejects_before_connected_or_media() {
        roundtrip_with_privacy_grant(AudioCodec::Opus, false, false, false, true, false);
    }
    fn roundtrip_with_privacy_grant(
        audio_codec: AudioCodec,
        input_burst: bool,
        privacy: bool,
        grant_privacy: bool,
        prepare_failure: bool,
        microphone: bool,
    ) {
        use rat_core::codec::RawVideoFrame;
        use rat_core::codec::VideoCodecBackend;
        use rat_core::codec::VideoEncoder;
        struct HostEncoder(VideoFormat);
        impl VideoEncoder for HostEncoder {
            const CODEC: VideoCodec = VideoCodec::Hevc;
            fn format(&self) -> &VideoFormat {
                &self.0
            }
            fn encode(&mut self, _: RawVideoFrame<'_>) -> Result<rat_core::codec::MediaPackets> {
                Ok(rat_core::codec::media_packets![])
            }
            fn request_keyframe(&mut self) -> Result<()> {
                Ok(())
            }
            fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
                Ok(rat_core::codec::media_packets![])
            }
        }
        struct HostVideo;
        impl VideoCodecBackend for HostVideo {
            type Encoder = HostEncoder;
            type Decoder = <PlatformVideo<Hevc> as VideoCodecBackend>::Decoder;
            const CODEC: VideoCodec = VideoCodec::Hevc;
            fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
                Ok(HostEncoder(format))
            }
            fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
                PlatformVideo::<Hevc>(PhantomData).create_decoder(format)
            }
        }
        struct RecordingSink<'a> {
            control: &'a Control,
            received: Vec<u8>,
            connected: bool,
            audio_samples: usize,
            prepared: bool,
            prepare_failure: bool,
        }
        impl Sink for RecordingSink<'_> {
            fn prepare(&mut self, _: &Negotiated) -> Result<()> {
                self.prepared = true;
                if self.prepare_failure {
                    Err(Error::Backend("Simulated media preparation failure".into()))
                } else {
                    Ok(())
                }
            }
            fn connected(&mut self, format: &Negotiated) -> Result<()> {
                assert!(self.prepared);
                assert_eq!(format.video.codec, VideoCodec::Hevc);
                self.connected = true;
                if format.permissions.microphone {
                    assert!(self.control.enqueue_microphone(20_000, vec![0; 3840]));
                }
                Ok(())
            }
            fn media(&mut self, packet: &MediaPacket) -> Result<()> {
                if packet.track == Track::SystemAudio {
                    assert_eq!(packet.data.len(), 960 * 2 * 2);
                    self.audio_samples += packet.data.len() / 2;
                    return Ok(());
                }
                self.received.extend_from_slice(&packet.data);
                self.control.stopped.store(true, Ordering::Release);
                Ok(())
            }
            fn stats(&mut self, _: Stats) -> Result<()> {
                Ok(())
            }
        }
        futures_lite::future::block_on(async {
            AsyncNetTimer::timeout(Duration::from_secs(5), async {
                let mut requested = request("127.0.0.1:24800");
                requested.audio_codec = audio_codec;
                requested.permissions.microphone = microphone;
                requested.permissions.privacy = privacy;
                requested.privacy.black_screen = privacy;
                let mut permissions = requested.permissions;
                permissions.privacy = grant_privacy;
                let (mut config, _) = requested.config().unwrap();
                config.bind = "127.0.0.1:0".parse().unwrap();
                let listener =
                    rat_session::session::HostBuilder::new(rat_core::config::HostConfig {
                        name: config.name,
                        bind: config.bind,
                        permissions,
                    })
                    .video(HostVideo)
                    .audio(Backends(OpusBackend, PcmS16Backend))
                    .tokens(vec![rat_session::session::Token::new(
                        Sha256::digest([42; 32])[..16].try_into().unwrap(),
                        Psk::new([42; 32]),
                        permissions,
                    )])
                    .unwrap()
                    .input_capabilities(permissions)
                    .build()
                    .unwrap()
                    .bind::<MediaUdpSocket>()
                    .await
                    .unwrap();
                let peer = listener.local_addr().unwrap();
                let control = Control::default();
                if input_burst {
                    for index in 0..128 {
                        assert!(control.enqueue(if index % 3 == 2 {
                            InputEvent::Text(format!("中文🙂-{index}"))
                        } else {
                            InputEvent::Key {
                                usage: 4,
                                pressed: index % 3 == 0,
                            }
                        }));
                    }
                }
                let mut sink = RecordingSink {
                    control: &control,
                    received: Vec::new(),
                    connected: false,
                    audio_samples: 0,
                    prepared: false,
                    prepare_failure,
                };
                let host = async {
                    let accepted = listener.accept(Duration::from_secs(3)).await;
                    if prepare_failure {
                        assert!(matches!(accepted, Err(Error::Unsupported(_))));
                        return;
                    }
                    let mut session = accepted.unwrap();
                    assert_eq!(session.negotiated().audio.codec, audio_codec);
                    if privacy && grant_privacy {
                        loop {
                            if let Some(Message::SetPrivacy(state)) =
                                session.poll(Duration::from_millis(10)).await.unwrap()
                            {
                                assert!(state.black_screen);
                                session
                                    .send(Message::Media(MediaPacket {
                                        track: Track::Video,
                                        timestamp_us: 0,
                                        keyframe: true,
                                        data: vec![99].into(),
                                    }))
                                    .await
                                    .unwrap();
                                session.send(Message::PrivacyApplied(state)).await.unwrap();
                                break;
                            }
                        }
                    }
                    if input_burst {
                        for index in 0..128 {
                            loop {
                                if let Some(Message::Input(input)) =
                                    session.poll(Duration::from_millis(10)).await.unwrap()
                                {
                                    assert_eq!(
                                        input,
                                        if index % 3 == 2 {
                                            InputEvent::Text(format!("中文🙂-{index}"))
                                        } else {
                                            InputEvent::Key {
                                                usage: 4,
                                                pressed: index % 3 == 0,
                                            }
                                        }
                                    );
                                    break;
                                }
                            }
                        }
                    }
                    if microphone {
                        loop {
                            if let Some(Message::Media(packet)) =
                                session.poll(Duration::from_millis(10)).await.unwrap()
                            {
                                assert_eq!(packet.track, Track::Microphone);
                                assert_eq!(packet.timestamp_us, 20_000);
                                assert_eq!(session.decode_audio(&packet).unwrap().len(), 1920);
                                break;
                            }
                        }
                    }
                    session.send_audio(0, &vec![0; 960 * 2 * 2]).await.unwrap();
                    session
                        .send(Message::Media(MediaPacket {
                            track: Track::Video,
                            timestamp_us: 1,
                            keyframe: true,
                            data: vec![0, 0, 1, 42].into(),
                        }))
                        .await
                        .unwrap();
                    let mut released = false;
                    loop {
                        match session.poll(Duration::from_millis(10)).await.unwrap() {
                            Some(Message::Input(InputEvent::ReleaseAll)) => released = true,
                            Some(Message::Close { .. }) => {
                                assert!(released);
                                break;
                            }
                            _ => (),
                        }
                    }
                };
                let mut requested = request(&peer.to_string());
                requested.audio_codec = audio_codec;
                requested.permissions.privacy = privacy;
                requested.privacy.black_screen = privacy;
                requested.permissions.microphone = microphone;
                let client = run(requested, Zeroizing::new([42; 32]), &control, &mut sink);
                let ((), result) = futures_lite::future::zip(host, client).await;
                if prepare_failure {
                    assert!(result.is_err());
                    assert!(sink.prepared);
                    assert!(!sink.connected);
                    assert!(sink.received.is_empty());
                    return;
                }
                result.unwrap();
                assert!(sink.connected);
                assert_eq!(sink.audio_samples, 1920);
                assert_eq!(sink.received, [0, 0, 1, 42]);
            })
            .await
            .unwrap();
        });
    }
}

#[cfg(test)]
mod transport_json_tests {
    #[test]
    fn android_direction_json_roundtrips_rs_and_rejects_invalid_dimensions() {
        let json = r#"{"downlink":{"reassembly_timeout_ms":500,"congestion":"cdg","fec":{"rs":{"data_shards":8,"parity_shards":2}}},"uplink":{"congestion":"off","fec":"off"}}"#;
        let config: rat_core::transport::TransportConfig = serde_json::from_str(json).unwrap();
        config.validate().unwrap();
        assert_eq!(config.downlink.fec.shards(), (8, 2));
        assert_eq!(config.downlink.reassembly_timeout_ms, 500);
        assert_eq!(config.uplink.fec.shards(), (0, 0));
        assert_eq!(
            serde_json::from_str::<rat_core::transport::TransportConfig>(
                &serde_json::to_string(&config).unwrap()
            )
            .unwrap(),
            config
        );
        let mut invalid = config;
        invalid.downlink.fec = rat_core::transport::FecConfig::Rs {
            data_shards: 8,
            parity_shards: 9,
        };
        assert!(invalid.validate().is_err());
    }
}
