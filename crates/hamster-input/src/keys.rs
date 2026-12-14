//! Physical mappings only; never reinterpret unknown OS codes as USB usages.
pub(crate) fn evdev_usage(code: u16) -> Option<u16> {
    let usage = match code {
        1 => 41,
        2..=10 => code + 28,
        11 => 39,
        12 => 45,
        13 => 46,
        14 => 42,
        15 => 43,
        16..=27 => [20, 26, 8, 21, 23, 28, 24, 12, 18, 19, 47, 48][(code - 16) as usize],
        28 => 40,
        29 => 224,
        30..=41 => [4, 22, 7, 9, 10, 11, 13, 14, 15, 51, 52, 53][(code - 30) as usize],
        42 => 225,
        43 => 49,
        44..=53 => [29, 27, 6, 25, 5, 17, 16, 54, 55, 56][(code - 44) as usize],
        54 => 229,
        55 => 85,
        56 => 226,
        57 => 44,
        58 => 57,
        59..=68 => code - 1,
        69 => 83,
        70 => 71,
        71..=83 => [95, 96, 97, 86, 92, 93, 94, 87, 89, 90, 91, 98, 99][(code - 71) as usize],
        86 => 100,
        87 => 68,
        88 => 69,
        96 => 88,
        97 => 228,
        98 => 84,
        99 => 70,
        100 => 230,
        102 => 74,
        103 => 82,
        104 => 75,
        105 => 80,
        106 => 79,
        107 => 77,
        108 => 81,
        109 => 78,
        110 => 73,
        111 => 76,
        119 => 72,
        125 => 227,
        126 => 231,
        127 => 101,
        183..=194 => code - 79,
        _ => return None,
    };
    Some(usage)
}
#[cfg(target_os = "windows")]
pub(crate) fn windows_usage(make: u16, e0: bool, e1: bool) -> Option<u16> {
    if e1 {
        return (make == 0x45).then_some(72);
    }
    if !e0 {
        return evdev_usage(make);
    }
    evdev_usage(match make {
        0x1c => 96,
        0x1d => 97,
        0x35 => 98,
        0x37 => 99,
        0x38 => 100,
        0x47 => 102,
        0x48 => 103,
        0x49 => 104,
        0x4b => 105,
        0x4d => 106,
        0x4f => 107,
        0x50 => 108,
        0x51 => 109,
        0x52 => 110,
        0x53 => 111,
        0x5b => 125,
        0x5c => 126,
        0x5d => 127,
        _ => return None,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_keys_and_modifiers_are_distinct() {
        assert_eq!(evdev_usage(30), Some(4));
        assert_eq!(evdev_usage(97), Some(228));
        assert_eq!(evdev_usage(96), Some(88));
        assert_eq!(evdev_usage(65535), None);
    }
}
