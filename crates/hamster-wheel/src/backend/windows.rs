use super::PlatformBackend;
use crate::{Error, Result};
pub use hamster_capture::windows::select_capture_gpu;
use hamster_capture::{
    PrivacyControl,
    windows::{WindowsCapture, desktop},
};
use hamster_device::{DeviceBackend, TimedInput, windows::WindowsDevice};
use rat_backend::windows_gpu::WindowsGpu;
use rat_core::backend::HostBackend;
use rat_core::protocol::*;

pub struct WindowsBackend {
    gpu: Option<WindowsGpu>,
    input: Option<WindowsDevice>,
    input_desktop: Option<desktop::Desktop>,
    original_desktop: usize,
    touchscreen: bool,
    usb: Option<hamster_device::usbip::UsbIpBridge>,
    privacy: Option<hamster_capture::privacy_windows::Privacy>,
}
impl WindowsBackend {
    pub fn new(gpu: Option<WindowsGpu>) -> Result<Self> {
        let input = WindowsDevice::new().unwrap_or_else(|error| {
            tracing::warn!(%error, "synthetic touch unavailable; retaining keyboard and mouse support");
            WindowsDevice::default()
        });
        let touchscreen = input.capabilities().touchscreen;
        drop(input);
        Ok(Self {
            gpu,
            input: None,
            input_desktop: None,
            original_desktop: 0,
            touchscreen,
            usb: hamster_device::usbip::UsbIpBridge::system()?,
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
        WindowsCapture::new(self.gpu.clone())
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
        match &self.gpu {
            Some(gpu) => {
                rat_backend::codec::PyroWave::builder()
                    .hardware_gpu(gpu)
                    .build()
                    .await
            }
            None => rat_backend::codec::PyroWave::new().await,
        }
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
