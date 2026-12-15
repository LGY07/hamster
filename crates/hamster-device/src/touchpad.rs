//! Contact interpretation for hosts without a virtual precision-touchpad driver.
use crate::contacts::Contacts;
use rat_core::{
    Result,
    input::{DeviceId, InputEvent, TouchContact},
};

#[derive(Clone, Default)]
pub(crate) struct Touchpad {
    contacts: Contacts,
    remainder: (i32, i32),
}
impl Touchpad {
    /// Plan before injection; commit only after applying the returned event.
    pub fn plan(
        &self,
        device: DeviceId,
        changes: &[TouchContact],
    ) -> Result<(Self, Option<InputEvent>)> {
        let (contacts, _) = self.contacts.plan_after_reset(device, changes)?;
        let before: Vec<_> = self
            .contacts
            .slots
            .iter()
            .flatten()
            .filter(|(d, _)| *d == device)
            .collect();
        let after: Vec<_> = contacts
            .slots
            .iter()
            .flatten()
            .filter(|(d, _)| *d == device)
            .collect();
        let same = before.len() == after.len()
            && before
                .iter()
                .all(|(_, a)| after.iter().any(|(_, b)| a.id == b.id));
        let mut remainder = self.remainder;
        let event = if !same || before.is_empty() {
            remainder = (0, 0);
            None
        } else {
            let delta = |x: bool| -> i32 {
                before
                    .iter()
                    .map(|(_, a)| {
                        let b = &after.iter().find(|(_, b)| a.id == b.id).unwrap().1;
                        if x {
                            i32::from(b.x) - i32::from(a.x)
                        } else {
                            i32::from(b.y) - i32::from(a.y)
                        }
                    })
                    .sum::<i32>()
                    / before.len() as i32
            };
            let divisor = if before.len() == 1 { 32 } else { 2048 };
            let x = delta(true) + remainder.0;
            let y = delta(false) + remainder.1;
            remainder = (x % divisor, y % divisor);
            let (x, y) = (x / divisor, y / divisor);
            if x == 0 && y == 0 {
                None
            } else if before.len() == 1 {
                Some(InputEvent::MouseMove { dx: x, dy: y })
            } else {
                Some(InputEvent::MouseWheel {
                    horizontal: x as i16,
                    vertical: -y as i16,
                })
            }
        };
        Ok((
            Self {
                contacts,
                remainder,
            },
            event,
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rat_core::input::ContactPhase::*;
    fn c(id: u32, phase: rat_core::input::ContactPhase, x: u16, y: u16) -> TouchContact {
        TouchContact {
            id,
            phase,
            x,
            y,
            pressure: None,
        }
    }
    #[test]
    fn motion_scroll_and_contact_changes_do_not_jump() {
        let (pad, _) = Touchpad::default()
            .plan(DeviceId(1), &[c(1, Down, 100, 100)])
            .unwrap();
        let (pad, event) = pad.plan(DeviceId(1), &[c(1, Move, 164, 132)]).unwrap();
        assert_eq!(event, Some(InputEvent::MouseMove { dx: 2, dy: 1 }));
        let (pad, event) = pad.plan(DeviceId(1), &[c(2, Down, 400, 400)]).unwrap();
        assert_eq!(event, None);
        let (pad, event) = pad
            .plan(DeviceId(1), &[c(1, Move, 164, 2180), c(2, Move, 400, 2448)])
            .unwrap();
        assert_eq!(
            event,
            Some(InputEvent::MouseWheel {
                horizontal: 0,
                vertical: -1
            })
        );
        let (_, event) = pad.plan(DeviceId(1), &[c(1, Up, 164, 2180)]).unwrap();
        assert_eq!(event, None);
    }
    #[test]
    fn fractional_motion_accumulates_and_orphan_tail_is_ignored() {
        let (pad, _) = Touchpad::default()
            .plan(DeviceId(1), &[c(1, Down, 0, 0)])
            .unwrap();
        let (pad, event) = pad.plan(DeviceId(1), &[c(1, Move, 16, 0)]).unwrap();
        assert_eq!(event, None);
        let (_, event) = pad.plan(DeviceId(1), &[c(1, Move, 32, 0)]).unwrap();
        assert_eq!(event, Some(InputEvent::MouseMove { dx: 1, dy: 0 }));
        let (_, event) = pad.plan(DeviceId(2), &[c(1, Move, 32, 0)]).unwrap();
        assert_eq!(event, None);
        assert!(pad.plan(DeviceId(1), &[c(1, Down, 32, 0)]).is_err());
    }
}
