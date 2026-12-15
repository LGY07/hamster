//! Wayland desktop capture; input injection is implemented in hamster-device.
use super::PlatformBackend;
use crate::{Error, Result};
use hamster_capture::{PrivacyControl, UnsupportedPrivacy, wayland::WaylandCapture};
use hamster_device::{DeviceBackend, TimedInput, wayland::WaylandDevice};
use rat_core::backend::HostBackend;
use rat_core::protocol::*;

pub struct WaylandBackend {
    input: WaylandDevice,
    usb: Option<hamster_device::usbip::UsbIpBridge>,
}
impl WaylandBackend {
    pub fn new() -> Result<Self> {
        let input = WaylandDevice::new()?;
        Ok(Self {
            input,
            usb: hamster_device::usbip::UsbIpBridge::system()?,
        })
    }
}
impl PlatformBackend for WaylandBackend {
    type Video = super::HostVideo;
    async fn video_codecs(&self) -> Result<Self::Video> {
        use rat_core::codec::Backends;
        Ok(Backends(
            Backends(
                rat_backend::codec::FfmpegVideo::new(),
                rat_backend::codec::FfmpegVideo::new(),
            ),
            rat_backend::codec::PyroWave::new().await?,
        ))
    }
    type Capture = WaylandCapture;
    type Audio = hamster_capture::audio::Capture;
    async fn audio_source(format: AudioFormat, epoch: std::time::Instant) -> Result<Self::Audio> {
        hamster_capture::audio::start(format, epoch).await
    }
    fn capture_source(&self) -> Self::Capture {
        WaylandCapture::default()
    }
}
impl HostBackend for WaylandBackend {
    fn privacy_state(&mut self) -> Result<PrivacyState> {
        UnsupportedPrivacy.privacy_state()
    }
    fn set_privacy(&mut self, state: PrivacyState) -> Result<()> {
        UnsupportedPrivacy.set_privacy(state).map(|_| ())
    }
    fn play_microphone(&mut self, f: &AudioFormat, p: &MediaPacket) -> Result<()> {
        super::no_microphone(f, p)
    }
    fn inject_input(&mut self, event: &InputEvent) -> Result<()> {
        self.input.apply(event)
    }
    fn release_all(&mut self) -> Result<()> {
        self.input.release_all()
    }
}
impl DeviceBackend for WaylandBackend {
    fn capabilities(&self) -> Permissions {
        let mut capabilities = self.input.capabilities();
        capabilities.usb = self.usb.is_some();
        capabilities
    }
    fn apply_usb(&mut self, message: &rat_core::input::usb::UsbMessage) -> Result<()> {
        self.usb
            .as_mut()
            .ok_or_else(|| Error::Unsupported("vhci-hcd sysfs interface is unavailable".into()))?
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
        self.input.apply(&input.event)
    }
    fn release_input(&mut self) -> Result<()> {
        self.input.release_all()
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn hid_is_translated_to_evdev() {
        assert_eq!(hamster_device::wayland::evdev(4), Some(30));
        assert_eq!(hamster_device::wayland::evdev(228), Some(97));
        assert_eq!(hamster_device::wayland::evdev(0xffff), None);
    }
}
