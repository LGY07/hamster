//! Bounded contact lifecycle shared by the native injection backends.
use rat_core::{
    Error, Result,
    input::{ContactPhase, DeviceId, MAX_CONTACTS, TouchContact},
};

#[derive(Clone, Default)]
pub(crate) struct Contacts {
    pub slots: [Option<(DeviceId, TouchContact)>; MAX_CONTACTS],
}
impl Contacts {
    /// Validate the whole delta before any OS operation. Slots are stable until Up/Cancel.
    pub fn plan(
        &self,
        device: DeviceId,
        changes: &[TouchContact],
    ) -> Result<(Self, Vec<(usize, TouchContact)>)> {
        if changes.is_empty() || changes.len() > MAX_CONTACTS {
            return Err(invalid());
        }
        let mut next = self.clone();
        let mut updates = Vec::new();
        let mut reserved: Vec<_> = self.slots.iter().map(Option::is_some).collect();
        for (index, contact) in changes.iter().enumerate() {
            if changes[..index].iter().any(|c| c.id == contact.id) {
                return Err(invalid());
            }
            let existing = next.slots.iter().position(|s| {
                s.as_ref()
                    .is_some_and(|(d, c)| *d == device && c.id == contact.id)
            });
            let slot = match (contact.phase, existing) {
                (ContactPhase::Down, None) => {
                    let slot = reserved.iter().position(|used| !used).ok_or_else(invalid)?;
                    reserved[slot] = true;
                    slot
                }
                (ContactPhase::Move | ContactPhase::Up | ContactPhase::Cancel, Some(slot)) => slot,
                _ => return Err(invalid()),
            };
            next.slots[slot] = match contact.phase {
                ContactPhase::Up | ContactPhase::Cancel => None,
                _ => Some((device, contact.clone())),
            };
            updates.push((slot, contact.clone()));
        }
        Ok((next, updates))
    }
    /// Windows resets native contacts on desktop changes and ReleaseAll. Ignore
    /// orphaned gesture tails; only an explicit Down may establish a new contact.
    #[cfg(any(target_os = "windows", test))]
    pub fn plan_after_reset(
        &self,
        device: DeviceId,
        changes: &[TouchContact],
    ) -> Result<(Self, Vec<(usize, TouchContact)>)> {
        if changes.is_empty() || changes.len() > MAX_CONTACTS {
            return Err(invalid());
        }
        for (i, contact) in changes.iter().enumerate() {
            if changes[..i].iter().any(|other| other.id == contact.id) {
                return Err(invalid());
            }
        }
        let retained: Vec<_> = changes
            .iter()
            .filter(|contact| {
                contact.phase == ContactPhase::Down
                    || self
                        .slots
                        .iter()
                        .flatten()
                        .any(|(d, c)| *d == device && c.id == contact.id)
            })
            .cloned()
            .collect();
        if retained.is_empty() {
            return Ok((self.clone(), Vec::new()));
        }
        self.plan(device, &retained)
    }
    pub fn cancel(&self) -> Vec<(usize, TouchContact)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(slot, entry)| {
                entry.as_ref().map(|(_, c)| {
                    let mut contact = c.clone();
                    contact.phase = ContactPhase::Cancel;
                    (slot, contact)
                })
            })
            .collect()
    }
}
fn invalid() -> Error {
    Error::Protocol("invalid contact transition or contact capacity exceeded".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn contact(id: u32, phase: ContactPhase) -> TouchContact {
        TouchContact {
            id,
            phase,
            x: 100,
            y: 200,
            pressure: None,
        }
    }
    #[test]
    fn desktop_reset_discards_old_gesture_tail_until_fresh_down() {
        let empty = Contacts::default();
        for phase in [ContactPhase::Move, ContactPhase::Up, ContactPhase::Cancel] {
            let (next, updates) = empty
                .plan_after_reset(DeviceId(1), &[contact(7, phase)])
                .unwrap();
            assert!(updates.is_empty());
            assert!(next.cancel().is_empty());
        }
        let (active, updates) = empty
            .plan_after_reset(
                DeviceId(1),
                &[contact(7, ContactPhase::Up), contact(8, ContactPhase::Down)],
            )
            .unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].1.id, 8);
        let (active, _) = active
            .plan_after_reset(DeviceId(1), &[contact(8, ContactPhase::Move)])
            .unwrap();
        assert!(
            active
                .plan_after_reset(DeviceId(1), &[contact(8, ContactPhase::Down)])
                .is_err()
        );
        let (done, _) = active
            .plan_after_reset(DeviceId(1), &[contact(8, ContactPhase::Up)])
            .unwrap();
        assert!(done.cancel().is_empty());
        assert!(
            empty
                .plan_after_reset(
                    DeviceId(1),
                    &[contact(7, ContactPhase::Up), contact(7, ContactPhase::Up)]
                )
                .is_err()
        );
    }
    #[test]
    fn devices_with_identical_contact_ids_get_distinct_slots() {
        let (state, a) = Contacts::default()
            .plan(DeviceId(1), &[contact(7, ContactPhase::Down)])
            .unwrap();
        let (state, b) = state
            .plan(DeviceId(2), &[contact(7, ContactPhase::Down)])
            .unwrap();
        assert_ne!(a[0].0, b[0].0);
        let (state, moved) = state
            .plan(DeviceId(1), &[contact(7, ContactPhase::Move)])
            .unwrap();
        assert_eq!(moved[0].0, a[0].0);
        assert_eq!(state.cancel().len(), 2);
    }
    #[test]
    fn invalid_delta_does_not_mutate_state() {
        let (state, _) = Contacts::default()
            .plan(DeviceId(1), &[contact(1, ContactPhase::Down)])
            .unwrap();
        assert!(
            state
                .plan(
                    DeviceId(1),
                    &[contact(1, ContactPhase::Up), contact(2, ContactPhase::Move)]
                )
                .is_err()
        );
        assert!(
            state
                .plan(DeviceId(1), &[contact(1, ContactPhase::Down)])
                .is_err()
        );
        assert_eq!(state.cancel().len(), 1);
    }
    #[test]
    fn capacity_and_slot_reuse_are_bounded() {
        let changes: Vec<_> = (0..MAX_CONTACTS as u32)
            .map(|id| contact(id, ContactPhase::Down))
            .collect();
        let (state, _) = Contacts::default().plan(DeviceId(1), &changes).unwrap();
        assert!(
            state
                .plan(DeviceId(2), &[contact(99, ContactPhase::Down)])
                .is_err()
        );
        let (state, _) = state
            .plan(DeviceId(1), &[contact(0, ContactPhase::Cancel)])
            .unwrap();
        let (_, changes) = state
            .plan(DeviceId(2), &[contact(99, ContactPhase::Down)])
            .unwrap();
        assert_eq!(changes[0].0, 0);
    }
}
