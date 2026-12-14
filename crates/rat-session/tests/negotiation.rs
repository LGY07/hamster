#![cfg(all(
    feature = "test-pcm",
    any(
        feature = "test-async-net",
        feature = "test-tokio",
        feature = "test-compio"
    )
))]
use rat_backend::codec::PcmS16Backend;
use rat_backend::security::Psk;
use rat_core::Error;
use rat_core::Result;
use rat_core::codec::Backends;
use rat_core::codec::DecodedVideoFrame;
use rat_core::codec::RawVideoFrame;
use rat_core::codec::VideoCodecBackend;
use rat_core::codec::VideoDecoder;
use rat_core::codec::VideoEncoder;
use rat_core::config::AudioCodec;
use rat_core::config::Config;
use rat_core::config::Encryption;
use rat_core::config::HostConfig;
use rat_core::config::VideoCodec;
use rat_core::io::UdpSocket;
use rat_core::protocol::AudioFormat;
use rat_core::protocol::MediaPacket;
use rat_core::protocol::Negotiated;
use rat_core::protocol::Permissions;
use rat_core::protocol::VideoFormat;
use rat_session::session::HostBuilder;
use rat_session::session::SessionBuilder;
use std::{
    marker::PhantomData,
    sync::{Arc, Mutex},
    time::Duration,
};
trait Marker: Send {
    const CODEC: VideoCodec;
}
struct Hevc;
impl Marker for Hevc {
    const CODEC: VideoCodec = VideoCodec::Hevc;
}
struct Av1;
impl Marker for Av1 {
    const CODEC: VideoCodec = VideoCodec::Av1;
}
struct Pyro;
impl Marker for Pyro {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
}
#[derive(Default)]
struct Probe {
    formats: Mutex<Vec<VideoFormat>>,
}
struct Video<C> {
    probe: Arc<Probe>,
    fail: bool,
    marker: PhantomData<C>,
}
impl<C> Video<C> {
    fn new(probe: &Arc<Probe>, fail: bool) -> Self {
        Self {
            probe: probe.clone(),
            fail,
            marker: PhantomData,
        }
    }
}
struct Encoder<C> {
    format: VideoFormat,
    marker: PhantomData<C>,
}
struct Decoder<C>(PhantomData<C>);
impl<C: Marker> VideoCodecBackend for Video<C> {
    type Encoder = Encoder<C>;
    type Decoder = Decoder<C>;
    const CODEC: VideoCodec = C::CODEC;
    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
        self.probe.formats.lock().unwrap().push(format.clone());
        if self.fail {
            return Err(Error::Backend("encoder unavailable".into()));
        }
        Ok(Encoder {
            format,
            marker: PhantomData,
        })
    }
    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
        self.probe.formats.lock().unwrap().push(format);
        if self.fail {
            return Err(Error::Backend("decoder unavailable".into()));
        }
        Ok(Decoder(PhantomData))
    }
}
impl<C: Marker> VideoEncoder for Encoder<C> {
    const CODEC: VideoCodec = C::CODEC;
    fn format(&self) -> &VideoFormat {
        &self.format
    }
    fn encode(&mut self, _: RawVideoFrame<'_>) -> Result<rat_core::codec::MediaPackets> {
        Ok(rat_core::codec::MediaPackets::new())
    }
    fn request_keyframe(&mut self) -> Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
        Ok(rat_core::codec::MediaPackets::new())
    }
}
impl<C: Marker> VideoDecoder for Decoder<C> {
    const CODEC: VideoCodec = C::CODEC;
    fn decode(&mut self, _: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        Ok(Vec::new())
    }
}
fn config(codec: VideoCodec, encryption: Encryption) -> Config {
    Config {
        name: "controller".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        encryption,
        video: VideoFormat {
            codec,
            width: 1920,
            height: 1080,
            fps: 120,
            bitrate_kbps: 50000,
        },
        audio: AudioFormat {
            codec: AudioCodec::PcmS16Le,
            sample_rate: 96000,
            channels: 1,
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
fn host() -> HostConfig {
    HostConfig {
        name: "host".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        permissions: config(VideoCodec::Hevc, Encryption::Chacha20Poly1305).permissions,
    }
}
async fn precise_selection<U: UdpSocket>() {
    for codec in [VideoCodec::Hevc, VideoCodec::Av1] {
        for encryption in [Encryption::Chacha20Poly1305] {
            let host_probe = Arc::new(Probe::default());
            let client_probe = Arc::new(Probe::default());
            let listener = HostBuilder::new(host())
                .video(Backends(
                    Video::<Hevc>::new(&host_probe, false),
                    Video::<Av1>::new(&host_probe, false),
                ))
                .audio(PcmS16Backend)
                .authentication(Psk::new([42; 32]))
                .bind::<U>()
                .await
                .unwrap();
            let peer = listener.local_addr().unwrap();
            let cfg = config(codec, encryption);
            let expected = Negotiated::from(&cfg.offer(vec![codec]).unwrap());
            let server = async {
                let (mut session, prepared) = listener
                    .accept_prepared(Duration::from_secs(2), |selected| async move {
                        Ok(selected.audio)
                    })
                    .await
                    .unwrap();
                assert_eq!(prepared, expected.audio);
                assert_eq!(session.negotiated(), &expected);
                session.flush(Duration::from_secs(1)).await.unwrap();
            };
            let client = async {
                let mut session = SessionBuilder::new(cfg)
                    .video(Backends(
                        Video::<Hevc>::new(&client_probe, false),
                        Video::<Av1>::new(&client_probe, false),
                    ))
                    .audio(PcmS16Backend)
                    .security(Psk::new([42; 32]))
                    .connect::<U>(peer)
                    .await
                    .unwrap();
                assert_eq!(session.negotiated(), &expected);
                session.flush(Duration::from_secs(1)).await.unwrap();
            };
            futures_lite::future::zip(server, client).await;
            assert_eq!(
                *host_probe.formats.lock().unwrap(),
                vec![expected.video.clone()]
            );
            assert_eq!(*client_probe.formats.lock().unwrap(), vec![expected.video]);
        }
    }
}
#[cfg(feature = "test-async-net")]
#[test]
fn async_net_controller_selects_everything() {
    futures_lite::future::block_on(precise_selection::<rat_backend::io::AsyncNetUdpSocket>());
}
#[cfg(feature = "test-tokio")]
#[test]
fn tokio_controller_selects_everything() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(precise_selection::<rat_backend::io::TokioUdpSocket>());
}
#[cfg(feature = "test-compio")]
#[test]
fn compio_controller_selects_everything() {
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(precise_selection::<rat_backend::io::CompioUdpSocket>());
}

#[cfg(feature = "test-async-net")]
async fn reject_request(
    codec: VideoCodec,
    permissions: Permissions,
    fail: bool,
    policy_denies: bool,
) {
    use rat_backend::io::AsyncNetUdpSocket as U;
    let host_probe = Arc::new(Probe::default());
    let client_probe = Arc::new(Probe::default());
    let mut host_config = host();
    if policy_denies {
        host_config.permissions = Permissions::default();
    }
    let listener = HostBuilder::new(host_config)
        .video(Video::<Hevc>::new(&host_probe, fail))
        .audio(PcmS16Backend)
        .authentication(Psk::new([42; 32]))
        .input_capabilities(Permissions {
            keyboard: true,
            mouse: true,
            ..Permissions::default()
        })
        .bind::<U>()
        .await
        .unwrap();
    let peer = listener.local_addr().unwrap();
    let mut cfg = config(codec, Encryption::Chacha20Poly1305);
    cfg.permissions = permissions;
    let server = async {
        assert!(
            listener
                .accept_prepared(Duration::from_secs(2), |_| async {
                    Err::<(), _>(Error::Backend("application capture unavailable".into()))
                })
                .await
                .is_err()
        );
    };
    let client = async {
        let result = SessionBuilder::new(cfg)
            .video(Backends(
                Video::<Hevc>::new(&client_probe, false),
                Video::<Pyro>::new(&client_probe, false),
            ))
            .audio(PcmS16Backend)
            .security(Psk::new([42; 32]))
            .connect::<U>(peer)
            .await;
        assert!(matches!(result, Err(Error::Unsupported(_))));
    };
    futures_lite::future::zip(server, client).await;
    assert_eq!(
        client_probe.formats.lock().unwrap().len(),
        usize::from(fail)
    );
    assert_eq!(host_probe.formats.lock().unwrap().len(), usize::from(fail));
}
#[cfg(feature = "test-async-net")]
#[test]
fn unsupported_codec_permission_and_initialization_are_rejected() {
    futures_lite::future::block_on(async {
        reject_request(VideoCodec::PyroWave, Permissions::default(), false, false).await;
        reject_request(
            VideoCodec::Hevc,
            Permissions {
                privacy: true,
                ..Permissions::default()
            },
            false,
            false,
        )
        .await;
        reject_request(VideoCodec::Hevc, Permissions::default(), true, false).await;
        reject_request(
            VideoCodec::Hevc,
            Permissions {
                keyboard: true,
                ..Permissions::default()
            },
            false,
            true,
        )
        .await;
    });
}
#[cfg(feature = "test-async-net")]
#[test]
fn wrong_psk_never_initializes_codecs() {
    use rat_backend::io::AsyncNetUdpSocket as U;
    futures_lite::future::block_on(async {
        for encryption in [Encryption::Chacha20Poly1305] {
            let host_probe = Arc::new(Probe::default());
            let client_probe = Arc::new(Probe::default());
            let listener = HostBuilder::new(host())
                .video(Video::<Hevc>::new(&host_probe, false))
                .audio(PcmS16Backend)
                .authentication(Psk::new([42; 32]))
                .bind::<U>()
                .await
                .unwrap();
            let peer = listener.local_addr().unwrap();
            let server = async {
                assert!(listener.accept(Duration::from_secs(2)).await.is_err());
            };
            let client = async {
                assert!(
                    SessionBuilder::new(config(VideoCodec::Hevc, encryption))
                        .video(Video::<Hevc>::new(&client_probe, false))
                        .audio(PcmS16Backend)
                        .security(Psk::new([43; 32]))
                        .connect::<U>(peer)
                        .await
                        .is_err()
                );
            };
            futures_lite::future::zip(server, client).await;
            assert!(host_probe.formats.lock().unwrap().is_empty());
            assert!(client_probe.formats.lock().unwrap().is_empty());
        }
    });
}

async fn callback_concurrent_sessions<U: UdpSocket>(cancel_wait: bool) {
    use rat_core::io::Timer;
    use rat_core::protocol::InputEvent;
    use rat_core::protocol::Message;
    use rat_core::protocol::Track;
    use rat_session::session::ListenerEvent;
    use rat_session::session::ListenerLimits;
    use rat_session::session::{Credential, Token};
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    let host_probe = Arc::new(Probe::default());
    let mut first_permissions = host().permissions;
    first_permissions.mouse = false;
    let mut second_permissions = host().permissions;
    second_permissions.usb = false;
    let mut listener = HostBuilder::new(host())
        .video(Video::<Hevc>::new(&host_probe, false))
        .audio(PcmS16Backend)
        .tokens(vec![
            Token::new([1; 16], Psk::new([42; 32]), first_permissions),
            Token::new([2; 16], Psk::new([43; 32]), second_permissions),
        ])
        .unwrap()
        .bind_callback::<U>(ListenerLimits {
            sessions: 2,
            handshakes: 4,
        })
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let connections = Rc::new(RefCell::new(Vec::new()));
    let events = Rc::new(RefCell::new(Vec::new()));
    let disconnected = Rc::new(Cell::new(0));
    let server = async {
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        let mut sent = 0;
        while disconnected.get() < 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "callback listener stalled connections={} sent={} disconnected={} events={}",
                connections.borrow().len(),
                sent,
                disconnected.get(),
                events.borrow().len()
            );
            let poll = listener.poll(Duration::from_millis(5), |event| match event {
                ListenerEvent::Connected { session, .. } => {
                    let first = session.negotiated().video.width == 1280;
                    assert_eq!(session.token_id(), if first { [1; 16] } else { [2; 16] });
                    assert_eq!(
                        session.negotiated().permissions,
                        if first {
                            first_permissions
                        } else {
                            second_permissions
                        }
                    );
                    assert_eq!(session.local_addr().unwrap(), address);
                    connections.borrow_mut().push(session);
                }
                ListenerEvent::Message { session, message } => {
                    if let Message::Input(InputEvent::Key { usage, pressed }) = message {
                        events.borrow_mut().push((session, usage, pressed));
                    }
                }
                ListenerEvent::Disconnected { error, .. } => {
                    assert!(error.is_none(), "unexpected listener failure");
                    disconnected.set(disconnected.get() + 1);
                }
            });
            if cancel_wait {
                // Cancel idle receives repeatedly; the owned I/O operation stays in Listener.
                let _ = U::Timer::timeout(Duration::from_millis(1), poll).await;
            } else {
                poll.await.unwrap();
            }
            let senders = connections.borrow().clone();
            while sent < senders.len() {
                let sender = &senders[sent];
                let marker = sender.negotiated().video.width;
                sender
                    .send(Message::Media(MediaPacket {
                        track: Track::Video,
                        timestamp_us: marker as u64,
                        keyframe: true,
                        data: vec![marker as u8; 3500].into(),
                    }))
                    .await
                    .unwrap();
                sent += 1;
            }
        }
        let peers = connections.borrow().clone();
        assert_eq!(peers.len(), 2);
        assert_ne!(peers[0].id(), peers[1].id());
        assert_eq!(listener.session_count(), 0);
        let messages = events.borrow().clone();
        for peer in peers.iter() {
            let expected_usage = if peer.negotiated().video.width == 1280 {
                4
            } else {
                5
            };
            let own: Vec<_> = messages
                .iter()
                .filter(|e| e.0 == peer.id())
                .map(|e| (e.1, e.2))
                .collect();
            assert_eq!(own, vec![(expected_usage, true), (expected_usage, false)]);
            assert!(peer.send(Message::Ping(0)).await.is_err());
        }
    };
    let client = |width, usage| async move {
        let probe = Arc::new(Probe::default());
        let mut cfg = config(VideoCodec::Hevc, Encryption::Chacha20Poly1305);
        cfg.video.width = width;
        cfg.permissions = if width == 1280 {
            first_permissions
        } else {
            second_permissions
        };
        let mut session = SessionBuilder::new(cfg)
            .video(Video::<Hevc>::new(&probe, false))
            .audio(PcmS16Backend)
            .security(Credential::new(
                if width == 1280 { [1; 16] } else { [2; 16] },
                Psk::new(if width == 1280 { [42; 32] } else { [43; 32] }),
            ))
            .connect::<U>(address)
            .await
            .unwrap();
        session
            .send(Message::Input(InputEvent::Key {
                usage,
                pressed: true,
            }))
            .await
            .unwrap();
        session
            .send(Message::Input(InputEvent::Key {
                usage,
                pressed: false,
            }))
            .await
            .unwrap();
        session.send(Message::Ping(width as u64)).await.unwrap();
        let mut got_media = false;
        let mut got_pong = false;
        while !got_media || !got_pong {
            match session.poll(Duration::from_millis(20)).await.unwrap() {
                Some(Message::Media(packet)) => {
                    assert_eq!(packet.timestamp_us, width as u64);
                    assert_eq!(packet.data.as_ref(), vec![width as u8; 3500]);
                    got_media = true;
                }
                Some(Message::Pong(id)) if id == width as u64 => got_pong = true,
                _ => (),
            }
        }
        session.close("done").await.unwrap();
    };
    U::Timer::timeout(
        Duration::from_secs(5),
        futures_lite::future::zip(
            server,
            futures_lite::future::zip(client(1280, 4), client(1920, 5)),
        ),
    )
    .await
    .unwrap();
}
#[cfg(feature = "test-async-net")]
#[test]
fn async_net_callback_listener_isolates_concurrent_sessions() {
    futures_lite::future::block_on(callback_concurrent_sessions::<
        rat_backend::io::AsyncNetUdpSocket,
    >(false));
}
#[cfg(feature = "test-tokio")]
#[test]
fn tokio_callback_listener_isolates_concurrent_sessions() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(callback_concurrent_sessions::<
            rat_backend::io::TokioUdpSocket,
        >(false));
}
#[cfg(feature = "test-compio")]
#[test]
fn compio_callback_listener_isolates_concurrent_sessions() {
    compio::runtime::Runtime::new()
        .unwrap()
        .block_on(callback_concurrent_sessions::<
            rat_backend::io::CompioUdpSocket,
        >(false));
}

#[cfg(feature = "test-async-net")]
#[test]
fn callback_listener_recovers_after_rejection_and_capacity_exhaustion() {
    use rat_backend::io::AsyncNetUdpSocket as U;
    use rat_core::io::Timer;
    use rat_core::protocol::Message;
    use rat_session::session::ListenerEvent;
    use rat_session::session::ListenerLimits;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };
    futures_lite::future::block_on(async {
        let probe = Arc::new(Probe::default());
        let mut listener = HostBuilder::new(host())
            .video(Video::<Hevc>::new(&probe, false))
            .audio(PcmS16Backend)
            .authentication(Psk::new([42; 32]))
            .bind_callback::<U>(ListenerLimits {
                sessions: 1,
                handshakes: 2,
            })
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let done = Rc::new(Cell::new(false));
        let connected = Rc::new(RefCell::new(Vec::new()));
        let failures = Cell::new(0);
        let connect = |codec| async move {
            let probe = Arc::new(Probe::default());
            SessionBuilder::new(config(codec, Encryption::Chacha20Poly1305))
                .video(Backends(
                    Video::<Hevc>::new(&probe, false),
                    Video::<Pyro>::new(&probe, false),
                ))
                .audio(PcmS16Backend)
                .security(Psk::new([42; 32]))
                .connect::<U>(address)
                .await
        };
        let server = async {
            while !done.get() {
                listener
                    .poll(Duration::from_millis(5), |event| match event {
                        ListenerEvent::Connected { session, .. } => {
                            connected.borrow_mut().push(session)
                        }
                        ListenerEvent::Disconnected { error: Some(_), .. } => {
                            failures.set(failures.get() + 1)
                        }
                        _ => (),
                    })
                    .await
                    .unwrap();
            }
        };
        let client = async {
            assert!(matches!(
                connect(VideoCodec::PyroWave).await,
                Err(Error::Unsupported(_))
            ));
            let mut first = connect(VideoCodec::Hevc).await.unwrap();
            assert!(matches!(
                connect(VideoCodec::Hevc).await,
                Err(Error::Unsupported(_))
            ));
            first.close("release slot").await.unwrap();
            let mut second = connect(VideoCodec::Hevc).await.unwrap();
            second.send(Message::Ping(99)).await.unwrap();
            loop {
                if matches!(
                    second.poll(Duration::from_millis(10)).await.unwrap(),
                    Some(Message::Pong(99))
                ) {
                    break;
                }
            }
            done.set(true);
        };
        <U as UdpSocket>::Timer::timeout(
            Duration::from_secs(5),
            futures_lite::future::zip(server, client),
        )
        .await
        .unwrap();
        assert_eq!(failures.get(), 2);
        assert_eq!(connected.borrow().len(), 2);
        let active = connected.borrow()[1].clone();
        drop(listener);
        assert!(active.send(Message::Ping(1)).await.is_err());
    });
}

#[cfg(feature = "test-async-net")]
#[test]
fn cancelling_listener_wait_preserves_receive_and_handshake_progress() {
    futures_lite::future::block_on(callback_concurrent_sessions::<
        rat_backend::io::AsyncNetUdpSocket,
    >(true));
}

#[cfg(feature = "test-async-net")]
#[test]
fn token_permissions_intersect_host_policy_and_platform_support() {
    use rat_backend::io::AsyncNetUdpSocket as U;
    use rat_session::session::{Credential, Token};
    futures_lite::future::block_on(async {
        for token_id in [[1; 16], [2; 16]] {
            let probe = Arc::new(Probe::default());
            let mut policy = host();
            policy.permissions.mouse = false;
            let mut platform = host().permissions;
            platform.usb = false;
            let listener = HostBuilder::new(policy)
                .video(Video::<Hevc>::new(&probe, false))
                .audio(PcmS16Backend)
                .tokens(vec![
                    Token::new([1; 16], Psk::new([42; 32]), host().permissions),
                    Token::new([2; 16], Psk::new([43; 32]), Permissions::default()),
                ])
                .unwrap()
                .input_capabilities(platform)
                .bind::<U>()
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let mut cfg = config(VideoCodec::Hevc, Encryption::Chacha20Poly1305);
            cfg.permissions = if token_id == [1; 16] {
                let mut p = host().permissions;
                p.mouse = false;
                p.usb = false;
                p
            } else {
                Permissions::default()
            };
            let expected = cfg.permissions;
            let server = async {
                let mut session = listener.accept(Duration::from_secs(2)).await.unwrap();
                assert_eq!(session.token_id(), token_id);
                assert_eq!(session.negotiated().permissions, expected);
                session.flush(Duration::from_secs(1)).await.unwrap();
            };
            let client = async {
                let mut session = SessionBuilder::new(cfg)
                    .video(Video::<Hevc>::new(&probe, false))
                    .audio(PcmS16Backend)
                    .security(Credential::new(
                        token_id,
                        Psk::new(if token_id == [1; 16] {
                            [42; 32]
                        } else {
                            [43; 32]
                        }),
                    ))
                    .connect::<U>(address)
                    .await
                    .unwrap();
                assert_eq!(session.token_id(), token_id);
                assert_eq!(session.negotiated().permissions, expected);
                session.flush(Duration::from_secs(1)).await.unwrap();
            };
            futures_lite::future::zip(server, client).await;
        }
    });
}

#[cfg(feature = "test-async-net")]
#[test]
fn unknown_tokens_and_wrong_secrets_never_connect_or_initialize_codecs() {
    use rat_backend::io::AsyncNetUdpSocket as U;
    use rat_core::io::Timer;
    use rat_session::session::{Credential, ListenerEvent, ListenerLimits, Token};
    use std::cell::Cell;
    futures_lite::future::block_on(async {
        let probe = Arc::new(Probe::default());
        let mut listener = HostBuilder::new(host())
            .video(Video::<Hevc>::new(&probe, false))
            .audio(PcmS16Backend)
            .tokens(vec![Token::new(
                [1; 16],
                Psk::new([42; 32]),
                host().permissions,
            )])
            .unwrap()
            .bind_callback::<U>(ListenerLimits::default())
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let done = Cell::new(false);
        let server = async {
            while !done.get() {
                listener
                    .poll(Duration::from_millis(5), |event| {
                        assert!(!matches!(event, ListenerEvent::Connected { .. }));
                    })
                    .await
                    .unwrap();
            }
        };
        let client = async {
            for (id, key) in [([9; 16], [42; 32]), ([1; 16], [99; 32])] {
                let attempt =
                    SessionBuilder::new(config(VideoCodec::Hevc, Encryption::Chacha20Poly1305))
                        .video(Video::<Hevc>::new(&probe, false))
                        .audio(PcmS16Backend)
                        .security(Credential::new(id, Psk::new(key)))
                        .connect::<U>(address);
                let result =
                    <U as UdpSocket>::Timer::timeout(Duration::from_millis(200), attempt).await;
                if id == [9; 16] {
                    assert!(matches!(
                        result,
                        Ok(Err(rat_core::Error::CredentialRejected))
                    ));
                } else {
                    // A known public ID with a wrong secret cannot be diagnosed before authentication.
                    assert!(!matches!(result, Ok(Ok(_))));
                }
            }
            done.set(true);
        };
        futures_lite::future::zip(server, client).await;
        assert!(probe.formats.lock().unwrap().is_empty());
        assert_eq!(listener.session_count(), 0);
    });
}
