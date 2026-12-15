//! Local boot-protocol USB HID keyboard exposed by the USB/IP bridge.
use rat_core::input::DeviceId;
use std::collections::BTreeSet;

pub(super) const ID: DeviceId = DeviceId(u64::MAX);
pub(super) const DEVICE: [u8; 18] = [
    18, 1, 0x00, 0x02, 0, 0, 0, 8, 0x09, 0x12, 0x01, 0x00, 0x00, 0x01, 0, 0, 0, 1,
];
pub(super) const CONFIG: [u8; 34] = [
    9, 2, 34, 0, 1, 1, 0, 0x80, 25, // configuration
    9, 4, 0, 0, 1, 3, 1, 1, 0, // boot keyboard interface
    9, 0x21, 0x11, 0x01, 0, 1, 0x22, 63, 0, // HID descriptor
    7, 5, 0x81, 3, 8, 0, 10, // interrupt IN endpoint
];
pub(super) const REPORT_DESCRIPTOR: [u8; 63] = [
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01,
    0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0x95, 0x06,
    0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x05, 0x07, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xc0,
];

#[derive(Default)]
pub(super) struct Keyboard {
    held: BTreeSet<u16>,
    protocol: u8,
}

impl Keyboard {
    pub(super) fn set(&mut self, usage: u16, pressed: bool) -> bool {
        if !(4..=0xe7).contains(&usage) {
            return false;
        }
        if pressed {
            self.held.insert(usage);
        } else {
            self.held.remove(&usage);
        }
        true
    }

    pub(super) fn release_all(&mut self) {
        self.held.clear();
    }

    pub(super) fn protocol(&self) -> u8 {
        self.protocol
    }

    pub(super) fn set_protocol(&mut self, protocol: u8) -> bool {
        if protocol > 1 {
            return false;
        }
        self.protocol = protocol;
        true
    }

    pub(super) fn report(&self) -> [u8; 8] {
        let mut report = [0; 8];
        let mut count = 0;
        for &usage in &self.held {
            if (0xe0..=0xe7).contains(&usage) {
                report[0] |= 1 << (usage - 0xe0);
            } else if count < 6 {
                report[2 + count] = usage as u8;
                count += 1;
            } else {
                report[2..].fill(1); // HID ErrorRollOver
                break;
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_modifier_and_keys_until_release() {
        let mut keyboard = Keyboard::default();
        assert!(keyboard.set(0xe1, true));
        assert!(keyboard.set(4, true));
        assert!(keyboard.set(4, true)); // Repeated state updates are idempotent.
        assert_eq!(keyboard.report(), [2, 0, 4, 0, 0, 0, 0, 0]);
        assert!(keyboard.set(4, false));
        assert_eq!(keyboard.report(), [2, 0, 0, 0, 0, 0, 0, 0]);
        keyboard.release_all();
        assert_eq!(keyboard.report(), [0; 8]);
    }

    #[test]
    fn six_key_rollover_is_reported() {
        let mut keyboard = Keyboard::default();
        for usage in 4..=10 {
            keyboard.set(usage, true);
        }
        assert_eq!(&keyboard.report()[2..], &[1; 6]);
    }

    #[test]
    fn boot_and_report_protocol_state_is_retained() {
        let mut keyboard = Keyboard::default();
        assert_eq!(keyboard.protocol(), 0);
        assert!(keyboard.set_protocol(1));
        assert_eq!(keyboard.protocol(), 1);
        assert!(!keyboard.set_protocol(2));
        assert_eq!(keyboard.protocol(), 1);
    }
}
