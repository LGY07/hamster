//! Systematic Reed-Solomon over GF(256), 1000-byte zero-padded shards.
use reed_solomon_erasure::galois_8::ReedSolomon;
use std::{cell::RefCell, collections::VecDeque};

const CODECS: usize = 8;
type Shard = (Vec<u8>, bool);
#[derive(Default)]
struct Workspace {
    codecs: VecDeque<(usize, usize, ReedSolomon)>,
    shards: Vec<Shard>,
}
thread_local! {
    // No cross-session lock. At most eight dimension pairs and forty 1 KiB
    // scratch shards per calling thread; short tail groups reuse the same pool.
    static WORK: RefCell<Workspace> = RefCell::new(Workspace::default());
}
pub(crate) fn with_shards<T>(
    data: usize,
    parity: usize,
    run: impl FnOnce(&ReedSolomon, &mut [Shard]) -> T,
) -> Option<T> {
    if !(1..=32).contains(&data) || !(1..=8).contains(&parity) {
        return None;
    }
    WORK.with(|work| {
        let mut work = work.borrow_mut();
        let index = work
            .codecs
            .iter()
            .position(|(d, p, _)| (*d, *p) == (data, parity));
        let codec = if let Some(index) = index {
            work.codecs.remove(index).expect("index checked")
        } else {
            (data, parity, ReedSolomon::new(data, parity).ok()?)
        };
        if work.codecs.len() == CODECS {
            work.codecs.pop_front();
        }
        work.codecs.push_back(codec);
        while work.shards.len() < data + parity {
            work.shards.push((vec![0; crate::recovery::SHARD], false));
        }
        let Workspace { codecs, shards } = &mut *work;
        let shards = &mut shards[..data + parity];
        for (bytes, present) in shards.iter_mut() {
            bytes.fill(0);
            *present = false;
        }
        Some(run(&codecs.back().expect("codec inserted").2, shards))
    })
}
pub(crate) fn encode_group(
    count: usize,
    parity: usize,
    mut fill: impl FnMut(usize, &mut [u8]),
) -> Vec<Vec<u8>> {
    with_shards(count, parity, |rs, shards| {
        for (i, (bytes, _)) in shards[..count].iter_mut().enumerate() {
            fill(i, bytes);
        }
        // Borrow the pooled buffers. Only the parity returned to the send cache
        // gets owned storage; data scratch survives for the next group.
        let mut buffers: arrayvec::ArrayVec<&mut [u8], 40> = shards
            .iter_mut()
            .map(|(bytes, _)| bytes.as_mut_slice())
            .collect();
        rs.encode(&mut buffers).expect("equal shard lengths");
        drop(buffers);
        shards[count..]
            .iter()
            .map(|(bytes, _)| bytes.clone())
            .collect()
    })
    .expect("validated RS dimensions")
}
#[cfg(test)]
pub(crate) fn encode(data: Vec<Vec<u8>>, parity: usize) -> Vec<Vec<u8>> {
    encode_group(data.len(), parity, |i, out| out.copy_from_slice(&data[i]))
}
#[cfg(test)]
pub(crate) fn reconstruct(shards: &mut [Option<Vec<u8>>], data: usize, parity: usize) -> bool {
    with_shards(data, parity, |rs, _| rs.reconstruct_data(shards).is_ok()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_reuses_shards_bounds_codecs_and_clears_short_tail_padding() {
        std::thread::spawn(|| {
            let mut expected = vec![vec![19; crate::recovery::SHARD]; 32];
            expected.extend((0..8).map(|_| vec![0; crate::recovery::SHARD]));
            ReedSolomon::new(32, 8)
                .unwrap()
                .encode(&mut expected)
                .unwrap();
            let actual = encode_group(32, 8, |_, out| out.fill(19));
            assert_eq!(actual, expected[32..]);
            let before = WORK.with(|w| {
                w.borrow()
                    .shards
                    .iter()
                    .map(|s| s.0.as_ptr())
                    .collect::<Vec<_>>()
            });
            let short = encode_group(1, 1, |_, out| out[..7].fill(3));
            assert_eq!(&short[0][..7], &[3; 7]);
            assert!(short[0][7..].iter().all(|b| *b == 0));
            for count in 1..=32 {
                encode_group(count, 1, |_, out| out.fill(2));
            }
            WORK.with(|w| {
                let w = w.borrow();
                assert_eq!(w.codecs.len(), CODECS);
                assert_eq!(w.shards.len(), 40);
                assert_eq!(
                    before,
                    w.shards.iter().map(|s| s.0.as_ptr()).collect::<Vec<_>>()
                );
            });
            assert!(with_shards(33, 1, |_, _| ()).is_none());
            assert!(with_shards(1, 9, |_, _| ()).is_none());
        })
        .join()
        .unwrap();
    }
    #[test]
    fn rs_recovers_every_pair_of_data_or_parity_erasures() {
        let data: Vec<_> = (0..8)
            .map(|i| {
                (0..1000)
                    .map(|j| ((i * 37 + j * 19) % 251) as u8)
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut all = data.clone();
        all.extend(encode(data.clone(), 2));
        for a in 0..10 {
            for b in a + 1..10 {
                let mut shards: Vec<_> = all.iter().cloned().map(Some).collect();
                shards[a] = None;
                shards[b] = None;
                assert!(reconstruct(&mut shards, 8, 2));
                for i in 0..8 {
                    assert_eq!(shards[i].as_ref().unwrap(), &data[i]);
                }
            }
        }
        let mut shards: Vec<_> = all.into_iter().map(Some).collect();
        shards[0] = None;
        shards[1] = None;
        shards[2] = None;
        assert!(!reconstruct(&mut shards, 8, 2));
    }
}
