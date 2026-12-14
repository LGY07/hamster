//! Parsed OS input, independent of Android/Windows/Linux event representations.
use crate::{DeviceId, InputEvent};
use std::io;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Keyboard,
    Mouse,
    Touchpad,
    Touchscreen,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputDevice {
    pub id: DeviceId,
    pub name: String,
    /// Composite devices may expose several event kinds.
    pub kinds: Vec<InputKind>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureEvent {
    Added(InputDevice),
    Removed(DeviceId),
    Input {
        device: DeviceId,
        /// Monotonic microseconds since this backend started, not wall-clock time.
        timestamp_us: u64,
        event: InputEvent,
    },
}

/// Implement using OS input APIs; e.g. Android KeyEvent, pointer capture and MotionEvent.
/// Callback-based backends may bridge OS callbacks with a bounded queue.
/// Do not synthesize raw contacts if the OS exposes only interpreted gestures.
/// No Send/Sync bound is imposed on platform handles or futures.
#[allow(async_fn_in_trait)]
pub trait InputCapture {
    /// Current devices and actual capabilities; IDs are stable until removal.
    fn devices(&self) -> io::Result<Vec<InputDevice>>;
    /// Begin capture only after any required platform permission/focus acquisition succeeds.
    /// An error must leave this device uncaptured. Repeated starts are idempotent.
    async fn start(&mut self, device: DeviceId) -> io::Result<()>;
    /// Stop capture and release pointer capture/focus. Must be idempotent.
    /// The caller releases remote held state on stop/removal/focus loss/disconnect.
    async fn stop(&mut self, device: DeviceId) -> io::Result<()>;
    /// Wait without blocking the executor. None means the source has shut down.
    /// Cancellation must not discard an event; overflow must be reported as an error,
    /// never silently drop a key/contact release. Removed ends capture of that device.
    async fn next_event(&mut self) -> io::Result<Option<CaptureEvent>>;
}
