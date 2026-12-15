use super::PlatformBackend;
use crate::{Error, Result};
use hamster_capture::{
    PrivacyControl,
    windows::{WindowsCapture, desktop},
};
use hamster_device::{DeviceBackend, TimedInput, windows::WindowsDevice};
use rat_core::backend::HostBackend;
use rat_core::protocol::*;
use std::sync::{Arc, atomic::AtomicU64};

pub struct WindowsBackend {
    generation: Arc<AtomicU64>,
    input: Option<WindowsDevice>,
    input_desktop: Option<desktop::Desktop>,
    original_desktop: usize,
    touchscreen: bool,
    usb: Option<hamster_device::usbip::UsbIpBridge>,
    hid_keyboard: bool,
    privacy: Option<hamster_capture::privacy_windows::Privacy>,
}
impl WindowsBackend {
    pub fn new() -> Result<Self> {
        let input = WindowsDevice::new().unwrap_or_else(|error| {
            tracing::warn!(%error, "synthetic touch unavailable; retaining keyboard and mouse support");
            WindowsDevice::default()
        });
        let touchscreen = input.capabilities().touchscreen;
        drop(input);
        let usb = hamster_device::usbip::UsbIpBridge::system()?;
        let hid_keyboard = usb.as_ref().is_some_and(|bridge| bridge.has_keyboard());
        Ok(Self {
            generation: Arc::new(AtomicU64::new(0)),
            input: None,
            input_desktop: None,
            original_desktop: 0,
            touchscreen,
            usb,
            hid_keyboard,
            privacy: match hamster_capture::privacy_windows::Privacy::new() {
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
        let next = desktop::Desktop::input_for_injection()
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
        if self.hid_keyboard
            && let InputEvent::Key { usage, pressed } = *event
        {
            return self
                .usb
                .as_mut()
                .expect("HID keyboard bridge")
                .set_keyboard_key(usage, pressed)
                .map_err(Error::Io);
        }
        if !self
            .input
            .as_ref()
            .expect("input initialized")
            .capabilities()
            .touchscreen
            && matches!(event, InputEvent::Touchscreen(_))
        {
            return Err(Error::Unsupported(
                "touch contacts unavailable on this desktop; use mouse input".into(),
            ));
        }
        self.input.as_mut().expect("input initialized").apply(event)
    }
    fn release_input_state(&mut self) -> Result<()> {
        if self.hid_keyboard
            && let Some(usb) = &mut self.usb
        {
            usb.release_keyboard();
        }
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
impl PlatformBackend for WindowsBackend {
    type Capture = WindowsCapture;
    type Audio = hamster_capture::audio::Capture;
    async fn audio_source(format: AudioFormat, epoch: std::time::Instant) -> Result<Self::Audio> {
        hamster_capture::audio::start(format, epoch).await
    }
    fn capture_source(&self) -> Self::Capture {
        WindowsCapture::dynamic(self.generation.clone())
    }
    type Video = super::recovery::RecoveringVideo<super::HostVideo>;
    async fn video_codecs(&self) -> Result<Self::Video> {
        let factory = Arc::new(|| {
            use rat_backend::codec::{FfmpegVideo, PyroWave};
            use rat_core::codec::Backends;
            let gpu = hamster_capture::windows::select_capture_gpu()?;
            let hevc = FfmpegVideo::new();
            let av1 = FfmpegVideo::new();
            let (hevc, av1, pyro) = match gpu {
                Some(gpu) => (
                    hevc.hardware_gpu(gpu.clone()),
                    av1.hardware_gpu(gpu.clone()),
                    futures_lite::future::block_on(PyroWave::builder().hardware_gpu(&gpu).build())?,
                ),
                None => (hevc, av1, futures_lite::future::block_on(PyroWave::new())?),
            };
            Ok(Backends(Backends(hevc, av1), pyro))
        });
        let build = factory.clone();
        let initial = crate::worker_task(move || build())
            .await
            .map_err(|_| Error::Backend("video factory worker failed".into()))??;
        Ok(super::recovery::RecoveringVideo::new(
            initial,
            factory,
            self.generation.clone(),
        ))
    }
}
impl HostBackend for WindowsBackend {
    fn privacy_state(&mut self) -> Result<PrivacyState> {
        self.privacy
            .as_ref()
            .ok_or_else(|| Error::Unsupported("local privacy unavailable".into()))?
            .privacy_state()
    }
    fn set_privacy(&mut self, state: PrivacyState) -> Result<()> {
        self.privacy
            .as_ref()
            .ok_or_else(|| Error::Unsupported("local privacy unavailable".into()))?
            .set_privacy(state)?;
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
