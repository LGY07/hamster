//! Physical USB lives on the controller; virtual USB lives on the host.
//! Requests are host -> controller, announcements/completions controller -> host.
//! Data travels in either direction, in bounded chunks on the reliable control channel.
//! This module defines wire contracts only; it does not implement USB virtualization.
use super::DeviceId;
#[cfg(feature = "alloc")]
use crate::{
    Error, Result,
    protocol::{Permissions, Role},
};
#[cfg(feature = "alloc")]
use bytes::Bytes;
use serde::{Deserialize, Serialize};

/// Keeps each serialized message below the existing 1000-byte control payload limit.
pub const MAX_USB_CHUNK: usize = 512;
pub const MAX_USB_TRANSFER: u32 = 1024 * 1024;

/// Unique per device attachment; do not reuse until detach, including after completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TransferId(pub u64);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsbSpeed {
    Low,
    Full,
    High,
    Super,
    SuperPlus,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDevice {
    pub id: DeviceId,
    pub speed: UsbSpeed,
    /// The unmodified 18-byte USB device descriptor. Other descriptors use control requests.
    pub descriptor: [u8; 18],
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferKind {
    Bulk,
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsbOperation {
    /// Raw USB setup packet in USB byte order; wLength determines data length.
    Control {
        setup: [u8; 8],
    },
    /// Endpoint includes its USB direction bit. Endpoint zero uses Control instead.
    Transfer {
        endpoint: u8,
        kind: TransferKind,
        length: u32,
    },
    ClaimInterface {
        interface: u8,
    },
    ReleaseInterface {
        interface: u8,
    },
    SetConfiguration {
        configuration: u8,
    },
    SetAlternateSetting {
        interface: u8,
        alternate: u8,
    },
    ClearHalt {
        endpoint: u8,
    },
    Reset,
    /// The target request still receives exactly one terminal completion.
    Cancel {
        transfer: TransferId,
    },
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbRequest {
    pub device: DeviceId,
    pub id: TransferId,
    /// 1..=60000 ms, enforced by the physical backend; no infinite requests.
    pub timeout_ms: u32,
    pub operation: UsbOperation,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub struct UsbData {
    pub device: DeviceId,
    pub transfer: TransferId,
    pub offset: u32,
    pub data: Bytes,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsbStatus {
    Success,
    Stall,
    Cancelled,
    TimedOut,
    Disconnected,
    Unsupported,
    PermissionDenied,
    Error,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbCompletion {
    pub device: DeviceId,
    pub transfer: TransferId,
    pub status: UsbStatus,
    /// Actual bytes transferred, including partial transfers on error.
    pub actual_length: u32,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg(feature = "alloc")]
pub enum UsbMessage {
    Attach(UsbDevice),
    Detach { device: DeviceId },
    Request(UsbRequest),
    Data(UsbData),
    Complete(UsbCompletion),
}
#[cfg(feature = "alloc")]
fn valid_endpoint(endpoint: u8) -> bool {
    endpoint & 0x70 == 0 && endpoint & 0x0f != 0
}
#[cfg(feature = "alloc")]
impl UsbMessage {
    pub fn allowed(&self, sender: Role, permissions: Permissions) -> bool {
        permissions.usb
            && match self {
                Self::Attach(_) | Self::Detach { .. } | Self::Complete(_) => {
                    sender == Role::Controller
                }
                Self::Request(_) => sender == Role::Host,
                Self::Data(_) => true,
            }
    }
    /// Stateless wire validation. Backends must additionally track attachment, interface
    /// ownership, request IDs, data direction/offsets, declared lengths and completions.
    pub fn validate(&self) -> Result<()> {
        let valid = match self {
            Self::Attach(device) => device.descriptor[0] == 18 && device.descriptor[1] == 1,
            Self::Detach { .. } => true,
            Self::Request(request) => {
                (1..=60_000).contains(&request.timeout_ms)
                    && match request.operation {
                        UsbOperation::Transfer {
                            endpoint, length, ..
                        } => valid_endpoint(endpoint) && length <= MAX_USB_TRANSFER,
                        UsbOperation::ClearHalt { endpoint } => valid_endpoint(endpoint),
                        UsbOperation::Cancel { transfer } => transfer != request.id,
                        _ => true,
                    }
            }
            Self::Data(data) => {
                !data.data.is_empty()
                    && data.data.len() <= MAX_USB_CHUNK
                    && data
                        .offset
                        .checked_add(data.data.len() as u32)
                        .is_some_and(|end| end <= MAX_USB_TRANSFER)
            }
            Self::Complete(completion) => completion.actual_length <= MAX_USB_TRANSFER,
        };
        if valid {
            Ok(())
        } else {
            Err(Error::Protocol("invalid USB message".into()))
        }
    }
    pub fn buffered_size(&self) -> usize {
        match self {
            Self::Data(data) => data.data.len() + 128,
            _ => 256,
        }
    }
}
