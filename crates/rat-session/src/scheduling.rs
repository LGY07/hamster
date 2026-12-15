//! Direction-independent media policy and bounded fragment scheduling.
//! No socket, codec, runtime, role, or endpoint-specific decisions live here.
use crate::{protocol::Track, recovery::Header, transport::EncodedMedia};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub(crate) struct TrackPolicy {
    pub frames: usize,
    pub timeout: Duration,
}
pub(crate) fn policy(track: Track, timeout: Duration) -> TrackPolicy {
    match track {
        Track::Video => TrackPolicy {
            frames: 64,
            timeout,
        },
        Track::SystemAudio | Track::Microphone => TrackPolicy {
            frames: 32,
            timeout: timeout.min(Duration::from_millis(40)),
        },
    }
}
pub(crate) const TRACKS: [Track; 3] = [Track::Video, Track::SystemAudio, Track::Microphone];

pub(crate) struct MediaJob {
    pub id: u64,
    pub media: EncodedMedia,
    pub index: usize,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Repair {
    pub header: Header,
    pub index: u32,
    pub deadline: Instant,
}
#[derive(Clone, Copy)]
pub(crate) enum Work {
    Original { lane: usize, id: u64, index: usize },
    Repair(Repair),
}
/// Independent FIFO per media track; only fragment boundaries are preemptible.
/// Audio is visited before video, but every nonempty lane progresses each round.
/// Repairs have a separate FIFO per track and may consume at most alternate turns
/// while original media is runnable. No frame or endpoint owns its own pacer.
pub(crate) struct MediaQueue {
    pub lanes: [VecDeque<MediaJob>; 3],
    repairs: [VecDeque<Repair>; 3],
    cursor: usize,
    repair_cursor: usize,
    quantum: usize,
    repair_turn: bool,
    originals_since_repair: u32,
    repairs_since_original: u32,
    pub busy: bool,
    bytes: usize,
}
impl Default for MediaQueue {
    fn default() -> Self {
        Self {
            lanes: Default::default(),
            repairs: Default::default(),
            cursor: 1,
            repair_cursor: 1,
            quantum: 0,
            repair_turn: false,
            originals_since_repair: 0,
            repairs_since_original: 0,
            busy: false,
            bytes: 0,
        }
    }
}
impl MediaQueue {
    pub fn has_work(&self) -> bool {
        self.lanes.iter().any(|q| !q.is_empty()) || self.repairs.iter().any(|q| !q.is_empty())
    }
    pub fn can_push(&self, media: &EncodedMedia) -> crate::Result<()> {
        let lane = crate::recovery::track_index(media.track());
        // Encoded video retains dependency order; never silently evict it.
        let capacity = if lane == 0 { 2 } else { 3 };
        if self.lanes[lane].len() >= capacity || self.bytes + media.len() > 32 * 1024 * 1024 {
            return Err(crate::Error::Protocol(
                "media send queue limit exceeded".into(),
            ));
        }
        Ok(())
    }
    pub fn push(&mut self, job: MediaJob) -> crate::Result<()> {
        self.can_push(&job.media)?;
        let lane = crate::recovery::track_index(job.media.track());
        self.bytes += job.media.len();
        self.lanes[lane].push_back(job);
        Ok(())
    }
    pub fn contains(&self, track: Track, id: u64) -> bool {
        self.lanes[crate::recovery::track_index(track)]
            .iter()
            .any(|job| job.id == id)
    }
    pub fn repair(&mut self, repair: Repair) {
        let lane = crate::recovery::track_index(repair.header.track);
        let queue = &mut self.repairs[lane];
        queue.retain(|r| r.deadline > Instant::now());
        if queue.len() < 64
            && !queue
                .iter()
                .any(|r| r.header == repair.header && r.index == repair.index)
        {
            queue.push_back(repair);
        }
    }
    #[cfg(test)]
    pub fn next(&mut self, now: Instant) -> Option<Work> {
        self.next_with_policy(now, Default::default(), Duration::ZERO)
    }
    pub fn next_with_policy(
        &mut self,
        now: Instant,
        preference: crate::congestion::RecoveryPreference,
        rtt: Duration,
    ) -> Option<Work> {
        if self.busy {
            return None;
        }
        let originals = self.lanes.iter().any(|q| !q.is_empty());
        let repair_turn = match preference {
            crate::congestion::RecoveryPreference::Arq => self.repairs_since_original < 2,
            crate::congestion::RecoveryPreference::Fec => self.originals_since_repair >= 4,
            crate::congestion::RecoveryPreference::Balanced => self.repair_turn,
        };
        if repair_turn || !originals {
            for _ in 0..3 {
                let lane = self.repair_cursor;
                self.repair_cursor = (lane + 1) % 3;
                while self.repairs[lane]
                    .front()
                    .is_some_and(|r| r.deadline <= now + rtt)
                {
                    self.repairs[lane].pop_front();
                }
                if let Some(repair) = self.repairs[lane].front() {
                    self.repair_turn = false;
                    self.originals_since_repair = 0;
                    self.repairs_since_original = self.repairs_since_original.saturating_add(1);
                    return Some(Work::Repair(*repair));
                }
            }
        }
        for _ in 0..3 {
            let lane = self.cursor;
            if let Some(job) = self.lanes[lane].front() {
                self.quantum += 1;
                if self.quantum >= if lane == 0 { 1 } else { 8 } {
                    self.cursor = (lane + 1) % 3;
                    self.quantum = 0;
                }
                self.repair_turn = true;
                self.repairs_since_original = 0;
                self.originals_since_repair = self.originals_since_repair.saturating_add(1);
                return Some(Work::Original {
                    lane,
                    id: job.id,
                    index: job.index,
                });
            }
            self.cursor = (lane + 1) % 3;
            self.quantum = 0;
        }
        None
    }
    pub fn complete(&mut self, work: Work) {
        match work {
            Work::Original { lane, id, index } => {
                let job = self.lanes[lane].front_mut().expect("reserved job");
                assert_eq!((job.id, job.index), (id, index));
                job.index += 1;
                if job.index == job.media.count() {
                    self.bytes -= self.lanes[lane].pop_front().unwrap().media.len();
                }
            }
            Work::Repair(repair) => {
                let queue = &mut self.repairs[crate::recovery::track_index(repair.header.track)];
                // A callback may enqueue and prune expired repairs during socket I/O.
                // Complete only the reserved item, never a replacement queue head.
                if let Some(index) = queue.iter().position(|queued| *queued == repair) {
                    queue.remove(index);
                }
            }
        }
    }
}

/// Select a scheduling class. Control/input share an ordered channel; USB has
/// its own ordered channel, preserving USB lifecycle and transfer barriers.
pub(crate) fn reliable_class(data: &[u8]) -> usize {
    // Read only envelope tags, never allocate/copy a USB payload while scanning
    // bounded queues. Full message/permission validation remains at session delivery.
    let Ok((4u32, rest)) = postcard::take_from_bytes::<u32>(data) else {
        return 0;
    };
    match postcard::take_from_bytes::<u32>(rest) {
        Ok((1, _)) => 1, // Message::Input
        Ok((8, _)) => 2, // Message::Usb
        _ => 0,
    }
}

/// Fixed-rate senders tolerate coarse runtime wakeups with at most four MTUs of
/// catch-up credit. GCC keeps its existing 100 us queue-control bound.
pub(crate) fn pacing_slack(gcc: bool, rate: u64) -> Duration {
    if gcc {
        Duration::from_micros(100)
    } else {
        Duration::from_secs_f64(4.0 * 1200.0 * 8.0 / rate.max(1) as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::MediaPacket;
    fn job(track: Track, id: u64, bytes: usize) -> MediaJob {
        MediaJob {
            id,
            index: 0,
            media: EncodedMedia::new(&MediaPacket {
                track,
                timestamp_us: id,
                keyframe: true,
                data: vec![1; bytes].into(),
            })
            .unwrap(),
        }
    }
    fn repair(track: Track, deadline: Instant) -> Repair {
        Repair {
            header: Header {
                track,
                frame: 0,
                total: 4000,
                group: 0,
                parity_shards: 0,
            },
            index: 1,
            deadline,
        }
    }

    #[test]
    fn recovery_policy_changes_priority_but_preserves_original_progress() {
        use crate::congestion::RecoveryPreference;
        for (preference, first_repair) in
            [(RecoveryPreference::Arq, 0), (RecoveryPreference::Fec, 4)]
        {
            let now = Instant::now();
            let mut q = MediaQueue::default();
            q.push(job(Track::Video, 0, 30000)).unwrap();
            for i in 0..12 {
                let mut r = repair(Track::Video, now + Duration::from_secs(1));
                r.index = i;
                q.repair(r);
            }
            let mut seen_originals = 0;
            let mut seen_repairs = 0;
            for i in 0..18 {
                let w = q
                    .next_with_policy(now, preference, Duration::from_millis(20))
                    .unwrap();
                if matches!(w, Work::Repair(_)) {
                    if seen_repairs == 0 {
                        assert_eq!(i, first_repair);
                    }
                    seen_repairs += 1;
                } else {
                    seen_originals += 1;
                }
                q.complete(w);
            }
            assert!(seen_originals >= 6);
            assert!(seen_repairs > 0);
        }
    }
    #[test]
    fn repair_that_cannot_arrive_by_deadline_is_discarded() {
        let now = Instant::now();
        let mut q = MediaQueue::default();
        q.repair(repair(Track::Video, now + Duration::from_millis(40)));
        assert!(
            q.next_with_policy(
                now,
                crate::congestion::RecoveryPreference::Arq,
                Duration::from_millis(80)
            )
            .is_none()
        );
        assert!(q.repairs[0].is_empty());
    }
    #[test]
    fn sustained_audio_and_repairs_cannot_starve_video_or_microphone() {
        let mut q = MediaQueue::default();
        for track in TRACKS {
            q.push(job(track, 0, 30000)).unwrap();
        }
        let now = Instant::now();
        for track in TRACKS {
            q.repair(repair(track, now + Duration::from_secs(1)));
        }
        let mut seen = [0; 3];
        let mut repairs = 0;
        for _ in 0..24 {
            let work = q.next(now).unwrap();
            match work {
                Work::Original { lane, .. } => seen[lane] += 1,
                Work::Repair(_) => repairs += 1,
            }
            q.complete(work);
        }
        assert!(seen.iter().all(|n| *n > 0));
        assert_eq!(repairs, 3);
    }
    #[test]
    fn fifo_survives_abandoned_selection_and_busy_reservation() {
        let mut q = MediaQueue::default();
        q.push(job(Track::Video, 0, 2000)).unwrap();
        q.push(job(Track::Video, 1, 20)).unwrap();
        let now = Instant::now();
        let _cancelled = q.next(now).unwrap();
        q.busy = true;
        assert!(q.next(now).is_none());
        q.busy = false;
        for index in 0..3 {
            let work = q.next(now).unwrap();
            assert!(matches!(work, Work::Original { id: 0, index: i, .. } if i == index));
            q.complete(work);
        }
        let work = q.next(now).unwrap();
        assert!(matches!(
            work,
            Work::Original {
                id: 1,
                index: 0,
                ..
            }
        ));
        q.complete(work);
        assert_eq!(q.bytes, 0);
    }
    #[test]
    fn completion_after_expiry_pruning_preserves_the_next_repair() {
        let mut q = MediaQueue::default();
        let now = Instant::now();
        let first = repair(Track::Video, now + Duration::from_secs(1));
        q.repair(first);
        let work = q.next(now).unwrap();
        q.repairs[0].pop_front();
        let mut next = first;
        next.index = 2;
        q.repair(next);
        q.complete(work);
        assert_eq!(q.repairs[0].front().unwrap().index, 2);
    }
    #[test]
    fn bounds_and_expiration_are_per_track() {
        let mut q = MediaQueue::default();
        q.push(job(Track::Video, 0, 20)).unwrap();
        q.push(job(Track::Video, 1, 20)).unwrap();
        assert!(q.push(job(Track::Video, 2, 20)).is_err());
        q.push(job(Track::Microphone, 0, 20)).unwrap();
        let now = Instant::now();
        q.repair(repair(Track::Video, now + Duration::from_millis(1)));
        for _ in 0..4 {
            if let Some(w) = q.next(now + Duration::from_millis(2)) {
                assert!(matches!(w, Work::Original { .. }));
                q.complete(w);
            }
        }
        assert!(q.next(now + Duration::from_millis(2)).is_none());
        assert_eq!(
            policy(Track::Video, Duration::from_millis(300)).timeout,
            Duration::from_millis(300)
        );
        for track in [Track::SystemAudio, Track::Microphone] {
            assert_eq!(
                policy(track, Duration::from_millis(300)).timeout,
                Duration::from_millis(40)
            );
            assert_eq!(
                policy(track, Duration::from_millis(10)).timeout,
                Duration::from_millis(10)
            );
        }
    }
}
