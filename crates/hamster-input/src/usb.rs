//! Physical USB ownership, implemented by Android USB APIs/nusb or other OS backends.
//! Virtual USB injection at the remote host is a separate integration.
use crate::DeviceId;
pub use rat_core::input::usb::{
    UsbCompletion, UsbData, UsbDevice, UsbMessage, UsbOperation, UsbRequest,
};
use std::io;

/// The owner must arbitrate parsed input versus USB passthrough at interface granularity.
/// After claiming an interface, suppress parsed events from that interface to avoid duplicates.
/// A USB backend must not report successful claims/transfers without actual OS support.
#[allow(async_fn_in_trait)]
pub trait UsbCapture {
    /// Enumerate permitted physical devices. Platform authorization is a local operation;
    /// a remote request must never implicitly grant OS access.
    async fn devices(&mut self) -> io::Result<Vec<UsbDevice>>;
    /// Queue a validated host request without waiting for its terminal completion.
    /// Track IDs per attachment, reject duplicates, and complete each accepted request once.
    /// ClaimInterface requires exclusive ownership. Unsupported operations complete as Unsupported.
    /// Cancellation of this future must leave the request either unaccepted or observable
    /// through next_event; the caller must never blindly retry the same request ID.
    async fn submit(&mut self, request: UsbRequest) -> io::Result<()>;
    /// Supply ordered OUT chunks for an accepted request. Reject unknown IDs, wrong direction,
    /// gaps, overlap and bytes beyond the declared length; submit OUT transfers only when complete.
    async fn write_data(&mut self, data: UsbData) -> io::Result<()>;
    /// Emit only Attach/Detach/Data/Complete. IN chunks precede completion and must match its
    /// actual_length. Dropping the future must not discard an event. Use bounded queues.
    async fn next_event(&mut self) -> io::Result<Option<UsbMessage>>;
    /// Cancel pending work and release every owned interface for this attachment.
    /// Idempotent; physical detach/disconnect must also release resources. Drop is best-effort
    /// cleanup, while this method reports errors. Never reuse an attachment's DeviceId.
    async fn release(&mut self, device: DeviceId) -> io::Result<()>;
}
