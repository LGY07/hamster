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
    bitstream::ChromaSubsampling,
    color::{ColorParams, RgbOrder},
    encode::Signalling,
};
use emberwave_wgpu::{GpuContext, TexturePicture, wgpu};
use std::sync::Arc;

/// GPU backend with an application-owned device/queue. No implicit CPU fallback.
#[derive(Clone)]
pub struct EmberWave {
    context: Arc<GpuContext>,
}
impl EmberWave {
    pub fn new(context: Arc<GpuContext>) -> Self {
        Self { context }
    }
    pub fn context(&self) -> &Arc<GpuContext> {
        &self.context
    }
}
impl VideoCodecBackend for EmberWave {
    type Encoder = EmberWaveEncoder;
    type Decoder = EmberWaveDecoder;
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
        EmberWaveEncoder::new(&self.context, format)
    }
    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
        EmberWaveDecoder::new(&self.context, format)
    }
}

pub struct EmberWaveEncoder {
    format: VideoFormat,
    encoder: emberwave_wgpu::Encoder,
    adapter_info: wgpu::AdapterInfo,
    rgba: Vec<u8>,
    budget: usize,
}
impl EmberWaveEncoder {
    pub fn new(context: &GpuContext, format: VideoFormat) -> Result<Self> {
        validate_format(&format)?;
        let encoder = emberwave_wgpu::Encoder::new(
            context,
            format.width,
            format.height,
            ChromaSubsampling::Yuv444,
            Signalling::default(),
        )
        .map_err(backend_error)?;
        let budget = (u64::from(format.bitrate_kbps) * 1000 / (8 * u64::from(format.fps)))
            .min((MAX_FRAME - 1024) as u64) as usize;
        Ok(Self {
            format,
            encoder,
            adapter_info: context.adapter_info(),
            rgba: Vec::new(),
            budget,
        })
    }
    /// Adapter selected for this encoder.
    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }
    /// Input textures must belong to this backend's device, match its dimensions,
    /// and satisfy TexturePicture's format/usage requirements. Waits for encoding;
    /// only the compressed bitstream is read back to CPU memory.
    pub fn encode_textures(
        &mut self,
        timestamp_us: u64,
        picture: TexturePicture<'_>,
    ) -> Result<rat_core::codec::MediaPackets> {
        let data = self
            .encoder
            .encode_textures(picture, self.budget)
            .map_err(backend_error)?;
        self.packet(timestamp_us, data)
    }
    fn packet(&self, timestamp_us: u64, data: Vec<u8>) -> Result<rat_core::codec::MediaPackets> {
        if data.len() > MAX_FRAME - 1024 {
            return Err(Error::Backend(
                "PyroWave frame exceeds transport limit".into(),
            ));
        }
        Ok(rat_core::codec::media_packets![MediaPacket {
            track: Track::Video,
            timestamp_us,
            keyframe: true,
            data: data.into(),
        }])
    }
}
impl VideoEncoder for EmberWaveEncoder {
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
        self.rgba.clear();
        self.rgba.reserve(pixels * 4);
        for pixel in frame.rgb24.as_chunks::<3>().0 {
            self.rgba.extend_from_slice(pixel);
            self.rgba.push(255);
        }
        let data = self
            .encoder
            .encode_rgb(
                &self.rgba,
                self.format.width as usize * 4,
                RgbOrder::Rgba,
                self.budget,
            )
            .map_err(backend_error)?;
        self.packet(frame.timestamp_us, data)
    }
    fn request_keyframe(&mut self) -> Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
        Ok(rat_core::codec::MediaPackets::new())
    }
}

pub struct EmberWaveDecoder {
    format: VideoFormat,
    decoder: emberwave_wgpu::Decoder,
    adapter_info: wgpu::AdapterInfo,
}
impl EmberWaveDecoder {
    pub fn new(context: &GpuContext, format: VideoFormat) -> Result<Self> {
        validate_format(&format)?;
        let decoder = emberwave_wgpu::Decoder::new(
            context,
            format.width,
            format.height,
            ChromaSubsampling::Yuv444,
        )
        .map_err(backend_error)?;
        Ok(Self {
            format,
            decoder,
            adapter_info: context.adapter_info(),
        })
    }
    /// Adapter selected for this decoder.
    pub fn adapter_info(&self) -> &wgpu::AdapterInfo {
        &self.adapter_info
    }
    fn color(&self, packet: &MediaPacket) -> Result<ColorParams> {
        if packet.track != Track::Video
            || !packet.keyframe
            || packet.data.is_empty()
            || packet.data.len() > MAX_FRAME - 1024
        {
            return Err(Error::Protocol(
                "expected a complete PyroWave video keyframe".into(),
            ));
        }
        Ok(ColorParams::from_stream(&validate_frame(
            &packet.data,
            &self.format,
        )?))
    }
    pub fn create_texture(&self, format: wgpu::TextureFormat) -> Result<wgpu::Texture> {
        self.decoder.create_texture(format).map_err(backend_error)
    }
    /// Records decoding without image readback. Caller submits the command encoder
    /// on the context's queue before recording the next frame, then orders rendering
    /// and texture reuse after that submission. Target must use the same device.
    pub fn record_to_texture(
        &mut self,
        packet: &MediaPacket,
        target: &wgpu::TextureView,
        commands: &mut wgpu::CommandEncoder,
    ) -> Result<()> {
        let color = self.color(packet)?;
        self.decoder
            .record_rgb_to_texture(&packet.data, &color, target, commands)
            .map_err(protocol_error)
    }
}
impl VideoDecoder for EmberWaveDecoder {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        let color = self.color(packet)?;
        let frame = self
            .decoder
            .decode_rgb(&packet.data, &color)
            .map_err(backend_error)?;
        Ok(vec![DecodedVideoFrame {
            timestamp_us: packet.timestamp_us,
            width: frame.width,
            height: frame.height,
            rgb24: frame.data,
        }])
    }
}
fn backend_error(error: impl std::fmt::Display) -> Error {
    Error::Backend(error.to_string())
}
