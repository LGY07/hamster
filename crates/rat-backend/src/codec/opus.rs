//! Native libopus audio codec. Each call encodes one complete PCM frame.
use super::{AudioCodecBackend, AudioDecoder, AudioEncoder};
use crate::{
    Error, Result,
    config::AudioCodec,
    protocol::{AudioFormat, MAX_FRAME, MediaPacket, Track},
};
use ::opus::{Application, Bitrate, Channels};

const MAX_ENCODED_BYTES: usize = 4000;
const MAX_DECODED_SAMPLES: usize = 5760; // 120 ms per channel at 48 kHz.

fn validate(format: &AudioFormat, track: Track) -> Result<Channels> {
    format.validate()?;
    if format.codec != AudioCodec::Opus || track == Track::Video {
        return Err(Error::Unsupported(
            "Opus backend requires an Opus audio track".into(),
        ));
    }
    Ok(if format.channels == 1 {
        Channels::Mono
    } else {
        Channels::Stereo
    })
}
fn backend_error(error: ::opus::Error) -> Error {
    Error::Backend(error.to_string())
}

/// Opus at 48 kHz, mono/stereo, using Audio mode and 64/128 kbit/s VBR.
#[derive(Debug, Clone, Copy, Default)]
pub struct OpusBackend;
impl AudioCodecBackend for OpusBackend {
    type Encoder = OpusEncoder;
    type Decoder = OpusDecoder;
    const CODEC: AudioCodec = AudioCodec::Opus;
    fn create_encoder(&self, format: AudioFormat, track: Track) -> Result<Self::Encoder> {
        OpusEncoder::new(format, track)
    }
    fn create_decoder(&self, format: AudioFormat, track: Track) -> Result<Self::Decoder> {
        OpusDecoder::new(format, track)
    }
}

pub struct OpusEncoder {
    format: AudioFormat,
    track: Track,
    encoder: ::opus::Encoder,
    samples: Vec<i16>,
}
impl OpusEncoder {
    pub fn new(format: AudioFormat, track: Track) -> Result<Self> {
        let channels = validate(&format, track)?;
        let mut encoder = ::opus::Encoder::new(format.sample_rate, channels, Application::Audio)
            .map_err(backend_error)?;
        encoder
            .set_bitrate(Bitrate::Bits(64_000 * i32::from(format.channels)))
            .map_err(backend_error)?;
        Ok(Self {
            format,
            track,
            encoder,
            samples: Vec::new(),
        })
    }
}
impl AudioEncoder for OpusEncoder {
    const CODEC: AudioCodec = AudioCodec::Opus;
    fn format(&self) -> &AudioFormat {
        &self.format
    }

    /// Input is interleaved S16LE, exactly 2.5, 5, 10, 20, 40 or 60 ms.
    /// No partial frames are buffered and no resampling is performed.
    fn encode(
        &mut self,
        timestamp_us: u64,
        pcm_s16le: &[u8],
    ) -> Result<rat_core::codec::MediaPackets> {
        let alignment = usize::from(self.format.channels) * 2;
        let frame_samples = pcm_s16le.len() / alignment;
        if !pcm_s16le.len().is_multiple_of(alignment)
            || ![120, 240, 480, 960, 1920, 2880].contains(&frame_samples)
        {
            return Err(Error::Config(
                "Opus input must contain one aligned 2.5..60 ms PCM frame".into(),
            ));
        }
        self.samples.clear();
        self.samples.extend(
            pcm_s16le
                .as_chunks::<2>()
                .0
                .iter()
                .map(|s| i16::from_le_bytes(*s)),
        );
        let mut data = vec![0; MAX_ENCODED_BYTES];
        let length = self
            .encoder
            .encode(&self.samples, &mut data)
            .map_err(backend_error)?;
        data.truncate(length);
        Ok(rat_core::codec::media_packets![MediaPacket {
            track: self.track,
            timestamp_us,
            keyframe: false,
            data: data.into(),
        }])
    }
}

pub struct OpusDecoder {
    track: Track,
    channels: usize,
    decoder: ::opus::Decoder,
}
impl OpusDecoder {
    pub fn new(format: AudioFormat, track: Track) -> Result<Self> {
        let channels = validate(&format, track)?;
        let decoder = ::opus::Decoder::new(format.sample_rate, channels).map_err(backend_error)?;
        Ok(Self {
            track,
            channels: usize::from(format.channels),
            decoder,
        })
    }
}
impl AudioDecoder for OpusDecoder {
    const CODEC: AudioCodec = AudioCodec::Opus;
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<i16>> {
        if packet.track != self.track
            || packet.keyframe
            || packet.data.is_empty()
            || packet.data.len() > MAX_FRAME - 1024
        {
            return Err(Error::Protocol("invalid Opus audio packet".into()));
        }
        let invalid = |error: ::opus::Error| Error::Protocol(error.to_string());
        let frame_samples = self.decoder.get_nb_samples(&packet.data).map_err(invalid)?;
        if frame_samples == 0 || frame_samples > MAX_DECODED_SAMPLES {
            return Err(Error::Protocol(
                "Opus packet duration exceeds 120 ms".into(),
            ));
        }
        let mut samples = vec![0; frame_samples * self.channels];
        let decoded = self
            .decoder
            .decode(&packet.data, &mut samples, false)
            .map_err(invalid)?;
        samples.truncate(decoded * self.channels);
        Ok(samples)
    }
}
