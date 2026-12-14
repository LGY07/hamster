//! Shared bitmap for legacy and protected media; small frames allocate no bitmap.
enum Storage {
    Inline([u64; 4]),
    Heap(Vec<u64>),
}
pub(crate) struct FragmentMap {
    storage: Storage,
    len: usize,
}
impl FragmentMap {
    pub(crate) fn new(len: usize) -> Self {
        Self {
            storage: if len <= 256 {
                Storage::Inline([0; 4])
            } else {
                Storage::Heap(vec![0; len.div_ceil(64)])
            },
            len,
        }
    }
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    pub(crate) fn contains(&self, index: usize) -> bool {
        assert!(index < self.len);
        self.words()[index / 64] & (1 << (index % 64)) != 0
    }
    pub(crate) fn insert(&mut self, index: usize) {
        assert!(index < self.len);
        let words = match &mut self.storage {
            Storage::Inline(w) => &mut w[..],
            Storage::Heap(w) => w,
        };
        words[index / 64] |= 1 << (index % 64);
    }
    fn words(&self) -> &[u64] {
        match &self.storage {
            Storage::Inline(w) => w,
            Storage::Heap(w) => w,
        }
    }
    pub(crate) fn observed(&self) -> usize {
        self.words().iter().rposition(|w| *w != 0).map_or(0, |i| {
            i * 64 + 64 - self.words()[i].leading_zeros() as usize
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inline_and_heap_match_at_word_and_storage_boundaries() {
        for len in [1, 63, 64, 65, 255, 256, 257, 16385] {
            let mut map = FragmentMap::new(len);
            assert_eq!(map.observed(), 0);
            assert_eq!(matches!(map.storage, Storage::Inline(_)), len <= 256);
            for i in (0..len).rev().step_by(3) {
                map.insert(i);
                map.insert(i);
            }
            assert_eq!(map.observed(), len);
            for i in 0..len {
                assert_eq!(map.contains(i), (len - 1 - i) % 3 == 0);
            }
        }
    }
}
