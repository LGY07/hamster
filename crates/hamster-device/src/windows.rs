//! Windows keyboard and pointer injection via SendInput.
use rat_core::input::TouchpadEvent;
use rat_core::{Error, Result, input::InputEvent};
use std::collections::{BTreeMap, BTreeSet};
#[path = "windows_touch.rs"]
mod touch;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

#[derive(Default)]
pub struct WindowsDevice {
    touch: Option<touch::Touch>,
    touch_denied: bool,
    pads: BTreeMap<u64, crate::touchpad::Touchpad>,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u8>,
}
impl WindowsDevice {
    pub fn new() -> Result<Self> {
        Ok(Self {
            touch: Some(touch::Touch::new()?),
            touch_denied: false,
            pads: BTreeMap::new(),
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
        })
    }
    pub fn apply(&mut self, event: &InputEvent) -> Result<()> {
        event.validate()?;
        match *event {
            InputEvent::Key { usage, pressed } => {
                key(usage, pressed)?;
                if pressed {
                    self.keys.insert(usage);
                } else {
                    self.keys.remove(&usage);
                }
                Ok(())
            }
            InputEvent::MouseButton { button: b, pressed } => {
                button(b, pressed)?;
                if pressed {
                    self.buttons.insert(b);
                } else {
                    self.buttons.remove(&b);
                }
                Ok(())
            }
            InputEvent::MouseMove { dx, dy } => mouse(dx, dy, 0, MOUSEEVENTF_MOVE),
            InputEvent::MouseAbsolute { x, y } => mouse(
                i32::from(x),
                i32::from(y),
                0,
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            ),
            InputEvent::MouseWheel {
                horizontal,
                vertical,
            } => {
                if vertical != 0 {
                    mouse(0, 0, (i32::from(vertical) * 120) as u32, MOUSEEVENTF_WHEEL)?;
                }
                if horizontal != 0 {
                    mouse(
                        0,
                        0,
                        (i32::from(horizontal) * 120) as u32,
                        MOUSEEVENTF_HWHEEL,
                    )?;
                }
                Ok(())
            }
            InputEvent::Touchscreen(ref frame) => {
                if self.touch_denied {
                    return Err(Error::Unsupported("synthetic touch disabled on this desktop; keyboard and mouse remain available".into()));
                }
                if self.touch.is_none() {
                    self.touch = Some(touch::Touch::new()?);
                }
                let result = self
                    .touch
                    .as_mut()
                    .unwrap()
                    .apply(frame.device, &frame.contacts);
                if matches!(&result, Err(Error::Unsupported(_))) {
                    self.touch_denied = true;
                    self.touch.take(); // Destroy the native device; do not retain partially injected contacts.
                }
                result
            }
            InputEvent::Touchpad { device, ref event } => match event {
                TouchpadEvent::Motion { dx, dy } => {
                    self.apply(&InputEvent::MouseMove { dx: *dx, dy: *dy })
                }
                TouchpadEvent::Scroll {
                    horizontal,
                    vertical,
                } => self.apply(&InputEvent::MouseWheel {
                    horizontal: *horizontal,
                    vertical: *vertical,
                }),
                TouchpadEvent::Button { button, pressed } => self.apply(&InputEvent::MouseButton {
                    button: *button,
                    pressed: *pressed,
                }),
                TouchpadEvent::Contacts(contacts) => {
                    if !self.pads.contains_key(&device.0) && self.pads.len() >= 16 {
                        return Err(Error::Protocol("too many touchpad devices".into()));
                    }
                    let (next, event) = self
                        .pads
                        .entry(device.0)
                        .or_default()
                        .plan(device, contacts)?;
                    if let Some(event) = event {
                        self.apply(&event)?;
                    }
                    self.pads.insert(device.0, next);
                    Ok(())
                }
            },
            InputEvent::Text(ref text) => unicode_text(text),
            InputEvent::ReleaseAll => self.release_all(),
        }
    }
    pub fn release_all(&mut self) -> Result<()> {
        let mut error = None;
        self.pads.clear();
        if let Some(touch) = &mut self.touch
            && let Err(e) = touch.release()
        {
            if matches!(&e, Error::Unsupported(_)) {
                self.touch_denied = true;
                self.touch.take();
            }
            error = Some(e);
        }
        for key_usage in self.keys.clone() {
            match key(key_usage, false) {
                Ok(()) => {
                    self.keys.remove(&key_usage);
                }
                Err(e) => error = Some(e),
            }
        }
        for held_button in self.buttons.clone() {
            match button(held_button, false) {
                Ok(()) => {
                    self.buttons.remove(&held_button);
                }
                Err(e) => error = Some(e),
            }
        }
        error.map_or(Ok(()), Err)
    }
}
impl Drop for WindowsDevice {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}
// SendInput may report zero without setting an error when UIPI blocks injection.
// Keep media alive for desktop/authorization failures, but preserve other I/O errors.
fn send_error(error: std::io::Error) -> Error {
    match error.raw_os_error() {
        Some(0 | 5) => Error::Unsupported(format!(
            "Windows SendInput unavailable on this desktop (os error {}); check session, integrity level and UIPI",
            error.raw_os_error().unwrap()
        )),
        _ => Error::Io(error),
    }
}
fn send(input: INPUT) -> Result<()> {
    // SAFETY: INPUT is initialized and the pointer/size describe one live value.
    if unsafe {
        windows_sys::Win32::Foundation::SetLastError(0);
        SendInput(1, &input, std::mem::size_of::<INPUT>() as i32)
    } == 1
    {
        Ok(())
    } else {
        Err(send_error(std::io::Error::last_os_error()))
    }
}
fn unicode_text(text: &str) -> Result<()> {
    // Submit down/up together, including both surrogate units for non-BMP characters.
    for character in text.chars() {
        let mut units = [0u16; 2];
        let inputs: Vec<INPUT> = character
            .encode_utf16(&mut units)
            .iter()
            .flat_map(|unit| {
                [0, KEYEVENTF_KEYUP].map(|up| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: *unit,
                            dwFlags: KEYEVENTF_UNICODE | up,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                })
            })
            .collect();
        // SAFETY: All INPUT values are initialized and the slice remains live during SendInput.
        let sent = unsafe {
            windows_sys::Win32::Foundation::SetLastError(0);
            SendInput(
                inputs.len() as u32,
                inputs.as_ptr(),
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        if sent != inputs.len() as u32 {
            let error = send_error(std::io::Error::last_os_error());
            // Best-effort release after partial injection; never retry already inserted text.
            for unit in character.encode_utf16(&mut units) {
                let _ = send(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: 0,
                            wScan: *unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
            return Err(error);
        }
    }
    Ok(())
}
fn mouse(dx: i32, dy: i32, data: u32, flags: u32) -> Result<()> {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}
// USB HID page 7 -> Set-1 physical scan code. Never reinterpret unknown codes as VK values.
pub fn scan(usage: u16) -> Option<(u16, bool)> {
    let code = match usage {
        4..=29 => [
            0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31,
            0x18, 0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
        ][(usage - 4) as usize],
        30..=38 => usage - 28,
        39 => 0x0b,
        40 => 0x1c,
        41 => 1,
        42 => 0x0e,
        43 => 0x0f,
        44 => 0x39,
        45 => 0x0c,
        46 => 0x0d,
        47 => 0x1a,
        48 => 0x1b,
        49 => 0x2b,
        50 => 0x2b,
        51 => 0x27,
        52 => 0x28,
        53 => 0x29,
        54 => 0x33,
        55 => 0x34,
        56 => 0x35,
        57 => 0x3a,
        58..=67 => usage - 58 + 0x3b,
        68 => 0x57,
        69 => 0x58,
        70 => 0x137,
        71 => 0x46,
        73 => 0x152,
        74 => 0x147,
        75 => 0x149,
        76 => 0x153,
        77 => 0x14f,
        78 => 0x151,
        79 => 0x14d,
        80 => 0x14b,
        81 => 0x150,
        82 => 0x148,
        83 => 0x145,
        84 => 0x135,
        85 => 0x37,
        86 => 0x4a,
        87 => 0x4e,
        88 => 0x11c,
        89..=97 => [0x4f, 0x50, 0x51, 0x4b, 0x4c, 0x4d, 0x47, 0x48, 0x49][(usage - 89) as usize],
        98 => 0x52,
        99 => 0x53,
        100 => 0x56,
        101 => 0x15d,
        224 => 0x1d,
        225 => 0x2a,
        226 => 0x38,
        227 => 0x15b,
        228 => 0x11d,
        229 => 0x36,
        230 => 0x138,
        231 => 0x15c,
        _ => return None,
    };
    Some((code & 0xff, code > 0xff))
}
fn key(usage: u16, pressed: bool) -> Result<()> {
    let (code, extended) =
        scan(usage).ok_or_else(|| Error::Unsupported("unmapped HID key".into()))?;
    send(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: code,
                dwFlags: KEYEVENTF_SCANCODE
                    | if extended { KEYEVENTF_EXTENDEDKEY } else { 0 }
                    | if pressed { 0 } else { KEYEVENTF_KEYUP },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    })
}
fn button(button: u8, pressed: bool) -> Result<()> {
    let data = match button {
        3 => 1, // XBUTTON1
        4 => 2, // XBUTTON2
        _ => 0,
    };
    let (down, up) = match button {
        0 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        1 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        3 | 4 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP),
        _ => return Err(Error::Unsupported("unmapped mouse button".into())),
    };
    mouse(0, 0, data, if pressed { down } else { up })
}

impl crate::DeviceBackend for WindowsDevice {
    fn capabilities(&self) -> rat_core::protocol::Permissions {
        rat_core::protocol::Permissions {
            keyboard: true,
            mouse: true,
            touchpad: true,
            touchscreen: self.touch.is_some(),
            ..Default::default()
        }
    }
    fn apply_input(&mut self, input: &crate::TimedInput) -> Result<()> {
        self.apply(&input.event)
    }
    fn release_input(&mut self) -> Result<()> {
        self.release_all()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn send_input_denial_is_nonfatal_but_other_io_errors_are_preserved() {
        for code in [0, 5] {
            assert!(matches!(
                send_error(std::io::Error::from_raw_os_error(code)),
                Error::Unsupported(_)
            ));
        }
        assert!(
            matches!(send_error(std::io::Error::from_raw_os_error(8)), Error::Io(error) if error.raw_os_error() == Some(8))
        );
    }
    #[test]
    fn hid_mapping_keeps_extended_keys_distinct() {
        assert_eq!(scan(4), Some((0x1e, false)));
        assert_eq!(scan(224), Some((0x1d, false)));
        assert_eq!(scan(228), Some((0x1d, true)));
        assert_eq!(scan(88), Some((0x1c, true)));
        assert_eq!(scan(40), Some((0x1c, false)));
        assert_eq!(scan(0xffff), None);
    }
}
