use super::{PlatformBackend, VideoCapture};
use crate::{Error, Result};
use hamster_device::{DeviceBackend, TimedInput, windows::WindowsDevice};
use rat_backend::windows_gpu::WindowsGpu;
use rat_core::backend::HostBackend;
use rat_core::protocol::*;
use std::ptr;
use windows_sys::Win32::{
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::*},
};

pub(crate) mod desktop;
mod dxgi;
mod gpu;
pub use gpu::select_capture_gpu;

pub struct WindowsBackend {
    gpu: Option<WindowsGpu>,
    input: Option<WindowsDevice>,
    input_desktop: Option<desktop::Desktop>,
    original_desktop: usize,
    touchscreen: bool,
    usb: Option<hamster_device::usbip::UsbIpBridge>,
    privacy: Option<super::privacy_windows::Privacy>,
}
impl WindowsBackend {
    pub fn new(gpu: Option<WindowsGpu>) -> Result<Self> {
        let input = WindowsDevice::new()?;
        let touchscreen = input.capabilities().touchscreen;
        drop(input);
        Ok(Self {
            gpu,
            input: None,
            input_desktop: None,
            original_desktop: 0,
            touchscreen,
            usb: hamster_device::usbip::UsbIpBridge::system()?,
            privacy: match super::privacy_windows::Privacy::new() {
                Ok(privacy) => Some(privacy),
                Err(error) => {
                    tracing::warn!(%error, "local privacy unavailable");
                    None
                }
            },
        })
    }
    fn input(&mut self, event: &InputEvent) -> Result<()> {
        if self.original_desktop == 0 {
            self.original_desktop = desktop::current_thread();
        }
        let next = desktop::Desktop::input()
            .map_err(|error| Error::Unsupported(format!("input desktop unavailable: {error}")))?;
        let changed = self
            .input_desktop
            .as_ref()
            .is_some_and(|current| !current.same(&next));
        if self
            .input_desktop
            .as_ref()
            .is_none_or(|current| !current.same(&next))
        {
            // Release/destroy synthetic pointer resources before rebinding.
            self.input.take();
            next.bind().map_err(|error| {
                Error::Unsupported(format!("cannot bind input desktop: {error}"))
            })?;
            self.input_desktop = Some(next);
        }
        if self.input.is_none() {
            self.input = Some(match WindowsDevice::new() {
                Ok(input) => input,
                Err(error) => {
                    tracing::warn!(%error, "synthetic touch unavailable on input desktop; keyboard and mouse remain available");
                    WindowsDevice::default()
                }
            });
        }
        if changed {
            // The triggering event may have been queued for the previous desktop.
            return Ok(());
        }
        if !self
            .input
            .as_ref()
            .expect("input initialized")
            .capabilities()
            .touchscreen
            && matches!(
                event,
                InputEvent::Touchscreen(_)
                    | InputEvent::Touchpad {
                        event: rat_core::input::TouchpadEvent::Contacts(_),
                        ..
                    }
            )
        {
            return Err(Error::Unsupported(
                "touch contacts unavailable on this desktop; use mouse input".into(),
            ));
        }
        self.input.as_mut().expect("input initialized").apply(event)
    }
    fn release_input_state(&mut self) -> Result<()> {
        self.input
            .as_mut()
            .map_or(Ok(()), WindowsDevice::release_all)
    }
}
impl Drop for WindowsBackend {
    fn drop(&mut self) {
        self.input.take();
        desktop::restore(self.original_desktop);
        self.input_desktop.take();
    }
}
type CaptureRequest = (VideoFormat, async_channel::Sender<Result<Vec<u8>>>);

#[derive(Default)]
pub struct WindowsCapture {
    gpu: Option<WindowsGpu>,
    requests: Option<async_channel::Sender<CaptureRequest>>,
    worker: Option<std::thread::JoinHandle<()>>,
}
impl VideoCapture for WindowsCapture {
    async fn prepare(&mut self) -> Result<()> {
        if self.requests.is_some() {
            return Ok(());
        }
        let (tx, rx) = async_channel::bounded::<CaptureRequest>(1);
        let gpu = self.gpu.clone();
        self.worker = Some(
            std::thread::Builder::new()
                .name("wheel-desktop".into())
                .spawn(move || {
                    // GDI/D3D resources and the !Send scaler stay on this thread.
                    let mut desktop: Option<DesktopCapture> = None;
                    let original = self::desktop::current_thread();
                    let mut binding: Option<self::desktop::Desktop> = None;
                    let mut report = std::time::Instant::now() - std::time::Duration::from_secs(2);
                    while let Ok((format, reply)) = rx.recv_blocking() {
                        let result = (|| {
                            let next = self::desktop::Desktop::input()?;
                            if binding.as_ref().is_none_or(|current| !current.same(&next)) {
                                desktop.take();
                                next.bind()?;
                                binding = Some(next);
                            }
                            capture_cached_on_gpu(&mut desktop, &format, gpu.as_ref())
                        })();
                        let result = match result {
                            Ok(pixels) => Ok(pixels),
                            Err(error @ Error::Io(_)) => {
                                desktop.take();
                                if report.elapsed() >= std::time::Duration::from_secs(2) {
                                    tracing::warn!(%error, "desktop capture unavailable; keeping session alive with black frames");
                                    report = std::time::Instant::now();
                                }
                                // Never repeat pixels from a previously accessible desktop.
                                Ok(vec![0; format.width as usize * format.height as usize * 3])
                            }
                            Err(error) => Err(error),
                        };
                        let _ = reply.try_send(result);
                    }
                    drop(desktop);
                    self::desktop::restore(original);
                    drop(binding);
                })?,
        );
        self.requests = Some(tx);
        Ok(())
    }
    async fn capture(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        self.prepare().await?;
        let (tx, rx) = async_channel::bounded(1);
        self.requests
            .as_ref()
            .expect("capture worker prepared")
            .send((format.clone(), tx))
            .await
            .map_err(|_| Error::Backend("Windows capture worker stopped".into()))?;
        rx.recv()
            .await
            .map_err(|_| Error::Backend("Windows capture worker stopped".into()))?
    }
}
impl Drop for WindowsCapture {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
impl PlatformBackend for WindowsBackend {
    type Capture = WindowsCapture;
    fn capture_source(&self) -> Self::Capture {
        WindowsCapture {
            gpu: self.gpu.clone(),
            requests: None,
            worker: None,
        }
    }
    fn video_backend<C: rat_backend::codec::FfmpegVideoCodec>(
        &self,
    ) -> rat_backend::codec::FfmpegVideo<C> {
        let backend = rat_backend::codec::FfmpegVideo::new();
        match &self.gpu {
            Some(gpu) => backend.hardware_gpu(gpu.clone()),
            None => backend,
        }
    }
    async fn pyro_backend(&self) -> Result<rat_backend::codec::PyroWave> {
        gpu::pyro_backend(self.gpu.as_ref()).await
    }
}
/// All GDI resources stay on the blocking worker and are released on every exit path.
struct DesktopBitmap {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
}
impl Drop for DesktopBitmap {
    fn drop(&mut self) {
        // SAFETY: Each non-null handle is owned here; restore selection before deletion.
        unsafe {
            if !self.previous.is_null() {
                SelectObject(self.memory, self.previous);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap);
            }
            if !self.memory.is_null() {
                DeleteDC(self.memory);
            }
            if !self.screen.is_null() {
                ReleaseDC(ptr::null_mut(), self.screen);
            }
        }
    }
}
/// Restore the capture thread's previous DPI mode on success and failure.
pub(super) struct DpiContext(DPI_AWARENESS_CONTEXT);
impl DpiContext {
    pub(super) fn physical_pixels() -> Result<Self> {
        // SAFETY: The constant is a valid per-monitor context; no process-global state changes.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            Err(std::io::Error::last_os_error().into())
        } else {
            Ok(Self(previous))
        }
    }
}
impl Drop for DpiContext {
    fn drop(&mut self) {
        // SAFETY: This is the previous context returned for the same worker thread.
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}

/// GetIconInfo allocates bitmaps; the shared cursor handle itself is not owned.
struct CursorImage(ICONINFO);
impl Drop for CursorImage {
    fn drop(&mut self) {
        // SAFETY: The bitmaps returned by GetIconInfo belong to this guard.
        unsafe {
            if !self.0.hbmColor.is_null() {
                DeleteObject(self.0.hbmColor);
            }
            if !self.0.hbmMask.is_null() {
                DeleteObject(self.0.hbmMask);
            }
        }
    }
}
fn draw_cursor(memory: HDC, origin_x: i32, origin_y: i32) -> Result<()> {
    draw_cursor_scaled(memory, origin_x, origin_y, 1.0, 1.0)
}
fn draw_cursor_scaled(
    memory: HDC,
    origin_x: i32,
    origin_y: i32,
    scale_x: f64,
    scale_y: f64,
) -> Result<()> {
    // SAFETY: Structures have the required sizes and memory is a live capture DC.
    unsafe {
        let mut cursor: CURSORINFO = std::mem::zeroed();
        cursor.cbSize = std::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut cursor) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if cursor.flags & CURSOR_SHOWING == 0 || cursor.hCursor.is_null() {
            return Ok(());
        }
        let mut icon: ICONINFO = std::mem::zeroed();
        if GetIconInfo(cursor.hCursor, &mut icon) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let icon = CursorImage(icon);
        let x = cursor
            .ptScreenPos
            .x
            .saturating_sub(origin_x)
            .saturating_sub(icon.0.xHotspot as i32);
        let y = cursor
            .ptScreenPos
            .y
            .saturating_sub(origin_y)
            .saturating_sub(icon.0.yHotspot as i32);
        let mut bitmap: BITMAP = std::mem::zeroed();
        let color = !icon.0.hbmColor.is_null();
        let handle = if color {
            icon.0.hbmColor
        } else {
            icon.0.hbmMask
        };
        let (cursor_width, cursor_height) = if GetObjectW(
            handle,
            std::mem::size_of::<BITMAP>() as i32,
            (&mut bitmap as *mut BITMAP).cast(),
        ) != 0
        {
            (bitmap.bmWidth, bitmap.bmHeight / if color { 1 } else { 2 })
        } else {
            (GetSystemMetrics(SM_CXCURSOR), GetSystemMetrics(SM_CYCURSOR))
        };
        if DrawIconEx(
            memory,
            (f64::from(x) * scale_x).round() as i32,
            (f64::from(y) * scale_y).round() as i32,
            cursor.hCursor,
            (f64::from(cursor_width) * scale_x).round().max(1.0) as i32,
            (f64::from(cursor_height) * scale_y).round().max(1.0) as i32,
            0,
            ptr::null_mut(),
            DI_NORMAL,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
}
struct DesktopCapture {
    gpu: Option<WindowsGpu>,
    image: CaptureImage,
    bounds: (i32, i32, i32, i32),
    duplication: Option<dxgi::Duplication>,
    retry_duplication: std::time::Instant,
}
/// A reusable top-down DIB and RGB conversion on the desktop worker.
struct CaptureImage {
    resources: DesktopBitmap,
    bits: *mut std::ffi::c_void,
    dimensions: (i32, i32),
    conversion: Option<DesktopConversion>,
}
struct DesktopConversion {
    width: u32,
    height: u32,
    scaler: ffmpeg_next::software::scaling::Context,
    rgb: ffmpeg_next::frame::Video,
}
impl CaptureImage {
    fn new(width: i32, height: i32) -> Result<Self> {
        // SAFETY: All resources belong to the current capture thread and are guarded on failure.
        unsafe {
            let mut resources = DesktopBitmap {
                screen: GetDC(ptr::null_mut()),
                memory: ptr::null_mut(),
                bitmap: ptr::null_mut(),
                previous: ptr::null_mut(),
            };
            if resources.screen.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            resources.memory = CreateCompatibleDC(resources.screen);
            if resources.memory.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width;
            info.bmiHeader.biHeight = -height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits = ptr::null_mut();
            resources.bitmap = CreateDIBSection(
                resources.screen,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                ptr::null_mut(),
                0,
            );
            if resources.bitmap.is_null() || bits.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            let previous = SelectObject(resources.memory, resources.bitmap);
            if previous.is_null() || previous as isize == -1 {
                return Err(std::io::Error::last_os_error().into());
            }
            resources.previous = previous;
            tracing::debug!(width, height, "Windows capture DIB created");
            Ok(Self {
                resources,
                dimensions: (width, height),
                bits,
                conversion: None,
            })
        }
    }

    fn convert(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        let (width, height) = self.dimensions;
        if self.conversion.as_ref().is_none_or(|conversion| {
            conversion.width != format.width || conversion.height != format.height
        }) {
            let scaler = ffmpeg_next::software::scaling::Context::get(
                ffmpeg_next::format::Pixel::BGRA,
                width as u32,
                height as u32,
                ffmpeg_next::format::Pixel::RGB24,
                format.width,
                format.height,
                ffmpeg_next::software::scaling::Flags::BILINEAR,
            )
            .map_err(|error| {
                Error::Backend(format!("Windows capture conversion failed: {error}"))
            })?;
            self.conversion = Some(DesktopConversion {
                width: format.width,
                height: format.height,
                scaler,
                rgb: ffmpeg_next::frame::Video::new(
                    ffmpeg_next::format::Pixel::RGB24,
                    format.width,
                    format.height,
                ),
            });
        }

        // SAFETY: The DIB holds width*height*4 bytes. GDI writes are flushed by the caller;
        // source and destination do not overlap, and frame planes remain live during sws_scale.
        unsafe {
            let convert_started = std::time::Instant::now();
            let conversion = self.conversion.as_mut().expect("conversion initialized");
            let source = [
                self.bits.cast::<u8>().cast_const(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            ];
            let source_stride = [width * 4, 0, 0, 0];
            let target_stride = [conversion.rgb.stride(0) as i32, 0, 0, 0];
            let target = [
                conversion.rgb.data_mut(0).as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ];
            let rows = ffmpeg_next::ffi::sws_scale(
                conversion.scaler.as_mut_ptr(),
                source.as_ptr(),
                source_stride.as_ptr(),
                0,
                height,
                target.as_ptr(),
                target_stride.as_ptr(),
            );
            if rows != format.height as i32 {
                return Err(Error::Backend(
                    "Windows capture conversion returned incomplete frame".into(),
                ));
            }
            tracing::trace!(
                conversion_ms = convert_started.elapsed().as_secs_f64() * 1000.0,
                "Windows capture stages"
            );
            let row_bytes = format.width as usize * 3;
            let mut pixels = Vec::with_capacity(row_bytes * format.height as usize);
            for row in conversion
                .rgb
                .data(0)
                .chunks_exact(conversion.rgb.stride(0))
                .take(format.height as usize)
            {
                pixels.extend_from_slice(&row[..row_bytes]);
            }
            Ok(pixels)
        }
    }
}
impl DesktopCapture {
    fn new(bounds: (i32, i32, i32, i32), gpu: Option<&WindowsGpu>) -> Result<Self> {
        if let Some(gpu) = gpu {
            gpu::validate_capture_gpu(gpu)?;
        }
        Ok(Self {
            gpu: gpu.cloned(),
            image: CaptureImage::new(bounds.2, bounds.3)?,
            bounds,
            duplication: None,
            retry_duplication: std::time::Instant::now(),
        })
    }
    fn capture(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        if self
            .duplication
            .as_ref()
            .is_some_and(|duplication| !duplication.matches(format))
        {
            self.duplication = None;
            self.retry_duplication = std::time::Instant::now();
        }
        if self.duplication.is_none() && std::time::Instant::now() >= self.retry_duplication {
            self.retry_duplication = std::time::Instant::now() + std::time::Duration::from_secs(2);
            match dxgi::Duplication::new(self.bounds, format, self.gpu.as_ref()) {
                Ok(duplication) => {
                    tracing::info!("Windows capture using DXGI with GPU scaling");
                    self.duplication = Some(duplication);
                }
                Err(error) => tracing::debug!(%error, "DXGI unavailable; using GDI capture"),
            }
        }
        if let Some(duplication) = &mut self.duplication {
            match duplication.capture(format) {
                Ok(pixels) => return Ok(pixels),
                Err(error) => {
                    tracing::warn!(%error, "DXGI capture lost; falling back to GDI");
                    self.duplication = None;
                    self.retry_duplication =
                        std::time::Instant::now() + std::time::Duration::from_secs(2);
                }
            }
        }
        let (x, y, width, height) = self.bounds;
        // GDI must not silently capture outputs belonging to another adapter.
        if let Some(gpu) = &self.gpu {
            gpu::validate_capture_gpu(gpu)?;
        }
        let started = std::time::Instant::now();
        // SAFETY: DCs and selected DIB are owned on this worker; flush before CPU reads.
        unsafe {
            if BitBlt(
                self.image.resources.memory,
                0,
                0,
                width,
                height,
                self.image.resources.screen,
                x,
                y,
                SRCCOPY | CAPTUREBLT,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            draw_cursor(self.image.resources.memory, x, y)?;
            if GdiFlush() == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        tracing::trace!(
            blit_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Windows GDI capture"
        );
        self.image.convert(format)
    }
}
#[cfg(test)]
fn capture_cached(desktop: &mut Option<DesktopCapture>, format: &VideoFormat) -> Result<Vec<u8>> {
    capture_cached_on_gpu(desktop, format, None)
}
fn capture_cached_on_gpu(
    desktop: &mut Option<DesktopCapture>,
    format: &VideoFormat,
    gpu: Option<&WindowsGpu>,
) -> Result<Vec<u8>> {
    let _dpi = DpiContext::physical_pixels()?;
    // SAFETY: Reading desktop geometry does not acquire resources or modify global DPI state.
    let bounds = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if bounds.2 <= 0 || bounds.3 <= 0 || bounds.2 > 32768 || bounds.3 > 32768 {
        return Err(Error::Backend("invalid Windows desktop dimensions".into()));
    }
    if desktop
        .as_ref()
        .is_none_or(|capture| capture.bounds != bounds)
    {
        *desktop = Some(DesktopCapture::new(bounds, gpu)?);
    }
    desktop
        .as_mut()
        .expect("desktop initialized")
        .capture(format)
}
impl HostBackend for WindowsBackend {
    fn privacy_state(&mut self) -> Result<PrivacyState> {
        self.privacy
            .as_ref()
            .ok_or_else(|| Error::Unsupported("local privacy unavailable".into()))?
            .state()
    }
    fn set_privacy(&mut self, state: PrivacyState) -> Result<()> {
        self.privacy
            .as_ref()
            .ok_or_else(|| Error::Unsupported("local privacy unavailable".into()))?
            .apply(state)?;
        Ok(())
    }
    fn play_microphone(&mut self, f: &AudioFormat, p: &MediaPacket) -> Result<()> {
        super::no_microphone(f, p)
    }
    fn inject_input(&mut self, event: &InputEvent) -> Result<()> {
        self.input(event)
    }
    fn release_all(&mut self) -> Result<()> {
        self.release_input_state()
    }
}
impl DeviceBackend for WindowsBackend {
    fn capabilities(&self) -> Permissions {
        let mut capabilities = Permissions {
            keyboard: true,
            mouse: true,
            touchpad: true,
            touchscreen: self.touchscreen,
            ..Default::default()
        };
        capabilities.usb = self.usb.is_some();
        capabilities.privacy = self.privacy.is_some();
        capabilities
    }
    fn apply_usb(&mut self, message: &rat_core::input::usb::UsbMessage) -> Result<()> {
        self.usb
            .as_mut()
            .ok_or_else(|| {
                Error::Unsupported("usbip-win2 driver and client are unavailable".into())
            })?
            .receive(message)?;
        Ok(())
    }
    fn pump_usb(&mut self) -> Result<()> {
        if let Some(usb) = &mut self.usb {
            usb.pump()?;
        }
        Ok(())
    }
    fn try_usb_outbound(&mut self) -> Option<rat_core::input::usb::UsbMessage> {
        self.usb.as_mut().and_then(|usb| usb.pop_outbound())
    }
    fn release_usb(&mut self) -> Result<()> {
        if let Some(usb) = &mut self.usb {
            usb.release();
        }
        Ok(())
    }
    fn apply_input(&mut self, input: &TimedInput) -> Result<()> {
        self.input(&input.event)
    }
    fn release_input(&mut self) -> Result<()> {
        self.release_input_state()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Opt in on an interactive Windows desktop; no screenshot is written to disk.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn desktop_capture_uses_physical_pixels_and_restores_thread_dpi() {
        // SAFETY: Querying the current thread DPI context does not change it.
        let previous = unsafe { GetThreadDpiAwarenessContext() };
        let format = VideoFormat {
            codec: rat_core::config::VideoCodec::Hevc,
            width: 64,
            height: 64,
            fps: 30,
            bitrate_kbps: 1000,
        };
        let mut desktop = None;
        for _ in 0..3 {
            let frame = capture_cached(&mut desktop, &format).unwrap();
            assert_eq!(frame.len(), 64 * 64 * 3);
            let bitmap = desktop.as_ref().unwrap().image.resources.bitmap;
            let mut resized = format.clone();
            resized.width = 128;
            let frame = capture_cached(&mut desktop, &resized).unwrap();
            assert_eq!(frame.len(), 128 * 64 * 3);
            assert_eq!(desktop.as_ref().unwrap().image.resources.bitmap, bitmap);
            // SAFETY: Both handles describe DPI contexts on this test thread.
            assert_ne!(
                unsafe { AreDpiAwarenessContextsEqual(previous, GetThreadDpiAwarenessContext()) },
                0
            );
        }
    }
    /// Fail if DXGI silently falls back; also exercises idle-frame reuse and resource recreation.
    #[test]
    #[ignore = "requires a single unrotated interactive Windows desktop with DXGI"]
    fn desktop_duplication_captures_and_recreates() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("hamster_wheel=debug")
            .with_test_writer()
            .try_init();
        let format = VideoFormat {
            codec: rat_core::config::VideoCodec::Hevc,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20000,
        };
        for _ in 0..2 {
            let mut desktop = None;
            for _ in 0..5 {
                let frame = capture_cached(&mut desktop, &format).unwrap();
                assert_eq!(frame.len(), 1920 * 1080 * 3);
                assert!(
                    desktop.as_ref().unwrap().duplication.is_some(),
                    "DXGI must be active"
                );
            }
        }
    }
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn desktop_capture_worker_releases_on_shutdown() {
        let mut worker = WindowsCapture::default();
        futures_lite::future::block_on(async {
            worker.prepare().await.unwrap();
            for width in [64, 128, 64] {
                let frame = worker
                    .capture(&VideoFormat {
                        codec: rat_core::config::VideoCodec::Hevc,
                        width,
                        height: 64,
                        fps: 30,
                        bitrate_kbps: 1000,
                    })
                    .await
                    .unwrap();
                assert_eq!(frame.len(), width as usize * 64 * 3);
            }
        });
        // Drop closes the bounded request queue and joins the worker owning the GDI handles.
        drop(worker);
    }
}
