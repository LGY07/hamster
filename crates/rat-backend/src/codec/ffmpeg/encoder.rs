use super::*;
use crate::codec::{RawVideoFrame, VideoEncoder};
use crate::protocol::{MediaPacket, Track};

pub struct FfmpegEncoder<C: FfmpegVideoCodec> {
    format: VideoFormat,
    encoder: av::encoder::video::Encoder,
    name: String,
    hardware: bool,
    rgb: av::frame::Video,
    yuv: av::frame::Video,
    force_keyframe: bool,
    drained: bool,
    codec: PhantomData<C>,
}
impl<C: FfmpegVideoCodec> FfmpegEncoder<C> {
    pub fn new(format: VideoFormat, policy: FfmpegAcceleration) -> Result<Self> {
        Self::initialize(format, policy, |_, _| Ok(true))
    }
    #[cfg(all(windows, feature = "windows-gpu"))]
    pub fn on_gpu(
        format: VideoFormat,
        policy: FfmpegAcceleration,
        gpu: &crate::windows_gpu::WindowsGpu,
    ) -> Result<Self> {
        if policy == FfmpegAcceleration::Software {
            return Self::new(format, policy);
        }
        let preferred = Self::initialize(
            format.clone(),
            FfmpegAcceleration::HardwareOnly,
            |context, name| {
                if !gpu.supports_encoder(name) {
                    return Ok(false);
                }
                hardware::pin_encoder(context, name, gpu)?;
                Ok(true)
            },
        );
        let (encoder, same_capture_gpu) = match preferred {
            Ok(encoder) => (encoder, true),
            Err(preferred_error) => {
                #[cfg(feature = "tracing")]
                tracing::warn!(%preferred_error, gpu = gpu.name(), "preferred capture GPU cannot encode; trying other hardware before software");
                if let Ok(others) = crate::windows_gpu::WindowsGpu::enumerate() {
                    for other in others
                        .into_iter()
                        .filter(|other| other.luid() != gpu.luid())
                    {
                        if let Ok(encoder) = Self::initialize(
                            format.clone(),
                            FfmpegAcceleration::HardwareOnly,
                            |context, name| {
                                if !other.supports_encoder(name) {
                                    return Ok(false);
                                }
                                hardware::pin_encoder(context, name, &other)?;
                                Ok(true)
                            },
                        ) {
                            #[cfg(feature = "tracing")]
                            tracing::info!(
                                encoder = encoder.implementation(),
                                gpu = other.name(),
                                luid = format_args!("{:016x}", other.luid()),
                                "FFmpeg fallback GPU selected"
                            );
                            return Ok(encoder);
                        }
                    }
                }
                // Preserve generic FFmpeg discovery for implementations outside D3D11 binding.
                let fallback = Self::new(format, policy).map_err(|error| {
                    Error::Backend(format!(
                        "preferred GPU: {preferred_error}; fallback: {error}"
                    ))
                })?;
                (fallback, false)
            }
        };
        #[cfg(not(feature = "tracing"))]
        let _ = same_capture_gpu;
        #[cfg(feature = "tracing")]
        tracing::info!(
            encoder = encoder.implementation(),
            hardware = encoder.is_hardware(),
            preferred_gpu = gpu.name(),
            same_capture_gpu,
            luid = format_args!("{:016x}", gpu.luid()),
            "FFmpeg preferred GPU encoding selection complete"
        );
        Ok(encoder)
    }
    fn initialize(
        format: VideoFormat,
        policy: FfmpegAcceleration,
        bind: impl Fn(&mut av::encoder::video::Video, &str) -> Result<bool>,
    ) -> Result<Self> {
        validate::<C>(&format)?;
        let mut failures = Vec::new();
        let mut opened = None;
        if policy != FfmpegAcceleration::Software {
            for &name in C::HARDWARE_ENCODERS {
                match Self::open(&format, name, true, &bind) {
                    Ok(context) => {
                        opened = Some((context, name, true));
                        break;
                    }
                    Err(error) => {
                        #[cfg(feature = "tracing")]
                        tracing::debug!(encoder = name, error = %error, "FFmpeg encoder candidate unavailable");
                        failures.push(format!("{name}: {error}"));
                    }
                }
            }
        }
        if opened.is_none() && policy != FfmpegAcceleration::HardwareOnly {
            for &name in C::SOFTWARE_ENCODERS {
                match Self::open(&format, name, false, &bind) {
                    Ok(context) => {
                        opened = Some((context, name, false));
                        break;
                    }
                    Err(error) => {
                        failures.push(format!("{name}: {error}"));
                    }
                }
            }
        }
        let (encoder, name, hardware) = opened.ok_or_else(|| {
            Error::Backend(format!("no usable FFmpeg encoder: {}", failures.join("; ")))
        })?;
        #[cfg(feature = "tracing")]
        tracing::info!(encoder = name, hardware, "FFmpeg encoder ready");
        let rgb = image(av::format::Pixel::RGB24, format.width, format.height)?;
        let yuv = image(
            if hardware {
                av::format::Pixel::NV12
            } else {
                av::format::Pixel::YUV420P
            },
            format.width,
            format.height,
        )?;
        Ok(Self {
            format,
            encoder,
            name: name.into(),
            hardware,
            rgb,
            yuv,
            force_keyframe: true,
            drained: false,
            codec: PhantomData,
        })
    }
    fn open(
        format: &VideoFormat,
        name: &str,
        hardware: bool,
        bind: &impl Fn(&mut av::encoder::video::Video, &str) -> Result<bool>,
    ) -> Result<av::encoder::video::Encoder> {
        let codec = av::encoder::find_by_name(name)
            .ok_or_else(|| Error::Unsupported("encoder not built into FFmpeg".into()))?;
        if codec.id() != C::ID {
            return Err(Error::Config(
                "encoder candidate has a different codec ID".into(),
            ));
        }
        let mut context = av::codec::Context::new_with_codec(codec)
            .encoder()
            .video()
            .map_err(backend_error)?;
        if hardware && !bind(&mut context, name)? {
            return Err(Error::Unsupported(
                "encoder belongs to a different GPU".into(),
            ));
        }
        context.set_width(format.width);
        context.set_height(format.height);
        context.set_time_base((1, 1_000_000));
        context.set_frame_rate(Some((format.fps as i32, 1)));
        context.set_bit_rate(format.bitrate_kbps as usize * 1000);
        context.set_gop(format.fps);
        context.set_max_b_frames(0);
        context.set_format(if hardware {
            av::format::Pixel::NV12
        } else {
            av::format::Pixel::YUV420P
        });
        let mut options = av::Dictionary::new();
        if name.ends_with("nvenc") {
            // Keep bursts near one frame of the negotiated bitrate. The transport paces
            // at that same rate; a large VBR keyframe otherwise stalls subsequent media.
            let bitrate = format.bitrate_kbps as usize * 1000;
            context.set_max_bit_rate(bitrate);
            options.set(
                "bufsize",
                &(bitrate / format.fps as usize).max(1).to_string(),
            );
            options.set("rc", "cbr");
            options.set("rc-lookahead", "0");
            options.set("preset", "p1");
            options.set("tune", "ull");
            options.set("zerolatency", "1");
            options.set("delay", "0");
            options.set("forced-idr", "1");
        } else if name.ends_with("qsv") {
            options.set("preset", "veryfast");
            options.set("async_depth", "1");
        } else if name.ends_with("amf") {
            options.set("usage", "ultralowlatency");
        } else if name == "libx265" {
            options.set("preset", "ultrafast");
            options.set("tune", "zerolatency");
            options.set("x265-params", "log-level=error:repeat-headers=1:scenecut=0");
        } else if name == "libsvtav1" {
            options.set("preset", "12");
            options.set("svtav1-params", "pred-struct=1:lookahead=0:rc=2");
        } else if name == "libaom-av1" {
            options.set("usage", "realtime");
            options.set("cpu-used", "8");
            options.set("lag-in-frames", "0");
        } else if name == "librav1e" {
            options.set("speed", "10");
            options.set("rav1e-params", "low_latency=true");
        }
        if name.ends_with("vaapi") {
            hardware::encoder_frames(&mut context, codec, format)?;
        }
        context.open_as_with(codec, options).map_err(backend_error)
    }
    pub fn implementation(&self) -> &str {
        &self.name
    }
    pub fn is_hardware(&self) -> bool {
        self.hardware
    }
    fn receive(&mut self) -> Result<rat_core::codec::MediaPackets> {
        let mut packets = rat_core::codec::MediaPackets::new();
        loop {
            let mut packet = av::Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    check_size(packet.size())?;
                    packets.push(MediaPacket {
                        track: Track::Video,
                        timestamp_us: output_timestamp(packet.pts())?,
                        keyframe: packet.is_key(),
                        data: packet
                            .data()
                            .ok_or_else(|| Error::Backend("FFmpeg packet data missing".into()))?
                            .to_vec()
                            .into(),
                    });
                }
                Err(error) if is_again(error) || error == av::Error::Eof => break,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Ok(packets)
    }
}
impl<C: FfmpegVideoCodec> VideoEncoder for FfmpegEncoder<C> {
    const CODEC: VideoCodec = C::CODEC;
    fn format(&self) -> &VideoFormat {
        &self.format
    }
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<bool> {
        if !(64..=500_000).contains(&bitrate_kbps) {
            return Err(Error::Config("invalid video bitrate".into()));
        }
        // These FFmpeg wrappers inspect AVCodecContext rate changes between frames.
        // Do not claim runtime reconfiguration for unverified codec implementations.
        if !self.name.ends_with("nvenc") && !self.name.ends_with("qsv") {
            return Ok(false);
        }
        self.encoder.set_bit_rate(bitrate_kbps as usize * 1000);
        self.encoder.set_max_bit_rate(bitrate_kbps as usize * 1000);
        self.format.bitrate_kbps = bitrate_kbps;
        Ok(true)
    }
    fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<rat_core::codec::MediaPackets> {
        if self.drained {
            return Err(Error::Backend("encoder already flushed".into()));
        }
        if frame.rgb24.len() != self.format.width as usize * self.format.height as usize * 3 {
            return Err(Error::Config("RGB24 frame size mismatch".into()));
        }
        let pts = timestamp(frame.timestamp_us)?;
        writable(&mut self.rgb)?;
        let stride = self.rgb.stride(0);
        for (source, target) in frame
            .rgb24
            .chunks_exact(self.format.width as usize * 3)
            .zip(self.rgb.data_mut(0).chunks_exact_mut(stride))
        {
            target[..source.len()].copy_from_slice(source);
        }
        convert(&self.rgb, &mut self.yuv)?;
        self.yuv.set_pts(Some(pts));
        self.yuv.set_kind(if self.force_keyframe {
            av::picture::Type::I
        } else {
            av::picture::Type::None
        });
        let hardware_frame = hardware::upload_if_needed(&mut self.encoder, &self.yuv)?;
        self.encoder
            .send_frame(hardware_frame.as_ref().unwrap_or(&self.yuv))
            .map_err(backend_error)?;
        self.force_keyframe = false;
        self.receive()
    }
    fn request_keyframe(&mut self) -> Result<()> {
        self.force_keyframe = true;
        Ok(())
    }
    fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
        if self.drained {
            return Ok(rat_core::codec::MediaPackets::new());
        }
        self.encoder.send_eof().map_err(backend_error)?;
        self.drained = true;
        self.receive()
    }
}
