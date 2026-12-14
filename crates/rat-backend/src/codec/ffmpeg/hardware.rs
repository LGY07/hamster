//! Small FFI boundary for FFmpeg hardware devices/frames. All references are owned
//! by AVCodecContext/AVFrame or temporary RAII buffers; no application raw handles.
use super::*;
use av::ffi;
use std::ptr;
struct Buffer(*mut ffi::AVBufferRef);
impl Buffer {
    fn checked(raw: *mut ffi::AVBufferRef) -> Result<Self> {
        if raw.is_null() {
            Err(Error::Backend("FFmpeg buffer allocation failed".into()))
        } else {
            Ok(Self(raw))
        }
    }
    fn reference(&self) -> Result<*mut ffi::AVBufferRef> {
        // SAFETY: self owns a live AVBufferRef until this function returns.
        let reference = Self::checked(unsafe { ffi::av_buffer_ref(self.0) })?;
        let raw = reference.0;
        std::mem::forget(reference);
        Ok(raw)
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the buffer is owned, and unref nulls it; never used after drop.
        unsafe { ffi::av_buffer_unref(&mut self.0) };
    }
}
fn status(code: i32) -> Result<()> {
    if code < 0 {
        Err(backend_error(av::Error::from(code)))
    } else {
        Ok(())
    }
}
/// Supply an explicit D3D11 device instead of allowing FFmpeg to choose a default GPU.
#[cfg(all(windows, feature = "windows-gpu"))]
pub(super) fn pin_encoder(
    context: &mut av::encoder::video::Video,
    name: &str,
    gpu: &crate::windows_gpu::WindowsGpu,
) -> Result<()> {
    use windows::{
        Win32::{
            Foundation::HMODULE,
            Graphics::{Direct3D::D3D_DRIVER_TYPE_UNKNOWN, Direct3D11::*},
        },
        core::Interface,
    };
    let adapter = gpu.adapter()?;
    let mut device = None;
    // SAFETY: Adapter was resolved by LUID; all outputs are owned references. FFmpeg's
    // public AVD3D11VADeviceContext begins with ID3D11Device*. Transfer one owned COM
    // reference into that field; AVHWDeviceContext releases it on every exit path.
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(backend_error)?;
        let device = device.ok_or_else(|| Error::Backend("D3D11 device missing".into()))?;
        let immediate = device.GetImmediateContext().map_err(backend_error)?;
        let _previous_protection = immediate
            .cast::<ID3D11Multithread>()
            .map_err(backend_error)?
            .SetMultithreadProtected(true);
        let d3d = Buffer::checked(ffi::av_hwdevice_ctx_alloc(
            ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
        ))?;
        let descriptor = (*d3d.0).data.cast::<ffi::AVHWDeviceContext>();
        let device_field = (*descriptor).hwctx.cast::<*mut std::ffi::c_void>();
        if device_field.is_null() {
            return Err(Error::Backend("FFmpeg D3D11 context missing".into()));
        }
        *device_field = device.into_raw();
        status(ffi::av_hwdevice_ctx_init(d3d.0))?;
        if name.ends_with("qsv") {
            let mut derived = ptr::null_mut();
            let code = ffi::av_hwdevice_ctx_create_derived(
                &mut derived,
                ffi::AVHWDeviceType::AV_HWDEVICE_TYPE_QSV,
                d3d.0,
                0,
            );
            let derived = Buffer(derived);
            status(code)?;
            (*context.as_mut_ptr()).hw_device_ctx = derived.reference()?;
        } else {
            (*context.as_mut_ptr()).hw_device_ctx = d3d.reference()?;
        }
    }
    Ok(())
}
fn device(kind: ffi::AVHWDeviceType) -> Result<Buffer> {
    let mut raw = ptr::null_mut();
    // SAFETY: output points to initialized storage; null device selects FFmpeg's default.
    let code =
        unsafe { ffi::av_hwdevice_ctx_create(&mut raw, kind, ptr::null(), ptr::null_mut(), 0) };
    if code < 0 {
        // FFmpeg normally leaves null on failure; release any partial reference too.
        if !raw.is_null() {
            drop(Buffer(raw));
        }
        return Err(backend_error(av::Error::from(code)));
    }
    Buffer::checked(raw)
}
pub(super) fn limit_dimensions(context: &mut av::codec::Context, format: &VideoFormat) {
    // SAFETY: context is exclusively borrowed, unopened; limit before parsing any stream.
    unsafe {
        (*context.as_mut_ptr()).max_pixels = i64::from(format.width) * i64::from(format.height);
    }
}
// FFmpeg calls this synchronously while the exclusively owned codec context is live.
// Return only the selected device's pixel format; never silently select software.
unsafe extern "C" fn select_format(
    context: *mut ffi::AVCodecContext,
    formats: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    // SAFETY: FFmpeg guarantees valid context and a NONE-terminated format array.
    unsafe {
        if context.is_null() || formats.is_null() || (*context).hw_device_ctx.is_null() {
            return ffi::AVPixelFormat::AV_PIX_FMT_NONE;
        }
        let device = (*(*context).hw_device_ctx)
            .data
            .cast::<ffi::AVHWDeviceContext>();
        let mut index = 0;
        loop {
            let config = ffi::avcodec_get_hw_config((*context).codec, index);
            if config.is_null() {
                break;
            }
            if (*config).device_type == (*device).type_ {
                let mut candidate = formats;
                while *candidate != ffi::AVPixelFormat::AV_PIX_FMT_NONE {
                    if *candidate == (*config).pix_fmt {
                        return *candidate;
                    }
                    candidate = candidate.add(1);
                }
            }
            index += 1;
        }
        ffi::AVPixelFormat::AV_PIX_FMT_NONE
    }
}
pub(super) fn decoder_context(
    codec: av::Codec,
    format: &VideoFormat,
) -> Result<av::decoder::Video> {
    let mut failures = Vec::new();
    let mut index = 0;
    loop {
        // SAFETY: codec points to a static FFmpeg codec descriptor; index is nonnegative.
        let raw = unsafe { ffi::avcodec_get_hw_config(codec.as_ptr(), index) };
        if raw.is_null() {
            break;
        }
        index += 1;
        // SAFETY: raw remains valid for the static codec's lifetime.
        let config = unsafe { &*raw };
        if config.methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX as i32 == 0 {
            continue;
        }
        let result = (|| {
            let device = device(config.device_type)?;
            let mut context = av::codec::Context::new_with_codec(codec);
            limit_dimensions(&mut context, format);
            // SAFETY: unopened, exclusively owned context; transfers a new device reference.
            unsafe {
                (*context.as_mut_ptr()).hw_device_ctx = device.reference()?;
                (*context.as_mut_ptr()).get_format = Some(select_format);
            }
            let mut context = context.decoder();
            context.set_packet_time_base((1, 1_000_000));
            context.video().map_err(backend_error)
        })();
        match result {
            Ok(context) => return Ok(context),
            Err(error) => failures.push(error.to_string()),
        }
    }
    Err(Error::Backend(format!(
        "no usable FFmpeg hardware decoder: {}",
        failures.join("; ")
    )))
}
pub(super) fn encoder_frames(
    context: &mut av::encoder::video::Video,
    codec: av::Codec,
    format: &VideoFormat,
) -> Result<()> {
    let mut index = 0;
    loop {
        // SAFETY: static codec descriptor and nonnegative index.
        let raw = unsafe { ffi::avcodec_get_hw_config(codec.as_ptr(), index) };
        if raw.is_null() {
            return Err(Error::Unsupported(
                "encoder hardware frame configuration unavailable".into(),
            ));
        }
        index += 1;
        // SAFETY: static configuration owned by codec.
        let config = unsafe { &*raw };
        if config.methods & ffi::AV_CODEC_HW_CONFIG_METHOD_HW_FRAMES_CTX as i32 == 0 {
            continue;
        }
        let device = device(config.device_type)?;
        // SAFETY: live AVHWDeviceContext reference; returned frame reference is owned here.
        let frames = Buffer::checked(unsafe { ffi::av_hwframe_ctx_alloc(device.0) })?;
        // SAFETY: exclusive, uninitialized AVHWFramesContext in this reference.
        unsafe {
            let descriptor = (*frames.0).data.cast::<ffi::AVHWFramesContext>();
            (*descriptor).format = config.pix_fmt;
            (*descriptor).sw_format = ffi::AVPixelFormat::AV_PIX_FMT_NV12;
            (*descriptor).width = format.width as i32;
            (*descriptor).height = format.height as i32;
            (*descriptor).initial_pool_size = 4;
            status(ffi::av_hwframe_ctx_init(frames.0))?;
            (*context.as_mut_ptr()).hw_frames_ctx = frames.reference()?;
        }
        context.set_format(config.pix_fmt.into());
        return Ok(());
    }
}
pub(super) fn upload_if_needed(
    context: &mut av::encoder::video::Encoder,
    source: &av::frame::Video,
) -> Result<Option<av::frame::Video>> {
    // SAFETY: borrowed live encoder; null means this encoder accepts software frames.
    let pool = unsafe { (*context.as_ptr()).hw_frames_ctx };
    if pool.is_null() {
        return Ok(None);
    }
    let mut target = av::frame::Video::empty();
    // SAFETY: live pool, source frame, and exclusively owned empty destination.
    unsafe {
        status(ffi::av_hwframe_get_buffer(pool, target.as_mut_ptr(), 0))?;
        status(ffi::av_hwframe_transfer_data(
            target.as_mut_ptr(),
            source.as_ptr(),
            0,
        ))?;
        status(ffi::av_frame_copy_props(
            target.as_mut_ptr(),
            source.as_ptr(),
        ))?;
    }
    Ok(Some(target))
}
pub(super) fn download_if_needed(source: &av::frame::Video) -> Result<Option<av::frame::Video>> {
    // SAFETY: source is a live frame; hardware frames hold their pool reference.
    if unsafe { (*source.as_ptr()).hw_frames_ctx.is_null() } {
        return Ok(None);
    }
    let mut target = av::frame::Video::empty();
    // SAFETY: live source; FFmpeg allocates a compatible software destination.
    unsafe {
        status(ffi::av_hwframe_transfer_data(
            target.as_mut_ptr(),
            source.as_ptr(),
            0,
        ))?;
        status(ffi::av_frame_copy_props(
            target.as_mut_ptr(),
            source.as_ptr(),
        ))?;
    }
    Ok(Some(target))
}

// Allocate with checked FFmpeg return codes (the wrapper's Video::new ignores OOM).
pub(super) fn image(pixel: av::format::Pixel, width: u32, height: u32) -> Result<av::frame::Video> {
    let mut frame = av::frame::Video::empty();
    frame.set_format(pixel);
    frame.set_width(width);
    frame.set_height(height);
    // SAFETY: frame owns a live AVFrame, dimensions and pixel format are initialized.
    let status = unsafe { av::ffi::av_frame_get_buffer(frame.as_mut_ptr(), 32) };
    if status < 0 {
        return Err(backend_error(av::Error::from(status)));
    }
    Ok(frame)
}
pub(super) fn writable(frame: &mut av::frame::Video) -> Result<()> {
    // SAFETY: exclusive access to a live reference-counted AVFrame.
    let status = unsafe { av::ffi::av_frame_make_writable(frame.as_mut_ptr()) };
    if status < 0 {
        return Err(backend_error(av::Error::from(status)));
    }
    Ok(())
}
