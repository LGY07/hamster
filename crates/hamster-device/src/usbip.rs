//! USB/IP 1.1.1 protocol primitives for the controlled-side virtual USB bridge.
use std::io;
mod bridge;
#[allow(unsafe_code)]
mod installer;
mod keyboard;
pub use installer::install as install_driver;
#[cfg(target_os = "linux")]
mod linux;
pub use bridge::UsbIpBridge;

/// Inspect prerequisites without opening a listener or importing any device.
pub fn system_available() -> io::Result<bool> {
    #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
    {
        let client = std::env::var_os("ProgramFiles")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| "C:/Program Files".into())
            .join("USBip/usbip.exe");
        Ok(installer::driver_running()? && client.is_file())
    }
    #[cfg(target_os = "linux")]
    {
        Ok(linux::available())
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "windows", feature = "usbip-win2")
    )))]
    {
        Ok(false)
    }
}

pub const VERSION: u16 = 0x0111;
pub const OP_REQ_IMPORT: u16 = 0x8003;
pub const OP_REP_IMPORT: u16 = 0x0003;
pub const CMD_SUBMIT: u32 = 0x00000001;
pub const CMD_UNLINK: u32 = 0x00000002;
pub const MAX_TRANSFER: u32 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRequest {
    pub bus_id: String,
}

impl ImportRequest {
    pub fn decode(bytes: &[u8; 40]) -> io::Result<Self> {
        let version = u16::from_be_bytes([bytes[0], bytes[1]]);
        let command = u16::from_be_bytes([bytes[2], bytes[3]]);
        let status = u32::from_be_bytes(bytes[4..8].try_into().expect("fixed header"));
        if version != VERSION || command != OP_REQ_IMPORT || status != 0 {
            return Err(invalid("invalid USB/IP import request"));
        }
        let raw = &bytes[8..40];
        let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
        if end == 0 || raw[end..].iter().any(|byte| *byte != 0) {
            return Err(invalid("invalid USB/IP bus id"));
        }
        let bus_id = std::str::from_utf8(&raw[..end])
            .map_err(|_| invalid("USB/IP bus id is not UTF-8"))?
            .to_owned();
        Ok(Self { bus_id })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubmitRequest {
    pub sequence: u32,
    pub device_id: u32,
    pub direction_in: bool,
    pub endpoint: u8,
    pub transfer_flags: u32,
    pub length: u32,
    pub start_frame: i32,
    pub packet_count: u32,
    pub interval: u32,
    pub setup: [u8; 8],
}

impl SubmitRequest {
    /// Decode the fixed 48-byte USB/IP CMD_SUBMIT header. Isochronous transfers are rejected.
    pub fn decode(bytes: &[u8; 48]) -> io::Result<Self> {
        let command = be_u32(&bytes[0..4]);
        let direction = be_u32(&bytes[12..16]);
        let endpoint = be_u32(&bytes[16..20]);
        let length = be_u32(&bytes[24..28]) as i32;
        let packet_count = be_u32(&bytes[32..36]);
        if command != CMD_SUBMIT
            || direction > 1
            || endpoint > 15
            || length < 0
            || length as u32 > MAX_TRANSFER
            // Linux uses zero; usbip-win2 uses signed -1 for non-ISO requests.
            || !matches!(packet_count, 0 | u32::MAX)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "unsupported or invalid USB/IP submit request: command={command:#x}, direction={direction}, endpoint={endpoint}, length={length}, packet_count={}",
                    packet_count as i32
                ),
            ));
        }
        Ok(Self {
            sequence: be_u32(&bytes[4..8]),
            device_id: be_u32(&bytes[8..12]),
            direction_in: direction == 1,
            endpoint: endpoint as u8,
            transfer_flags: be_u32(&bytes[20..24]),
            length: length as u32,
            start_frame: be_u32(&bytes[28..32]) as i32,
            packet_count,
            interval: be_u32(&bytes[36..40]),
            setup: bytes[40..48].try_into().expect("fixed setup packet"),
        })
    }
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes.try_into().expect("four-byte field"))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_request_requires_valid_header_and_bus_id() {
        let mut bytes = [0; 40];
        bytes[..2].copy_from_slice(&VERSION.to_be_bytes());
        bytes[2..4].copy_from_slice(&OP_REQ_IMPORT.to_be_bytes());
        bytes[8..15].copy_from_slice(b"1-2.3\0\0");
        assert_eq!(ImportRequest::decode(&bytes).unwrap().bus_id, "1-2.3");
        bytes[2] = 0;
        assert_eq!(
            ImportRequest::decode(&bytes).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn submit_header_decodes_bounded_non_iso_request() {
        let mut bytes = [0; 48];
        bytes[..4].copy_from_slice(&CMD_SUBMIT.to_be_bytes());
        bytes[4..8].copy_from_slice(&7_u32.to_be_bytes());
        bytes[8..12].copy_from_slice(&9_u32.to_be_bytes());
        bytes[12..16].copy_from_slice(&1_u32.to_be_bytes());
        bytes[16..20].copy_from_slice(&3_u32.to_be_bytes());
        bytes[24..28].copy_from_slice(&512_u32.to_be_bytes());
        bytes[40..48].copy_from_slice(&[0x80, 6, 0, 1, 0, 0, 18, 0]);
        let request = SubmitRequest::decode(&bytes).unwrap();
        assert_eq!(request.sequence, 7);
        assert_eq!(request.device_id, 9);
        assert!(request.direction_in);
        assert_eq!(request.endpoint, 3);
        assert_eq!(request.length, 512);
        assert_eq!(request.setup, [0x80, 6, 0, 1, 0, 0, 18, 0]);
        bytes[32..36].copy_from_slice(&(-1_i32).to_be_bytes());
        assert_eq!(
            SubmitRequest::decode(&bytes).unwrap().packet_count,
            u32::MAX
        );
        for count in [1_i32, -2] {
            bytes[32..36].copy_from_slice(&count.to_be_bytes());
            let error = SubmitRequest::decode(&bytes).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains(&format!("packet_count={count}")));
        }
        bytes[32..36].copy_from_slice(&1_u32.to_be_bytes());
        assert_eq!(
            SubmitRequest::decode(&bytes).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}
