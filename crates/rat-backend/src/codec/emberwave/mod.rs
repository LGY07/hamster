//! PyroWave v1: one independent 4:4:4, BT.709 limited-range frame per access unit.
#[cfg(feature = "emberwave-cpu")]
mod cpu;
#[cfg(feature = "emberwave-cpu")]
mod selection;
#[cfg(feature = "emberwave-cpu")]
pub use selection::{PyroWave, PyroWaveBuilder, PyroWaveDecoder, PyroWaveEncoder};
#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
mod gpu;
use crate::{Error, Result, config::VideoCodec, protocol::VideoFormat};
#[cfg(feature = "emberwave-cpu")]
pub use cpu::{EmberWaveCpu, EmberWaveCpuDecoder, EmberWaveCpuEncoder};
use emberwave_core::{
    bitstream::{ChromaSubsampling, Header, SequenceHeader, consts::HEADER_BYTES},
    encode::Signalling,
};
#[cfg(feature = "emberwave")]
pub use emberwave_wgpu::{
    CallerQueueLock, GpuContext, GpuOptions, QueueTurns, TexturePicture, wgpu,
};
#[cfg(all(feature = "emberwave", not(target_arch = "wasm32")))]
pub use gpu::{EmberWave, EmberWaveDecoder, EmberWaveEncoder};
fn validate_format(format: &VideoFormat) -> Result<()> {
    format.validate()?;
    if format.codec != VideoCodec::PyroWave {
        return Err(Error::Config(
            "EmberWave requires the PyroWave codec".into(),
        ));
    }
    Ok(())
}
fn protocol_error(error: impl std::fmt::Display) -> Error {
    Error::Protocol(error.to_string())
}

// One access unit must contain exactly one header and its advertised blocks.
// Check before coefficient decoding, so concatenated frames cannot replace each other silently.
fn validate_frame(data: &[u8], format: &VideoFormat) -> Result<SequenceHeader> {
    let Header::StartOfFrame(stream) = Header::parse(data).map_err(protocol_error)? else {
        return Err(Error::Protocol(
            "PyroWave start-of-frame header missing".into(),
        ));
    };
    let expected = Signalling::default();
    if stream.width != format.width
        || stream.height != format.height
        || stream.chroma != ChromaSubsampling::Yuv444
        || stream.color_primaries != expected.color_primaries
        || stream.transfer_function != expected.transfer_function
        || stream.ycbcr_transform != expected.ycbcr_transform
        || stream.ycbcr_range != expected.ycbcr_range
        || stream.chroma_siting != expected.chroma_siting
    {
        return Err(Error::Protocol(
            "PyroWave dimensions or color format mismatch".into(),
        ));
    }
    let mut remaining = &data[HEADER_BYTES..];
    let mut blocks = 0;
    while !remaining.is_empty() {
        let Header::Block(block) = Header::parse(remaining).map_err(protocol_error)? else {
            return Err(Error::Protocol(
                "multiple PyroWave frames in one access unit".into(),
            ));
        };
        let length = block.payload_bytes();
        if block.sequence != stream.sequence || length < HEADER_BYTES || length > remaining.len() {
            return Err(Error::Protocol(
                "invalid PyroWave block sequence or length".into(),
            ));
        }
        blocks += 1;
        remaining = &remaining[length..];
    }
    if blocks != stream.total_blocks {
        return Err(Error::Protocol("PyroWave block count mismatch".into()));
    }
    Ok(stream)
}
