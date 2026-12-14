//! Bounded per-track ordering and authenticated Reed-Solomon erasure recovery.
use crate::fragment_map::FragmentMap;
use crate::{
    Error, Result,
    protocol::{MAX_FRAME, Track},
};
use bytes::{Bytes, BytesMut};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
pub(crate) const SHARD: usize = 1000;
const LIMIT: usize = 32 * 1024 * 1024;

fn metadata(bytes: &[u8]) -> Result<(Track, bool)> {
    let ((track, _, keyframe, _), remaining): ((Track, u64, bool, &[u8]), &[u8]) =
        postcard::take_from_bytes(bytes)
            .map_err(|_| Error::Protocol("invalid recovered media".into()))?;
    if !remaining.is_empty() {
        return Err(Error::Protocol("trailing recovered media".into()));
    }
    Ok((track, keyframe))
}
pub(crate) fn track_index(track: Track) -> usize {
    match track {
        Track::Video => 0,
        Track::SystemAudio => 1,
        Track::Microphone => 2,
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Header {
    pub track: Track,
    pub frame: u64,
    pub total: u32,
    pub group: u8,
    pub parity_shards: u8,
}
struct Frame {
    header: Header,
    created: Instant,
    data: BytesMut,
    present: FragmentMap,
    parity: BTreeMap<usize, Vec<u8>>,
    remaining: usize,
    charge: usize,
    last_nack: Option<Instant>,
    nack_rounds: u8,
}
impl Frame {
    fn complete(&self) -> bool {
        self.remaining == 0
    }
    fn recover(&mut self, start: usize) -> usize {
        let end = (start + self.header.group as usize).min(self.present.len());
        let missing = (start..end).fold(0u32, |bits, i| {
            bits | (u32::from(!self.present.contains(i)) << (i - start))
        });
        let missing_count = missing.count_ones() as usize;
        if missing_count == 0 {
            return 0;
        }
        let parity = self.header.parity_shards as usize;
        let base = start / self.header.group as usize * parity;
        if (0..parity)
            .filter(|i| self.parity.contains_key(&(base + i)))
            .count()
            < missing_count
        {
            return 0;
        }
        let restored = crate::fec::with_shards(end - start, parity, |rs, shards| {
            for (offset, (bytes, present)) in shards[..end - start].iter_mut().enumerate() {
                let i = start + offset;
                if self.present.contains(i) {
                    let from = i * SHARD;
                    let len = SHARD.min(self.data.len() - from);
                    bytes[..len].copy_from_slice(&self.data[from..from + len]);
                    *present = true;
                }
            }
            for (i, (bytes, present)) in shards[end - start..].iter_mut().enumerate() {
                if let Some(received) = self.parity.get(&(base + i)) {
                    bytes.copy_from_slice(received);
                    *present = true;
                }
            }
            if rs.reconstruct_data(shards).is_err() {
                return false;
            }
            let mut pending = missing;
            while pending != 0 {
                let i = start + pending.trailing_zeros() as usize;
                pending &= pending - 1;
                let from = i * SHARD;
                let len = SHARD.min(self.data.len() - from);
                self.data[from..from + len].copy_from_slice(&shards[i - start].0[..len]);
                self.present.insert(i);
            }
            true
        })
        .unwrap_or(false);
        if !restored {
            return 0;
        }
        self.remaining -= missing_count;
        missing_count
    }
}
#[derive(Default)]
struct Lane {
    next: u64,
    frames: BTreeMap<u64, Frame>,
    gap_since: Option<Instant>,
}
#[derive(Default)]
pub(crate) struct Receiver {
    lanes: [Lane; 3],
    pub bytes: usize,
    pub recovered: u64,
    pub parity_received: u64,
    pub expired: u64,
    pub video_losses: u64,
    pub late: u64,
    pub waiting_keyframe: bool,
}
impl Receiver {
    pub fn receive(
        &mut self,
        h: Header,
        index: u32,
        parity: bool,
        data: &[u8],
        now: Instant,
        external_bytes: usize,
    ) -> Result<()> {
        let total = h.total as usize;
        let count = total.div_ceil(SHARD);
        let index = index as usize;
        if total == 0
            || total > MAX_FRAME
            || h.frame == u64::MAX
            || !(h.group == 0 || (4..=32).contains(&h.group))
            || (h.group == 0 && h.parity_shards != 0)
            || (h.group != 0 && !(1..=8).contains(&h.parity_shards))
            || if parity {
                h.group == 0
                    || !(1..=8).contains(&h.parity_shards)
                    || index >= count.div_ceil(h.group as usize) * h.parity_shards as usize
                    || data.len() != SHARD
            } else {
                index >= count || data.len() != SHARD.min(total - index * SHARD)
            }
        {
            return Err(Error::Protocol("invalid protected media shard".into()));
        }
        let lane_index = track_index(h.track);
        if h.frame < self.lanes[lane_index].next {
            self.late += 1;
            return Ok(());
        }
        if h.frame - self.lanes[lane_index].next > 8192 {
            return Err(Error::Protocol("media sequence jump exceeds window".into()));
        }
        if !self.lanes[lane_index].frames.contains_key(&h.frame) {
            // Reserve parity and bitmap headroom before allocating, even when parity arrives first.
            let charge = total
                + count
                + if h.group == 0 {
                    0
                } else {
                    count.div_ceil(h.group as usize) * h.parity_shards as usize * SHARD
                };
            if self.lanes[lane_index].frames.len()
                >= crate::scheduling::policy(h.track, Duration::ZERO).frames
                || self.bytes + external_bytes + charge > LIMIT
            {
                return Ok(());
            }
            self.bytes += charge;
            self.lanes[lane_index].frames.insert(
                h.frame,
                Frame {
                    header: h,
                    created: now,
                    data: BytesMut::zeroed(total),
                    present: FragmentMap::new(count),
                    parity: BTreeMap::new(),
                    remaining: count,
                    charge,
                    last_nack: None,
                    nack_rounds: 0,
                },
            );
        }
        let frame = self.lanes[lane_index].frames.get_mut(&h.frame).unwrap();
        if frame.header != h {
            return Err(Error::Protocol(
                "inconsistent protected media header".into(),
            ));
        }
        if frame.complete() {
            return Ok(());
        }
        if parity {
            if let std::collections::btree_map::Entry::Vacant(slot) = frame.parity.entry(index) {
                slot.insert(data.to_vec());
                self.parity_received += 1;
            }
        } else if !frame.present.contains(index) {
            frame.data[index * SHARD..index * SHARD + data.len()].copy_from_slice(data);
            frame.present.insert(index);
            frame.remaining -= 1;
        }
        if h.group != 0 {
            let start = if parity {
                index / h.parity_shards as usize * h.group as usize
            } else {
                index / h.group as usize * h.group as usize
            };
            self.recovered += frame.recover(start) as u64;
        }
        if frame.complete() {
            let (track, _) = metadata(&frame.data)?;
            if track != h.track {
                return Err(Error::Protocol("media track mismatch".into()));
            }
        }
        Ok(())
    }
    /// One small request per maintenance tick; leave time for reordering and RS first.
    pub fn nack(
        &mut self,
        now: Instant,
        ttl: Duration,
        rtt: Duration,
    ) -> Option<(Header, Vec<u32>, u64)> {
        let grace = (rtt / 4).clamp(Duration::from_millis(5), Duration::from_millis(20));
        for (lane_index, lane) in self.lanes.iter_mut().enumerate() {
            let ttl = crate::scheduling::policy(crate::scheduling::TRACKS[lane_index], ttl).timeout;
            let newest = lane.frames.keys().next_back().copied();
            for frame in lane.frames.values_mut() {
                let age = now.saturating_duration_since(frame.created);
                let left = ttl.saturating_sub(age);
                if frame.complete()
                    || frame.nack_rounds >= 2
                    || age < grace
                    || left <= rtt + Duration::from_millis(5)
                    || frame.last_nack.is_some_and(|at| {
                        now.saturating_duration_since(at) < rtt.max(Duration::from_millis(20))
                    })
                {
                    continue;
                }
                // Only holes below observed progress are known missing. The tail
                // is eligible only once the next frame on this ordered track exists.
                let observed = if newest.is_some_and(|id| id > frame.header.frame) {
                    frame.present.len()
                } else {
                    frame.present.observed()
                };
                let missing: Vec<_> = (0..observed)
                    .filter_map(|i| (!frame.present.contains(i)).then_some(i as u32))
                    .take(64)
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                frame.last_nack = Some(now);
                frame.nack_rounds += 1;
                return Some((frame.header, missing, left.as_millis() as u64));
            }
        }
        None
    }
    pub fn pop(&mut self, now: Instant, ttl: Duration) -> Result<Option<Bytes>> {
        // Audio lanes advance independently from video. All lanes are bounded.
        for lane_index in [1, 2, 0] {
            let ttl = crate::scheduling::policy(crate::scheduling::TRACKS[lane_index], ttl).timeout;
            loop {
                let lane = &mut self.lanes[lane_index];
                if lane_index == 0 {
                    let recovery_key = lane.frames.iter().find_map(|(&id, frame)| {
                        (id > lane.next
                            && now.saturating_duration_since(frame.created)
                                >= Duration::from_millis(20)
                            && frame.complete()
                            && metadata(&frame.data).is_ok_and(|(_, key)| key)
                            && (self.waiting_keyframe
                                || !lane.frames.get(&lane.next).is_some_and(Frame::complete)))
                        .then_some(id)
                    });
                    if let Some(id) = recovery_key {
                        let discarded = lane.frames.split_off(&id);
                        for frame in lane.frames.values() {
                            self.bytes -= frame.charge;
                        }
                        self.expired += id - lane.next;
                        self.video_losses += id - lane.next;
                        lane.frames = discarded;
                        lane.next = id;
                        lane.gap_since = None;
                        self.waiting_keyframe = true;
                    }
                }
                let Some((&first, frame)) = lane.frames.first_key_value() else {
                    lane.gap_since = None;
                    break;
                };
                if first > lane.next {
                    let since = lane.gap_since.get_or_insert(frame.created);
                    if now.saturating_duration_since(*since) < ttl {
                        break;
                    }
                    self.expired += first - lane.next;
                    if lane_index == 0 {
                        self.video_losses += first - lane.next;
                        self.waiting_keyframe = true;
                    }
                    lane.next = first;
                    lane.gap_since = None;
                }
                let frame = lane.frames.get(&lane.next).unwrap();
                if !frame.complete() && now.saturating_duration_since(frame.created) < ttl {
                    break;
                }
                let frame = lane.frames.remove(&lane.next).unwrap();
                lane.next += 1;
                lane.gap_since = None;
                self.bytes -= frame.charge;
                if !frame.complete() {
                    self.expired += 1;
                    if lane_index == 0 {
                        self.video_losses += 1;
                        self.waiting_keyframe = true;
                    }
                    continue;
                }
                if lane_index == 0 && self.waiting_keyframe {
                    let (_, keyframe) = metadata(&frame.data)?;
                    if !keyframe {
                        continue;
                    }
                    self.waiting_keyframe = false;
                }
                return Ok(Some(frame.data.freeze()));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        protocol::MediaPacket,
        transport::{decode_media, encode},
    };
    fn packet(track: Track, keyframe: bool, value: u8) -> Bytes {
        encode(&MediaPacket {
            track,
            timestamp_us: value as u64,
            keyframe,
            data: vec![value; 2200].into(),
        })
        .unwrap()
    }
    fn feed(
        r: &mut Receiver,
        track: Track,
        id: u64,
        bytes: &[u8],
        missing: &[usize],
        now: Instant,
        repair: bool,
    ) {
        let h = Header {
            track,
            frame: id,
            total: bytes.len() as u32,
            group: 8,
            parity_shards: 1,
        };
        let mut shards = Vec::new();
        for (i, data) in bytes.chunks(SHARD).enumerate() {
            let mut shard = vec![0; SHARD];
            shard[..data.len()].copy_from_slice(data);
            shards.push(shard);
            if !missing.contains(&i) {
                r.receive(h, i as u32, false, data, now, 0).unwrap();
            }
        }
        if repair {
            r.receive(h, 0, true, &crate::fec::encode(shards, 1)[0], now, 0)
                .unwrap();
        }
    }
    #[test]
    fn recovery_handles_bit_31_short_groups_and_heap_bitmap() {
        for (count, start, missing) in
            [(32, 0, vec![0, 31]), (5, 0, vec![4]), (257, 256, vec![256])]
        {
            let original: Vec<_> = (0..count * SHARD - 7).map(|i| (i % 251) as u8).collect();
            let end = (start + 32).min(count);
            let shards = (start..end)
                .map(|i| {
                    let mut shard = vec![0; SHARD];
                    let data = &original[i * SHARD..((i + 1) * SHARD).min(original.len())];
                    shard[..data.len()].copy_from_slice(data);
                    shard
                })
                .collect();
            let parity = crate::fec::encode(shards, 2);
            let mut frame = Frame {
                header: Header {
                    track: Track::Video,
                    frame: 0,
                    total: original.len() as u32,
                    group: 32,
                    parity_shards: 2,
                },
                created: Instant::now(),
                data: BytesMut::from(original.as_slice()),
                present: FragmentMap::new(count),
                parity: BTreeMap::new(),
                remaining: missing.len(),
                charge: original.len() + count,
                last_nack: None,
                nack_rounds: 0,
            };
            for i in 0..count {
                if missing.contains(&i) {
                    let to = ((i + 1) * SHARD).min(frame.data.len());
                    frame.data[i * SHARD..to].fill(0);
                } else {
                    frame.present.insert(i);
                }
            }
            assert_eq!(frame.recover(start), 0); // No parity yet: no mutation.
            for (i, shard) in parity.into_iter().enumerate() {
                frame.parity.insert(start / 32 * 2 + i, shard);
            }
            assert_eq!(frame.recover(start), missing.len());
            assert!(frame.complete());
            assert_eq!(&frame.data[..], &original);
            assert_eq!(frame.recover(start), 0); // Duplicate repair cannot count twice.
        }
    }
    #[test]
    fn missing_audio_block_never_holds_following_audio_for_video_deadline() {
        let now = Instant::now();
        let mut r = Receiver::default();
        let audio = packet(Track::SystemAudio, false, 2);
        feed(&mut r, Track::SystemAudio, 1, &audio, &[], now, false);
        assert!(r.pop(now, Duration::from_millis(300)).unwrap().is_none());
        assert_eq!(
            r.pop(now + Duration::from_millis(40), Duration::from_millis(300))
                .unwrap(),
            Some(audio)
        );
        assert_eq!(r.bytes, 0);
    }
    #[test]
    fn nack_never_requests_unsent_tail_and_preserves_retry_budget() {
        let now = Instant::now();
        let mut r = Receiver::default();
        let bytes = packet(Track::Video, true, 1);
        feed(&mut r, Track::Video, 0, &bytes, &[1, 2], now, false);
        let ttl = Duration::from_millis(500);
        let rtt = Duration::from_millis(40);
        assert!(r.nack(now + Duration::from_millis(100), ttl, rtt).is_none());
        assert_eq!(r.lanes[0].frames[&0].nack_rounds, 0);
        feed(&mut r, Track::Video, 1, &bytes, &[], now, false);
        assert_eq!(
            r.nack(now + Duration::from_millis(100), ttl, rtt)
                .unwrap()
                .1,
            vec![1, 2]
        );
    }
    #[test]
    fn track_capacity_and_nack_deadline_are_independent() {
        let now = Instant::now();
        let mut r = Receiver::default();
        for id in 0..30 {
            feed(
                &mut r,
                Track::Video,
                id,
                &packet(Track::Video, false, 1),
                &[1],
                now,
                false,
            );
        }
        let audio = packet(Track::SystemAudio, false, 2);
        feed(&mut r, Track::SystemAudio, 0, &audio, &[], now, false);
        assert_eq!(r.pop(now, Duration::from_millis(500)).unwrap(), Some(audio));
        assert!(
            r.nack(now, Duration::from_millis(150), Duration::from_millis(40))
                .is_none()
        );
        let (_, missing, _) = r
            .nack(
                now + Duration::from_millis(15),
                Duration::from_millis(150),
                Duration::from_millis(40),
            )
            .unwrap();
        assert_eq!(missing, vec![1]);
        assert!(
            r.nack(
                now + Duration::from_millis(120),
                Duration::from_millis(150),
                Duration::from_millis(40)
            )
            .is_none()
        );
    }
    #[test]
    fn fresh_keyframe_bypasses_broken_reference_after_reorder_grace() {
        let now = Instant::now();
        let mut r = Receiver::default();
        feed(
            &mut r,
            Track::Video,
            0,
            &packet(Track::Video, false, 1),
            &[1],
            now,
            false,
        );
        let key = packet(Track::Video, true, 2);
        feed(&mut r, Track::Video, 1, &key, &[], now, false);
        assert!(r.pop(now, Duration::from_millis(500)).unwrap().is_none());
        assert_eq!(
            r.pop(now + Duration::from_millis(20), Duration::from_millis(500))
                .unwrap(),
            Some(key)
        );
        assert_eq!(r.bytes, 0);
    }
    #[test]
    fn rs_restores_any_single_erasure_including_short_tail() {
        let now = Instant::now();
        let bytes = packet(Track::Video, true, 7);
        for missing in 0..3 {
            let mut r = Receiver::default();
            feed(&mut r, Track::Video, 0, &bytes, &[missing], now, true);
            assert_eq!(
                r.pop(now, Duration::from_millis(150)).unwrap(),
                Some(bytes.clone())
            );
            assert_eq!(r.recovered, 1);
            assert_eq!(r.bytes, 0);
            // Late data/parity must never recreate an already delivered frame.
            feed(&mut r, Track::Video, 0, &bytes, &[], now, true);
            assert_eq!(r.bytes, 0);
        }
    }
    #[test]
    fn reordered_video_waits_without_blocking_audio_then_recovers_reference_chain() {
        let now = Instant::now();
        let ttl = Duration::from_millis(150);
        let mut r = Receiver::default();
        let first = packet(Track::Video, true, 1);
        let second = packet(Track::Video, false, 2);
        feed(&mut r, Track::Video, 1, &second, &[], now, false);
        feed(
            &mut r,
            Track::SystemAudio,
            0,
            &packet(Track::SystemAudio, false, 3),
            &[],
            now,
            false,
        );
        assert_eq!(
            decode_media(r.pop(now, ttl).unwrap().unwrap())
                .unwrap()
                .track,
            Track::SystemAudio
        );
        assert!(r.pop(now, ttl).unwrap().is_none());
        feed(&mut r, Track::Video, 0, &first, &[], now, false);
        assert_eq!(r.pop(now, ttl).unwrap(), Some(first));
        assert_eq!(r.pop(now, ttl).unwrap(), Some(second));
        feed(
            &mut r,
            Track::Video,
            2,
            &packet(Track::Video, false, 4),
            &[0, 1],
            now,
            true,
        );
        feed(
            &mut r,
            Track::Video,
            3,
            &packet(Track::Video, false, 5),
            &[],
            now,
            false,
        );
        assert!(r.pop(now + ttl, ttl).unwrap().is_none());
        assert!(r.waiting_keyframe);
        assert_eq!(r.video_losses, 1);
        let key = packet(Track::Video, true, 6);
        feed(&mut r, Track::Video, 4, &key, &[], now + ttl, false);
        assert_eq!(r.pop(now + ttl, ttl).unwrap(), Some(key));
        assert!(!r.waiting_keyframe);
        assert_eq!(r.bytes, 0);
    }
    #[test]
    fn missing_entire_frame_has_deadline_and_metadata_is_checked() {
        let now = Instant::now();
        let ttl = Duration::from_millis(150);
        let mut r = Receiver::default();
        let bytes = packet(Track::Video, true, 1);
        feed(&mut r, Track::Video, 1, &bytes, &[], now, false);
        assert!(r.pop(now, ttl).unwrap().is_none());
        assert_eq!(r.pop(now + ttl, ttl).unwrap(), Some(bytes));
        assert_eq!(r.video_losses, 1);
        let h = Header {
            track: Track::Video,
            frame: 2,
            total: 1000,
            group: 3,
            parity_shards: 1,
        };
        assert!(r.receive(h, 0, true, &[0; SHARD], now, 0).is_err());
    }
}

#[cfg(test)]
mod simulation {
    use super::*;
    use crate::{protocol::MediaPacket, transport::encode};
    #[test]
    fn deterministic_delay_jitter_loss_reorder_and_burst() {
        for (name, loss, burst) in [("clean", 0, 0), ("random", 20, 0), ("burst", 0, 3)] {
            let now = Instant::now();
            let mut r = Receiver::default();
            let mut rng = 17u64;
            let mut events = Vec::new();
            let mut dropped = 0;
            let mut delivered = 0;
            for frame in 0..40u64 {
                let bytes = encode(&MediaPacket {
                    track: Track::Video,
                    timestamp_us: frame,
                    keyframe: true,
                    data: vec![frame as u8; 7900].into(),
                })
                .unwrap();
                let h = Header {
                    track: Track::Video,
                    frame,
                    total: bytes.len() as u32,
                    group: 8,
                    parity_shards: 1,
                };
                let mut shards = Vec::new();
                for (index, data) in bytes.chunks(SHARD).enumerate() {
                    let mut shard = vec![0; SHARD];
                    shard[..data.len()].copy_from_slice(data);
                    shards.push(shard);
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    if (loss > 0 && rng % 1000 < loss)
                        || (burst > 0 && frame % 10 == 0 && index < burst)
                    {
                        dropped += 1;
                        continue;
                    }
                    events.push((
                        frame * 20 + 50 + rng % 15,
                        h,
                        index as u32,
                        false,
                        data.to_vec(),
                    ));
                }
                events.push((
                    frame * 20 + 55,
                    h,
                    0,
                    true,
                    crate::fec::encode(shards, 1).remove(0),
                ));
            }
            events.sort_by_key(|e| e.0);
            for (ms, h, index, parity, data) in events {
                let at = now + Duration::from_millis(ms);
                r.receive(h, index, parity, &data, at, 0).unwrap();
                while r.pop(at, Duration::from_millis(150)).unwrap().is_some() {
                    delivered += 1;
                }
            }
            while r
                .pop(now + Duration::from_secs(5), Duration::from_millis(150))
                .unwrap()
                .is_some()
            {
                delivered += 1;
            }
            eprintln!(
                "SIM {name} frames={delivered}/40 dropped={dropped} recovered={} expired={}",
                r.recovered, r.expired
            );
            if loss == 0 && burst == 0 {
                assert_eq!(delivered, 40);
            }
            if name == "random" {
                assert!(r.recovered > 0);
                assert!(delivered >= 36);
            }
            if burst > 0 {
                assert!(r.expired > 0);
                assert!(delivered < 40);
            }
            assert_eq!(r.bytes, 0);
        }
    }
}
