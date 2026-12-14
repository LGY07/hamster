//! Session codec identity only: encoded access units are delivered to Android MediaCodec.
//! This controller never encodes video or uses the RGB24 decoding path.
use rat_core::Error;
use rat_core::Result;
use rat_core::codec::*;
use rat_core::config::VideoCodec;
use rat_core::protocol::MediaPacket;
use rat_core::protocol::VideoFormat;
use std::marker::PhantomData;

pub trait Kind: Send {
    const CODEC: VideoCodec;
}
pub struct Hevc;
pub struct Av1;
pub struct Pyro;
impl Kind for Pyro {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
}
impl Kind for Hevc {
    const CODEC: VideoCodec = VideoCodec::Hevc;
}
impl Kind for Av1 {
    const CODEC: VideoCodec = VideoCodec::Av1;
}
pub struct PlatformVideo<C>(pub PhantomData<C>);
pub struct PlatformDecoder<C>(PhantomData<C>);
pub struct NoEncoder<C> {
    format: VideoFormat,
    marker: PhantomData<C>,
}
impl<C: Kind> VideoCodecBackend for PlatformVideo<C> {
    type Encoder = NoEncoder<C>;
    type Decoder = PlatformDecoder<C>;
    const CODEC: VideoCodec = C::CODEC;
    fn create_encoder(&self, _: VideoFormat) -> Result<Self::Encoder> {
        Err(Error::Unsupported(
            "Android client does not capture video".into(),
        ))
    }
    fn create_decoder(&self, _: VideoFormat) -> Result<Self::Decoder> {
        Ok(PlatformDecoder(PhantomData))
    }
}
impl<C: Kind> VideoDecoder for PlatformDecoder<C> {
    const CODEC: VideoCodec = C::CODEC;
    fn decode(&mut self, _: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        Err(Error::Unsupported(
            "Use encoded access units with Android MediaCodec".into(),
        ))
    }
}
impl<C: Kind> VideoEncoder for NoEncoder<C> {
    const CODEC: VideoCodec = C::CODEC;
    fn format(&self) -> &VideoFormat {
        &self.format
    }
    fn encode(&mut self, _: RawVideoFrame<'_>) -> Result<rat_core::codec::MediaPackets> {
        Err(Error::Unsupported(
            "Android client does not encode video".into(),
        ))
    }
    fn request_keyframe(&mut self) -> Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
        Ok(rat_core::codec::MediaPackets::new())
    }
}
