//! Session-local encoder recovery. Factories run on wheel's existing blocking worker.
use crate::{Error, Result};
use rat_core::{
    codec::{MediaPackets, RawVideoFrame, VideoCodecBackend, VideoEncoder},
    config::VideoCodec,
    protocol::VideoFormat,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
type Factory<V> = Arc<dyn Fn() -> Result<V> + Send + Sync>;
pub struct RecoveringVideo<V> {
    initial: V,
    factory: Factory<V>,
    generation: Arc<AtomicU64>,
}
impl<V> RecoveringVideo<V> {
    pub fn new(initial: V, factory: Factory<V>, generation: Arc<AtomicU64>) -> Self {
        Self {
            initial,
            factory,
            generation,
        }
    }
}
impl<V: VideoCodecBackend + 'static> VideoCodecBackend for RecoveringVideo<V> {
    type Encoder = RecoveringEncoder<V>;
    type Decoder = V::Decoder;
    const CODEC: VideoCodec = V::CODEC;
    fn supports(codec: VideoCodec) -> bool {
        V::supports(codec)
    }
    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
        let encoder = self.initial.create_encoder(format.clone())?;
        Ok(RecoveringEncoder {
            encoder: Some(encoder),
            factory: self.factory.clone(),
            generation: self.generation.clone(),
            observed: self.generation.load(Ordering::Acquire),
            bitrate: format.bitrate_kbps,
            format,
            awaiting_keyframe: false,
            failed_since: None,
            next_retry: Instant::now(),
        })
    }
    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
        self.initial.create_decoder(format)
    }
}
pub struct RecoveringEncoder<V: VideoCodecBackend> {
    encoder: Option<V::Encoder>,
    factory: Factory<V>,
    generation: Arc<AtomicU64>,
    observed: u64,
    format: VideoFormat,
    bitrate: u32,
    awaiting_keyframe: bool,
    failed_since: Option<Instant>,
    next_retry: Instant,
}
impl<V: VideoCodecBackend> RecoveringEncoder<V> {
    fn failed(&mut self, error: Error) -> Result<()> {
        // Bad frames/configurations remain fatal. Only native device/backend failures retry.
        if !matches!(error, Error::Backend(_) | Error::Io(_)) {
            return Err(error);
        }
        self.encoder.take();
        let started = self.failed_since.get_or_insert_with(Instant::now);
        if started.elapsed() >= Duration::from_secs(10) {
            return Err(error);
        }
        tracing::warn!(%error, "video device unavailable; retrying encoder without closing session");
        self.next_retry = Instant::now() + Duration::from_secs(1);
        Ok(())
    }
    fn ensure(&mut self) -> Result<bool> {
        let revision = self.generation.load(Ordering::Acquire);
        if revision != self.observed {
            self.observed = revision;
            self.encoder.take();
            self.failed_since.get_or_insert_with(Instant::now);
            self.next_retry = Instant::now();
            tracing::info!(
                revision,
                "display topology changed; rebuilding video encoder"
            );
        }
        if self
            .failed_since
            .is_some_and(|start| start.elapsed() >= Duration::from_secs(10))
        {
            return Err(Error::Backend(
                "video encoder recovery exceeded 10 seconds".into(),
            ));
        }
        if self.encoder.is_some() {
            return Ok(true);
        }
        if Instant::now() < self.next_retry {
            return Ok(false);
        }
        let result = (|| {
            let mut encoder = (self.factory)()?.create_encoder(self.format.clone())?;
            if encoder.format() != &self.format {
                return Err(Error::Config(
                    "recreated encoder changed negotiated format".into(),
                ));
            }
            encoder.set_bitrate(self.bitrate)?;
            encoder.request_keyframe()?;
            Ok(encoder)
        })();
        match result {
            Ok(encoder) => {
                self.encoder = Some(encoder);
                self.awaiting_keyframe = true;
                tracing::info!(
                    revision,
                    "video encoder rebuilt; waiting for first encoded frame"
                );
                Ok(true)
            }
            Err(error) => {
                let error = match error {
                    Error::Unsupported(message) => {
                        Error::Backend(format!("video adapter temporarily unavailable: {message}"))
                    }
                    other => other,
                };
                self.failed(error)?;
                Ok(false)
            }
        }
    }
}
impl<V: VideoCodecBackend> VideoEncoder for RecoveringEncoder<V> {
    const CODEC: VideoCodec = V::CODEC;
    fn supports(codec: VideoCodec) -> bool {
        V::supports(codec)
    }
    fn format(&self) -> &VideoFormat {
        &self.format
    }
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<bool> {
        self.bitrate = bitrate_kbps;
        match self
            .encoder
            .as_mut()
            .map(|encoder| encoder.set_bitrate(bitrate_kbps))
        {
            Some(Ok(supported)) => Ok(supported),
            Some(Err(error)) => {
                self.failed(error)?;
                Ok(false)
            }
            None => Ok(false),
        }
    }
    fn request_keyframe(&mut self) -> Result<()> {
        match self.encoder.as_mut().map(VideoEncoder::request_keyframe) {
            Some(Err(error)) => self.failed(error),
            _ => Ok(()), // Recreated encoders always request a fresh keyframe.
        }
    }
    fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<MediaPackets> {
        if !self.ensure()? {
            return Ok(MediaPackets::new());
        }
        match self.encoder.as_mut().expect("encoder ready").encode(frame) {
            Ok(mut packets) => {
                if self.awaiting_keyframe {
                    if let Some(index) = packets.iter().position(|packet| packet.keyframe) {
                        packets.drain(..index);
                        self.awaiting_keyframe = false;
                    } else {
                        packets.clear();
                    }
                }
                if !packets.is_empty() {
                    self.failed_since = None;
                }
                Ok(packets)
            }
            Err(error) => {
                self.failed(error)?;
                Ok(MediaPackets::new())
            }
        }
    }
    fn flush(&mut self) -> Result<MediaPackets> {
        self.encoder
            .as_mut()
            .map_or_else(|| Ok(MediaPackets::new()), VideoEncoder::flush)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_core::{
        codec::{DecodedVideoFrame, VideoDecoder},
        protocol::{MediaPacket, Track},
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    struct Fake {
        builds: Arc<AtomicUsize>,
        fail_encode: Arc<AtomicBool>,
        fail_build: Arc<AtomicBool>,
    }
    struct Encoder {
        format: VideoFormat,
        fail: Arc<AtomicBool>,
        key: bool,
        bitrate: u32,
    }
    struct Decoder;
    impl VideoDecoder for Decoder {
        const CODEC: VideoCodec = VideoCodec::Hevc;
        fn decode(&mut self, _: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
            Ok(vec![])
        }
    }
    impl VideoCodecBackend for Fake {
        type Encoder = Encoder;
        type Decoder = Decoder;
        const CODEC: VideoCodec = VideoCodec::Hevc;
        fn create_encoder(&self, format: VideoFormat) -> Result<Encoder> {
            self.builds.fetch_add(1, Ordering::Relaxed);
            if self.fail_build.load(Ordering::Relaxed) {
                return Err(Error::Backend("device removed".into()));
            }
            Ok(Encoder {
                bitrate: format.bitrate_kbps,
                format,
                fail: self.fail_encode.clone(),
                key: false,
            })
        }
        fn create_decoder(&self, _: VideoFormat) -> Result<Decoder> {
            Ok(Decoder)
        }
    }
    impl VideoEncoder for Encoder {
        const CODEC: VideoCodec = VideoCodec::Hevc;
        fn format(&self) -> &VideoFormat {
            &self.format
        }
        fn set_bitrate(&mut self, value: u32) -> Result<bool> {
            self.bitrate = value;
            Ok(true)
        }
        fn request_keyframe(&mut self) -> Result<()> {
            self.key = true;
            Ok(())
        }
        fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<MediaPackets> {
            if frame.rgb24.is_empty() {
                return Err(Error::Config("bad frame".into()));
            }
            if self.fail.load(Ordering::Relaxed) {
                return Err(Error::Backend("device reset".into()));
            }
            Ok(std::iter::once(MediaPacket {
                track: Track::Video,
                timestamp_us: frame.timestamp_us,
                keyframe: std::mem::take(&mut self.key),
                data: self.bitrate.to_le_bytes().to_vec().into(),
            })
            .collect())
        }
        fn flush(&mut self) -> Result<MediaPackets> {
            Ok(MediaPackets::new())
        }
    }
    type Fixture = (
        RecoveringEncoder<Fake>,
        Arc<AtomicUsize>,
        Arc<AtomicBool>,
        Arc<AtomicBool>,
        Arc<AtomicU64>,
    );
    fn setup() -> Fixture {
        let builds = Arc::new(AtomicUsize::new(0));
        let fail_encode = Arc::new(AtomicBool::new(false));
        let fail_build = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let b = builds.clone();
        let e = fail_encode.clone();
        let f = fail_build.clone();
        let factory: Factory<Fake> = Arc::new(move || {
            Ok(Fake {
                builds: b.clone(),
                fail_encode: e.clone(),
                fail_build: f.clone(),
            })
        });
        let initial = factory().unwrap();
        let format = VideoFormat {
            codec: VideoCodec::Hevc,
            width: 64,
            height: 64,
            fps: 30,
            bitrate_kbps: 1000,
        };
        let encoder = RecoveringVideo::new(initial, factory, generation.clone())
            .create_encoder(format)
            .unwrap();
        (encoder, builds, fail_encode, fail_build, generation)
    }
    fn frame() -> RawVideoFrame<'static> {
        RawVideoFrame {
            timestamp_us: 123,
            rgb24: &[1, 2, 3],
        }
    }
    #[test]
    fn output_gpu_change_rebuilds_once_preserves_rate_and_starts_keyframe() {
        let (mut encoder, builds, _, _, generation) = setup();
        encoder.set_bitrate(700).unwrap();
        encoder.encode(frame()).unwrap();
        generation.fetch_add(1, Ordering::Release);
        let packets = encoder.encode(frame()).unwrap();
        assert_eq!(builds.load(Ordering::Relaxed), 2);
        assert!(packets[0].keyframe);
        assert_eq!(packets[0].timestamp_us, 123);
        assert_eq!(packets[0].data.as_ref(), &700_u32.to_le_bytes());
        assert!(!encoder.encode(frame()).unwrap()[0].keyframe);
        assert_eq!(builds.load(Ordering::Relaxed), 2);
    }
    #[test]
    fn lost_device_backs_off_recovers_and_keeps_errors_bounded() {
        let (mut encoder, builds, fail, fail_build, _) = setup();
        fail.store(true, Ordering::Relaxed);
        assert!(encoder.encode(frame()).unwrap().is_empty());
        for _ in 0..10 {
            assert!(encoder.encode(frame()).unwrap().is_empty());
        }
        assert_eq!(builds.load(Ordering::Relaxed), 1);
        fail.store(false, Ordering::Relaxed);
        fail_build.store(true, Ordering::Relaxed);
        encoder.next_retry = Instant::now();
        assert!(encoder.encode(frame()).unwrap().is_empty());
        fail_build.store(false, Ordering::Relaxed);
        encoder.next_retry = Instant::now();
        assert!(encoder.encode(frame()).unwrap()[0].keyframe);
        assert!(encoder.failed_since.is_none());
        fail.store(true, Ordering::Relaxed);
        encoder.failed_since = Some(Instant::now() - Duration::from_secs(11));
        assert!(encoder.encode(frame()).is_err());
    }
    #[test]
    fn recovery_suppresses_non_keyframes_and_times_out_if_none_arrive() {
        let (mut encoder, _, _, _, generation) = setup();
        generation.fetch_add(1, Ordering::Release);
        assert!(encoder.ensure().unwrap());
        encoder.encoder.as_mut().unwrap().key = false;
        assert!(encoder.encode(frame()).unwrap().is_empty());
        assert!(encoder.awaiting_keyframe);
        encoder.encoder.as_mut().unwrap().key = true;
        assert!(encoder.encode(frame()).unwrap()[0].keyframe);
        assert!(!encoder.awaiting_keyframe);
        assert!(encoder.failed_since.is_none());
    }
    #[test]
    fn invalid_frames_remain_fatal() {
        let (mut encoder, builds, _, _, _) = setup();
        assert!(matches!(
            encoder.encode(RawVideoFrame {
                timestamp_us: 0,
                rgb24: &[]
            }),
            Err(Error::Config(_))
        ));
        assert_eq!(builds.load(Ordering::Relaxed), 1);
    }
}
