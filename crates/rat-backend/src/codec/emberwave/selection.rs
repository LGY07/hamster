#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
use super::{EmberWave, EmberWaveDecoder, EmberWaveEncoder, GpuContext, GpuOptions};
use super::{EmberWaveCpu, EmberWaveCpuDecoder, EmberWaveCpuEncoder, validate_format};
use crate::{
    Result,
    codec::{DecodedVideoFrame, RawVideoFrame, VideoCodecBackend, VideoDecoder, VideoEncoder},
    config::{PyroWaveAcceleration, VideoCodec},
    protocol::{MediaPacket, VideoFormat},
};

/// Selects GPU/CPU according to policy, falling back only during initialization.
#[derive(Clone)]
pub struct PyroWave {
    policy: PyroWaveAcceleration,
    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    gpu: Option<EmberWave>,
}

/// Configures acceleration before asynchronous GPU initialization.
#[derive(Debug, Clone, Copy, Default)]
pub struct PyroWaveBuilder {
    acceleration: PyroWaveAcceleration,
    #[cfg(all(windows, feature = "windows-gpu", feature = "emberwave"))]
    gpu_luid: Option<u64>,
}
impl PyroWaveBuilder {
    /// Prefer the Windows adapter used for capture, then automatic GPU selection.
    /// Auto may finally use CPU; HardwareOnly never uses CPU.
    #[cfg(all(windows, feature = "windows-gpu", feature = "emberwave"))]
    pub fn hardware_gpu(mut self, gpu: &crate::windows_gpu::WindowsGpu) -> Self {
        self.gpu_luid = Some(gpu.luid());
        self
    }
    /// Auto prefers GPU; HardwareOnly forbids CPU fallback; Software skips GPU.
    pub fn acceleration(mut self, policy: PyroWaveAcceleration) -> Self {
        self.acceleration = policy;
        self
    }

    pub async fn build(self) -> Result<PyroWave> {
        #[cfg(all(windows, feature = "windows-gpu", feature = "emberwave"))]
        if let Some(luid) = self.gpu_luid {
            if self.acceleration == PyroWaveAcceleration::Software {
                return Ok(PyroWave::cpu(self.acceleration));
            }
            let gpu = match crate::windows_gpu::WindowsGpu::from_luid(luid) {
                Ok(gpu) => gpu
                    .pyro_context()
                    .await
                    .map(|context| EmberWave::new(std::sync::Arc::new(context))),
                Err(error) => Err(error),
            };
            return match gpu {
                Ok(gpu) => PyroWave::from_gpu_result(self.acceleration, Ok(gpu)),
                Err(error) => {
                    #[cfg(feature = "tracing")]
                    tracing::warn!(%error, "preferred PyroWave GPU unavailable; trying automatic hardware selection");
                    let _ = error;
                    if let Ok(others) = crate::windows_gpu::WindowsGpu::enumerate() {
                        for other in others.into_iter().filter(|other| other.luid() != luid) {
                            if let Ok(context) = other.pyro_context().await {
                                return PyroWave::from_gpu_result(
                                    self.acceleration,
                                    Ok(EmberWave::new(std::sync::Arc::new(context))),
                                );
                            }
                        }
                    }
                    PyroWave::initialize(self.acceleration).await
                }
            };
        }
        PyroWave::initialize(self.acceleration).await
    }
}
impl PyroWave {
    pub fn builder() -> PyroWaveBuilder {
        PyroWaveBuilder::default()
    }

    /// The requested policy, independent of the actual device selected.
    pub fn acceleration(&self) -> PyroWaveAcceleration {
        self.policy
    }

    /// Selected factory adapter; individual codecs may still fall back in Auto mode.
    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    pub fn adapter_info(&self) -> Option<super::wgpu::AdapterInfo> {
        self.gpu.as_ref().map(|gpu| gpu.context().adapter_info())
    }

    /// Whether construction selected a GPU device. In Auto mode, individual codec
    /// creation may still fall back; query the encoder/decoder for its actual backend.
    pub fn is_hardware(&self) -> bool {
        #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
        {
            self.gpu.is_some()
        }
        #[cfg(not(all(feature = "emberwave", not(target_arch = "wasm32"))))]
        {
            false
        }
    }

    /// Constructs a backend with the default Auto policy.
    pub async fn new() -> Result<Self> {
        Self::builder().build().await
    }

    async fn initialize(policy: PyroWaveAcceleration) -> Result<Self> {
        if policy == PyroWaveAcceleration::Software {
            return Ok(Self::cpu(policy));
        }
        #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
        {
            let gpu = GpuContext::new_async(&GpuOptions::default())
                .await
                .map_err(|error| crate::Error::Backend(error.to_string()))
                .and_then(|context| {
                    if context.adapter_info().device_type == super::wgpu::DeviceType::Cpu {
                        return Err(crate::Error::Unsupported(
                            "PyroWave adapter uses software rendering".into(),
                        ));
                    }
                    Ok(EmberWave::new(std::sync::Arc::new(context)))
                });
            Self::from_gpu_result(policy, gpu)
        }
        #[cfg(not(all(feature = "emberwave", not(target_arch = "wasm32"))))]
        {
            if policy == PyroWaveAcceleration::HardwareOnly {
                return Err(crate::Error::Unsupported(
                    "PyroWave GPU backend is not enabled on this target".into(),
                ));
            }
            Ok(Self::cpu(policy))
        }
    }

    fn cpu(policy: PyroWaveAcceleration) -> Self {
        Self {
            policy,
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            gpu: None,
        }
    }

    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    fn from_gpu_result(policy: PyroWaveAcceleration, gpu: Result<EmberWave>) -> Result<Self> {
        match gpu {
            Ok(gpu) => Ok(Self {
                policy,
                gpu: Some(gpu),
            }),
            Err(error) if policy == PyroWaveAcceleration::Auto => {
                #[cfg(feature = "tracing")]
                tracing::warn!(%error, "PyroWave GPU initialization failed; using CPU");
                let _ = error;
                Ok(Self::cpu(policy))
            }
            Err(error) => Err(error),
        }
    }
}

impl VideoCodecBackend for PyroWave {
    type Encoder = PyroWaveEncoder;
    type Decoder = PyroWaveDecoder;
    const CODEC: VideoCodec = VideoCodec::PyroWave;

    fn create_encoder(&self, format: VideoFormat) -> Result<Self::Encoder> {
        validate_format(&format)?;
        #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
        if let Some(gpu) = &self.gpu {
            match gpu.create_encoder(format.clone()) {
                Ok(encoder) => return Ok(PyroWaveEncoder(Encoder::Gpu(Box::new(encoder)))),
                Err(error) if self.policy == PyroWaveAcceleration::Auto => {
                    #[cfg(feature = "tracing")]
                    tracing::warn!(%error, "PyroWave GPU encoder initialization failed; using CPU");
                    let _ = error;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(PyroWaveEncoder(Encoder::Cpu(Box::new(
            EmberWaveCpu.create_encoder(format)?,
        ))))
    }

    fn create_decoder(&self, format: VideoFormat) -> Result<Self::Decoder> {
        validate_format(&format)?;
        #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
        if let Some(gpu) = &self.gpu {
            match gpu.create_decoder(format.clone()) {
                Ok(decoder) => return Ok(PyroWaveDecoder(Decoder::Gpu(Box::new(decoder)))),
                Err(error) if self.policy == PyroWaveAcceleration::Auto => {
                    #[cfg(feature = "tracing")]
                    tracing::warn!(%error, "PyroWave GPU decoder initialization failed; using CPU");
                    let _ = error;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(PyroWaveDecoder(Decoder::Cpu(Box::new(
            EmberWaveCpu.create_decoder(format)?,
        ))))
    }
}

enum Encoder {
    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    Gpu(Box<EmberWaveEncoder>),
    Cpu(Box<EmberWaveCpuEncoder>),
}
enum Decoder {
    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    Gpu(Box<EmberWaveDecoder>),
    Cpu(Box<EmberWaveCpuDecoder>),
}
pub struct PyroWaveEncoder(Encoder);
pub struct PyroWaveDecoder(Decoder);
impl PyroWaveEncoder {
    /// Actual codec adapter, or None when this codec uses the CPU.
    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    pub fn adapter_info(&self) -> Option<&super::wgpu::AdapterInfo> {
        match &self.0 {
            Encoder::Gpu(codec) => Some(codec.adapter_info()),
            Encoder::Cpu(_) => None,
        }
    }
    pub fn is_hardware(&self) -> bool {
        match &self.0 {
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            Encoder::Gpu(_) => true,
            Encoder::Cpu(_) => false,
        }
    }
}
impl VideoEncoder for PyroWaveEncoder {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn format(&self) -> &VideoFormat {
        match &self.0 {
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            Encoder::Gpu(encoder) => encoder.format(),
            Encoder::Cpu(encoder) => encoder.format(),
        }
    }
    fn encode(&mut self, frame: RawVideoFrame<'_>) -> Result<rat_core::codec::MediaPackets> {
        match &mut self.0 {
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            Encoder::Gpu(encoder) => encoder.encode(frame),
            Encoder::Cpu(encoder) => encoder.encode(frame),
        }
    }
    fn set_bitrate(&mut self, bitrate_kbps: u32) -> Result<bool> {
        match &mut self.0 {
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            Encoder::Gpu(encoder) => encoder.set_bitrate(bitrate_kbps),
            Encoder::Cpu(encoder) => encoder.set_bitrate(bitrate_kbps),
        }
    }
    fn request_keyframe(&mut self) -> Result<()> {
        Ok(())
    }
    fn flush(&mut self) -> Result<rat_core::codec::MediaPackets> {
        Ok(rat_core::codec::MediaPackets::new())
    }
}
impl PyroWaveDecoder {
    /// Actual codec adapter, or None when this codec uses the CPU.
    #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
    pub fn adapter_info(&self) -> Option<&super::wgpu::AdapterInfo> {
        match &self.0 {
            Decoder::Gpu(codec) => Some(codec.adapter_info()),
            Decoder::Cpu(_) => None,
        }
    }
    pub fn is_hardware(&self) -> bool {
        match &self.0 {
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            Decoder::Gpu(_) => true,
            Decoder::Cpu(_) => false,
        }
    }
}
impl VideoDecoder for PyroWaveDecoder {
    const CODEC: VideoCodec = VideoCodec::PyroWave;
    fn decode(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        match &mut self.0 {
            #[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
            Decoder::Gpu(decoder) => decoder.decode(packet),
            Decoder::Cpu(decoder) => decoder.decode(packet),
        }
    }
}

#[cfg(all(test, feature = "emberwave", not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn gpu_initialization_failure_only_falls_back_in_auto_mode() {
        let unavailable = || Err(crate::Error::Backend("GPU unavailable".into()));
        let backend = PyroWave::from_gpu_result(PyroWaveAcceleration::Auto, unavailable()).unwrap();
        assert_eq!(backend.acceleration(), PyroWaveAcceleration::Auto);
        assert!(!backend.is_hardware());
        let format = VideoFormat {
            codec: VideoCodec::PyroWave,
            width: 64,
            height: 64,
            fps: 60,
            bitrate_kbps: 4000,
        };
        assert!(
            !backend
                .create_encoder(format.clone())
                .unwrap()
                .is_hardware()
        );
        assert!(!backend.create_decoder(format).unwrap().is_hardware());
        assert!(
            PyroWave::from_gpu_result(PyroWaveAcceleration::HardwareOnly, unavailable()).is_err()
        );
    }
}
