use super::*;

/// Statically typed, composable registry. Only the selected codec is instantiated.
pub struct Backends<L, R>(pub L, pub R);
/// Concrete codec selected once at initialization; no trait objects.
pub enum SelectedCodec<L, R> {
    Left(L),
    Right(R),
}

macro_rules! backend {
    ($backend:ident, $encoder:ident, $decoder:ident, $codec:ident, $format:ident $(, $track:ident)?) => {
        impl<L: $backend, R: $backend> $backend for Backends<L, R> {
            type Encoder = SelectedCodec<L::Encoder, R::Encoder>;
            type Decoder = SelectedCodec<L::Decoder, R::Decoder>;
            const CODEC: $codec = L::CODEC;
            fn supports(codec: $codec) -> bool { L::supports(codec) || R::supports(codec) }
            fn create_encoder(&self, format: $format $(, $track: Track)?) -> Result<Self::Encoder> {
                if L::supports(format.codec) { self.0.create_encoder(format $(, $track)?).map(SelectedCodec::Left) }
                else if R::supports(format.codec) { self.1.create_encoder(format $(, $track)?).map(SelectedCodec::Right) }
                else { Err(Error::Unsupported("requested encoder unavailable".into())) }
            }
            fn create_decoder(&self, format: $format $(, $track: Track)?) -> Result<Self::Decoder> {
                if L::supports(format.codec) { self.0.create_decoder(format $(, $track)?).map(SelectedCodec::Left) }
                else if R::supports(format.codec) { self.1.create_decoder(format $(, $track)?).map(SelectedCodec::Right) }
                else { Err(Error::Unsupported("requested decoder unavailable".into())) }
            }
        }
    };
}
backend!(
    VideoCodecBackend,
    VideoEncoder,
    VideoDecoder,
    VideoCodec,
    VideoFormat
);
backend!(
    AudioCodecBackend,
    AudioEncoder,
    AudioDecoder,
    AudioCodec,
    AudioFormat,
    track
);

impl<L: VideoEncoder, R: VideoEncoder> VideoEncoder for SelectedCodec<L, R> {
    const CODEC: VideoCodec = L::CODEC;
    fn supports(codec: VideoCodec) -> bool {
        L::supports(codec) || R::supports(codec)
    }
    fn format(&self) -> &VideoFormat {
        match self {
            Self::Left(c) => c.format(),
            Self::Right(c) => c.format(),
        }
    }
    fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<crate::codec::MediaPackets> {
        match self {
            Self::Left(c) => c.encode(frame),
            Self::Right(c) => c.encode(frame),
        }
    }
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<bool> {
        match self {
            Self::Left(c) => c.set_bitrate(bitrate_kbps),
            Self::Right(c) => c.set_bitrate(bitrate_kbps),
        }
    }
    fn request_keyframe(&mut self) -> Result<()> {
        match self {
            Self::Left(c) => c.request_keyframe(),
            Self::Right(c) => c.request_keyframe(),
        }
    }
    fn flush(&mut self) -> Result<crate::codec::MediaPackets> {
        match self {
            Self::Left(c) => c.flush(),
            Self::Right(c) => c.flush(),
        }
    }
}
impl<L: VideoDecoder, R: VideoDecoder> VideoDecoder for SelectedCodec<L, R> {
    const CODEC: VideoCodec = L::CODEC;
    fn supports(codec: VideoCodec) -> bool {
        L::supports(codec) || R::supports(codec)
    }
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        match self {
            Self::Left(c) => c.decode(packet),
            Self::Right(c) => c.decode(packet),
        }
    }
    fn flush(&mut self) -> Result<Vec<DecodedVideoFrame>> {
        match self {
            Self::Left(c) => c.flush(),
            Self::Right(c) => c.flush(),
        }
    }
}
impl<L: AudioEncoder, R: AudioEncoder> AudioEncoder for SelectedCodec<L, R> {
    const CODEC: AudioCodec = L::CODEC;
    fn supports(codec: AudioCodec) -> bool {
        L::supports(codec) || R::supports(codec)
    }
    fn format(&self) -> &AudioFormat {
        match self {
            Self::Left(c) => c.format(),
            Self::Right(c) => c.format(),
        }
    }
    fn encode(&mut self, timestamp_us: u64, samples: &[u8]) -> Result<crate::codec::MediaPackets> {
        match self {
            Self::Left(c) => c.encode(timestamp_us, samples),
            Self::Right(c) => c.encode(timestamp_us, samples),
        }
    }
}
impl<L: AudioDecoder, R: AudioDecoder> AudioDecoder for SelectedCodec<L, R> {
    const CODEC: AudioCodec = L::CODEC;
    fn supports(codec: AudioCodec) -> bool {
        L::supports(codec) || R::supports(codec)
    }
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<i16>> {
        match self {
            Self::Left(c) => c.decode(packet),
            Self::Right(c) => c.decode(packet),
        }
    }
}
