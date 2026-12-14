//! Native Linux input injection using uinput. Run synchronous methods on an input worker.
use crate::contacts::Contacts;
use evdev::{
    AbsInfo, AbsoluteAxisCode as Abs, AttributeSet, EventType, InputEvent as Event, KeyCode,
    PropType, RelativeAxisCode as Rel, UinputAbsSetup, uinput::VirtualDevice,
};
use rat_core::{
    Error, Result,
    input::{ContactPhase, DeviceId, InputEvent, MAX_CONTACTS, TouchContact, TouchpadEvent},
};
use std::collections::{BTreeMap, BTreeSet};

pub struct WaylandDevice {
    keyboard: VirtualDevice,
    mouse: VirtualDevice,
    absolute: Option<VirtualDevice>,
    held: BTreeSet<u16>,
    touch: BTreeMap<(bool, u64), TouchDevice>,
}
impl WaylandDevice {
    pub fn new() -> Result<Self> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for usage in 0..=255 {
            if let Some(code) = evdev(usage) {
                keys.insert(KeyCode(code));
            }
        }
        let keyboard = VirtualDevice::builder()?
            .name("Hamster keyboard")
            .with_keys(&keys)?
            .build()?;
        let mut buttons = AttributeSet::<KeyCode>::new();
        for code in 272..=276 {
            buttons.insert(KeyCode(code));
        }
        let mut axes = AttributeSet::<Rel>::new();
        for axis in [Rel::REL_X, Rel::REL_Y, Rel::REL_WHEEL, Rel::REL_HWHEEL] {
            axes.insert(axis);
        }
        let mouse = VirtualDevice::builder()?
            .name("Hamster mouse")
            .with_keys(&buttons)?
            .with_relative_axes(&axes)?
            .build()?;
        Ok(Self {
            keyboard,
            mouse,
            absolute: None,
            held: BTreeSet::new(),
            touch: BTreeMap::new(),
        })
    }
    fn key(&mut self, code: u16, pressed: bool) -> Result<()> {
        let repeat = pressed && code < 272 && self.held.contains(&code);
        if pressed {
            self.held.insert(code);
        }
        let device = if code >= 272 {
            &mut self.mouse
        } else {
            &mut self.keyboard
        };
        device.emit(&[Event::new(
            EventType::KEY.0,
            code,
            if repeat { 2 } else { i32::from(pressed) },
        )])?;
        if !pressed {
            self.held.remove(&code);
        }
        Ok(())
    }
    fn touch_device(&mut self, pad: bool, device: DeviceId) -> Result<&mut TouchDevice> {
        let key = (pad, device.0);
        if !self.touch.contains_key(&key) {
            if self.touch.len() >= 16 {
                return Err(Error::Protocol("too many virtual touch devices".into()));
            }
            self.touch.insert(key, TouchDevice::new(pad)?);
        }
        Ok(self.touch.get_mut(&key).expect("touch device inserted"))
    }
    pub fn apply(&mut self, event: &InputEvent) -> Result<()> {
        event.validate()?;
        match event {
            InputEvent::Key { usage, pressed } => self.key(
                evdev(*usage).ok_or_else(|| Error::Unsupported("unmapped HID key".into()))?,
                *pressed,
            ),
            InputEvent::MouseButton { button, pressed } => {
                self.key(button_code(*button)?, *pressed)
            }
            InputEvent::MouseMove { dx, dy } => {
                self.mouse
                    .emit(&[rel(Rel::REL_X, *dx), rel(Rel::REL_Y, *dy)])?;
                Ok(())
            }
            InputEvent::MouseAbsolute { x, y } => {
                if self.absolute.is_none() {
                    let mut props = AttributeSet::<PropType>::new();
                    props.insert(PropType::POINTER);
                    let mut keys = AttributeSet::<KeyCode>::new();
                    keys.insert(KeyCode::BTN_LEFT);
                    self.absolute = Some(
                        VirtualDevice::builder()?
                            .name("Hamster absolute pointer")
                            .with_keys(&keys)?
                            .with_properties(&props)?
                            .with_absolute_axis(&axis(Abs::ABS_X, 65535, 0))?
                            .with_absolute_axis(&axis(Abs::ABS_Y, 65535, 0))?
                            .build()?,
                    );
                }
                self.absolute
                    .as_mut()
                    .expect("absolute device initialized")
                    .emit(&[abs(Abs::ABS_X, (*x).into()), abs(Abs::ABS_Y, (*y).into())])?;
                Ok(())
            }
            InputEvent::MouseWheel {
                horizontal,
                vertical,
            } => {
                self.mouse.emit(&[
                    rel(Rel::REL_HWHEEL, (*horizontal).into()),
                    rel(Rel::REL_WHEEL, (*vertical).into()),
                ])?;
                Ok(())
            }
            InputEvent::Touchscreen(frame) => self
                .touch_device(false, frame.device)?
                .contacts(frame.device, &frame.contacts),
            InputEvent::Touchpad { device, event } => match event {
                TouchpadEvent::Contacts(contacts) => self
                    .touch_device(true, *device)?
                    .contacts(*device, contacts),
                TouchpadEvent::Button { button, pressed } => {
                    self.touch_device(true, *device)?.button(*button, *pressed)
                }
                // The source already interpreted these deltas; do not synthesize raw contacts.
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
            },
            InputEvent::Text(_) => Err(Error::Unsupported("Unicode text injection requires compositor support; uinput only provides physical keys".into())),
            InputEvent::ReleaseAll => self.release_all(),
        }
    }
    pub fn release_all(&mut self) -> Result<()> {
        let mut error = None;
        for code in self.held.clone() {
            if let Err(e) = self.key(code, false) {
                error = Some(e);
            }
        }
        for device in self.touch.values_mut() {
            if let Err(e) = device.release() {
                error = Some(e);
            }
        }
        error.map_or(Ok(()), Err)
    }
}
impl Drop for WaylandDevice {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}
fn button_code(button: u8) -> Result<u16> {
    if button < 5 {
        Ok(272 + u16::from(button))
    } else {
        Err(Error::Unsupported("unmapped mouse button".into()))
    }
}
fn key_event(code: u16, pressed: bool) -> Event {
    Event::new(EventType::KEY.0, code, i32::from(pressed))
}
fn rel(code: Rel, value: i32) -> Event {
    Event::new(EventType::RELATIVE.0, code.0, value)
}
fn abs(code: Abs, value: i32) -> Event {
    Event::new(EventType::ABSOLUTE.0, code.0, value)
}
fn axis(code: Abs, max: i32, res: i32) -> UinputAbsSetup {
    UinputAbsSetup::new(code, AbsInfo::new(0, 0, max, 0, 0, res))
}

struct TouchDevice {
    device: VirtualDevice,
    state: Contacts,
    buttons: BTreeSet<u16>,
    pad: bool,
    poisoned: bool,
}
impl TouchDevice {
    fn new(pad: bool) -> Result<Self> {
        let mut props = AttributeSet::<PropType>::new();
        props.insert(if pad {
            PropType::POINTER
        } else {
            PropType::DIRECT
        });
        let mut keys = AttributeSet::<KeyCode>::new();
        keys.insert(KeyCode::BTN_TOUCH);
        if pad {
            for key in [
                KeyCode::BTN_TOOL_FINGER,
                KeyCode::BTN_TOOL_DOUBLETAP,
                KeyCode::BTN_TOOL_TRIPLETAP,
                KeyCode::BTN_TOOL_QUADTAP,
                KeyCode::BTN_TOOL_QUINTTAP,
            ] {
                keys.insert(key);
            }
            for code in 272..=276 {
                keys.insert(KeyCode(code));
            }
        }
        let mut builder = VirtualDevice::builder()?
            .name(if pad {
                "Hamster touchpad"
            } else {
                "Hamster touchscreen"
            })
            .with_keys(&keys)?
            .with_properties(&props)?;
        for setup in [
            axis(Abs::ABS_MT_SLOT, (MAX_CONTACTS - 1) as i32, 0),
            axis(Abs::ABS_MT_TRACKING_ID, (MAX_CONTACTS - 1) as i32, 0),
            axis(Abs::ABS_MT_POSITION_X, 65535, 655),
            axis(Abs::ABS_MT_POSITION_Y, 65535, 1092),
            axis(Abs::ABS_MT_PRESSURE, 65535, 0),
            axis(Abs::ABS_X, 65535, 655),
            axis(Abs::ABS_Y, 65535, 1092),
            axis(Abs::ABS_PRESSURE, 65535, 0),
        ] {
            builder = builder.with_absolute_axis(&setup)?;
        }
        Ok(Self {
            device: builder.build()?,
            state: Contacts::default(),
            buttons: BTreeSet::new(),
            pad,
            poisoned: false,
        })
    }
    fn contacts(&mut self, id: DeviceId, contacts: &[TouchContact]) -> Result<()> {
        if self.poisoned {
            return Err(Error::Backend(
                "uinput touch state requires cleanup after a failed write".into(),
            ));
        }
        let (next, updates) = self.state.plan(id, contacts)?;
        let events = touch_events(&next, &updates, self.pad);
        // Keep the union on partial writes so shutdown attempts to release every possible slot.
        if let Err(e) = self.device.emit(&events) {
            for (slot, contact) in updates {
                self.state.slots[slot] = Some((id, contact));
            }
            self.poisoned = true;
            return Err(e.into());
        }
        self.state = next;
        Ok(())
    }
    fn button(&mut self, button: u8, pressed: bool) -> Result<()> {
        let code = button_code(button)?;
        if pressed {
            self.buttons.insert(code);
        }
        self.device.emit(&[key_event(code, pressed)])?;
        if !pressed {
            self.buttons.remove(&code);
        }
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        let empty = Contacts::default();
        let mut events = touch_events(&empty, &self.state.cancel(), self.pad);
        events.extend(self.buttons.iter().map(|code| key_event(*code, false)));
        self.device.emit(&events)?;
        self.state = empty;
        self.buttons.clear();
        self.poisoned = false;
        Ok(())
    }
}
fn touch_events(next: &Contacts, updates: &[(usize, TouchContact)], pad: bool) -> Vec<Event> {
    let mut events = Vec::new();
    // BTN_TOUCH must lead the frame for legacy mousedev consumers.
    let count = next.slots.iter().flatten().count();
    events.push(key_event(KeyCode::BTN_TOUCH.0, count > 0));
    for (slot, c) in updates {
        events.push(abs(Abs::ABS_MT_SLOT, *slot as i32));
        match c.phase {
            ContactPhase::Up | ContactPhase::Cancel => {
                events.push(abs(Abs::ABS_MT_TRACKING_ID, -1))
            }
            _ => {
                if c.phase == ContactPhase::Down {
                    events.push(abs(Abs::ABS_MT_TRACKING_ID, *slot as i32));
                }
                events.extend([
                    abs(Abs::ABS_MT_POSITION_X, c.x.into()),
                    abs(Abs::ABS_MT_POSITION_Y, c.y.into()),
                    abs(Abs::ABS_MT_PRESSURE, c.pressure.unwrap_or(32768).into()),
                ]);
            }
        }
    }
    if let Some((_, c)) = next.slots.iter().flatten().next() {
        events.extend([
            abs(Abs::ABS_X, c.x.into()),
            abs(Abs::ABS_Y, c.y.into()),
            abs(Abs::ABS_PRESSURE, c.pressure.unwrap_or(32768).into()),
        ]);
    } else {
        events.push(abs(Abs::ABS_PRESSURE, 0));
    }
    if pad {
        for (i, key) in [
            KeyCode::BTN_TOOL_FINGER,
            KeyCode::BTN_TOOL_DOUBLETAP,
            KeyCode::BTN_TOOL_TRIPLETAP,
            KeyCode::BTN_TOOL_QUADTAP,
            KeyCode::BTN_TOOL_QUINTTAP,
        ]
        .into_iter()
        .enumerate()
        {
            events.push(key_event(key.0, count.min(5) == i + 1));
        }
    }
    // VirtualDevice::emit appends SYN_REPORT, keeping each contact delta in one frame.
    events
}
pub fn evdev(usage: u16) -> Option<u16> {
    Some(match usage {
        4..=29 => [
            30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47,
            17, 45, 21, 44,
        ][(usage - 4) as usize],
        30..=38 => usage - 28,
        39 => 11,
        40 => 28,
        41 => 1,
        42 => 14,
        43 => 15,
        44 => 57,
        45 => 12,
        46 => 13,
        47 => 26,
        48 => 27,
        49 => 43,
        50 => 43,
        51 => 39,
        52 => 40,
        53 => 41,
        54 => 51,
        55 => 52,
        56 => 53,
        57 => 58,
        58..=67 => usage - 58 + 59,
        68 => 87,
        69 => 88,
        70 => 99,
        71 => 70,
        72 => 119,
        73 => 110,
        74 => 102,
        75 => 104,
        76 => 111,
        77 => 107,
        78 => 109,
        79 => 106,
        80 => 105,
        81 => 108,
        82 => 103,
        83 => 69,
        84 => 98,
        85 => 55,
        86 => 74,
        87 => 78,
        88 => 96,
        89..=97 => [79, 80, 81, 75, 76, 77, 71, 72, 73][(usage - 89) as usize],
        98 => 82,
        99 => 83,
        100 => 86,
        101 => 127,
        103 => 117,
        104..=115 => usage - 104 + 183,
        224 => 29,
        225 => 42,
        226 => 56,
        227 => 125,
        228 => 97,
        229 => 54,
        230 => 100,
        231 => 126,
        _ => return None,
    })
}

impl crate::DeviceBackend for WaylandDevice {
    fn capabilities(&self) -> rat_core::protocol::Permissions {
        rat_core::protocol::Permissions {
            keyboard: true,
            mouse: true,
            touchpad: true,
            touchscreen: true,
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
    fn maps_hid_to_evdev() {
        assert_eq!(evdev(4), Some(30));
        assert_eq!(evdev(228), Some(97));
        assert_eq!(evdev(88), Some(96));
        assert_eq!(evdev(89), Some(79));
        assert_eq!(evdev(115), Some(194));
        assert_eq!(evdev(0xffff), None);
    }
    #[test]
    fn contact_frames_start_with_touch_and_release_every_slot() {
        let contacts = [
            TouchContact {
                id: 90,
                phase: ContactPhase::Down,
                x: 123,
                y: 456,
                pressure: None,
            },
            TouchContact {
                id: 91,
                phase: ContactPhase::Down,
                x: 234,
                y: 567,
                pressure: Some(0),
            },
        ];
        let (state, updates) = Contacts::default().plan(DeviceId(1), &contacts).unwrap();
        let events = touch_events(&state, &updates, true);
        assert_eq!(events[0], key_event(KeyCode::BTN_TOUCH.0, true));
        assert!(events.contains(&key_event(KeyCode::BTN_TOOL_DOUBLETAP.0, true)));
        assert!(events.contains(&abs(Abs::ABS_MT_TRACKING_ID, 0)));
        assert!(events.contains(&abs(Abs::ABS_MT_TRACKING_ID, 1)));
        let released = touch_events(&Contacts::default(), &state.cancel(), true);
        assert_eq!(released[0], key_event(KeyCode::BTN_TOUCH.0, false));
        assert_eq!(
            released
                .iter()
                .filter(|event| **event == abs(Abs::ABS_MT_TRACKING_ID, -1))
                .count(),
            2
        );
        assert!(released.contains(&abs(Abs::ABS_PRESSURE, 0)));
        assert!(released.contains(&key_event(KeyCode::BTN_TOOL_DOUBLETAP.0, false)));
    }
}
