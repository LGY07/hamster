//! Authenticated host lifecycle and permission-checked dispatch.
use crate::{Error, Result, protocol::*};
pub use rat_core::backend::*;

/// Own for the lifetime of an authenticated, negotiated host session. Drop restores original
/// local privacy state and releases input. Call finish() to observe cleanup failures.
pub struct HostRuntime<B: HostBackend> {
    backend: B,
    negotiated: Negotiated,
    original_privacy: PrivacyState,
    active: bool,
}
impl<B: HostBackend> HostRuntime<B> {
    pub fn new(mut backend: B, negotiated: Negotiated) -> Result<Self> {
        negotiated.video.validate()?;
        negotiated.audio.validate()?;
        let original_privacy = backend.privacy_state()?;
        Ok(Self {
            backend,
            negotiated,
            original_privacy,
            active: true,
        })
    }
    /// Call only for messages from the associated session. Some messages require a response.
    pub fn dispatch(&mut self, message: &Message) -> Result<Option<Message>> {
        if !self.active {
            return Err(Error::Protocol("host runtime closed".into()));
        }
        match message {
            Message::Input(event) if event.allowed(self.negotiated.permissions) => {
                event.validate()?;
                if *event == InputEvent::ReleaseAll {
                    self.backend.release_all()?;
                } else {
                    self.backend.inject_input(event)?;
                }
                Ok(None)
            }
            Message::Usb(message)
                if message.allowed(Role::Controller, self.negotiated.permissions) =>
            {
                message.validate()?;
                self.backend.usb_message(message)?;
                Ok(None)
            }
            Message::SetPrivacy(state) if self.negotiated.permissions.privacy => {
                self.backend.set_privacy(*state)?;
                Ok(Some(Message::PrivacyApplied(*state)))
            }
            Message::Media(packet)
                if packet.track == Track::Microphone && self.negotiated.permissions.microphone =>
            {
                self.backend
                    .play_microphone(&self.negotiated.audio, packet)?;
                Ok(None)
            }
            Message::Ping(id) => Ok(Some(Message::Pong(*id))),
            Message::Pong(_) | Message::RequestKeyframe => Ok(None),
            Message::Close { .. } => {
                self.finish()?;
                Ok(None)
            }
            _ => Err(Error::Protocol("message not permitted on host".into())),
        }
    }
    pub fn finish(&mut self) -> Result<()> {
        if !self.active {
            return Ok(());
        }
        // Try all cleanup operations even if one fails. Keep active on error so Drop retries cleanup.
        let released = self.backend.release_all();
        let usb_released = self.backend.release_usb();
        let restored = self.backend.set_privacy(self.original_privacy);
        if released.is_ok() && usb_released.is_ok() && restored.is_ok() {
            self.active = false;
        }
        released.and(usb_released).and(restored)
    }
}
impl<B: HostBackend> Drop for HostRuntime<B> {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
