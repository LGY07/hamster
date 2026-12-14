//! Bounded four-timestamp exchanges. No wall clocks or per-media-packet ACKs.
use std::{collections::VecDeque, time::Instant};

#[derive(Debug, Default, Clone, Copy)]
pub struct TimingStats {
    /// Probe/reply UDP payload overhead, excluding UDP/IP headers.
    pub sent_datagrams: u64,
    pub sent_udp_bytes: u64,
    /// RTT after subtracting peer processing time; includes local socket scheduling.
    pub rtt_us: Option<u64>,
    /// Peer monotonic clock minus this transport's monotonic clock.
    pub peer_clock_offset_us: Option<i64>,
    /// Half the selected RTT, plus a conservative clock drift allowance.
    /// Path asymmetry cannot be resolved by a two-way exchange.
    pub clock_uncertainty_us: Option<u64>,
}

pub(crate) struct Timing {
    pub(crate) origin: Instant,
    pending: VecDeque<u64>,
    last_probe: u64,
    best: Option<(u64, i64, u64)>,
    latest: Option<(u64, u64)>,
    sent_datagrams: u64,
    sent_udp_bytes: u64,
}
impl Timing {
    pub(crate) fn new(origin: Instant) -> Self {
        Self {
            origin,
            pending: VecDeque::with_capacity(8),
            last_probe: 0,
            best: None,
            latest: None,
            sent_datagrams: 0,
            sent_udp_bytes: 0,
        }
    }
    pub(crate) fn record_sent(&mut self, bytes: usize) {
        self.sent_datagrams += 1;
        self.sent_udp_bytes += bytes as u64;
    }
    pub(crate) fn now(&self) -> u64 {
        self.origin.elapsed().as_micros().min(u64::MAX as u128) as u64
    }
    pub(crate) fn probe(&mut self, _active: bool) -> Option<u64> {
        let now = self.now();
        if now.saturating_sub(self.last_probe) < 250_000 {
            return None;
        }
        self.last_probe = now;
        if self.pending.len() == 8 {
            self.pending.pop_front();
        }
        self.pending.push_back(now);
        Some(now)
    }
    pub(crate) fn reply(&mut self, t1: u64, t2: u64, t3: u64, t4: u64) -> Option<u64> {
        let index = self.pending.iter().position(|&sent| sent == t1)?;
        let total = t4.checked_sub(t1)?;
        let processing = t3.checked_sub(t2)?;
        let rtt = total.checked_sub(processing)?;
        if total > 5_000_000 || rtt == 0 {
            return None;
        }
        self.pending.remove(index);
        let offset = ((t2 as i128 - t1 as i128) + (t3 as i128 - t4 as i128)) / 2;
        let offset = i64::try_from(offset).ok()?;
        self.latest = Some((rtt, t4));
        if self
            .best
            .is_none_or(|(best, _, at)| rtt <= best || t4.saturating_sub(at) >= 10_000_000)
        {
            self.best = Some((rtt, offset, t4));
        }
        Some(rtt)
    }
    pub(crate) fn stats(&self) -> TimingStats {
        let now = self.now();
        let best = self
            .best
            .filter(|(_, _, at)| now.saturating_sub(*at) <= 12_000_000);
        TimingStats {
            sent_datagrams: self.sent_datagrams,
            sent_udp_bytes: self.sent_udp_bytes,
            rtt_us: self
                .latest
                .filter(|(_, at)| now.saturating_sub(*at) <= 2_000_000)
                .map(|(rtt, _)| rtt),
            peer_clock_offset_us: best.map(|(_, offset, _)| offset),
            // 200 ppm relative drift budget. This is an estimate, not hardware clock calibration.
            clock_uncertainty_us: best
                .map(|(rtt, _, at)| rtt.div_ceil(2) + now.saturating_sub(at) / 5000),
        }
    }
    pub(crate) fn peer_age(&self, timestamp: u64) -> Option<(u64, u64)> {
        let stats = self.stats();
        let age = self.now() as i128 + stats.peer_clock_offset_us? as i128 - timestamp as i128;
        let uncertainty = stats.clock_uncertainty_us?;
        // A small negative estimate is inside clock uncertainty; larger ones are invalid.
        if age < -(uncertainty as i128) || age > 60_000_000 {
            return None;
        }
        Some((age.max(0) as u64, uncertainty))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subtracts_peer_wait_and_recovers_clock_offset() {
        let mut clock = Timing::new(Instant::now());
        clock.pending.push_back(1000);
        // 100 us each way, peer clock is 5000 us ahead, processing takes 3000 us.
        assert_eq!(clock.reply(1000, 6100, 9100, 4200), Some(200));
        assert_eq!(clock.best.unwrap().1, 5000);
        assert_eq!(clock.reply(1000, 6100, 9100, 4200), None);
    }
    #[test]
    fn rejects_unknown_and_impossible_exchanges() {
        let mut clock = Timing::new(Instant::now());
        assert_eq!(clock.reply(1, 2, 3, 4), None);
        clock.pending.push_back(1);
        assert_eq!(clock.reply(1, 2, 100, 20), None);
        assert!(clock.latest.is_none());
    }
    #[test]
    fn pending_probes_are_bounded() {
        let mut clock = Timing::new(Instant::now() - std::time::Duration::from_secs(1));
        for _ in 0..100 {
            clock.last_probe = 0;
            clock.probe(true);
        }
        assert_eq!(clock.pending.len(), 8);
    }
}
