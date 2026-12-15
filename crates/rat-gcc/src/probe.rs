// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
//! Port of goog_cc/probe_bitrate_estimator; bounded cluster bookkeeping.
use alloc::{collections::BTreeMap, vec, vec::Vec};
#[derive(Clone, Copy, Debug)]
pub struct ProbeInfo {
    pub id: u32,
    pub min_probes: u32,
    pub min_bytes: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct ProbeCluster {
    pub info: ProbeInfo,
    pub rate_bps: u64,
    pub duration_us: i64,
    pub min_delta_us: i64,
}
struct Aggregate {
    first_send: i64,
    last_send: i64,
    first_receive: i64,
    last_receive: i64,
    last_size: u64,
    first_size: u64,
    bytes: u64,
    count: u32,
}
#[derive(Default)]
pub struct ProbeEstimator {
    clusters: BTreeMap<u32, Aggregate>,
}
impl ProbeEstimator {
    pub fn update(&mut self, info: ProbeInfo, send: i64, receive: i64, bytes: u64) -> Option<f64> {
        self.clusters
            .retain(|_, c| c.last_receive + 1_000_000 >= receive);
        if !self.clusters.contains_key(&info.id) && self.clusters.len() >= 128 {
            let oldest = self
                .clusters
                .iter()
                .min_by_key(|(_, c)| c.last_receive)
                .map(|(id, _)| *id)
                .unwrap();
            self.clusters.remove(&oldest);
        }
        let c = self.clusters.entry(info.id).or_insert(Aggregate {
            first_send: i64::MAX,
            last_send: i64::MIN,
            first_receive: i64::MAX,
            last_receive: i64::MIN,
            last_size: 0,
            first_size: 0,
            bytes: 0,
            count: 0,
        });
        c.first_send = c.first_send.min(send);
        if send > c.last_send {
            c.last_send = send;
            c.last_size = bytes;
        }
        if receive < c.first_receive {
            c.first_receive = receive;
            c.first_size = bytes;
        }
        c.last_receive = c.last_receive.max(receive);
        c.bytes += bytes;
        c.count += 1;
        if c.count < (info.min_probes as f64 * 0.8) as u32
            || (c.bytes as f64) < info.min_bytes as f64 * 0.8
        {
            return None;
        }
        let sd = c.last_send - c.first_send;
        let rd = c.last_receive - c.first_receive;
        if sd <= 0 || sd > 1_000_000 || rd <= 0 || rd > 1_000_000 {
            return None;
        }
        let sent = (c.bytes - c.last_size) as f64 * 8_000_000.0 / sd as f64;
        let received = (c.bytes - c.first_size) as f64 * 8_000_000.0 / rd as f64;
        if received / sent > 2.0 {
            return None;
        }
        Some(if received < 0.9 * sent {
            0.95 * received
        } else {
            sent.min(received)
        })
    }
}

/// Port of ProbeController events and default probing policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitedCause {
    Delay,
    DelayIncreased,
    HighRtt,
    Loss,
    LossIncreasing,
}
#[derive(Debug, Clone)]
pub struct ControllerSettings {
    pub first_scale: f64,
    pub second_scale: Option<f64>,
    pub further_scale: f64,
    pub further_threshold: f64,
    pub abort_further: bool,
    pub initial_period: i64,
    pub initial_duration: i64,
    pub initial_delta: i64,
    pub alr_interval: i64,
    pub alr_scale: f64,
    pub network_interval: Option<i64>,
    pub low_network_ratio: f64,
    pub low_network_interval: Option<i64>,
    pub network_scale: f64,
    pub network_duration: i64,
    pub network_delta: i64,
    pub probe_allocation: bool,
    pub allocation_without_alr: bool,
    pub first_allocation: Option<f64>,
    pub second_allocation: Option<f64>,
    pub allocation_limit: f64,
    pub min_packets: u32,
    pub min_duration: i64,
    pub min_delta: i64,
    pub loss_scale: f64,
    pub skip_fraction: f64,
    pub skip_allocation_scale: f64,
}
impl Default for ControllerSettings {
    fn default() -> Self {
        Self {
            first_scale: 3.0,
            second_scale: Some(6.0),
            further_scale: 2.0,
            further_threshold: 0.7,
            abort_further: false,
            initial_period: 5_000_000,
            initial_duration: 100_000,
            initial_delta: 20_000,
            alr_interval: 5_000_000,
            alr_scale: 2.0,
            network_interval: None,
            low_network_ratio: 0.0,
            low_network_interval: Some(3_000_000),
            network_scale: 1.0,
            network_duration: 15_000,
            network_delta: 20_000,
            probe_allocation: true,
            allocation_without_alr: true,
            first_allocation: Some(1.0),
            second_allocation: Some(2.0),
            allocation_limit: 2.0,
            min_packets: 5,
            min_duration: 15_000,
            min_delta: 2000,
            loss_scale: 1.5,
            skip_fraction: 0.0,
            skip_allocation_scale: 1.0,
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Init,
    Waiting,
    Complete,
}
pub struct ProbeController {
    pub settings: ControllerSettings,
    state: State,
    available: bool,
    start: f64,
    maximum: f64,
    estimated: f64,
    allocation: f64,
    next_id: u32,
    last_probe: i64,
    further_min: f64,
    last_initial: i64,
    alr_start: Option<i64>,
    alr_end: Option<i64>,
    pub periodic_alr: bool,
    pub repeated_initial: bool,
    pub rapid_recovery: bool,
    cause: LimitedCause,
    network_upper: Option<f64>,
    last_drop: i64,
    before_drop: f64,
    last_drop_probe: i64,
}
impl ProbeController {
    pub fn new(settings: ControllerSettings, now: i64) -> Self {
        Self {
            settings,
            state: State::Init,
            available: false,
            start: 0.0,
            maximum: 5_000_000.0,
            estimated: 0.0,
            allocation: 0.0,
            next_id: 0,
            last_probe: 0,
            further_min: f64::INFINITY,
            last_initial: 0,
            alr_start: None,
            alr_end: None,
            periodic_alr: false,
            repeated_initial: false,
            rapid_recovery: false,
            cause: LimitedCause::Delay,
            network_upper: None,
            last_drop: now,
            before_drop: 0.0,
            last_drop_probe: now,
        }
    }
    pub fn set_bitrates(&mut self, min: f64, start: f64, max: f64, now: i64) -> Vec<ProbeCluster> {
        if start > 0.0 {
            self.start = start;
            self.estimated = start;
        } else if self.start == 0.0 {
            self.start = min;
        }
        let old = self.maximum;
        self.maximum = if max.is_finite() { max } else { 5_000_000.0 };
        match self.state {
            State::Init if self.available => self.initial(now),
            State::Complete
                if self.estimated > 0.0 && old < self.maximum && self.estimated < self.maximum =>
            {
                self.initiate(now, &[self.maximum], false)
            }
            _ => vec![],
        }
    }
    pub fn availability(&mut self, available: bool, now: i64) -> Vec<ProbeCluster> {
        self.available = available;
        if !available && self.state == State::Waiting {
            self.complete();
        }
        if available && self.state == State::Init && self.start > 0.0 {
            self.initial(now)
        } else {
            vec![]
        }
    }
    fn complete(&mut self) {
        self.state = State::Complete;
        self.further_min = f64::INFINITY;
    }
    fn initial(&mut self, now: i64) -> Vec<ProbeCluster> {
        let mut rates = vec![self.start * self.settings.first_scale];
        if let Some(scale) = self.settings.second_scale.filter(|v| *v > 0.0) {
            rates.push(self.start * scale);
        }
        if self.repeated_initial && self.allocation == 0.0 {
            self.last_initial = now + self.settings.initial_period;
        }
        self.initiate(now, &rates, true)
    }
    pub fn allocation(&mut self, allocation: f64, now: i64) -> Vec<ProbeCluster> {
        let allowed = self.alr_start.is_some() || self.settings.allocation_without_alr;
        if self.settings.probe_allocation
            && self.state == State::Complete
            && allocation > self.allocation
            && self.estimated < self.maximum
            && self.estimated < allocation
            && allowed
        {
            self.allocation = allocation;
            let Some(first) = self.settings.first_allocation else {
                return vec![];
            };
            let limit = self.settings.allocation_limit * self.estimated;
            let mut limited = limit < allocation * first;
            let first_rate = (allocation * first).min(limit);
            let mut rates = vec![first_rate];
            if !limited && let Some(second) = self.settings.second_allocation {
                let rate = (allocation * second).min(limit);
                limited = limit < allocation * second;
                if rate > first_rate {
                    rates.push(rate);
                }
            }
            return self.initiate(now, &rates, limited);
        }
        if allocation > 0.0 {
            self.last_initial = now;
        }
        self.allocation = allocation;
        vec![]
    }
    pub fn set_estimate(
        &mut self,
        bitrate: f64,
        cause: LimitedCause,
        now: i64,
    ) -> Vec<ProbeCluster> {
        self.cause = cause;
        if bitrate < 0.66 * self.estimated {
            self.last_drop = now;
            self.before_drop = self.estimated;
        }
        self.estimated = bitrate;
        if self.state == State::Waiting {
            if self.settings.abort_further
                && (bitrate > self.maximum
                    || (self.allocation > 0.0 && bitrate > 2.0 * self.allocation))
            {
                self.further_min = f64::INFINITY;
            }
            let upper = if self.settings.network_interval.is_some() {
                self.network_upper
                    .map_or(f64::INFINITY, |v| v * self.settings.further_threshold)
            } else {
                f64::INFINITY
            };
            if bitrate > self.further_min && bitrate <= upper {
                return self.initiate(now, &[self.settings.further_scale * bitrate], true);
            }
        }
        vec![]
    }
    pub fn set_alr(&mut self, start: Option<i64>, now: i64) {
        if self.alr_start.is_some() && start.is_none() {
            self.alr_end = Some(now);
        }
        self.alr_start = start;
    }
    pub fn network_estimate(&mut self, upper: Option<f64>) {
        self.network_upper = upper;
    }
    pub fn request_recovery(&mut self, now: i64) -> Vec<ProbeCluster> {
        if (self.alr_start.is_some()
            || self.alr_end.is_some_and(|at| now - at < 3_000_000)
            || self.rapid_recovery)
            && self.state == State::Complete
        {
            let suggested = 0.85 * self.before_drop;
            if suggested * 0.95 > self.estimated
                && now - self.last_drop < 5_000_000
                && now - self.last_drop_probe > 5_000_000
            {
                self.last_drop_probe = now;
                return self.initiate(now, &[suggested], false);
            }
        }
        vec![]
    }
    pub fn process(&mut self, now: i64) -> Vec<ProbeCluster> {
        if now - self.last_probe > 1_000_000 && self.state == State::Waiting {
            self.complete();
        }
        if self.estimated == 0.0 || self.state != State::Complete || !self.available {
            return vec![];
        }
        if self.last_initial > now && now >= self.last_probe + 1_000_000 {
            return self.initiate(now, &[self.estimated * self.settings.first_scale], true);
        }
        let alr = self.periodic_alr
            && self
                .alr_start
                .is_some_and(|at| now >= at.max(self.last_probe) + self.settings.alr_interval);
        let network = self.network_upper.is_some_and(|upper| {
            let low = self.cause == LimitedCause::Delay
                && self.estimated < self.settings.low_network_ratio * upper;
            if low && let Some(interval) = self.settings.low_network_interval {
                return now >= self.last_probe + interval;
            }
            self.estimated < upper
                && self
                    .settings
                    .network_interval
                    .is_some_and(|interval| now >= self.last_probe + interval)
        });
        if alr || network {
            return self.initiate(now, &[self.estimated * self.settings.alr_scale], true);
        }
        vec![]
    }
    fn initiate(&mut self, now: i64, rates: &[f64], mut further: bool) -> Vec<ProbeCluster> {
        if self.settings.skip_fraction > 0.0 {
            let max = if self.allocation == 0.0 {
                self.maximum
            } else {
                self.maximum
                    .min(self.settings.skip_allocation_scale * self.allocation)
            };
            if self
                .estimated
                .min(self.network_upper.unwrap_or(f64::INFINITY))
                > self.settings.skip_fraction * max
            {
                self.complete();
                return vec![];
            }
        }
        let mut max = if self.allocation > 0.0 {
            self.maximum.min(self.allocation * 2.0)
        } else {
            self.maximum
        };
        match self.cause {
            LimitedCause::HighRtt | LimitedCause::DelayIncreased | LimitedCause::Loss => {
                return vec![];
            }
            LimitedCause::LossIncreasing => {
                max = max.min(self.estimated * self.settings.loss_scale)
            }
            LimitedCause::Delay => {}
        }
        if self.settings.network_interval.is_some()
            && let Some(upper) = self.network_upper
        {
            if upper == 0.0 {
                return vec![];
            }
            max = max.min(self.estimated.max(upper * self.settings.network_scale));
        }
        let mut result = vec![];
        for &rate in rates {
            let rate = if rate >= max {
                further = false;
                max
            } else {
                rate
            };
            let (duration, delta) = if self.settings.network_interval.is_some()
                && self.network_upper.is_some_and(|upper| upper >= rate)
            {
                (self.settings.network_duration, self.settings.network_delta)
            } else if now < self.last_initial {
                (self.settings.initial_duration, self.settings.initial_delta)
            } else {
                (self.settings.min_duration, self.settings.min_delta)
            };
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            result.push(ProbeCluster {
                info: ProbeInfo {
                    id,
                    min_probes: self.settings.min_packets,
                    min_bytes: (rate * duration as f64 / 8_000_000.0) as u64,
                },
                rate_bps: rate as u64,
                duration_us: duration,
                min_delta_us: delta,
            });
        }
        self.last_probe = now;
        if further {
            self.state = State::Waiting;
            self.further_min = result.last().map_or(f64::INFINITY, |p| {
                p.rate_bps as f64 * self.settings.further_threshold
            });
        } else {
            self.complete();
        }
        result
    }
}
