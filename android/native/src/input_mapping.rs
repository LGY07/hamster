//! Keep shared target keys held until every physical source releases them.
use hamster_input::{DeviceId, InputEvent};
use std::collections::HashMap;
/// Keep custom Android source IDs local; only mapped HID targets reach the wire.
pub fn prepare_mappings(
    mappings: HashMap<i32, u16>,
) -> std::io::Result<(HashMap<i32, u16>, HashMap<u16, u16>)> {
    let mut aliases = HashMap::new();
    let mut mapped = HashMap::new();
    for (source, target) in mappings {
        if target == 0
            || target >= 0x8000
            || source == 0
            || !(-131071..=0x7fff).contains(&source)
            || source == -65536
        {
            return Err(std::io::Error::other("Invalid keyboard mapping"));
        }
        let source = if source < 0 {
            let alias = u16::try_from(0x8000 + aliases.len())
                .map_err(|_| std::io::Error::other("Too many custom keyboard mappings"))?;
            aliases.insert(source, alias);
            alias
        } else {
            source as u16
        };
        mapped.insert(source, target);
    }
    Ok((aliases, mapped))
}
#[derive(Default)]
pub struct KeyMapper {
    held: HashMap<(DeviceId, u16), u16>,
}
impl KeyMapper {
    pub fn map(
        &mut self,
        device: DeviceId,
        event: InputEvent,
        mappings: &HashMap<u16, u16>,
    ) -> Option<InputEvent> {
        match event {
            InputEvent::Key { usage, pressed } => {
                let target = if pressed {
                    if self.held.contains_key(&(device, usage)) {
                        return None;
                    }
                    let target = *mappings.get(&usage).unwrap_or(&usage);
                    let already_held = self.held.values().any(|value| *value == target);
                    self.held.insert((device, usage), target);
                    if already_held {
                        return None;
                    }
                    target
                } else {
                    let target = self.held.remove(&(device, usage))?;
                    if self.held.values().any(|value| *value == target) {
                        return None;
                    }
                    target
                };
                Some(InputEvent::Key {
                    usage: target,
                    pressed,
                })
            }
            InputEvent::ReleaseAll => {
                self.held.clear();
                Some(InputEvent::ReleaseAll)
            }
            event => Some(event),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn key(usage: u16, pressed: bool) -> InputEvent {
        InputEvent::Key { usage, pressed }
    }
    #[test]
    fn custom_sources_preserve_independent_holds_and_do_not_remap_targets() {
        let (aliases, mappings) =
            prepare_mappings(HashMap::from([(-600, 4), (-65540, 4), (4, 5)])).unwrap();
        let mut mapper = KeyMapper::default();
        let first = aliases[&-600];
        let second = aliases[&-65540];
        assert!(first >= 0x8000 && first != second);
        assert_eq!(
            mapper.map(DeviceId(1), key(first, true), &mappings),
            Some(key(4, true))
        );
        assert_eq!(mapper.map(DeviceId(1), key(second, true), &mappings), None);
        assert_eq!(mapper.map(DeviceId(1), key(first, false), &mappings), None);
        assert_eq!(
            mapper.map(DeviceId(1), key(second, false), &mappings),
            Some(key(4, false))
        );
        assert_eq!(
            mapper.map(DeviceId(1), key(4, true), &mappings),
            Some(key(5, true))
        );
        for source in [0, -65536, -131072, 65535] {
            assert!(prepare_mappings(HashMap::from([(source, 4)])).is_err());
        }
    }
    #[test]
    fn same_keyboard_shared_target_and_swapped_keys_keep_physical_releases() {
        let mut mapper = KeyMapper::default();
        let mappings = HashMap::from([(4, 6), (5, 6)]);
        assert_eq!(
            mapper.map(DeviceId(1), key(4, true), &mappings),
            Some(key(6, true))
        );
        assert_eq!(mapper.map(DeviceId(1), key(5, true), &mappings), None);
        assert_eq!(mapper.map(DeviceId(1), key(4, false), &mappings), None);
        assert_eq!(
            mapper.map(DeviceId(1), key(5, false), &mappings),
            Some(key(6, false))
        );
        let swapped = HashMap::from([(4, 5), (5, 4)]);
        assert_eq!(
            mapper.map(DeviceId(1), key(4, true), &swapped),
            Some(key(5, true))
        );
        assert_eq!(
            mapper.map(DeviceId(1), key(5, true), &swapped),
            Some(key(4, true))
        );
        assert_eq!(
            mapper.map(DeviceId(1), key(4, false), &swapped),
            Some(key(5, false))
        );
        assert_eq!(
            mapper.map(DeviceId(1), key(5, false), &swapped),
            Some(key(4, false))
        );
    }

    #[test]
    fn shared_target_is_released_only_after_all_sources() {
        let mut mapper = KeyMapper::default();
        let mappings = HashMap::from([(4, 5)]);
        assert_eq!(
            mapper.map(DeviceId(1), key(4, true), &mappings),
            Some(key(5, true))
        );
        assert_eq!(mapper.map(DeviceId(2), key(5, true), &mappings), None);
        assert_eq!(mapper.map(DeviceId(1), key(4, false), &mappings), None);
        assert_eq!(
            mapper.map(DeviceId(2), key(5, false), &mappings),
            Some(key(5, false))
        );
    }
    #[test]
    fn release_uses_original_mapping_and_reset_clears_held_keys() {
        let mut mapper = KeyMapper::default();
        assert_eq!(
            mapper.map(DeviceId(1), key(4, true), &HashMap::from([(4, 5)])),
            Some(key(5, true))
        );
        assert_eq!(
            mapper.map(DeviceId(1), key(4, false), &HashMap::new()),
            Some(key(5, false))
        );
        mapper.map(DeviceId(1), key(4, true), &HashMap::new());
        mapper.map(DeviceId(1), InputEvent::ReleaseAll, &HashMap::new());
        assert_eq!(
            mapper.map(DeviceId(1), key(4, false), &HashMap::new()),
            None
        );
        assert_eq!(
            mapper.map(DeviceId(1), key(4, true), &HashMap::new()),
            Some(key(4, true))
        );
    }
}
