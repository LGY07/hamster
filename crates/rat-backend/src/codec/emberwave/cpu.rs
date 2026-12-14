use super::super::{
    DecodedVideoFrame, RawVideoFrame, VideoCodecBackend, VideoDecoder, VideoEncoder,
};
use super::{protocol_error, validate_format, validate_frame};
use crate::{
    Error, Result,
    config::VideoCodec,
    protocol::{MAX_FRAME, MediaPacket, Track, VideoFormat},
};
use emberwave_core::{
    bitstream::{ChromaSubsampling, FrameAssembler, FrameLayout},
    color::{ColorParams, ForwardMatrix, yuv_to_rgb8},
    cpu::decode_frame,
    encode::{Encoder, Signalling},
};

/// CPU reference backend: RGB24, 4:4:4, BT.709 limited range, independently decodable frames.
/// Slow codec work should be moved to a worker using Session::into_parts().
#[derive(Debug, Clone, Copy, Default)]
pub struct EmberWaveCpu;

impl VideoCodecBackend for EmberWaveCpu {
    type Encoder = EmberWaveCpuEncoder;
    type Decoder = EmberWaveCpuDecoder;
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
        EmberWaveCpuEncoder::new(format)
    }
    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
        EmberWaveCpuDecoder::new(format)
    }
}

pub struct EmberWaveCpuEncoder {
    format: VideoFormat,
    encoder: Encoder,
    matrix: ForwardMatrix,
    planes: [Vec<u8>; 3],
    budget: usize,
}
impl EmberWaveCpuEncoder {
    pub fn new(format: VideoFormat) -> Result<Self> {
        validate_format(&format)?;
        let signalling = Signalling::default();
        let color = signalling.color_params();
        let matrix = ForwardMatrix::new(color.matrix, color.range);
        let encoder = Encoder::new(
            format.width,
            format.height,
            ChromaSubsampling::Yuv444,
            signalling,
        )
        .map_err(|e| Error::Backend(e.to_string()))?;
        let budget = (u64::from(format.bitrate_kbps) * 1000 / (8 * u64::from(format.fps)))
            .min((MAX_FRAME - 1024) as u64) as usize;
        Ok(Self {
            format,
            encoder,
            matrix,
            planes: Default::default(),
            budget,
        })
    }
}
impl VideoEncoder for EmberWaveCpuEncoder {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn format(&self) -> &VideoFormat {
        &self.format
    }
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<bool> {
        if !(64..=500_000).contains(&bitrate_kbps) {
            return Err(Error::Config("invalid video bitrate".into()));
        }
        self.budget = (u64::from(bitrate_kbps) * 1000 / (8 * u64::from(self.format.fps)))
            .min((MAX_FRAME - 1024) as u64) as usize;
        self.format.bitrate_kbps = bitrate_kbps;
        Ok(true)
    }
    fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<rat_core::codec::MediaPackets> {
        let pixels = self.format.width as usize * self.format.height as usize;
        if frame.rgb24.len() != pixels * 3 {
            return Err(Error::Config("RGB24 frame size mismatch".into()));
        }
        // Convert directly to reusable 4:4:4 planes without an intermediate RGBA image.
        for plane in &mut self.planes {
            plane.clear();
            plane.reserve(pixels);
        }
        for pixel in frame.rgb24.as_chunks::<3>().0 {
            let rgb = [
                i32::from(pixel[0]),
                i32::from(pixel[1]),
                i32::from(pixel[2]),
            ];
            for (row, plane) in self.planes.iter_mut().enumerate() {
                plane.push(self.matrix.apply(row, rgb, 0));
            }
        }
        let data = self
            .encoder
            .encode(
                [&self.planes[0], &self.planes[1], &self.planes[2]],
                self.budget,
            )
            .map_err(|e| Error::Backend(e.to_string()))?;
        Ok(rat_core::codec::media_packets![MediaPacket {
            track: Track::Video,
            timestamp_us: frame.timestamp_us,
            keyframe: true,
            data: data.into(),
        }])
    }
    fn request_keyframe(&mut self) -> Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
        Ok(rat_core::codec::MediaPackets::new())
    }
}

pub struct EmberWaveCpuDecoder {
    format: VideoFormat,
    assembler: FrameAssembler,
}
impl EmberWaveCpuDecoder {
    pub fn new(format: VideoFormat) -> Result<Self> {
        validate_format(&format)?;
        let layout = FrameLayout::new(format.width, format.height, ChromaSubsampling::Yuv444)
            .map_err(|e| Error::Backend(e.to_string()))?;
        Ok(Self {
            format,
            assembler: FrameAssembler::new(layout),
        })
    }
}
impl VideoDecoder for EmberWaveCpuDecoder {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        if packet.track != Track::Video
            || !packet.keyframe
            || packet.data.is_empty()
            || packet.data.len() > MAX_FRAME - 1024
        {
            return Err(Error::Protocol(
                "expected a complete PyroWave video keyframe".into(),
            ));
        }
        let stream = validate_frame(&packet.data, &self.format)?;
        // Each access unit is independent, including after loss or an invalid packet.
        self.assembler.clear();
        self.assembler
            .push_packet(&packet.data)
            .map_err(protocol_error)?;
        if !self.assembler.is_ready(false) {
            return Err(Error::Protocol("incomplete PyroWave frame".into()));
        }
        let decoded = decode_frame(&self.assembler.frame()).map_err(protocol_error)?;
        let planes = decoded.planes.map(|p| p.to_unorm8());
        let rgb24 = yuv_to_rgb8(
            [&planes[0], &planes[1], &planes[2]],
            self.format.width,
            self.format.height,
            ChromaSubsampling::Yuv444,
            &ColorParams::from_stream(&stream),
        )
        .map_err(protocol_error)?;
        Ok(vec![DecodedVideoFrame {
            timestamp_us: packet.timestamp_us,
            width: self.format.width,
            height: self.format.height,
            rgb24,
        }])
    }
}
