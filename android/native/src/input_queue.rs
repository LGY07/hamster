//! Coalesce only adjacent motion; lifecycle events remain ordered barriers.
use rat_core::input::{ContactPhase, InputEvent, MAX_CONTACTS, TouchContact, TouchpadEvent};

pub(crate) fn merge(last: &mut InputEvent, next: &InputEvent) -> bool {
    match (last, next) {
        (InputEvent::MouseMove { dx: x, dy: y }, InputEvent::MouseMove { dx, dy }) => {
            add(x, y, *dx, *dy)
        }
        (InputEvent::MouseAbsolute { x, y }, InputEvent::MouseAbsolute { x: nx, y: ny }) => {
            (*x, *y) = (*nx, *ny);
            true
        }
        (
            InputEvent::MouseWheel {
                horizontal: x,
                vertical: y,
            },
            InputEvent::MouseWheel {
                horizontal,
                vertical,
            },
        ) => add(x, y, *horizontal, *vertical),
        (InputEvent::Touchscreen(a), InputEvent::Touchscreen(b)) if a.device == b.device => {
            contacts(&mut a.contacts, &b.contacts)
        }
        (
            InputEvent::Touchpad {
                device: a,
                event: x,
            },
            InputEvent::Touchpad {
                device: b,
                event: y,
            },
        ) if a == b => match (x, y) {
            (TouchpadEvent::Motion { dx: x, dy: y }, TouchpadEvent::Motion { dx, dy }) => {
                add(x, y, *dx, *dy)
            }
            (
                TouchpadEvent::Scroll {
                    horizontal: x,
                    vertical: y,
                },
                TouchpadEvent::Scroll {
                    horizontal,
                    vertical,
                },
            ) => add(x, y, *horizontal, *vertical),
            (TouchpadEvent::Contacts(a), TouchpadEvent::Contacts(b)) => contacts(a, b),
            _ => false,
        },
        _ => false,
    }
}
trait Delta: Copy {
    fn sum(self, other: Self) -> Option<Self>;
}
impl Delta for i32 {
    fn sum(self, other: Self) -> Option<Self> {
        self.checked_add(other)
    }
}
impl Delta for i16 {
    fn sum(self, other: Self) -> Option<Self> {
        self.checked_add(other)
    }
}
fn add<T: Delta>(x: &mut T, y: &mut T, dx: T, dy: T) -> bool {
    match (x.sum(dx), y.sum(dy)) {
        (Some(nx), Some(ny)) => {
            (*x, *y) = (nx, ny);
            true
        }
        _ => false,
    }
}
fn contacts(a: &mut Vec<TouchContact>, b: &[TouchContact]) -> bool {
    if a.is_empty() || b.is_empty() || a.iter().chain(b).any(|c| c.phase != ContactPhase::Move) {
        return false;
    }
    if a.len()
        + b.iter()
            .filter(|c| !a.iter().any(|old| old.id == c.id))
            .count()
        > MAX_CONTACTS
    {
        return false;
    }
    for c in b {
        if let Some(old) = a.iter_mut().find(|old| old.id == c.id) {
            *old = c.clone();
        } else {
            a.push(c.clone());
        }
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    use rat_core::input::{DeviceId, TouchFrame};
    fn touch(device: u64, id: u32, phase: ContactPhase, x: u16) -> InputEvent {
        InputEvent::Touchscreen(TouchFrame {
            device: DeviceId(device),
            contacts: vec![TouchContact {
                id,
                phase,
                x,
                y: 20,
                pressure: None,
            }],
        })
    }
    #[test]
    fn touch_moves_keep_latest_positions_and_every_changed_contact() {
        let mut a = touch(1, 1, ContactPhase::Move, 10);
        assert!(merge(&mut a, &touch(1, 2, ContactPhase::Move, 20)));
        assert!(merge(&mut a, &touch(1, 1, ContactPhase::Move, 30)));
        let InputEvent::Touchscreen(frame) = a else {
            panic!()
        };
        assert_eq!(frame.contacts.len(), 2);
        assert_eq!(frame.contacts[0].x, 30);
    }
    #[test]
    fn lifecycle_device_and_button_boundaries_are_preserved() {
        let mut a = touch(1, 1, ContactPhase::Down, 10);
        assert!(!merge(&mut a, &touch(1, 1, ContactPhase::Move, 20)));
        let mut a = touch(1, 1, ContactPhase::Move, 10);
        assert!(!merge(&mut a, &touch(1, 1, ContactPhase::Up, 20)));
        assert!(!merge(&mut a, &touch(2, 1, ContactPhase::Move, 20)));
        assert!(!merge(&mut a, &InputEvent::ReleaseAll));
        let mut button = InputEvent::MouseButton {
            button: 0,
            pressed: true,
        };
        assert!(!merge(
            &mut button,
            &InputEvent::MouseButton {
                button: 0,
                pressed: false
            }
        ));
    }
    #[test]
    fn relative_motion_accumulates_without_overflow_or_partial_update() {
        let mut a = InputEvent::MouseMove { dx: 1, dy: 2 };
        assert!(merge(&mut a, &InputEvent::MouseMove { dx: 3, dy: -2 }));
        assert_eq!(a, InputEvent::MouseMove { dx: 4, dy: 0 });
        assert!(!merge(
            &mut a,
            &InputEvent::MouseMove {
                dx: i32::MAX,
                dy: 1
            }
        ));
        assert_eq!(a, InputEvent::MouseMove { dx: 4, dy: 0 });
    }
}
