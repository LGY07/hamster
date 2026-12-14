//! Uncompressed PCM S16LE audio backend.
use super::{AudioCodecBackend, AudioDecoder, AudioEncoder};
use crate::{
    Error, Result,
    config::AudioCodec,
    protocol::{AudioFormat, MAX_FRAME, MediaPacket, Track},
};

/// Built-in uncompressed audio backend.
pub struct PcmS16 {
    format: AudioFormat,
    track: Track,
}
impl PcmS16 {
    pub fn new(format: AudioFormat, track: Track) -> Result<Self> {
        format.validate()?;
        if format.codec != AudioCodec::PcmS16Le || track == Track::Video {
            return Err(Error::Unsupported(
                "PCM backend requires PCM audio track".into(),
            ));
        }
        Ok(Self { format, track })
    }
}
impl AudioEncoder for PcmS16 {
    const CODEC: AudioCodec = AudioCodec::PcmS16Le;
    fn format(&self) -> &AudioFormat {
        &self.format
    }
    fn encode(
        &mut self,
        timestamp_us: u64,
        pcm_s16le: &[u8],
    ) -> Result<rat_core::codec::MediaPackets> {
        let alignment = self.format.channels as usize * 2;
        if pcm_s16le.is_empty()
            || !pcm_s16le.len().is_multiple_of(alignment)
            || pcm_s16le.len() > MAX_FRAME - 1024
        {
            return Err(Error::Config(
                "PCM packet is empty, misaligned or oversized".into(),
            ));
        }
        Ok(rat_core::codec::media_packets![MediaPacket {
            track: self.track,
            timestamp_us,
            keyframe: false,
            data: bytes::Bytes::copy_from_slice(pcm_s16le),
        }])
    }
}
impl AudioDecoder for PcmS16 {
    const CODEC: AudioCodec = AudioCodec::PcmS16Le;
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<i16>> {
        if packet.track != self.track
            || packet.data.is_empty()
            || !packet
                .data
                .len()
                .is_multiple_of(self.format.channels as usize * 2)
        {
            return Err(Error::Protocol("invalid PCM packet".into()));
        }
        Ok(packet
            .data
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i16::from_le_bytes([sample[0], sample[1]]))
            .collect())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PcmS16Backend;
impl AudioCodecBackend for PcmS16Backend {
    type Encoder = PcmS16;
    type Decoder = PcmS16;
    const CODEC: AudioCodec = AudioCodec::PcmS16Le;
    fn create_encoder(&self, format: AudioFormat, track: Track) -> Result<Self::Encoder> {
        PcmS16::new(format, track)
    }
    fn create_decoder(&self, format: AudioFormat, track: Track) -> Result<Self::Decoder> {
        PcmS16::new(format, track)
    }
}
