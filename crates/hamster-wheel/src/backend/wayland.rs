//! Wayland desktop capture; input injection is implemented in hamster-device.
use super::{PlatformBackend, VideoCapture};
use crate::{Error, Result};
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
pub struct WaylandCapture(Option<super::portal::Capture>);
impl VideoCapture for WaylandCapture {
    async fn prepare(&mut self) -> Result<()> {
        self.0 = Some(super::portal::Capture::start().await?);
        Ok(())
    }
    async fn capture(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        if self.0.is_none() {
            self.0 = Some(super::portal::Capture::start().await?);
        }
        self.0
            .as_mut()
            .expect("initialized portal capture")
            .pixels(format)
            .await
    }
}
impl PlatformBackend for WaylandBackend {
    type Capture = WaylandCapture;
    fn capture_source(&self) -> Self::Capture {
        WaylandCapture(None)
    }
}
impl HostBackend for WaylandBackend {
    fn privacy_state(&mut self) -> Result<PrivacyState> {
        Err(Error::Unsupported(
            "privacy state inspection is unavailable".into(),
        ))
    }
    fn set_privacy(&mut self, _: PrivacyState) -> Result<()> {
        Err(Error::Unsupported("privacy control is unavailable".into()))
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
