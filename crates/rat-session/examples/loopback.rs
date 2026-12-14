//! Generates a synthetic frame, encodes through Session's typed backend, sends UDP, and decodes.
use rat_backend::codec::Av1;
use rat_backend::codec::FfmpegVideo;
use rat_backend::codec::FfmpegVideoCodec;
use rat_backend::codec::Hevc;
use rat_backend::codec::PcmS16Backend;
use rat_backend::io::AsyncNetUdpSocket;
use rat_backend::security::Chacha20Psk;
use rat_backend::security::Psk;
use rat_core::Result;
use rat_core::codec::RawVideoFrame;
use rat_core::codec::VideoDecoder;
use rat_core::codec::VideoEncoder;
use rat_core::config::AudioCodec;
use rat_core::config::Config;
use rat_core::config::Encryption;
use rat_core::config::HostConfig;
use rat_core::protocol::*;
use rat_session::session::HostBuilder;
use rat_session::session::SessionBuilder;
use std::time::Duration;
fn config<C: FfmpegVideoCodec>() -> Config {
    Config {
        name: "loopback".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        encryption: Encryption::Chacha20Poly1305,
        video: VideoFormat {
            codec: C::CODEC,
            width: 256,
            height: 256,
            fps: 30,
            bitrate_kbps: 10000,
        },
        audio: AudioFormat {
            codec: AudioCodec::PcmS16Le,
            sample_rate: 48000,
            channels: 2,
        },
        permissions: Permissions::default(),
    }
}
fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some("av1") {
        futures_lite::future::block_on(run::<Av1>())
    } else {
        futures_lite::future::block_on(run::<Hevc>())
    }
}
async fn run<C: FfmpegVideoCodec>() -> Result<()> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|e| rat_core::Error::Backend(e.to_string()))?;
    let listener = HostBuilder::new(HostConfig {
        name: "loopback".into(),
        bind: "127.0.0.1:0".parse().unwrap(),
        permissions: Permissions::default(),
    })
    .video(FfmpegVideo::<C>::new())
    .audio(PcmS16Backend)
    .authentication(Psk::new(key))
    .bind::<AsyncNetUdpSocket>()
    .await?;
    let peer = listener.local_addr()?;
    let host = async move {
        let session = listener.accept(Duration::from_secs(5)).await?;
        let (mut io, mut codecs) = session.into_parts();
        let worker = std::thread::spawn(move || {
            let mut packets = codecs.encode_video(RawVideoFrame {
                timestamp_us: 0,
                rgb24: &vec![128; 256 * 256 * 3],
            })?;
            packets.extend(codecs.video_encoder()?.flush()?);
            Ok::<_, rat_core::Error>(packets)
        });
        while !worker.is_finished() {
            io.poll(Duration::from_millis(10)).await?;
        }
        let packets = worker
            .join()
            .map_err(|_| rat_core::Error::Backend("encoder worker panicked".into()))??;
        for packet in packets {
            io.send(Message::Media(packet)).await?;
        }
        io.close("sample sent").await
    };
    let controller = async move {
        let mut session = SessionBuilder::new(config::<C>())
            .video(FfmpegVideo::<C>::new())
            .audio(PcmS16Backend)
            .security(Chacha20Psk::new(key))
            .connect::<AsyncNetUdpSocket>(peer)
            .await?;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut frames = Vec::new();
        while std::time::Instant::now() < deadline {
            match session.poll(Duration::from_millis(10)).await? {
                Some(Message::Media(packet)) => frames.extend(session.decode_video(&packet)?),
                Some(Message::Close { .. }) => break,
                _ => (),
            }
        }
        frames.extend(session.codecs().video_decoder()?.flush()?);
        if frames.is_empty() {
            return Err(rat_core::Error::Protocol(
                "no complete video frame received".into(),
            ));
        }
        println!(
            "Typed session encrypted UDP {:?}: decoded {} RGB24 frame(s), {}x{}",
            C::CODEC,
            frames.len(),
            frames[0].width,
            frames[0].height
        );
        Ok(())
    };
    let (host, controller) = futures_lite::future::zip(host, controller).await;
    host?;
    controller
}
