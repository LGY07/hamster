//! In-process capture decoding and pixel conversion using the workspace FFmpeg libraries.
use crate::{Error, Result};
use ffmpeg_next as av;
use rat_core::protocol::VideoFormat;

fn backend_error(error: av::Error) -> Error {
    Error::Backend(format!("FFmpeg capture conversion failed: {error}"))
}

/// Copy active pixels row by row: FFmpeg frames may have padded lines.
pub(super) fn rgb24(source: &av::frame::Video, format: &VideoFormat) -> Result<Vec<u8>> {
    let mut target = av::frame::Video::empty();
    av::software::scaling::Context::get(
        source.format(),
        source.width(),
        source.height(),
        av::format::Pixel::RGB24,
        format.width,
        format.height,
        av::software::scaling::Flags::BILINEAR,
    )
    .and_then(|mut scaler| scaler.run(source, &mut target))
    .map_err(backend_error)?;
    let row_bytes = (format.width as usize) * 3;
    let mut pixels = Vec::with_capacity(row_bytes * (format.height as usize));
    for row in target
        .data(0)
        .chunks_exact(target.stride(0))
        .take(format.height as usize)
    {
        pixels.extend_from_slice(&row[..row_bytes]);
    }
    Ok(pixels)
}

#[cfg(test)]
pub(super) fn ppm(image: &[u8], format: &VideoFormat) -> Result<Vec<u8>> {
    av::init().map_err(backend_error)?;
    let codec = av::decoder::find(av::codec::Id::PPM)
        .ok_or_else(|| Error::Backend("FFmpeg PPM decoder is unavailable".into()))?;
    let mut decoder = av::codec::Context::new_with_codec(codec)
        .decoder()
        .video()
        .map_err(backend_error)?;
    decoder
        .send_packet(&av::Packet::copy(image))
        .map_err(backend_error)?;
    let mut frame = av::frame::Video::empty();
    decoder.receive_frame(&mut frame).map_err(backend_error)?;
    rgb24(&frame, format)
}

#[cfg(any(all(target_os = "linux", feature = "wayland"), test))]
pub(super) fn packed_frame(
    bytes: &[u8],
    width: u32,
    height: u32,
    stride: i32,
    pixel: av::format::Pixel,
) -> Result<av::frame::Video> {
    if width == 0
        || height == 0
        || width > 16384
        || height > 16384
        || !matches!(pixel, av::format::Pixel::BGRA | av::format::Pixel::RGBA)
    {
        return Err(Error::Backend(
            "invalid capture dimensions or pixel format".into(),
        ));
    }
    let row = width as usize * 4;
    let stride = usize::try_from(stride)
        .map_err(|_| Error::Backend("negative capture stride unsupported".into()))?;
    let required = stride
        .checked_mul(height as usize - 1)
        .and_then(|v| v.checked_add(row))
        .ok_or_else(|| Error::Backend("capture plane size overflow".into()))?;
    if stride < row || bytes.len() < required {
        return Err(Error::Backend("capture plane is truncated".into()));
    }
    let mut frame = av::frame::Video::new(pixel, width, height);
    let target_stride = frame.stride(0);
    for y in 0..height as usize {
        frame.data_mut(0)[y * target_stride..y * target_stride + row]
            .copy_from_slice(&bytes[y * stride..y * stride + row]);
    }
    Ok(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapped_frames_handle_padding_and_reject_invalid_planes() {
        let bytes = [
            0, 0, 255, 255, 0, 255, 0, 255, 77, 77, 77, 77, 255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let frame = packed_frame(&bytes, 2, 2, 12, av::format::Pixel::BGRA).unwrap();
        let format = VideoFormat {
            width: 2,
            height: 2,
            fps: 30,
            codec: rat_core::config::VideoCodec::Hevc,
            bitrate_kbps: 8000,
        };
        assert_eq!(
            rgb24(&frame, &format).unwrap(),
            [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255]
        );
        assert!(packed_frame(&bytes[..19], 2, 2, 12, av::format::Pixel::BGRA).is_err());
        assert!(packed_frame(&bytes, 2, 2, -12, av::format::Pixel::BGRA).is_err());
        assert!(packed_frame(&bytes, 2, 2, 4, av::format::Pixel::BGRA).is_err());
    }

    #[test]
    fn ppm_conversion_preserves_color_and_removes_stride_padding() {
        let mut image = b"P6\n2 2\n255\n".to_vec();
        let pixels = [255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        image.extend_from_slice(&pixels);
        let format = VideoFormat {
            width: 2,
            height: 2,
            fps: 30,
            codec: rat_core::config::VideoCodec::Hevc,
            bitrate_kbps: 8000,
        };
        assert_eq!(ppm(&image, &format).unwrap(), pixels);
        assert!(ppm(b"invalid image", &format).is_err());
        let scaled = VideoFormat {
            width: 4,
            height: 4,
            ..format
        };
        assert_eq!(ppm(&image, &scaled).unwrap().len(), 4 * 4 * 3);
    }
}
