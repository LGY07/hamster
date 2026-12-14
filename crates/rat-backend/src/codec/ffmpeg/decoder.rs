use super::*;
use crate::{
    codec::{DecodedVideoFrame, VideoDecoder},
    protocol::{MediaPacket, Track},
};

pub struct FfmpegDecoder<C: FfmpegVideoCodec> {
    format: VideoFormat,
    decoder: av::decoder::Video,
    hardware: bool,
    name: String,
    policy: FfmpegAcceleration,
    started: bool,
    drained: bool,
    rgb: av::frame::Video,
    codec: PhantomData<C>,
}
impl<C: FfmpegVideoCodec> FfmpegDecoder<C> {
    pub fn new(format: VideoFormat, policy: FfmpegAcceleration) -> Result<Self> {
        validate::<C>(&format)?;
        let (decoder, hardware) = Self::open(&format, policy)?;
        let name = decoder
            .codec()
            .map(|c| c.name().to_owned())
            .unwrap_or_else(|| "unknown".into());
        #[cfg(feature = "tracing")]
        tracing::info!(decoder = name, hardware, "FFmpeg decoder ready");
        let rgb = image(av::format::Pixel::RGB24, format.width, format.height)?;
        Ok(Self {
            format,
            decoder,
            hardware,
            name,
            policy,
            started: false,
            drained: false,
            rgb,
            codec: PhantomData,
        })
    }
    fn open(
        format: &VideoFormat,
        policy: FfmpegAcceleration,
    ) -> Result<(av::decoder::Video, bool)> {
        let codec = av::decoder::find(C::ID)
            .ok_or_else(|| Error::Unsupported("FFmpeg video decoder unavailable".into()))?;
        if policy != FfmpegAcceleration::Software {
            let mut failures = Vec::new();
            // find(id) may choose libdav1d/libaom, which expose no hardware configs.
            // Probe native decoders explicitly before the software default.
            for &name in C::HARDWARE_DECODERS {
                let Some(candidate) = av::decoder::find_by_name(name) else {
                    continue;
                };
                match hardware::decoder_context(candidate, format) {
                    Ok(context) => return Ok((context, true)),
                    Err(error) => failures.push(format!("{name}: {error}")),
                }
            }
            if policy == FfmpegAcceleration::HardwareOnly {
                return Err(Error::Backend(format!(
                    "no usable FFmpeg hardware decoder: {}",
                    failures.join("; ")
                )));
            }
        }
        let mut context = av::codec::Context::new_with_codec(codec).decoder();
        context.set_packet_time_base((1, 1_000_000));
        hardware::limit_dimensions(&mut context, format);
        Ok((context.video().map_err(backend_error)?, false))
    }
    /// Whether a hardware device is selected. Auto may switch to software on the first packet.
    pub fn is_hardware(&self) -> bool {
        self.hardware
    }
    pub fn implementation(&self) -> &str {
        &self.name
    }
    fn receive(&mut self) -> Result<Vec<DecodedVideoFrame>> {
        let mut frames = Vec::new();
        loop {
            let mut frame = av::frame::Video::empty();
            match self.decoder.receive_frame(&mut frame) {
                Ok(()) => {
                    if frame.width() != self.format.width || frame.height() != self.format.height {
                        return Err(Error::Protocol(
                            "decoded video dimensions differ from negotiation".into(),
                        ));
                    }
                    let timestamp_us = output_timestamp(frame.pts())?;
                    let downloaded = hardware::download_if_needed(&frame)?;
                    convert(downloaded.as_ref().unwrap_or(&frame), &mut self.rgb)?;
                    let row_bytes = self.format.width as usize * 3;
                    let mut rgb24 = Vec::with_capacity(row_bytes * self.format.height as usize);
                    for row in self
                        .rgb
                        .data(0)
                        .chunks_exact(self.rgb.stride(0))
                        .take(self.format.height as usize)
                    {
                        rgb24.extend_from_slice(&row[..row_bytes]);
                    }
                    frames.push(DecodedVideoFrame {
                        timestamp_us,
                        width: self.format.width,
                        height: self.format.height,
                        rgb24,
                    });
                }
                Err(error) if is_again(error) || error == av::Error::Eof => break,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Ok(frames)
    }
}
impl<C: FfmpegVideoCodec> VideoDecoder for FfmpegDecoder<C> {
    const CODEC: VideoCodec = C::CODEC;
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        if self.drained {
            return Err(Error::Backend("decoder already flushed".into()));
        }
        if packet.track != Track::Video {
            return Err(Error::Protocol("expected video access unit".into()));
        }
        check_size(packet.data.len())?;
        let pts = timestamp(packet.timestamp_us)?;
        let mut native = av::Packet::copy(&packet.data);
        native.set_pts(Some(pts));
        native.set_dts(Some(pts));
        let result = self
            .decoder
            .send_packet(&native)
            .map_err(backend_error)
            .and_then(|_| self.receive());
        let result = match result {
            Err(_) if self.hardware && !self.started && self.policy == FfmpegAcceleration::Auto => {
                self.decoder = Self::open(&self.format, FfmpegAcceleration::Software)?.0;
                self.hardware = false;
                self.name = self
                    .decoder
                    .codec()
                    .map(|c| c.name().to_owned())
                    .unwrap_or_else(|| "unknown".into());
                #[cfg(feature = "tracing")]
                tracing::debug!("FFmpeg first-packet hardware decode failed; using software");
                self.decoder.send_packet(&native).map_err(backend_error)?;
                self.receive()
            }
            other => other,
        }?;
        // Once packets are accepted, keep the context: retrying later would lose reference frames.
        self.started = true;
        Ok(result)
    }
    fn flush(&mut self) -> Result<Vec<DecodedVideoFrame>> {
        if self.drained {
            return Ok(Vec::new());
        }
        self.decoder.send_eof().map_err(backend_error)?;
        self.drained = true;
        self.receive()
    }
}
