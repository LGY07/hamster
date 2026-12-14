//! Explicit real-tablet probe. Run with --ignored --nocapture; selects no devices itself.
use rat_backend::{
    codec::{OpusBackend, PcmS16Backend, PyroWave},
    io::AsyncNetUdpSocket,
    security::Psk,
};
use rat_core::{
    codec::Backends,
    config::{HostConfig, PyroWaveAcceleration},
    input::{DeviceId, usb::*},
    protocol::{Message, Permissions, Track},
};
use rat_session::session::{HostBuilder, Token};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires an explicitly selected GameSir G7 SE on the Android tablet"]
fn tablet_microphone_and_physical_usb() {
    futures_lite::future::block_on(async {
        let permissions = Permissions {
            usb: true,
            microphone: true,
            ..Permissions::default()
        };
        // Public fixture key only; never use this credential outside this short-lived probe.
        let key = [0x43; 32];
        let listener = HostBuilder::new(HostConfig {
            name: "Android IO probe".into(),
            bind: "0.0.0.0:24802".parse().unwrap(),
            permissions,
        })
        .video(
            PyroWave::builder()
                .acceleration(PyroWaveAcceleration::Software)
                .build()
                .await
                .unwrap(),
        )
        .audio(Backends(OpusBackend, PcmS16Backend))
        .tokens(vec![Token::new(
            Sha256::digest(key)[..16].try_into().unwrap(),
            Psk::new(key),
            permissions,
        )])
        .unwrap()
        .input_capabilities(permissions)
        .build()
        .unwrap()
        .bind::<AsyncNetUdpSocket>()
        .await
        .unwrap();
        println!("PROBE_LISTENING port=24802");
        let mut session = listener.accept(Duration::from_secs(90)).await.unwrap();
        println!("PROBE_READY");
        let mut device: Option<DeviceId> = None;
        let mut descriptor = [0; 18];
        let mut data = Vec::new();
        let mut stage = 0;
        let mut microphone = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            match session.poll(Duration::from_millis(10)).await.unwrap() {
                Some(Message::Media(packet)) if packet.track == Track::Microphone => {
                    let pcm = session.decode_audio(&packet).unwrap();
                    assert_eq!(pcm.len(), 1920);
                    microphone += 1;
                }
                Some(Message::Usb(UsbMessage::Attach(attached)))
                    if attached.descriptor[8..12] == [0x37, 0x35, 0x82, 0x10] =>
                {
                    assert!(device.is_none());
                    device = Some(attached.id);
                    descriptor = attached.descriptor;
                    session
                        .send(Message::Usb(UsbMessage::Request(UsbRequest {
                            device: attached.id,
                            id: TransferId(1),
                            timeout_ms: 2000,
                            operation: UsbOperation::Control {
                                setup: [0x80, 6, 0, 1, 0, 0, 18, 0],
                            },
                        })))
                        .await
                        .unwrap();
                    stage = 1;
                }
                Some(Message::Usb(UsbMessage::Data(chunk))) if Some(chunk.device) == device => {
                    assert_eq!(chunk.offset as usize, data.len());
                    data.extend_from_slice(&chunk.data);
                }
                Some(Message::Usb(UsbMessage::Complete(done))) if Some(done.device) == device => {
                    assert_eq!(done.transfer, TransferId(stage));
                    assert_eq!(done.status, UsbStatus::Success, "USB stage {stage}");
                    let operation = match stage {
                        1 => {
                            assert_eq!(data.as_slice(), descriptor);
                            assert_eq!(done.actual_length, 18);
                            println!("PROBE_USB_DESCRIPTOR_PASS");
                            UsbOperation::ClaimInterface { interface: 0 }
                        }
                        2 => {
                            assert_eq!(done.actual_length, 0);
                            println!("PROBE_USB_CLAIM_PASS");
                            UsbOperation::ReleaseInterface { interface: 0 }
                        }
                        3 => {
                            println!("PROBE_USB_RELEASE_PASS");
                            stage = 4;
                            continue;
                        }
                        _ => panic!("Unexpected USB completion"),
                    };
                    stage += 1;
                    data.clear();
                    session
                        .send(Message::Usb(UsbMessage::Request(UsbRequest {
                            device: device.unwrap(),
                            id: TransferId(stage),
                            timeout_ms: 2000,
                            operation,
                        })))
                        .await
                        .unwrap();
                }
                Some(Message::Close { reason }) => panic!("Controller closed: {reason}"),
                _ => (),
            }
            if stage == 4 && microphone >= 3 {
                println!("PROBE_PASS microphone_frames={microphone}");
                session.close("Android IO probe passed").await.unwrap();
                return;
            }
        }
        panic!("Probe timed out: USB stage {stage}, microphone frames {microphone}");
    });
}
