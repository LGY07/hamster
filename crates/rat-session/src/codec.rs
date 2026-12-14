//! Session codec initialization and role-specific media operations.
use crate::{
    Error, Result,
    protocol::{MediaPacket, Negotiated, Role, Track},
};
pub use rat_core::codec::*;
/// Per-session codec state. Host owns video encoder; controller owns video decoder.
/// System audio travels host -> controller; microphone travels controller -> host.
pub struct SessionCodecs<V: VideoCodecBackend, A: AudioCodecBackend> {
    video_encoder: Option<V::Encoder>,
    video_decoder: Option<V::Decoder>,
    audio_encoder: Option<A::Encoder>,
    audio_decoder: Option<A::Decoder>,
}
impl<V: VideoCodecBackend, A: AudioCodecBackend> SessionCodecs<V, A> {
    pub(crate) fn new(video: V, audio: A, role: Role, negotiated: &Negotiated) -> Result<Self> {
        Self::from_factories(&video, &audio, role, negotiated)
    }
    pub(crate) fn from_factories(
        video: &V,
        audio: &A,
        role: Role,
        negotiated: &Negotiated,
    ) -> Result<Self> {
        if !V::supports(negotiated.video.codec)
            || !A::supports(negotiated.audio.codec)
            || !<V::Encoder as VideoEncoder>::supports(negotiated.video.codec)
            || !<V::Decoder as VideoDecoder>::supports(negotiated.video.codec)
            || !<A::Encoder as AudioEncoder>::supports(negotiated.audio.codec)
            || !<A::Decoder as AudioDecoder>::supports(negotiated.audio.codec)
        {
            return Err(Error::Unsupported(
                "negotiated codecs or associated implementations do not match session types".into(),
            ));
        }
        let (video_encoder, video_decoder, audio_encoder, audio_decoder) = match role {
            Role::Host => (
                Some(video.create_encoder(negotiated.video.clone())?),
                None,
                Some(audio.create_encoder(negotiated.audio.clone(), Track::SystemAudio)?),
                if negotiated.permissions.microphone {
                    Some(audio.create_decoder(negotiated.audio.clone(), Track::Microphone)?)
                } else {
                    None
                },
            ),
            Role::Controller => (
                None,
                Some(video.create_decoder(negotiated.video.clone())?),
                if negotiated.permissions.microphone {
                    Some(audio.create_encoder(negotiated.audio.clone(), Track::Microphone)?)
                } else {
                    None
                },
                Some(audio.create_decoder(negotiated.audio.clone(), Track::SystemAudio)?),
            ),
        };
        // Factories may be external implementations; verify the actual encoder parameters too.
        if video_encoder
            .as_ref()
            .is_some_and(|e| e.format() != &negotiated.video)
            || audio_encoder
                .as_ref()
                .is_some_and(|e| e.format() != &negotiated.audio)
        {
            return Err(Error::Unsupported(
                "backend constructed an encoder with a different format".into(),
            ));
        }
        Ok(Self {
            video_encoder,
            video_decoder,
            audio_encoder,
            audio_decoder,
        })
    }
    pub fn video_encoder(&mut self) -> Result<&mut V::Encoder> {
        self.video_encoder
            .as_mut()
            .ok_or_else(|| Error::Unsupported("video encoding requires host role".into()))
    }
    pub fn video_decoder(&mut self) -> Result<&mut V::Decoder> {
        self.video_decoder
            .as_mut()
            .ok_or_else(|| Error::Unsupported("video decoding requires controller role".into()))
    }
    pub fn audio_encoder(&mut self) -> Result<&mut A::Encoder> {
        self.audio_encoder
            .as_mut()
            .ok_or_else(|| Error::Unsupported("audio sending disabled for this role".into()))
    }
    /// Transfer audio encoding to an independent worker. Subsequent audio encoding
    /// through this codec bundle is unavailable; video state remains intact.
    pub fn take_audio_encoder(&mut self) -> Result<A::Encoder> {
        self.audio_encoder
            .take()
            .ok_or_else(|| Error::Unsupported("audio encoder unavailable or already taken".into()))
    }
    pub fn audio_decoder(&mut self) -> Result<&mut A::Decoder> {
        self.audio_decoder
            .as_mut()
            .ok_or_else(|| Error::Unsupported("audio receiving disabled for this role".into()))
    }
    pub fn encode_video(
        &mut self,
        frame: RawVideoFrame<'_>,
    ) -> Result<rat_core::codec::MediaPackets> {
        self.video_encoder()?.encode(frame)
    }
    pub fn decode_video(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        if packet.track != Track::Video {
            return Err(Error::Protocol("expected video packet".into()));
        }
        self.video_decoder()?.decode(packet)
    }
    pub fn encode_audio(
        &mut self,
        timestamp_us: u64,
        samples: &[u8],
    ) -> Result<rat_core::codec::MediaPackets> {
        self.audio_encoder()?.encode(timestamp_us, samples)
    }
    pub fn decode_audio(&mut self, packet: &MediaPacket) -> Result<Vec<i16>> {
        if packet.track == Track::Video {
            return Err(Error::Protocol("expected audio packet".into()));
        }
        self.audio_decoder()?.decode(packet)
    }
}
