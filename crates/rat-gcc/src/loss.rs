// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
//! Port of goog_cc/loss_based_bwe_v2. Explicit typed settings replace FieldTrials.
use alloc::{
    collections::{BTreeMap, VecDeque},
    vec,
    vec::Vec,
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossState {
    Increasing,
    IncreaseUsingPadding,
    Decreasing,
    DelayBasedEstimate,
}
#[derive(Debug, Clone)]
pub struct Settings {
    pub enabled: bool,
    pub rampup_upper: f64,
    pub rampup_hold: f64,
    pub hold_threshold: f64,
    pub acceleration: f64,
    pub acceleration_time: i64,
    pub candidate_factors: Vec<f64>,
    pub bias: f64,
    pub log_bias: f64,
    pub inherent_lower: f64,
    pub preference_loss: f64,
    pub preference_smoothing: f64,
    pub inherent_balance: f64,
    pub inherent_offset: f64,
    pub initial_inherent: f64,
    pub newton_iterations: usize,
    pub newton_step: f64,
    pub ack_candidate: bool,
    pub delay_candidate: bool,
    pub upper_candidate_alr: bool,
    pub observation_duration: i64,
    pub window: usize,
    pub sending_smoothing: f64,
    pub instant_weight: f64,
    pub instant_balance: f64,
    pub instant_offset: f64,
    pub temporal_weight: f64,
    pub backoff_lower: f64,
    pub max_increase: f64,
    pub delayed_increase: i64,
    pub dont_increase_below_average: bool,
    pub dont_use_ack_alr: bool,
    pub use_in_start: bool,
    pub min_observations: usize,
    pub ack_lower: f64,
    pub hold_factor: f64,
    pub byte_loss: bool,
    pub padding_duration: i64,
    pub bound_best: bool,
    pub median_factor: f64,
}
impl Settings {
    pub fn validate(&self) -> bool {
        [
            self.rampup_upper,
            self.rampup_hold,
            self.hold_threshold,
            self.acceleration,
            self.bias,
            self.log_bias,
            self.inherent_lower,
            self.preference_loss,
            self.preference_smoothing,
            self.inherent_balance,
            self.inherent_offset,
            self.initial_inherent,
            self.newton_step,
            self.sending_smoothing,
            self.instant_weight,
            self.instant_balance,
            self.instant_offset,
            self.temporal_weight,
            self.backoff_lower,
            self.max_increase,
            self.ack_lower,
            self.hold_factor,
            self.median_factor,
        ]
        .iter()
        .all(|v| v.is_finite())
            && self.rampup_upper > 0.0
            && self.rampup_hold > 0.0
            && self.hold_threshold >= 0.0
            && self.acceleration >= 0.0
            && self.acceleration_time > 0
            && !self.candidate_factors.is_empty()
            && self.candidate_factors.len() <= 64
            && self
                .candidate_factors
                .iter()
                .all(|v| v.is_finite() && *v > 0.0)
            && (0.0..1.0).contains(&self.inherent_lower)
            && (0.0..1.0).contains(&self.preference_loss)
            && self.preference_smoothing > 0.0
            && self.preference_smoothing <= 1.0
            && self.inherent_balance > 0.0
            && self.inherent_offset >= self.inherent_lower
            && self.inherent_offset < 1.0
            && (0.0..1.0).contains(&self.initial_inherent)
            && (1..=100).contains(&self.newton_iterations)
            && self.newton_step > 0.0
            && self.observation_duration > 0
            && (2..=1000).contains(&self.window)
            && (0.0..1.0).contains(&self.sending_smoothing)
            && self.instant_weight > 0.0
            && self.instant_weight <= 1.0
            && self.instant_balance > 0.0
            && (0.0..1.0).contains(&self.instant_offset)
            && self.temporal_weight > 0.0
            && self.temporal_weight <= 1.0
            && (0.0..=1.0).contains(&self.backoff_lower)
            && self.max_increase > 0.0
            && self.delayed_increase > 0
            && self.min_observations > 0
            && self.min_observations <= self.window
            && self.ack_lower >= 0.0
            && self.hold_factor >= 0.0
            && self.padding_duration >= 0
            && self.median_factor > 0.0
    }
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            rampup_upper: 1.5,
            rampup_hold: 1.2,
            hold_threshold: 1.3,
            acceleration: 0.0,
            acceleration_time: 60_000_000,
            candidate_factors: vec![1.02, 1.0, 0.95],
            bias: 0.0002,
            log_bias: 0.02,
            inherent_lower: 0.001,
            preference_loss: 0.2,
            preference_smoothing: 0.002,
            inherent_balance: 100_000.0,
            inherent_offset: 0.05,
            initial_inherent: 0.01,
            newton_iterations: 1,
            newton_step: 0.75,
            ack_candidate: true,
            delay_candidate: true,
            upper_candidate_alr: false,
            observation_duration: 250_000,
            window: 15,
            sending_smoothing: 0.0,
            instant_weight: 0.9,
            instant_balance: 100_000.0,
            instant_offset: 0.05,
            temporal_weight: 0.9,
            backoff_lower: 1.0,
            max_increase: 1.3,
            delayed_increase: 300_000,
            dont_increase_below_average: true,
            dont_use_ack_alr: true,
            use_in_start: true,
            min_observations: 3,
            ack_lower: 1.0,
            hold_factor: 2.0,
            byte_loss: true,
            padding_duration: 2_000_000,
            bound_best: true,
            median_factor: 2.0,
        }
    }
}
#[derive(Clone, Copy)]
struct Channel {
    inherent: f64,
    bandwidth: f64,
}
#[derive(Clone, Copy)]
struct Observation {
    packets: u64,
    lost_packets: u64,
    rate: f64,
    bytes: u64,
    lost_bytes: u64,
    id: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct Packet {
    pub sequence: u64,
    pub send_us: i64,
    pub bytes: u64,
    pub received: bool,
    pub ambiguous: bool,
}
pub struct LossBasedBwe {
    pub settings: Settings,
    best: Channel,
    observations: VecDeque<Observation>,
    count: u64,
    partial_packets: u64,
    partial_bytes: u64,
    partial_lost: BTreeMap<u64, u64>,
    last_send: Option<i64>,
    last_reduced: Option<i64>,
    recovery: Option<i64>,
    limit: f64,
    minimum: f64,
    maximum: f64,
    acked: Option<f64>,
    delay: f64,
    pub rate: f64,
    pub state: LossState,
    pub average_loss: f64,
    hold_until: Option<i64>,
    hold_duration: i64,
    hold_rate: f64,
    padding_at: Option<i64>,
    padding_rate: f64,
}
impl LossBasedBwe {
    pub fn new(settings: Settings, minimum: f64, maximum: f64) -> Self {
        assert!(settings.validate(), "invalid loss estimator settings");
        Self {
            best: Channel {
                inherent: settings.initial_inherent,
                bandwidth: f64::NEG_INFINITY,
            },
            settings,
            observations: VecDeque::new(),
            count: 0,
            partial_packets: 0,
            partial_bytes: 0,
            partial_lost: BTreeMap::new(),
            last_send: None,
            last_reduced: None,
            recovery: None,
            limit: f64::INFINITY,
            minimum,
            maximum,
            acked: None,
            delay: f64::INFINITY,
            rate: 0.0,
            state: LossState::DelayBasedEstimate,
            average_loss: 0.0,
            hold_until: None,
            hold_duration: 300_000,
            hold_rate: f64::INFINITY,
            padding_at: None,
            padding_rate: f64::NEG_INFINITY,
        }
    }
    pub fn set_bounds(&mut self, minimum: f64, maximum: f64) {
        self.minimum = minimum;
        self.maximum = maximum;
    }
    pub fn ready(&self) -> bool {
        self.settings.enabled
            && self.best.bandwidth.is_finite()
            && self.count >= self.settings.min_observations as u64
    }
    pub fn set_estimate(&mut self, rate: f64) {
        self.best.bandwidth = rate;
        self.rate = rate;
        self.state = LossState::DelayBasedEstimate;
    }
    pub fn set_acknowledged(&mut self, rate: Option<f64>) {
        if let Some(rate) = rate.filter(|v| v.is_finite()) {
            self.acked = Some(rate);
        }
    }
    fn lower(&self) -> f64 {
        self.minimum
            .max(self.acked.unwrap_or(0.0) * self.settings.ack_lower)
    }
    fn upper(&self) -> f64 {
        if self.average_loss > self.settings.instant_offset {
            self.settings.instant_balance / (self.average_loss - self.settings.instant_offset)
        } else {
            self.maximum
        }
    }
    fn inherent_upper(&self, bw: f64) -> f64 {
        if bw == 0.0 {
            1.0
        } else {
            (self.settings.inherent_offset + self.settings.inherent_balance / bw).min(1.0)
        }
    }
    fn feasible(&self, c: Channel) -> f64 {
        c.inherent
            .max(self.settings.inherent_lower)
            .min(self.inherent_upper(c.bandwidth))
    }
    fn probability(c: Channel, rate: f64) -> f64 {
        let inherent = c.inherent.clamp(0.0, 1.0);
        (if rate > c.bandwidth {
            inherent + (1.0 - inherent) * (rate - c.bandwidth) / rate
        } else {
            inherent
        })
        .clamp(1e-6, 1.0 - 1e-6)
    }
    fn derivatives(&self, c: Channel) -> (f64, f64) {
        let mut first = 0.0;
        let mut second = 0.0;
        for o in &self.observations {
            let p = Self::probability(c, o.rate);
            let weight = crate::math::powi(
                self.settings.temporal_weight,
                (self.count - 1 - o.id) as i32,
            );
            let (lost, received) = if self.settings.byte_loss {
                (
                    o.lost_bytes as f64 / 1000.0,
                    (o.bytes - o.lost_bytes) as f64 / 1000.0,
                )
            } else {
                (o.lost_packets as f64, (o.packets - o.lost_packets) as f64)
            };
            first += weight * (lost / p - received / (1.0 - p));
            second -= weight
                * (lost / crate::math::powi(p, 2) + received / crate::math::powi(1.0 - p, 2));
        }
        (first, if second >= 0.0 { -1e-6 } else { second })
    }
    fn bias(&self, factor: f64) -> f64 {
        factor * (self.settings.preference_loss - self.average_loss)
            / (self.settings.preference_smoothing
                + (self.settings.preference_loss - self.average_loss).abs())
    }
    fn objective(&self, c: Channel) -> f64 {
        let mut result = 0.0;
        let bias = self.bias(self.settings.bias) * c.bandwidth / 1000.0
            + self.bias(self.settings.log_bias) * libm::log(1.0 + c.bandwidth / 1000.0);
        for o in &self.observations {
            let p = Self::probability(c, o.rate);
            let weight = crate::math::powi(
                self.settings.temporal_weight,
                (self.count - 1 - o.id) as i32,
            );
            let (lost, received, total) = if self.settings.byte_loss {
                (
                    o.lost_bytes as f64 / 1000.0,
                    (o.bytes - o.lost_bytes) as f64 / 1000.0,
                    o.bytes as f64 / 1000.0,
                )
            } else {
                (
                    o.lost_packets as f64,
                    (o.packets - o.lost_packets) as f64,
                    o.packets as f64,
                )
            };
            result += weight * (lost * libm::log(p) + received * libm::log(1.0 - p) + bias * total);
        }
        result
    }
    fn loss_limited(&self) -> bool {
        self.state != LossState::DelayBasedEstimate
    }
    fn increasing(&self, old: f64, new: f64) -> bool {
        (old < new
            || (old == new
                && matches!(
                    self.state,
                    LossState::Increasing | LossState::IncreaseUsingPadding
                )))
            && self.loss_limited()
    }
    fn candidates(&self, alr: bool, now: i64) -> Vec<Channel> {
        let mut rates = self
            .settings
            .candidate_factors
            .iter()
            .map(|f| f * self.best.bandwidth)
            .collect::<Vec<_>>();
        if self.settings.ack_candidate
            && let Some(ack) = self.acked
            && (!(self.settings.dont_use_ack_alr && alr)
                || self
                    .padding_at
                    .is_some_and(|at| at + self.settings.padding_duration >= now))
        {
            rates.push(ack * self.settings.backoff_lower);
        }
        if self.settings.delay_candidate
            && self.delay.is_finite()
            && self.delay > self.best.bandwidth
        {
            rates.push(self.delay);
        }
        if alr && self.settings.upper_candidate_alr && self.best.bandwidth > self.upper() {
            rates.push(self.upper());
        }
        let mut upper = if self.loss_limited() && self.limit.is_finite() {
            self.limit
        } else {
            self.maximum
        };
        if self.settings.acceleration > 0.0
            && let Some(ack) = self.acked
        {
            let elapsed = (now - self.last_reduced.unwrap_or(i64::MIN / 2))
                .clamp(0, self.settings.acceleration_time);
            upper += self.settings.acceleration * elapsed as f64
                / self.settings.acceleration_time as f64
                * ack;
        }
        rates
            .into_iter()
            .map(|rate| {
                let mut c = self.best;
                c.bandwidth = rate.min(self.best.bandwidth.max(upper));
                c.inherent = self.feasible(c);
                c
            })
            .collect()
    }
    fn average(&mut self) {
        let mut total = 0.0;
        let mut lost = 0.0;
        let mut min_ratio = 1.0;
        let mut max_ratio = 0.0;
        let mut min_values = (0.0, 0.0);
        let mut max_values = (0.0, 0.0);
        let mut max_send = 0.0;
        for o in &self.observations {
            let weight =
                crate::math::powi(self.settings.instant_weight, (self.count - 1 - o.id) as i32);
            let (size, missing) = if self.settings.byte_loss {
                (o.bytes as f64, o.lost_bytes as f64)
            } else {
                (o.packets as f64, o.lost_packets as f64)
            };
            total += weight * size;
            lost += weight * missing;
            if self.settings.byte_loss && self.count > 3 {
                let ratio = if size > 0.0 { missing / size } else { 0.0 };
                if ratio > max_ratio {
                    max_ratio = ratio;
                    max_values = (weight * size, weight * missing);
                    max_send = o.rate;
                }
                if ratio < min_ratio {
                    min_ratio = ratio;
                    min_values = (weight * size, weight * missing);
                }
            }
        }
        if self.settings.byte_loss {
            let mut rates = self
                .observations
                .iter()
                .filter(|o| o.rate.is_finite() && o.rate > 0.0)
                .map(|o| o.rate)
                .collect::<Vec<_>>();
            rates.sort_by(f64::total_cmp);
            let median = if rates.is_empty() {
                0.0
            } else if rates.len() % 2 == 0 {
                (rates[rates.len() / 2 - 1] + rates[rates.len() / 2]) / 2.0
            } else {
                rates[rates.len() / 2]
            };
            if median * self.settings.median_factor > max_send
                && total != max_values.0 + min_values.0
            {
                total -= max_values.0 + min_values.0;
                lost -= max_values.1 + min_values.1;
            }
        }
        self.average_loss = if total > 0.0 { lost / total } else { 0.0 };
    }
    fn observe(&mut self, packets: &[Packet]) -> bool {
        if packets.is_empty() {
            return false;
        }
        self.partial_packets += packets.len() as u64;
        let mut last = i64::MIN;
        let mut first = i64::MAX;
        for p in packets {
            if p.received {
                if !p.ambiguous {
                    self.partial_lost.remove(&p.sequence);
                }
            } else {
                self.partial_lost.entry(p.sequence).or_insert(p.bytes);
            }
            self.partial_bytes += p.bytes;
            last = last.max(p.send_us);
            first = first.min(p.send_us);
        }
        let previous = *self.last_send.get_or_insert(first);
        let duration = last - previous;
        if duration <= 0 || duration < self.settings.observation_duration {
            return false;
        }
        self.last_send = Some(last);
        let instantaneous = self.partial_bytes as f64 * 8_000_000.0 / duration as f64;
        let rate = self.observations.back().map_or(instantaneous, |o| {
            self.settings.sending_smoothing * o.rate
                + (1.0 - self.settings.sending_smoothing) * instantaneous
        });
        let o = Observation {
            packets: self.partial_packets,
            lost_packets: self.partial_lost.len() as u64,
            rate,
            bytes: self.partial_bytes,
            lost_bytes: self.partial_lost.values().sum(),
            id: self.count,
        };
        self.count += 1;
        if self.observations.len() == self.settings.window {
            self.observations.pop_front();
        }
        self.observations.push_back(o);
        self.partial_packets = 0;
        self.partial_bytes = 0;
        self.partial_lost.clear();
        self.average();
        true
    }
    pub fn update(&mut self, packets: &[Packet], delay: f64, alr: bool) {
        self.delay = delay;
        if !self.settings.enabled || !self.observe(packets) {
            return;
        }
        let now = self.last_send.unwrap();
        if !self.best.bandwidth.is_finite() {
            if !delay.is_finite() {
                return;
            }
            self.set_estimate(delay);
        }
        let mut best = self.best;
        let mut objective = f64::NEG_INFINITY;
        for mut candidate in self.candidates(alr, now) {
            for _ in 0..self.settings.newton_iterations {
                let (first, second) = self.derivatives(candidate);
                candidate.inherent -= self.settings.newton_step * first / second;
                candidate.inherent = self.feasible(candidate);
            }
            let value = self.objective(candidate);
            if value > objective || (value == objective && candidate.bandwidth > best.bandwidth) {
                objective = value;
                best = candidate;
            }
        }
        if best.bandwidth < self.best.bandwidth {
            self.last_reduced = Some(now);
        }
        if self.average_loss > best.inherent
            && self.settings.dont_increase_below_average
            && self.best.bandwidth < best.bandwidth
        {
            best.bandwidth = self.best.bandwidth;
        }
        if self.loss_limited() {
            if self
                .recovery
                .is_some_and(|at| at + self.settings.delayed_increase > now)
                && best.bandwidth > self.limit
            {
                best.bandwidth = self.limit;
            }
            if self.increasing(self.best.bandwidth, best.bandwidth)
                && let Some(ack) = self.acked
            {
                let factor = if self.hold_rate.is_finite()
                    && ack < self.settings.hold_threshold * self.hold_rate
                {
                    self.settings.rampup_hold
                } else {
                    self.settings.rampup_upper
                };
                best.bandwidth = self.best.bandwidth.max(best.bandwidth.min(factor * ack));
                if self.state == LossState::Decreasing && best.bandwidth == self.best.bandwidth {
                    best.bandwidth = self.best.bandwidth + 1.0;
                }
            }
        }
        let bounded = self
            .lower()
            .max(best.bandwidth.min(self.upper()).min(delay));
        if self.settings.bound_best && bounded < best.bandwidth {
            self.best = Channel {
                bandwidth: bounded,
                inherent: 0.0,
            };
        } else {
            self.best = best;
            if self.settings.ack_lower > 0.0 {
                self.best.bandwidth = self.best.bandwidth.max(self.lower());
            }
        }
        if self.state == LossState::Decreasing
            && self.hold_until.is_some_and(|at| at > now)
            && bounded < delay
        {
            if self.settings.ack_lower > 0.0 {
                self.hold_rate = self.hold_rate.max(self.lower());
            }
            self.rate = self.hold_rate.min(bounded);
            return;
        }
        let keep_increasing = self.settings.padding_duration == 0
            || self.state != LossState::IncreaseUsingPadding
            || self
                .padding_at
                .is_some_and(|at| at + self.settings.padding_duration >= now)
            || self.padding_rate < bounded;
        if self.increasing(self.rate, bounded)
            && keep_increasing
            && bounded < delay
            && bounded < self.maximum
        {
            if self.settings.padding_duration > 0 && bounded > self.padding_rate {
                self.padding_rate = bounded;
                self.padding_at = Some(now);
            }
            self.state = if self.settings.padding_duration > 0 {
                LossState::IncreaseUsingPadding
            } else {
                LossState::Increasing
            };
        } else if bounded < delay && bounded < self.maximum {
            if self.state != LossState::Decreasing && self.settings.hold_factor > 0.0 {
                self.hold_until = Some(now + self.hold_duration);
                self.hold_duration = ((self.hold_duration as f64 * self.settings.hold_factor)
                    as i64)
                    .min(60_000_000);
                self.hold_rate = bounded;
            }
            self.padding_at = None;
            self.padding_rate = f64::NEG_INFINITY;
            self.state = LossState::Decreasing;
        } else {
            self.hold_until = None;
            self.hold_duration = 300_000;
            self.hold_rate = f64::INFINITY;
            self.padding_at = None;
            self.padding_rate = f64::NEG_INFINITY;
            self.state = LossState::DelayBasedEstimate;
        }
        self.rate = bounded;
        if self.loss_limited()
            && self
                .recovery
                .is_none_or(|at| at + self.settings.delayed_increase < now)
        {
            self.limit = (self.best.bandwidth * self.settings.max_increase).max(5000.0);
            self.recovery = Some(now);
        }
    }
}
