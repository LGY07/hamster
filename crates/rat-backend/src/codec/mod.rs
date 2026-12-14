//! Codec extension points and concrete implementations, composed through static dispatch.
pub use rat_core::codec::*;
#[cfg(any(feature = "emberwave", feature = "emberwave-cpu"))]
pub mod emberwave;
#[cfg(feature = "ffmpeg")]
mod ffmpeg;
#[cfg(feature = "pcm")]
mod pcm;

#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
pub use emberwave::{EmberWave, EmberWaveDecoder, EmberWaveEncoder};
#[cfg(feature = "emberwave-cpu")]
pub use emberwave::{
    EmberWaveCpu, EmberWaveCpuDecoder, EmberWaveCpuEncoder, PyroWave, PyroWaveBuilder,
    PyroWaveDecoder, PyroWaveEncoder,
};
#[cfg(feature = "ffmpeg")]
pub use ffmpeg::{Av1, FfmpegDecoder, FfmpegEncoder, FfmpegVideo, FfmpegVideoCodec, Hevc};
#[cfg(feature = "pcm")]
pub use pcm::{PcmS16, PcmS16Backend};

#[cfg(feature = "opus")]
mod opus;
#[cfg(feature = "opus")]
pub use opus::{OpusBackend, OpusDecoder, OpusEncoder};
