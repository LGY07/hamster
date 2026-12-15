//! Bounded selective acknowledgements and media flight accounting.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

// Keep common contiguous/lightly reordered ACKs inline without inflating every
// Datagram variant by 512 bytes. Fragmented snapshots spill, still bounded at 32.
pub(crate) type AckRanges = smallvec::SmallVec<[AckRange; 4]>;
pub(crate) fn deserialize_ranges<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<AckRanges, D::Error> {
    // Decode with a hard bound before allowing SmallVec to allocate.
    let bounded = arrayvec::ArrayVec::<AckRange, 32>::deserialize(deserializer)?;
    Ok(bounded.into_iter().collect())
}

/// At most 16 timestamps keep worst-case ACKs below the datagram MTU.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Arrival {
    pub sequence: u64,
    pub received_us: u64,
}
pub(crate) type Arrivals = smallvec::SmallVec<[Arrival; 4]>;
pub(crate) fn deserialize_arrivals<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Arrivals, D::Error> {
    let bounded = arrayvec::ArrayVec::<Arrival, 16>::deserialize(d)?;
    Ok(bounded.into_iter().collect())
}

pub(crate) const MAX_FLIGHT: usize = 8192;
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct AckRange {
    pub first: u64,
    pub last: u64,
}
pub(crate) struct Received {
    pub ranges: AckRanges,
    pub arrivals: VecDeque<Arrival>,
    pub largest_at: u64,
    pub dirty: bool,
    pub last_ack: u64,
}
impl Default for Received {
    fn default() -> Self {
        Self {
            ranges: AckRanges::new(),
            arrivals: VecDeque::new(),
            largest_at: 0,
            dirty: false,
            last_ack: 0,
        }
    }
}
impl Received {
    pub fn record(&mut self, sequence: u64, now: u64) {
        if self
            .ranges
            .iter()
            .any(|r| (r.first..=r.last).contains(&sequence))
        {
            self.dirty = true;
            return;
        }
        if self.ranges.last().is_none_or(|r| sequence > r.last) {
            self.largest_at = now;
        }
        let index = self
            .ranges
            .partition_point(|r| r.last.saturating_add(1) < sequence);
        if let Some(range) = self.ranges.get_mut(index)
            && range.first <= sequence.saturating_add(1)
        {
            range.first = range.first.min(sequence);
            range.last = range.last.max(sequence);
        } else {
            if self.ranges.len() == 32 {
                self.ranges.remove(0);
                self.record(sequence, now);
                return;
            }
            self.ranges.insert(
                index,
                AckRange {
                    first: sequence,
                    last: sequence,
                },
            );
        }
        if index + 1 < self.ranges.len()
            && self.ranges[index].last.saturating_add(1) >= self.ranges[index + 1].first
        {
            let next = self.ranges.remove(index + 1);
            self.ranges[index].last = self.ranges[index].last.max(next.last);
        }
        if self.arrivals.len() == MAX_FLIGHT {
            self.arrivals.pop_front();
        }
        self.arrivals.push_back(Arrival {
            sequence,
            received_us: now,
        });
        self.dirty = true;
    }
}
#[derive(Clone)]
struct Sent {
    reliable: bool,
    probe: Option<rat_gcc::probe::ProbeInfo>,
    audio: bool,
    sequence: u64,
    at: u64,
    bytes: u64,
}
pub(crate) struct Flight {
    packets: VecDeque<Sent>,
    awaiting_timing: VecDeque<Sent>,
    expired_feedback: Vec<rat_gcc::PacketFeedback>,
    pub bytes: u64,
    pub reliable_bytes: u64,
    pub acked_reliable: u64,
    pub lost_reliable: u64,
    pub lost_packets: u64,
    pub acked_packets: u64,
    pub last_ack: Option<u64>,
}
pub(crate) struct Delivery {
    pub bytes: u64,
    pub rtt: Option<u64>,
    pub feedback: Vec<rat_gcc::PacketFeedback>,
    pub lost: bool,
    pub lost_bytes: u64,
}
impl Default for Flight {
    fn default() -> Self {
        Self {
            packets: VecDeque::with_capacity(MAX_FLIGHT),
            awaiting_timing: VecDeque::new(),
            expired_feedback: Vec::new(),
            bytes: 0,
            reliable_bytes: 0,
            acked_reliable: 0,
            lost_reliable: 0,
            lost_packets: 0,
            acked_packets: 0,
            last_ack: None,
        }
    }
}
impl Sent {
    fn feedback(
        &self,
        received: Option<u64>,
        accepted: bool,
        loss_report: bool,
    ) -> rat_gcc::PacketFeedback {
        rat_gcc::PacketFeedback {
            sequence: self.sequence,
            send_us: self.at as i64,
            receive_us: received.map(|v| v as i64),
            bytes: self.bytes,
            prior_unacked: 0,
            received: accepted,
            loss_report,
            audio: self.audio,
            probe: self.probe,
            ambiguous: false,
        }
    }
}
impl Flight {
    pub fn metadata(
        &mut self,
        sequence: u64,
        probe: Option<rat_gcc::probe::ProbeInfo>,
        audio: bool,
    ) {
        if let Some(p) = self.packets.iter_mut().find(|p| p.sequence == sequence) {
            p.probe = probe;
            p.audio = audio;
        }
    }
    pub fn take_expired_feedback(&mut self) -> Vec<rat_gcc::PacketFeedback> {
        std::mem::take(&mut self.expired_feedback)
    }

    pub fn can_send(&self, window: u64) -> bool {
        self.packets.len() < MAX_FLIGHT && self.bytes + 1248 <= window.max(2496)
    }
    pub fn sent(&mut self, sequence: u64, at: u64, bytes: u64) {
        self.packets.push_back(Sent {
            reliable: false,
            probe: None,
            audio: false,
            sequence,
            at,
            bytes,
        });
        self.bytes += bytes;
    }
    pub fn sent_reliable(&mut self, sequence: u64, at: u64, bytes: u64) {
        self.sent(sequence, at, bytes);
        self.packets.back_mut().unwrap().reliable = true;
        self.reliable_bytes += bytes;
    }
    pub fn cancel(&mut self, sequence: u64) {
        if let Some(index) = self.packets.iter().position(|p| p.sequence == sequence) {
            let p = self.packets.remove(index).expect("index checked");
            self.bytes -= p.bytes;
            if p.reliable {
                self.reliable_bytes -= p.bytes;
            }
        }
    }
    pub fn expire(&mut self, now: u64, rtt: u64) -> Option<u64> {
        let mut lost = None;
        while self
            .packets
            .front()
            .is_some_and(|p| now.saturating_sub(p.at) > (rtt * 4).max(200_000))
        {
            let p = self.packets.pop_front().expect("front checked");
            self.bytes -= p.bytes;
            if p.reliable {
                self.reliable_bytes -= p.bytes;
            }
            if p.reliable {
                self.lost_reliable += 1;
            } else {
                self.lost_packets += 1;
            }
            lost = Some(p.at);
            self.expired_feedback.push(p.feedback(None, false, true));
        }
        lost
    }
    #[cfg(test)]
    pub fn ack(&mut self, ranges: &[AckRange], delay: u64, now: u64, rtt: u64) -> Option<Delivery> {
        self.ack_with_arrivals(ranges, delay, now, rtt, &[])
    }
    pub fn ack_with_arrivals(
        &mut self,
        ranges: &[AckRange],
        delay: u64,
        now: u64,
        rtt: u64,
        arrivals: &[Arrival],
    ) -> Option<Delivery> {
        if ranges.is_empty() || ranges.len() > 32 || delay > 100_000 {
            return None;
        }
        let mut previous = None;
        for range in ranges {
            if range.first > range.last || previous.is_some_and(|last| range.first <= last) {
                return None;
            }
            previous = Some(range.last);
        }
        let largest = ranges.last()?.last;
        let mut result = Delivery {
            bytes: 0,
            rtt: None,
            feedback: Vec::new(),
            lost: false,
            lost_bytes: 0,
        };
        let mut range_index = 0;
        self.packets.retain(|p| {
            while range_index < ranges.len() && ranges[range_index].last < p.sequence {
                range_index += 1;
            }
            let acked = ranges
                .get(range_index)
                .is_some_and(|r| r.first <= p.sequence);
            if acked {
                self.bytes -= p.bytes;
                if p.reliable {
                    self.reliable_bytes -= p.bytes;
                }
                if p.reliable {
                    self.acked_reliable += 1;
                } else {
                    self.acked_packets += 1;
                }
                result.bytes += p.bytes;
                if let Ok(i) = arrivals.binary_search_by_key(&p.sequence, |a| a.sequence) {
                    result
                        .feedback
                        .push(p.feedback(Some(arrivals[i].received_us), true, true));
                } else {
                    result.feedback.push(p.feedback(None, true, true));
                    if self.awaiting_timing.len() == MAX_FLIGHT {
                        self.awaiting_timing.pop_front();
                    }
                    self.awaiting_timing.push_back(p.clone());
                }
                if p.sequence == largest {
                    result.rtt = now
                        .checked_sub(p.at)
                        .and_then(|elapsed| elapsed.checked_sub(delay));
                }
                false
            } else if p.sequence.saturating_add(3) < largest
                && now.saturating_sub(p.at) > (rtt * 9 / 8).max(20_000)
            {
                self.bytes -= p.bytes;
                if p.reliable {
                    self.reliable_bytes -= p.bytes;
                    self.lost_reliable += 1;
                } else {
                    self.lost_packets += 1;
                }
                result.lost = true;
                result.lost_bytes += p.bytes;
                result.feedback.push(p.feedback(None, false, true));

                false
            } else {
                true
            }
        });
        for arrival in arrivals {
            if let Some(index) = self
                .awaiting_timing
                .iter()
                .position(|p| p.sequence == arrival.sequence)
            {
                let p = self.awaiting_timing.remove(index).unwrap();
                result
                    .feedback
                    .push(p.feedback(Some(arrival.received_us), true, false));
            }
        }
        self.awaiting_timing
            .retain(|p| now.saturating_sub(p.at) <= 5_000_000);
        self.last_ack = Some(self.last_ack.map_or(largest, |old| old.max(largest)));
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_timestamps_release_flight_once_and_deliver_every_sample() {
        let mut f = Flight::default();
        for i in 0..64 {
            f.sent(i, 1000 + i * 10, 1000);
        }
        let ranges = [AckRange { first: 0, last: 63 }];
        let d = f
            .ack_with_arrivals(&ranges, 0, 20_000, 20_000, &[])
            .unwrap();
        assert_eq!(d.bytes, 64_000);
        assert_eq!(d.feedback.iter().filter(|p| p.loss_report).count(), 64);
        assert_eq!(f.bytes, 0);
        let mut samples = 0;
        for batch in 0..4 {
            let arrivals = (batch * 16..(batch + 1) * 16)
                .map(|i| Arrival {
                    sequence: i,
                    received_us: 10_000 + i * 10,
                })
                .collect::<Vec<_>>();
            let d = f
                .ack_with_arrivals(&ranges, 0, 21_000, 20_000, &arrivals)
                .unwrap();
            assert_eq!(d.bytes, 0);
            assert!(d.feedback.iter().all(|p| !p.loss_report && p.received));
            samples += d.feedback.len();
            assert!(
                f.ack_with_arrivals(&ranges, 0, 22_000, 20_000, &arrivals)
                    .unwrap()
                    .feedback
                    .is_empty()
            );
        }
        assert_eq!(samples, 64);
        assert!(f.awaiting_timing.is_empty());
    }
    #[test]
    fn shared_budget_releases_reliable_bytes_on_ack_loss_cancel_and_expiry() {
        let mut f = Flight::default();
        f.sent_reliable(0, 0, 600);
        f.sent(1, 0, 1000);
        f.sent_reliable(2, 0, 600);
        f.sent_reliable(3, 0, 600);
        f.cancel(3);
        assert_eq!((f.bytes, f.reliable_bytes), (2200, 1200));
        let ranges = [
            AckRange { first: 2, last: 2 },
            AckRange {
                first: 10,
                last: 10,
            },
        ];
        f.ack(&ranges, 0, 100_000, 20_000).unwrap();
        assert_eq!((f.bytes, f.reliable_bytes), (0, 0));
        assert_eq!(
            (f.acked_reliable, f.lost_reliable, f.lost_packets),
            (1, 1, 1)
        );
        f.ack(&ranges, 0, 100_001, 20_000).unwrap();
        assert_eq!(f.acked_reliable, 1);
        f.sent_reliable(11, 100_001, 600);
        assert!(f.expire(400_002, 20_000).is_some());
        assert_eq!((f.bytes, f.reliable_bytes, f.lost_reliable), (0, 0, 2));
    }
    #[test]
    fn reordered_ranges_merge_and_ack_does_not_double_count() {
        let mut received = Received::default();
        for s in [1, 3, 2, 7] {
            received.record(s, s * 100);
        }
        assert_eq!(received.ranges.len(), 2);
        let mut flight = Flight::default();
        for s in 1..=7 {
            flight.sent(s, 1000, 100);
        }
        let d = flight.ack(&received.ranges, 100, 2000, 1000).unwrap();
        assert_eq!(d.bytes, 400);
        assert_eq!(d.rtt, Some(900));
        assert_eq!(flight.bytes, 300);
        assert_eq!(
            flight.ack(&received.ranges, 100, 2000, 1000).unwrap().bytes,
            0
        );
        assert!(flight.expire(300_000, 1000).is_some());
        assert_eq!(flight.bytes, 0);
    }
    #[test]
    fn ranges_and_window_are_bounded() {
        let mut received = Received::default();
        for s in 0..100 {
            received.record(s * 3, s);
        }
        assert_eq!(received.ranges.len(), 32);
        let mut flight = Flight::default();
        flight.sent(0, 0, 1249);
        assert!(!flight.can_send(2496));
        assert!(flight.can_send(2497));
    }
    #[test]
    fn reorder_waits_for_time_threshold_and_loss_is_counted_once() {
        let mut f = Flight::default();
        for s in 0..10 {
            f.sent(s, 1000, 100);
        }
        let ack = [AckRange { first: 5, last: 9 }];
        assert!(!f.ack(&ack, 0, 2000, 10_000).unwrap().lost);
        assert!(f.ack(&ack, 0, 30_000, 10_000).unwrap().lost);
        assert_eq!(f.lost_packets, 5);
        assert!(!f.ack(&ack, 0, 40_000, 10_000).unwrap().lost);
        assert_eq!(f.bytes, 0);
    }
}
