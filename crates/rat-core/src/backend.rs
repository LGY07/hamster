//! Host OS integration. Implementations must report actual capabilities, never simulated success.
use crate::{Error, Result, protocol::*};

pub trait HostBackend: Send {
    /// Read real local display/audio state before the session changes it.
    fn privacy_state(&mut self) -> Result<PrivacyState>;
    /// Transactional: on error restore the previous state. Black screen must leave capture usable;
    /// mute must affect local output only, leaving system-audio capture usable.
    fn set_privacy(&mut self, state: PrivacyState) -> Result<()>;
    fn inject_input(&mut self, event: &InputEvent) -> Result<()>;
    /// Handle physical-device announcements, IN data and completions on the virtual USB host.
    /// The application sends resulting requests/OUT data through Session::send(Message::Usb).
    fn usb_message(&mut self, _message: &crate::input::usb::UsbMessage) -> Result<()> {
        Err(Error::Unsupported(
            "USB virtualization backend unavailable".into(),
        ))
    }
    fn play_microphone(&mut self, format: &AudioFormat, packet: &MediaPacket) -> Result<()>;
    /// Release held keys/buttons/contacts; must be idempotent. Does not detach USB devices.
    fn release_all(&mut self) -> Result<()>;
    /// Detach virtual USB devices and cancel work on session cleanup, independently of input
    /// focus/ReleaseAll. Backends implementing usb_message must override this method.
    fn release_usb(&mut self) -> Result<()> {
        Ok(())
    }
}
