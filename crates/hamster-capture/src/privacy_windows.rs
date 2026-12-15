//! Local-only privacy output. All windows and COM objects belong to one UI thread.
use crate::{Error, Result};
use rat_core::protocol::PrivacyState;
use std::{ptr, sync::mpsc, thread::JoinHandle, time::Duration};
use windows::{
    Win32::{
        Media::Audio::{Endpoints::IAudioEndpointVolume, IMMDeviceEnumerator, MMDeviceEnumerator},
        System::Com::{CLSCTX_ALL, CoCreateInstance},
    },
    core::PCWSTR,
};
use windows_sys::Win32::{
    Graphics::{
        Dwm::DwmIsCompositionEnabled,
        Gdi::{BLACK_BRUSH, GdiFlush, GetStockObject, UpdateWindow},
    },
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*, Shutdown::LockWorkStation},
    UI::WindowsAndMessaging::*,
};

enum Request {
    State(mpsc::SyncSender<Result<PrivacyState>>),
    Apply(PrivacyState, mpsc::SyncSender<Result<PrivacyState>>),
    Stop,
}

pub struct Privacy {
    tx: mpsc::Sender<Request>,
    thread: Option<JoinHandle<()>>,
}
impl Privacy {
    pub fn new() -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("wheel-privacy".into())
            .spawn(move || {
                let result = run(rx, &ready_tx);
                if let Err(error) = result {
                    let _ = ready_tx.try_send(Err(error));
                }
            })?;
        let controller = Self {
            tx,
            thread: Some(thread),
        };
        ready_rx
            .recv()
            .map_err(|_| failure("privacy worker stopped"))??;
        Ok(controller)
    }
    pub fn state(&self) -> Result<PrivacyState> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx.send(Request::State(tx)).map_err(failure)?;
        rx.recv().map_err(failure)?
    }
    pub fn apply(&self, state: PrivacyState) -> Result<PrivacyState> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.tx.send(Request::Apply(state, tx)).map_err(failure)?;
        rx.recv().map_err(failure)?
    }
}
impl Drop for Privacy {
    fn drop(&mut self) {
        let _ = self.tx.send(Request::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn failure(error: impl std::fmt::Display) -> Error {
    Error::Backend(format!("local privacy control failed: {error}"))
}
fn os_error() -> Error {
    std::io::Error::last_os_error().into()
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: Balanced with this thread's successful initialization, after COM objects drop.
        unsafe {
            wasapi::deinitialize();
        }
    }
}
struct Output {
    window: windows_sys::Win32::Foundation::HWND,
    volume: IAudioEndpointVolume,
    original_mute: bool,
    changed_mute: bool,
    black: bool,
    monitor_power_requested: bool,
    initial_privacy: Option<PrivacyState>,
    device_id: String,
}
impl Output {
    fn new() -> Result<Self> {
        // SAFETY: COM was initialized on this thread. The returned interface stays here.
        let device = wasapi::DeviceEnumerator::new()
            .map_err(failure)?
            .get_default_device(wasapi::Direction::Render)
            .map_err(failure)?;
        let device_id = device.get_id().map_err(failure)?;
        // Exchange only the endpoint ID with wasapi; COM types from different
        // windows crate versions must never cross this boundary.
        let endpoint_id: Vec<u16> = device_id.encode_utf16().chain(Some(0)).collect();
        let volume: IAudioEndpointVolume = unsafe {
            let enumerator: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(failure)?;
            let endpoint = enumerator
                .GetDevice(PCWSTR(endpoint_id.as_ptr()))
                .map_err(failure)?;
            endpoint.Activate(CLSCTX_ALL, None).map_err(failure)?
        };
        let original_mute = unsafe { volume.GetMute().map_err(failure)?.as_bool() };
        let class: Vec<u16> = "HamsterPrivacyOutput\0".encode_utf16().collect();
        let instance = unsafe { GetModuleHandleW(ptr::null()) };
        if instance.is_null() {
            return Err(os_error());
        }
        // DefWindowProc handles SC_MONITORPOWER; STATIC's control procedure is
        // not a display power endpoint. The class brush paints opaque black.
        let window_class = WNDCLASSW {
            lpfnWndProc: Some(DefWindowProcW),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            hbrBackground: unsafe { GetStockObject(BLACK_BRUSH) },
            ..Default::default()
        };
        if unsafe { RegisterClassW(&window_class) } == 0
            && std::io::Error::last_os_error().raw_os_error() != Some(1410)
        // class already exists
        {
            return Err(os_error());
        }
        // WS_EX_TRANSPARENT + NOACTIVATE keeps remote input directed at the underlying desktop.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_TRANSPARENT
                    | WS_EX_LAYERED,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                ptr::null_mut(),
                ptr::null_mut(),
                instance,
                ptr::null(),
            )
        };
        if window.is_null() {
            return Err(os_error());
        }
        let output = Self {
            window,
            volume,
            original_mute,
            changed_mute: false,
            black: false,
            monitor_power_requested: false,
            initial_privacy: None,
            device_id,
        };
        if unsafe { SetLayeredWindowAttributes(window, 0, 255, LWA_ALPHA) } == 0 {
            return Err(os_error());
        }
        let mut composed = 0;
        // Display affinity needs desktop composition and Windows 10 2004 or later.
        if unsafe { DwmIsCompositionEnabled(&mut composed) } < 0
            || composed == 0
            || unsafe { SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) } == 0
        {
            return Err(failure("capture exclusion is unavailable"));
        }
        let mut affinity = 0;
        if unsafe { GetWindowDisplayAffinity(window, &mut affinity) } == 0
            || affinity != WDA_EXCLUDEFROMCAPTURE
        {
            return Err(failure("capture exclusion was not accepted"));
        }
        Ok(output)
    }
    fn state(&self) -> Result<PrivacyState> {
        let current = wasapi::DeviceEnumerator::new()
            .map_err(failure)?
            .get_default_device(wasapi::Direction::Render)
            .map_err(failure)?;
        if current.get_id().map_err(failure)? != self.device_id {
            return Err(failure(
                "default audio endpoint changed; reconnect the session",
            ));
        }
        Ok(PrivacyState {
            black_screen: unsafe { IsWindowVisible(self.window) } != 0,
            mute_local_audio: unsafe { self.volume.GetMute().map_err(failure)?.as_bool() },
        })
    }
    fn position(&self, visible: bool) -> Result<()> {
        // SAFETY: HWND belongs to this UI thread; metrics are physical pixels under its DPI guard.
        let ok = unsafe {
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
                SWP_NOACTIVATE
                    | if visible {
                        SWP_SHOWWINDOW
                    } else {
                        SWP_HIDEWINDOW
                    },
            )
        };
        if ok == 0 {
            return Err(os_error());
        }
        if visible {
            unsafe {
                UpdateWindow(self.window);
                GdiFlush();
            }
        }
        Ok(())
    }
    fn monitor_power(&mut self, off: bool) {
        // Keep the capture-excluded overlay in place even if the driver ignores
        // this request or remote/local input subsequently wakes the displays.
        // Remember attempted power-off too: a timeout does not prove it failed.
        self.monitor_power_requested = off;
        tracing::info!(off, "requesting privacy monitor power change");
        let mut result = 0;
        // SAFETY: Our window is owned by this thread and uses DefWindowProc.
        // No broadcast to third-party applications or repeated forced power-off.
        let delivered = unsafe {
            SendMessageTimeoutW(
                self.window,
                WM_SYSCOMMAND,
                SC_MONITORPOWER as usize,
                if off { 2 } else { -1 },
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                200,
                &mut result,
            )
        };
        tracing::info!(
            off,
            delivered = delivered != 0,
            "privacy monitor power request returned; physical power state unverified"
        );
        if delivered == 0 {
            tracing::warn!(off, error = %std::io::Error::last_os_error(), "monitor power request failed; privacy overlay remains authoritative");
        }
    }
    fn apply(&mut self, wanted: PrivacyState) -> Result<PrivacyState> {
        let previous = self.state()?;
        // Snapshot at the first change, rather than when the daemon starts listening.
        if !self.changed_mute {
            self.original_mute = previous.mute_local_audio;
        }
        let result = (|| {
            if wanted.black_screen != previous.black_screen {
                self.position(wanted.black_screen)?;
            }
            // This controls endpoint output, not the loopback audio stream's samples.
            if wanted.mute_local_audio != previous.mute_local_audio {
                unsafe {
                    self.volume
                        .SetMute(wanted.mute_local_audio, ptr::null())
                        .map_err(failure)?;
                }
                self.changed_mute = true;
            }
            self.black = wanted.black_screen;
            let applied = self.state()?;
            if applied != wanted {
                return Err(failure("output state did not match request"));
            }
            // Apply power changes only after the overlay and audio transaction
            // succeeds. PrivacyApplied reports the overlay, not hardware power.
            if wanted.black_screen != previous.black_screen {
                self.monitor_power(wanted.black_screen);
            }
            self.initial_privacy.get_or_insert(wanted);
            tracing::info!(
                black_screen = wanted.black_screen,
                mute = wanted.mute_local_audio,
                "privacy state applied"
            );
            Ok(applied)
        })();
        if result.is_err() {
            let display = self.position(previous.black_screen);
            let audio = unsafe {
                self.volume
                    .SetMute(previous.mute_local_audio, ptr::null())
                    .map_err(failure)
            };
            self.black = previous.black_screen;
            for result in [display, audio] {
                if let Err(error) = result {
                    tracing::error!(%error, "privacy rollback failed");
                }
            }
        }
        result
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        if self.initial_privacy.is_some_and(|state| state.black_screen)
            && let Err(error) = lock_workstation()
        {
            tracing::error!(%error, "failed to lock privacy session on disconnect");
        }
        if self.monitor_power_requested {
            self.monitor_power(false);
        }
        // Restore the actual endpoint state captured before this session changed it.
        if self.changed_mute
            && let Err(error) = unsafe { self.volume.SetMute(self.original_mute, ptr::null()) }
        {
            tracing::error!(%error, "failed to restore original endpoint mute state");
        }
        unsafe {
            DestroyWindow(self.window);
        }
    }
}

fn lock_workstation() -> Result<()> {
    tracing::info!("requesting privacy session lock during output cleanup");
    // SAFETY: Requests locking the calling process's interactive session.
    if unsafe { LockWorkStation() } == 0 {
        return Err(os_error());
    }
    // LockWorkStation is asynchronous. Keep the overlay until Windows confirms
    // the session is locked, with a deadline so shutdown cannot hang forever.
    let started = std::time::Instant::now();
    loop {
        let mut buffer = ptr::null_mut();
        let mut bytes = 0;
        // SAFETY: WTS allocates this buffer; inspect it only after checking the
        // returned size and release it with WTSFreeMemory on every path.
        let locked = unsafe {
            let queried = WTSQuerySessionInformationW(
                WTS_CURRENT_SERVER_HANDLE,
                WTS_CURRENT_SESSION,
                WTSSessionInfoEx,
                &mut buffer,
                &mut bytes,
            );
            let locked = queried != 0
                && !buffer.is_null()
                && bytes as usize >= std::mem::size_of::<WTSINFOEXW>()
                && {
                    let info = &*buffer.cast::<WTSINFOEXW>();
                    info.Level == 1
                        && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_LOCK as i32
                };
            if !buffer.is_null() {
                WTSFreeMemory(buffer.cast());
            }
            locked
        };
        if locked {
            return Ok(());
        }
        if started.elapsed() >= Duration::from_secs(2) {
            return Err(failure("timed out waiting for workstation lock"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
fn run(rx: mpsc::Receiver<Request>, ready: &mpsc::SyncSender<Result<()>>) -> Result<()> {
    let _user = super::windows::desktop::console_user()?;
    wasapi::initialize_mta().ok().map_err(failure)?;
    let _com = Com;
    let _dpi = super::windows::DpiContext::physical_pixels()?;
    let mut output = Output::new()?;
    ready.send(Ok(())).map_err(failure)?;
    loop {
        let mut message = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Request::State(reply)) => {
                let _ = reply.send(output.state());
            }
            Ok(Request::Apply(state, reply)) => {
                let _ = reply.send(output.apply(state));
            }
            Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if output.black {
                    output.position(true)?;
                }
            }
        }
    }
    Ok(())
}

impl crate::PrivacyControl for Privacy {
    fn privacy_state(&self) -> Result<PrivacyState> {
        self.state()
    }
    fn set_privacy(&self, state: PrivacyState) -> Result<PrivacyState> {
        self.apply(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::*;

    #[test]
    #[ignore = "plays a short test tone while the local endpoint is muted"]
    fn real_endpoint_mute_keeps_loopback_signal() {
        use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};
        futures_lite::future::block_on(async {
            wasapi::initialize_mta().ok().unwrap();
            let _com = Com;
            let _dpi = super::super::windows::DpiContext::physical_pixels().unwrap();
            let mut output = Output::new().unwrap();
            output
                .apply(PrivacyState {
                    black_screen: false,
                    mute_local_audio: true,
                })
                .unwrap();
            let format = rat_core::protocol::AudioFormat {
                codec: rat_core::config::AudioCodec::PcmS16Le,
                sample_rate: 48000,
                channels: 2,
            };
            let capture = super::super::audio::start(format, std::time::Instant::now())
                .await
                .unwrap();
            let device = DeviceEnumerator::new()
                .unwrap()
                .get_default_device(Direction::Render)
                .unwrap();
            let mut client = device.get_iaudioclient().unwrap();
            let wave = WaveFormat::new(16, 16, SampleType::Int, 48000, 2, None);
            client
                .initialize_client(
                    &wave,
                    Direction::Render,
                    StreamMode::PollingShared {
                        autoconvert: true,
                        buffer_duration_hns: 1_000_000,
                    },
                    None,
                )
                .unwrap();
            let writer = client.get_audiorenderclient().unwrap();
            client.start_stream().unwrap();
            let result = async {
                let mut phase = 0usize;
                for _ in 0..40 {
                    let frames = client.get_available_space_in_frames().unwrap() as usize;
                    let mut bytes = std::collections::VecDeque::new();
                    for _ in 0..frames {
                        let sample = ((phase as f64 * 440.0 * std::f64::consts::TAU / 48000.0)
                            .sin()
                            * 4000.0) as i16;
                        for _ in 0..2 {
                            bytes.extend(sample.to_le_bytes());
                        }
                        phase += 1;
                    }
                    if frames > 0 {
                        writer
                            .write_to_device_from_deque(frames, &mut bytes, None)
                            .unwrap();
                    }
                    async_io::Timer::after(Duration::from_millis(10)).await;
                    while let Ok(chunk) = capture.receiver.try_recv() {
                        let chunk = chunk.unwrap();
                        if chunk
                            .samples
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .any(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs() > 100)
                        {
                            return true;
                        }
                    }
                }
                false
            }
            .await;
            client.stop_stream().unwrap();
            assert!(result, "endpoint mute silenced loopback capture");
        });
    }

    #[test]
    #[ignore = "covers the desktop, requests display sleep, changes mute, and locks Windows on cleanup"]
    fn real_privacy_excludes_blackout_from_capture_and_restores_mute() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter("hamster_wheel=debug")
            .with_test_writer()
            .try_init();
        wasapi::initialize_mta().ok().unwrap();
        let _com = Com;
        let _dpi = super::super::windows::DpiContext::physical_pixels().unwrap();
        let mut output = Output::new().unwrap();
        let original = output.state().unwrap();
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // A deterministic white patch underneath the privacy window distinguishes
        // real capture exclusion from simply capturing a black desktop.
        let patch = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP | WS_VISIBLE | 6,
                GetSystemMetrics(SM_XVIRTUALSCREEN) + 40,
                GetSystemMetrics(SM_YVIRTUALSCREEN) + 40,
                100,
                100,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        assert!(!patch.is_null());
        struct Window(windows_sys::Win32::Foundation::HWND);
        impl Drop for Window {
            fn drop(&mut self) {
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
        let _patch = Window(patch);
        let pixel = || unsafe {
            let screen = GetDC(ptr::null_mut());
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, 1, 1);
            let previous = SelectObject(memory, bitmap);
            assert_ne!(
                BitBlt(
                    memory,
                    0,
                    0,
                    1,
                    1,
                    screen,
                    GetSystemMetrics(SM_XVIRTUALSCREEN) + 60,
                    GetSystemMetrics(SM_YVIRTUALSCREEN) + 60,
                    SRCCOPY | CAPTUREBLT
                ),
                0
            );
            let color = GetPixel(memory, 0, 0);
            SelectObject(memory, previous);
            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(ptr::null_mut(), screen);
            color
        };
        unsafe {
            UpdateWindow(patch);
            windows_sys::Win32::Graphics::Dwm::DwmFlush();
        }
        let before = pixel();
        assert_eq!(before, 0x00ff_ffff);
        // Exercise the actual streaming path as well as the historical GDI pixel probe.
        use crate::VideoCapture;
        let mut capture = super::super::windows::WindowsCapture::default();
        let format = rat_core::protocol::VideoFormat {
            codec: rat_core::config::VideoCodec::Hevc,
            width: 640,
            height: 400,
            fps: 60,
            bitrate_kbps: 1000,
        };
        let (desktop_width, desktop_height) = unsafe {
            (
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        let x = 90 * format.width as usize / desktop_width as usize;
        let y = 90 * format.height as usize / desktop_height as usize;
        let check_stream_patch = |capture: &mut super::super::windows::WindowsCapture| {
            let mut frame = Vec::new();
            for _ in 0..5 {
                std::thread::sleep(std::time::Duration::from_millis(16));
                frame = futures_lite::future::block_on(capture.capture(&format)).unwrap();
            }
            let offset = (y * format.width as usize + x) * 3;
            assert!(
                frame[offset..offset + 3]
                    .iter()
                    .all(|&channel| channel >= 240),
                "black overlay or incorrect HDR conversion contaminated stream capture at ({x},{y}): {:?}",
                &frame[offset..offset + 3]
            );
        };
        check_stream_patch(&mut capture);
        let wanted = PrivacyState {
            black_screen: true,
            mute_local_audio: true,
        };
        assert_eq!(output.apply(wanted).unwrap(), wanted);
        unsafe {
            windows_sys::Win32::Graphics::Dwm::DwmFlush();
        }
        assert_eq!(pixel(), before, "black overlay contaminated GDI capture");
        for _ in 0..3 {
            check_stream_patch(&mut capture);
        }
        assert!(unsafe { IsWindowVisible(output.window) } != 0);
        let volume = output.volume.clone();
        drop(output);
        assert_eq!(
            unsafe { volume.GetMute().unwrap().as_bool() },
            original.mute_local_audio
        );
    }
}
