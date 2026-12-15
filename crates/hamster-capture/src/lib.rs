//! Desktop video, system output audio and local privacy control.
//! Sources own their native resources and release them when dropped. No network/session or
//! device-input implementation belongs in this crate. Futures need not be Send: platform
//! surfaces may be thread-affine. Sources can be polled by any executor; no compio runtime is required.
#![deny(unsafe_code)]
use rat_core::protocol::{PrivacyState, VideoFormat};
pub use rat_core::{Error, Result};

#[allow(unsafe_code)]
pub mod audio;
#[cfg(any(all(target_os = "linux", feature = "wayland"), test))]
mod native;
#[cfg(all(target_os = "linux", feature = "wayland"))]
mod portal;
#[cfg(all(target_os = "windows", feature = "windows"))]
#[allow(unsafe_code)]
pub mod privacy_windows;
#[cfg(all(target_os = "linux", feature = "wayland"))]
pub mod wayland;
#[cfg(all(target_os = "windows", feature = "windows"))]
#[allow(unsafe_code)]
pub mod windows;

/// A video source prepared locally before accepting a controller.
#[allow(async_fn_in_trait)]
pub trait VideoCapture {
    /// Complete local authorization outside the network handshake deadline. Idempotent.
    async fn prepare(&mut self) -> Result<()> {
        Ok(())
    }
    /// Return tightly packed RGB24 at the requested dimensions; preserve capture ordering.
    /// Cancellation may abandon a request, but must not invalidate subsequent requests.
    async fn capture(&mut self, format: &VideoFormat) -> Result<Vec<u8>>;
}

/// Timestamped system output in interleaved S16LE at the format supplied to the source.
/// Dropping the source stops its worker. A pending read may be cancelled and retried.
#[allow(async_fn_in_trait)]
pub trait AudioCapture {
    async fn next_chunk(&mut self) -> Result<audio::Chunk>;
}

/// Local black-screen and output-mute control; never change encoded content or capture audio.
/// Implementations apply changes transactionally and restore owned state on drop. A successful
/// response describes the applied overlay/mute state, not verified physical monitor sleep.
pub trait PrivacyControl: Send {
    fn privacy_state(&self) -> Result<PrivacyState>;
    fn set_privacy(&self, state: PrivacyState) -> Result<PrivacyState>;
}

/// Explicit absence of OS support; callers must not advertise privacy capability for this type.
#[derive(Default)]
pub struct UnsupportedPrivacy;
impl PrivacyControl for UnsupportedPrivacy {
    fn privacy_state(&self) -> Result<PrivacyState> {
        Err(Error::Unsupported(
            "local privacy control is unavailable".into(),
        ))
    }
    fn set_privacy(&self, _: PrivacyState) -> Result<PrivacyState> {
        Err(Error::Unsupported(
            "local privacy control is unavailable".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unsupported_privacy_does_not_claim_success_even_for_default_state() {
        assert!(UnsupportedPrivacy.privacy_state().is_err());
        assert!(
            UnsupportedPrivacy
                .set_privacy(PrivacyState::default())
                .is_err()
        );
    }
}
