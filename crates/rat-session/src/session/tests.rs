use super::*;
use crate::config::{AudioCodec, Encryption, VideoCodec};
use crate::io::{BufResult, Timer};
use host::all_input;
use rat_backend::{io::AsyncNetUdpSocket as U, security::Psk};
use std::sync::atomic::{AtomicUsize, Ordering};
fn request() -> Offer {
    Offer {
        version: VERSION,
        transport: Default::default(),
        encryption: Encryption::Chacha20Poly1305,
        video_codecs: vec![VideoCodec::Hevc],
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
        permissions: all_input(),
    }
}
fn available() -> Capabilities {
    Capabilities {
        version: VERSION,
        transport: Default::default(),
        video_codecs: vec![VideoCodec::Hevc],
        audio_codecs: vec![AudioCodec::PcmS16Le],
        encryption_modes: vec![Encryption::Chacha20Poly1305],
        input: all_input(),
    }
}

#[test]
fn unknown_credential_is_reported_without_consuming_listener() {
    futures_lite::future::block_on(async {
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let registry =
            token::Tokens::new(vec![Token::new([1; 16], Psk::new([42; 32]), all_input())]).unwrap();
        let server = async {
            listener
                .accept(&registry, Duration::from_secs(2))
                .await
                .unwrap();
        };
        let controller = async {
            let started = Instant::now();
            let result = Transport::<Credential<Psk>, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                address,
                &Credential::new([9; 16], Psk::new([43; 32])),
                Encryption::Chacha20Poly1305,
            )
            .await;
            assert!(matches!(result, Err(Error::CredentialRejected)));
            assert!(started.elapsed() < Duration::from_secs(1));
            Transport::<Credential<Psk>, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                address,
                &Credential::new([1; 16], Psk::new([42; 32])),
                Encryption::Chacha20Poly1305,
            )
            .await
            .unwrap();
        };
        futures_lite::future::zip(server, controller).await;
    });
}

#[test]
fn credential_rejection_requires_exact_current_hello_echo() {
    futures_lite::future::block_on(async {
        let server = U::bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        let address = server.local_addr().unwrap();
        let host = async {
            // Every invalid rejection must be ignored, causing another HELLO.
            // Include truncated and oversized packets so stale buffer tails cannot match.
            for change in [0, 4, 5, 37, 52, 53, 54] {
                let BufResult(result, hello) = <U as UdpSocket>::Timer::timeout(
                    Duration::from_secs(1),
                    server.recv_from([0; 128]),
                )
                .await
                .unwrap();
                let (n, peer) = result.unwrap();
                assert_eq!(n, 53);
                let mut rejection = hello[..53].to_vec();
                rejection[..4].copy_from_slice(b"RSJ1");
                match change {
                    53 => {
                        rejection.pop();
                    }
                    54 => rejection.push(0),
                    index => rejection[index] ^= 1,
                }
                server.send_to(rejection, peer).await.0.unwrap();
            }
            let BufResult(result, hello) = <U as UdpSocket>::Timer::timeout(
                Duration::from_secs(1),
                server.recv_from([0; 128]),
            )
            .await
            .unwrap();
            let (_, peer) = result.unwrap();
            let mut rejection = hello[..53].to_vec();
            rejection[..4].copy_from_slice(b"RSJ1");
            server.send_to(rejection, peer).await.0.unwrap();
        };
        let controller = async {
            let result = Transport::<Psk, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                address,
                &Psk::new([42; 32]),
                Encryption::Chacha20Poly1305,
            )
            .await;
            assert!(matches!(result, Err(Error::CredentialRejected)));
        };
        futures_lite::future::zip(host, controller).await;
    });
}

#[test]
fn authenticated_selector_reduces_permissions_and_rejects_expansion() {
    for expand in [false, true] {
        futures_lite::future::block_on(async {
            let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let peer = listener.local_addr().unwrap();
            let initialized = AtomicUsize::new(0);
            let host = async {
                let result = SessionIo::<Psk, U>::accept(
                    listener,
                    &Psk::new([42; 32]),
                    available(),
                    Duration::from_secs(2),
                    |selected| {
                        assert!(!selected.permissions.mouse);
                        Ok(())
                    },
                )
                .await;
                assert_eq!(result.is_err(), expand);
            };
            let client = async {
                let mut offer = request();
                offer.permissions.mouse = false;
                let result = SessionIo::<Psk, U>::connect_with_selection(
                    "127.0.0.1:0".parse().unwrap(),
                    peer,
                    &Psk::new([42; 32]),
                    offer,
                    |host, mut offer| {
                        assert_eq!(host.video_codecs, available().video_codecs);
                        assert_eq!(host.input, available().input);
                        offer.permissions.mouse = expand;
                        offer.permissions.keyboard = false;
                        Ok(offer)
                    },
                    |selected| {
                        assert!(!selected.permissions.keyboard);
                        initialized.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    },
                )
                .await;
                assert_eq!(result.is_err(), expand);
            };
            futures_lite::future::zip(host, client).await;
            assert_eq!(initialized.load(Ordering::Relaxed), usize::from(!expand));
        });
    }
}

#[test]
fn authenticated_selection_goes_directly_to_mutual_ready() {
    futures_lite::future::block_on(async {
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let peer = listener.local_addr().unwrap();
        let initialized = AtomicUsize::new(0);
        let host = async {
            let mut transport = listener
                .accept(&Psk::new([42; 32]), Duration::from_secs(2))
                .await
                .unwrap();
            assert!(matches!(
                wait_control(&mut transport).await.unwrap(),
                WireMessage::Authenticate
            ));
            transport
                .send_control(transport::encode(&WireMessage::Capabilities(available())).unwrap())
                .await
                .unwrap();
            let WireMessage::Selection(offer) = wait_control(&mut transport).await.unwrap() else {
                panic!("expected selection")
            };
            assert_eq!(
                available().select(&offer).unwrap(),
                Negotiated::from(&request())
            );
            transport
                .send_control(transport::encode(&WireMessage::Ready).unwrap())
                .await
                .unwrap();
            assert!(matches!(
                wait_control(&mut transport).await.unwrap(),
                WireMessage::Ready
            ));
        };
        let client = async {
            let (session, ()) = SessionIo::<Psk, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                peer,
                &Psk::new([42; 32]),
                request(),
                |selected| {
                    assert_eq!(*selected, Negotiated::from(&request()));
                    initialized.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                },
            )
            .await
            .unwrap();
            assert_eq!(session.negotiated, Negotiated::from(&request()));
        };
        futures_lite::future::zip(host, client).await;
        assert_eq!(initialized.load(Ordering::Relaxed), 1);
    });
}

#[test]
fn capabilities_require_controller_authentication() {
    futures_lite::future::block_on(async {
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let peer = listener.local_addr().unwrap();
        let host = async {
            let result = SessionIo::<Psk, U>::accept(
                listener,
                &Psk::new([42; 32]),
                available(),
                Duration::from_secs(2),
                |_| Ok(()),
            )
            .await;
            assert!(matches!(result, Err(Error::Authentication)));
        };
        let client = async {
            let mut transport = Transport::<Psk, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                peer,
                &Psk::new([42; 32]),
                Encryption::Chacha20Poly1305,
            )
            .await
            .unwrap();
            transport
                .send_control(transport::encode(&WireMessage::Ready).unwrap())
                .await
                .unwrap();
            assert!(!matches!(
                transport.poll(Duration::from_millis(100)).await.unwrap(),
                Some(Event::Control(_))
            ));
        };
        futures_lite::future::zip(host, client).await;
    });
}

#[test]
fn removed_plaintext_handshake_mode_is_rejected() {
    futures_lite::future::block_on(async {
        assert!(Encryption::from_wire_tag(0).is_err());
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let peer = listener.local_addr().unwrap();
        let client = <U as UdpSocket>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        client.connect(peer).await.unwrap();
        let mut hello = b"RSH1".to_vec();
        hello.push(0);
        hello.extend_from_slice(&[1; 32]);
        hello.extend_from_slice(&[0; 16]);
        UdpSocket::send(&client, hello).await.0.unwrap();
        let result = listener
            .accept(&Psk::new([42; 32]), Duration::from_millis(50))
            .await;
        assert!(
            matches!(result, Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::TimedOut)
        );
    });
}

#[test]
fn usb_duplex_uses_authenticated_reliable_channel_and_checks_direction() {
    use crate::input::{DeviceId, usb::*};
    futures_lite::future::block_on(async {
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let peer = listener.local_addr().unwrap();
        let controller_done = std::sync::atomic::AtomicBool::new(false);
        let host = async {
            let (mut io, ()) = SessionIo::accept(
                listener,
                &Psk::new([42; 32]),
                available(),
                Duration::from_secs(2),
                |_| Ok(()),
            )
            .await
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let attach = loop {
                assert!(Instant::now() < deadline);
                if let Some(Message::Usb(message)) =
                    io.poll(Duration::from_millis(10)).await.unwrap()
                {
                    break message;
                }
            };
            assert!(matches!(attach, UsbMessage::Attach(_)));
            assert!(io.send(Message::Usb(attach)).await.is_err());
            io.send(Message::Usb(UsbMessage::Request(UsbRequest {
                device: DeviceId(1),
                id: TransferId(1),
                timeout_ms: 1000,
                operation: UsbOperation::Transfer {
                    endpoint: 0x81,
                    kind: TransferKind::Interrupt,
                    length: 512,
                },
            })))
            .await
            .unwrap();
            let mut received = false;
            loop {
                assert!(Instant::now() < deadline);
                match io.poll(Duration::from_millis(10)).await.unwrap() {
                    Some(Message::Usb(UsbMessage::Data(data))) => {
                        assert_eq!(data.data.len(), 512);
                        received = true;
                    }
                    Some(Message::Usb(UsbMessage::Complete(completion))) => {
                        assert!(received);
                        assert_eq!(completion.actual_length, 512);
                        break;
                    }
                    _ => (),
                }
            }
            io.flush(Duration::from_secs(1)).await.unwrap();
            // Keep the peer alive until the sender has consumed final ACKs.
            while !controller_done.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline);
                futures_lite::future::yield_now().await;
            }
        };
        let controller = async {
            let (mut io, ()) = SessionIo::<Psk, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                peer,
                &Psk::new([42; 32]),
                request(),
                |_| Ok(()),
            )
            .await
            .unwrap();
            io.send(Message::Usb(UsbMessage::Attach(UsbDevice {
                id: DeviceId(1),
                speed: UsbSpeed::High,
                descriptor: [18, 1, 0, 2, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            })))
            .await
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(2);
            let request = loop {
                assert!(Instant::now() < deadline);
                if let Some(Message::Usb(UsbMessage::Request(request))) =
                    io.poll(Duration::from_millis(10)).await.unwrap()
                {
                    break request;
                }
            };
            assert!(
                io.send(Message::Usb(UsbMessage::Request(request.clone())))
                    .await
                    .is_err()
            );
            let data = Message::Usb(UsbMessage::Data(UsbData {
                device: request.device,
                transfer: request.id,
                offset: 0,
                data: vec![0x5a; 512].into(),
            }));
            io.negotiated.permissions.usb = false;
            assert!(io.send(data.clone()).await.is_err());
            io.negotiated.permissions.usb = true;
            io.send(data).await.unwrap();
            io.send(Message::Usb(UsbMessage::Complete(UsbCompletion {
                device: request.device,
                transfer: request.id,
                status: UsbStatus::Success,
                actual_length: 512,
            })))
            .await
            .unwrap();
            io.flush(Duration::from_secs(1)).await.unwrap();
            controller_done.store(true, Ordering::Release);
        };
        futures_lite::future::zip(host, controller).await;
    });
}

#[test]
fn handshake_wire_vectors_match_protocol_document() {
    assert_eq!(
        transport::encode(&WireMessage::Authenticate)
            .unwrap()
            .as_ref(),
        [0]
    );
    assert_eq!(
        transport::encode(&WireMessage::Ready).unwrap().as_ref(),
        [3]
    );
    assert_eq!(
        transport::encode(&WireMessage::Rejected).unwrap().as_ref(),
        [5]
    );
    assert_eq!(
        transport::encode(&WireMessage::Data(Message::Input(InputEvent::ReleaseAll)))
            .unwrap()
            .as_ref(),
        [4, 1, 7]
    );
    let mut offer = request();
    offer.video.width = 2;
    offer.video.height = 2;
    offer.video.fps = 1;
    offer.video.bitrate_kbps = 64;
    offer.audio.sample_rate = 8000;
    offer.audio.channels = 1;
    offer.permissions = Permissions::default();
    let bytes = [
        2, 1, 0, 1, 0, 0, 2, 2, 1, 64, 0, 192, 62, 1, 0, 0, 0, 0, 0, 0, 0, 150, 1, 1, 0, 20, 10, 1,
        150, 1, 0, 0, 20, 10, 1,
    ];
    assert_eq!(
        transport::encode(&WireMessage::Selection(offer))
            .unwrap()
            .as_ref(),
        bytes
    );
    assert!(matches!(
        transport::decode::<WireMessage>(&bytes).unwrap(),
        WireMessage::Selection(_)
    ));
}

#[test]
fn token_registry_rejects_empty_duplicate_and_excessive_entries() {
    assert!(Tokens::<Psk>::new(vec![]).is_err());
    assert!(
        Tokens::new(vec![
            Token::new([1; 16], Psk::new([1; 32]), all_input()),
            Token::new([1; 16], Psk::new([2; 32]), Permissions::default())
        ])
        .is_err()
    );
    assert!(
        Tokens::new(
            (0..1025u16)
                .map(|i| {
                    let mut id = [0; 16];
                    id[..2].copy_from_slice(&i.to_be_bytes());
                    Token::new(id, Psk::new([1; 32]), all_input())
                })
                .collect()
        )
        .is_err()
    );
}

#[test]
fn token_scoped_capabilities_reject_malicious_selection_before_initialization() {
    futures_lite::future::block_on(async {
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let mut ceiling = all_input();
        ceiling.keyboard = false;
        let tokens = Tokens::new(vec![
            Token::new([1; 16], Psk::new([42; 32]), ceiling),
            Token::new([2; 16], Psk::new([43; 32]), all_input()),
        ])
        .unwrap();
        let initialized = AtomicUsize::new(0);
        let server = async {
            let result = SessionIo::accept_with_tokens(
                listener,
                &tokens,
                available(),
                &tokens.policies(),
                Duration::from_secs(2),
                |_| {
                    initialized.fetch_add(1, Ordering::Relaxed);
                    core::future::ready(Ok(()))
                },
            )
            .await;
            assert!(matches!(result, Err(Error::Unsupported(_))));
        };
        let client = async {
            let credential = Credential::new([1; 16], Psk::new([42; 32]));
            let mut transport = Transport::<_, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                address,
                &credential,
                Encryption::Chacha20Poly1305,
            )
            .await
            .unwrap();
            transport
                .send_control(transport::encode(&WireMessage::Authenticate).unwrap())
                .await
                .unwrap();
            let WireMessage::Capabilities(caps) = wait_control(&mut transport).await.unwrap()
            else {
                panic!("expected capabilities")
            };
            assert!(!caps.input.keyboard);
            assert!(caps.input.mouse);
            transport
                .send_control(transport::encode(&WireMessage::Selection(request())).unwrap())
                .await
                .unwrap();
            assert!(matches!(
                wait_control(&mut transport).await.unwrap(),
                WireMessage::Rejected
            ));
        };
        futures_lite::future::zip(server, client).await;
        assert_eq!(initialized.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn borrowed_capabilities_preserve_wire_layout_and_token_scope() {
    let mut scoped = available();
    scoped.input = Permissions::default();
    let encoded = transport::encode_capabilities(&available(), Permissions::default()).unwrap();
    assert_eq!(
        encoded,
        transport::encode(&WireMessage::Capabilities(scoped)).unwrap()
    );
    let WireMessage::Capabilities(decoded) = transport::decode(&encoded).unwrap() else {
        panic!("expected capabilities")
    };
    assert_eq!(decoded.input, Permissions::default());
    assert_eq!(decoded.video_codecs, available().video_codecs);
}

#[test]
fn controller_transport_selection_is_applied_in_both_directions() {
    futures_lite::future::block_on(async {
        let listener = Listener::<U>::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let mut offer = request();
        offer.transport.downlink.fec = FecConfig::Rs {
            data_shards: 8,
            parity_shards: 2,
        };
        offer.transport.downlink.congestion = CongestionAlgorithm::Off;
        offer.transport.downlink.reassembly_timeout_ms = 500;
        offer.transport.uplink.congestion = CongestionAlgorithm::Gcc;
        offer.transport.uplink.reassembly_timeout_ms = 300;
        let expected = offer.transport;
        let host = async {
            let (io, ()) = SessionIo::<Psk, U>::accept(
                listener,
                &Psk::new([42; 32]),
                available(),
                Duration::from_secs(2),
                |_| Ok(()),
            )
            .await
            .unwrap();
            assert_eq!(io.negotiated().transport, expected);
            assert!(io.stats().gcc.is_none());
            assert_eq!(io.stream_config().fec_group_size, 8);
            assert_eq!(io.stream_config().fec_parity_shards, 2);
            assert_eq!(io.stream_config().reassembly_timeout_ms, 300);
        };
        let client = async {
            let (io, ()) = SessionIo::<Psk, U>::connect(
                "127.0.0.1:0".parse().unwrap(),
                address,
                &Psk::new([42; 32]),
                offer,
                |_| Ok(()),
            )
            .await
            .unwrap();
            assert_eq!(io.negotiated().transport, expected);
            assert!(io.stats().gcc.is_some());
            assert_eq!(io.stream_config().fec_group_size, 0);
            assert_eq!(io.stream_config().reassembly_timeout_ms, 500);
        };
        futures_lite::future::zip(host, client).await;
    });
}
#[test]
fn transport_capabilities_reject_unsupported_rs_and_gcc() {
    let mut caps = available();
    let mut offer = request();
    offer.transport.downlink.fec = FecConfig::Rs {
        data_shards: 8,
        parity_shards: 2,
    };
    caps.transport.max_parity_shards = 1;
    assert!(caps.select(&offer).is_err());
    caps.transport.max_parity_shards = 2;
    assert!(caps.select(&offer).is_ok());
    caps.transport.rs = false;
    assert!(caps.select(&offer).is_err());
    offer.transport.downlink.fec = FecConfig::Off;
    caps.transport.gcc = false;
    assert!(caps.select(&offer).is_err());
    offer.transport.downlink.congestion = CongestionAlgorithm::Off;
    assert!(caps.select(&offer).is_ok());
}
