#![cfg(feature = "alloc")]
use rat_core::{
    input::{
        ContactPhase, DeviceId, InputEvent, MAX_CONTACTS, TouchContact, TouchFrame, TouchpadEvent,
        usb::*,
    },
    protocol::{Message, Permissions, Role},
};

fn contact(id: u32) -> TouchContact {
    TouchContact {
        id,
        phase: ContactPhase::Down,
        x: 123,
        y: 456,
        pressure: Some(789),
    }
}
fn wire_roundtrip(message: Message) {
    let bytes = postcard::to_allocvec(&message).unwrap();
    assert!(
        bytes.len() < 1000,
        "WireMessage::Data must fit the control channel"
    );
    assert_eq!(postcard::from_bytes::<Message>(&bytes).unwrap(), message);
}
#[test]
fn touch_permissions_and_contact_bounds() {
    let frame = TouchFrame {
        device: DeviceId(u64::MAX),
        contacts: (0..MAX_CONTACTS as u32).map(contact).collect(),
    };
    let event = InputEvent::Touchscreen(frame.clone());
    assert!(event.validate().is_ok());
    assert!(!event.allowed(Permissions {
        mouse: true,
        ..Permissions::default()
    }));
    assert!(event.allowed(Permissions {
        touchscreen: true,
        ..Permissions::default()
    }));
    wire_roundtrip(Message::Input(event));
    let pad = InputEvent::Touchpad {
        device: frame.device,
        event: TouchpadEvent::Contacts(frame.contacts.clone()),
    };
    assert!(pad.validate().is_ok());
    assert!(!pad.allowed(Permissions {
        touchscreen: true,
        ..Permissions::default()
    }));
    wire_roundtrip(Message::Input(pad));
    for contacts in [
        vec![],
        vec![contact(1), contact(1)],
        (0..=MAX_CONTACTS as u32).map(contact).collect(),
    ] {
        assert!(
            InputEvent::Touchscreen(TouchFrame {
                device: frame.device,
                contacts
            })
            .validate()
            .is_err()
        );
    }
    assert!(InputEvent::ReleaseAll.allowed(Permissions::default()));
}
#[test]
fn usb_direction_permissions_and_wire_budget() {
    let permissions = Permissions {
        usb: true,
        ..Permissions::default()
    };
    let device = DeviceId(u64::MAX);
    let transfer = TransferId(u64::MAX);
    let messages = [
        (
            UsbMessage::Attach(UsbDevice {
                id: device,
                speed: UsbSpeed::High,
                descriptor: [18, 1, 0, 2, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            }),
            Role::Controller,
        ),
        (UsbMessage::Detach { device }, Role::Controller),
        (
            UsbMessage::Request(UsbRequest {
                device,
                id: transfer,
                timeout_ms: 1000,
                operation: UsbOperation::Transfer {
                    endpoint: 0x81,
                    kind: TransferKind::Interrupt,
                    length: 512,
                },
            }),
            Role::Host,
        ),
        (
            UsbMessage::Complete(UsbCompletion {
                device,
                transfer,
                status: UsbStatus::Success,
                actual_length: 512,
            }),
            Role::Controller,
        ),
    ];
    for (message, sender) in messages {
        assert!(message.validate().is_ok());
        assert!(message.allowed(sender, permissions));
        let reverse = match sender {
            Role::Host => Role::Controller,
            Role::Controller => Role::Host,
        };
        assert!(!message.allowed(reverse, permissions));
        assert!(!message.allowed(sender, Permissions::default()));
        wire_roundtrip(Message::Usb(message));
    }
    let data = UsbMessage::Data(UsbData {
        device,
        transfer,
        offset: MAX_USB_TRANSFER - MAX_USB_CHUNK as u32,
        data: vec![255; MAX_USB_CHUNK].into(),
    });
    assert!(data.validate().is_ok());
    assert!(data.allowed(Role::Host, permissions) && data.allowed(Role::Controller, permissions));
    wire_roundtrip(Message::Usb(data));
}
#[test]
fn usb_rejects_bad_lengths_endpoints_timeouts_and_cancel() {
    for (offset, length) in [
        (0, 0),
        (0, MAX_USB_CHUNK + 1),
        (u32::MAX, 1),
        (MAX_USB_TRANSFER, 1),
    ] {
        assert!(
            UsbMessage::Data(UsbData {
                device: DeviceId(1),
                transfer: TransferId(1),
                offset,
                data: vec![0; length].into()
            })
            .validate()
            .is_err()
        );
    }
    for (timeout_ms, operation) in [
        (0, UsbOperation::Reset),
        (60_001, UsbOperation::Reset),
        (
            1,
            UsbOperation::Transfer {
                endpoint: 0x80,
                kind: TransferKind::Bulk,
                length: 1,
            },
        ),
        (
            1,
            UsbOperation::Transfer {
                endpoint: 0x91,
                kind: TransferKind::Bulk,
                length: 1,
            },
        ),
        (
            1,
            UsbOperation::Transfer {
                endpoint: 1,
                kind: TransferKind::Bulk,
                length: MAX_USB_TRANSFER + 1,
            },
        ),
        (
            1,
            UsbOperation::Cancel {
                transfer: TransferId(1),
            },
        ),
    ] {
        assert!(
            UsbMessage::Request(UsbRequest {
                device: DeviceId(1),
                id: TransferId(1),
                timeout_ms,
                operation
            })
            .validate()
            .is_err()
        );
    }
    assert!(
        UsbMessage::Complete(UsbCompletion {
            device: DeviceId(1),
            transfer: TransferId(1),
            status: UsbStatus::Success,
            actual_length: MAX_USB_TRANSFER + 1
        })
        .validate()
        .is_err()
    );
}
#[test]
fn new_permissions_cannot_exceed_host_capabilities() {
    let old = Permissions {
        keyboard: true,
        mouse: true,
        ..Permissions::default()
    };
    let new = Permissions {
        touchpad: true,
        touchscreen: true,
        usb: true,
        ..Permissions::default()
    };
    assert_eq!(old.intersect(new), Permissions::default());
    assert_eq!(new.intersect(new), new);
}

#[test]
fn committed_text_requires_keyboard_permission_and_bounded_utf8_chunks() {
    use rat_core::{
        input::InputEvent,
        protocol::{Message, Permissions},
    };
    let text = "中文🙂".repeat(25);
    let event = InputEvent::Text(text);
    assert!(event.validate().is_ok());
    assert!(!event.allowed(Permissions::default()));
    assert!(event.allowed(Permissions {
        keyboard: true,
        ..Default::default()
    }));
    let message = Message::Input(event);
    let encoded = postcard::to_allocvec(&message).unwrap();
    assert_eq!(postcard::from_bytes::<Message>(&encoded).unwrap(), message);
    for text in [
        String::new(),
        "x".repeat(257),
        "bad\0text".into(),
        "🙂".repeat(65),
    ] {
        assert!(InputEvent::Text(text).validate().is_err());
    }
}
