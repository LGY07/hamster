//! Owned synthetic touchscreen. Handles are transferable between serialized input workers.
use crate::contacts::Contacts;
use rat_core::{
    Error, Result,
    input::{ContactPhase, DeviceId, MAX_CONTACTS, TouchContact},
};
use windows_sys::Win32::{
    Foundation::POINT,
    UI::{Controls::*, HiDpi::*, Input::Pointer::*, WindowsAndMessaging::*},
};

// OS authorization failures affect this input capability, not the authenticated media session.
fn pointer_error(operation: &str, error: std::io::Error) -> Error {
    if error.raw_os_error() == Some(5) {
        Error::Unsupported(format!(
            "Windows {operation} denied (os error 5); touch disabled on this desktop"
        ))
    } else {
        Error::Io(error)
    }
}

pub(super) struct Touch {
    handle: usize,
    state: Contacts,
}
impl Touch {
    pub fn new() -> Result<Self> {
        // SAFETY: Valid type, bounded contact count; the returned device is owned here.
        let handle = unsafe {
            CreateSyntheticPointerDevice(PT_TOUCH, MAX_CONTACTS as u32, POINTER_FEEDBACK_DEFAULT)
        };
        if handle.is_null() {
            return Err(pointer_error(
                "CreateSyntheticPointerDevice",
                std::io::Error::last_os_error(),
            ));
        }
        Ok(Self {
            handle: handle as usize,
            state: Contacts::default(),
        })
    }
    pub fn apply(&mut self, device: DeviceId, changes: &[TouchContact]) -> Result<()> {
        let (next, updates) = self.state.plan_after_reset(device, changes)?;
        if updates.is_empty() {
            return Ok(());
        }
        let frame = complete_frame(&self.state, updates);
        self.inject(&frame)?;
        self.state = next;
        Ok(())
    }
    fn inject(&self, frame: &[(usize, TouchContact)]) -> Result<()> {
        if frame.is_empty() {
            return Ok(());
        }
        let _dpi = Dpi::new()?;
        // SAFETY: GetSystemMetrics takes documented constants and no pointers.
        let rect = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN),
                GetSystemMetrics(SM_CYVIRTUALSCREEN),
            )
        };
        if rect.2 <= 0 || rect.3 <= 0 {
            return Err(Error::Backend("invalid virtual desktop geometry".into()));
        }
        let pointers: Vec<_> = frame
            .iter()
            .map(|(slot, c)| pointer(*slot, c, rect))
            .collect();
        // SAFETY: The owned device is live; the array holds initialized PT_TOUCH values.
        if unsafe {
            InjectSyntheticPointerInput(
                self.handle as HSYNTHETICPOINTERDEVICE,
                pointers.as_ptr(),
                pointers.len() as u32,
            )
        } == 0
        {
            return Err(pointer_error(
                "InjectSyntheticPointerInput",
                std::io::Error::last_os_error(),
            ));
        }
        Ok(())
    }
    pub fn release(&mut self) -> Result<()> {
        let result = self.inject(&self.state.cancel());
        self.state = Contacts::default();
        result
    }
}
impl Drop for Touch {
    fn drop(&mut self) {
        let _ = self.release();
        // SAFETY: The handle is exclusively owned and destroyed exactly once.
        unsafe {
            DestroySyntheticPointerDevice(self.handle as HSYNTHETICPOINTERDEVICE);
        }
    }
}
struct Dpi(DPI_AWARENESS_CONTEXT);
impl Dpi {
    fn new() -> Result<Self> {
        // SAFETY: Changes only this worker's context; restored by Drop on the same thread.
        let old =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if old.is_null() {
            Err(pointer_error(
                "SetThreadDpiAwarenessContext",
                std::io::Error::last_os_error(),
            ))
        } else {
            Ok(Self(old))
        }
    }
}
impl Drop for Dpi {
    fn drop(&mut self) {
        // SAFETY: Restore the saved valid context on this same thread.
        unsafe {
            SetThreadDpiAwarenessContext(self.0);
        }
    }
}
fn complete_frame(
    state: &Contacts,
    updates: Vec<(usize, TouchContact)>,
) -> Vec<(usize, TouchContact)> {
    // Windows requires every active pointer in each frame, including stationary ones.
    let mut frame = updates;
    for (slot, entry) in state.slots.iter().enumerate() {
        if frame.iter().any(|(s, _)| *s == slot) {
            continue;
        }
        if let Some((_, contact)) = entry {
            let mut contact = contact.clone();
            contact.phase = ContactPhase::Move;
            frame.push((slot, contact));
        }
    }
    // UP/CANCELED must use the last injected location, not a new position.
    for (slot, contact) in &mut frame {
        if matches!(contact.phase, ContactPhase::Up | ContactPhase::Cancel)
            && let Some((_, old)) = &state.slots[*slot]
        {
            contact.x = old.x;
            contact.y = old.y;
        }
    }

    frame
}
fn pointer(
    slot: usize,
    c: &TouchContact,
    (left, top, width, height): (i32, i32, i32, i32),
) -> POINTER_TYPE_INFO {
    let location = POINT {
        x: left + (i64::from(c.x) * i64::from(width - 1) / 65535) as i32,
        y: top + (i64::from(c.y) * i64::from(height - 1) / 65535) as i32,
    };
    let flags = match c.phase {
        ContactPhase::Down => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        ContactPhase::Move => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        ContactPhase::Up => POINTER_FLAG_UP,
        ContactPhase::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
    };
    POINTER_TYPE_INFO {
        r#type: PT_TOUCH,
        Anonymous: POINTER_TYPE_INFO_0 {
            touchInfo: POINTER_TOUCH_INFO {
                pointerInfo: POINTER_INFO {
                    pointerType: PT_TOUCH,
                    pointerId: slot as u32 + 1,
                    pointerFlags: flags,
                    ptPixelLocation: location,
                    ..Default::default()
                },
                touchMask: if c.pressure.is_some() {
                    TOUCH_MASK_PRESSURE
                } else {
                    TOUCH_MASK_NONE
                },
                pressure: c.pressure.map_or(512, |p| u32::from(p) * 1024 / 65535),
                ..Default::default()
            },
        },
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn access_denied_is_capability_failure_but_other_os_errors_stay_fatal() {
        assert!(matches!(
            pointer_error("test", std::io::Error::from_raw_os_error(5)),
            Error::Unsupported(_)
        ));
        assert!(matches!(
            pointer_error("test", std::io::Error::from_raw_os_error(8)),
            Error::Io(_)
        ));
    }
    #[test]
    fn delta_frames_include_stationary_contacts_and_pin_release_locations() {
        let a = TouchContact {
            id: 7,
            phase: ContactPhase::Down,
            x: 100,
            y: 200,
            pressure: None,
        };
        let mut b = a.clone();
        b.id = 8;
        let (state, _) = Contacts::default()
            .plan(DeviceId(1), &[a.clone(), b])
            .unwrap();
        let mut released = a;
        released.phase = ContactPhase::Up;
        released.x = 999;
        let (next, updates) = state.plan(DeviceId(1), &[released]).unwrap();
        let frame = complete_frame(&state, updates);
        assert_eq!(frame.len(), 2);
        assert_eq!((frame[0].1.x, frame[0].1.y), (100, 200));
        assert_eq!(frame[1].1.phase, ContactPhase::Move);
        assert_eq!(next.cancel().len(), 1);
    }
    #[test]
    fn coordinates_flags_and_pressure_use_native_units() {
        let mut c = TouchContact {
            id: 99,
            x: 0,
            y: 65535,
            pressure: Some(65535),
            phase: ContactPhase::Down,
        };
        let p = pointer(3, &c, (-1920, -100, 3840, 2160));
        // SAFETY: pointer constructs the touchInfo union variant.
        let t = unsafe { p.Anonymous.touchInfo };
        assert_eq!(t.pointerInfo.pointerId, 4);
        assert_eq!(
            (
                t.pointerInfo.ptPixelLocation.x,
                t.pointerInfo.ptPixelLocation.y
            ),
            (-1920, 2059)
        );
        assert_eq!(t.pressure, 1024);
        assert_ne!(t.pointerInfo.pointerFlags & POINTER_FLAG_INCONTACT, 0);
        c.phase = ContactPhase::Cancel;
        // SAFETY: pointer constructs the touchInfo union variant.
        let t = unsafe { pointer(3, &c, (0, 0, 100, 100)).Anonymous.touchInfo };
        assert_eq!(
            t.pointerInfo.pointerFlags,
            POINTER_FLAG_UP | POINTER_FLAG_CANCELED
        );
    }
    #[test]
    #[ignore = "requires an interactive Windows desktop; creates a synthetic input device"]
    fn synthetic_device_can_be_created_and_released() {
        let mut touch = Touch::new().unwrap();
        touch.release().unwrap();
    }
}
