// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
//! Ports of aimd_rate_control and link_capacity_estimator.
use crate::trendline::BandwidthUsage;
pub struct LinkCapacity {
    estimate: Option<f64>,
    deviation: f64,
}
impl Default for LinkCapacity {
    fn default() -> Self {
        Self {
            estimate: None,
            deviation: 0.4,
        }
    }
}
impl LinkCapacity {
    pub fn upper(&self) -> f64 {
        self.estimate.map_or(f64::INFINITY, |e| {
            e + 3.0 * libm::sqrt(self.deviation * e / 1000.0) * 1000.0
        })
    }
    pub fn lower(&self) -> f64 {
        self.estimate.map_or(0.0, |e| {
            (e - 3.0 * libm::sqrt(self.deviation * e / 1000.0) * 1000.0).max(0.0)
        })
    }
    pub fn update(&mut self, sample: f64, alpha: f64) {
        let s = sample / 1000.0;
        let e = self
            .estimate
            .map_or(s, |e| (1.0 - alpha) * e / 1000.0 + alpha * s);
        self.estimate = Some(e * 1000.0);
        self.deviation = ((1.0 - alpha) * self.deviation
            + alpha * crate::math::powi(e - s, 2) / e.max(1.0))
        .clamp(0.4, 2.5);
    }
}
#[derive(Clone, Copy, PartialEq)]
enum State {
    Hold,
    Increase,
    Decrease,
}
pub struct Aimd {
    pub rate: f64,
    pub rtt_us: i64,
    minimum: f64,
    latest_throughput: f64,
    state: State,
    pub capacity: LinkCapacity,
    last_change: Option<i64>,
    pub last_decrease: Option<i64>,
    pub beta: f64,
    pub network_lower: Option<f64>,
    pub network_upper: Option<f64>,
    pub no_increase_in_alr: bool,
    pub disable_estimate_bounded_increase: bool,
    pub current_estimate_as_minimum_upper_bound: bool,
}
impl Aimd {
    pub fn new(minimum: f64, initial: f64) -> Self {
        Self {
            rate: initial,
            rtt_us: 200_000,
            minimum,
            latest_throughput: initial,
            state: State::Hold,
            capacity: LinkCapacity::default(),
            last_change: None,
            last_decrease: None,
            beta: 0.85,
            network_lower: None,
            network_upper: None,
            no_increase_in_alr: false,
            disable_estimate_bounded_increase: false,
            current_estimate_as_minimum_upper_bound: true,
        }
    }
    pub fn set_minimum(&mut self, minimum: f64) {
        self.minimum = minimum;
        self.rate = self.rate.max(minimum);
    }
    pub fn set_estimate(&mut self, rate: f64, now: i64) {
        let old = self.rate;
        self.rate = self.clamp(rate);
        self.last_change = Some(now);
        if self.rate < old {
            self.last_decrease = Some(now);
        }
    }
    fn clamp(&self, mut rate: f64) -> f64 {
        if let Some(upper) = self.network_upper
            && !self.disable_estimate_bounded_increase
        {
            rate = rate.min(if self.current_estimate_as_minimum_upper_bound {
                upper.max(self.rate)
            } else {
                upper
            });
        }
        if let Some(lower) = self.network_lower
            && rate < self.rate
        {
            rate = self.rate.min(rate.max(lower * self.beta));
        }
        rate.max(self.minimum)
    }
    pub fn time_to_reduce(&self, now: i64, throughput: f64) -> bool {
        self.last_change
            .is_none_or(|last| now - last >= self.rtt_us.clamp(10_000, 200_000))
            || throughput < self.rate * 0.5
    }
    pub fn update(
        &mut self,
        usage: BandwidthUsage,
        throughput: Option<f64>,
        now: i64,
        in_alr: bool,
    ) -> f64 {
        let throughput = throughput.unwrap_or(self.latest_throughput);
        self.latest_throughput = throughput;
        match usage {
            BandwidthUsage::Normal => {
                if self.state == State::Hold {
                    self.last_change = Some(now);
                    self.state = State::Increase;
                }
            }
            BandwidthUsage::Overusing => self.state = State::Decrease,
            BandwidthUsage::Underusing => self.state = State::Hold,
        }
        let mut new_rate = self.rate;
        match self.state {
            State::Hold => {}
            State::Increase => {
                if throughput > self.capacity.upper() {
                    self.capacity.estimate = None;
                }
                let limit = if in_alr && self.no_increase_in_alr {
                    self.rate
                } else {
                    1.5 * throughput + 10_000.0
                };
                if self.rate < limit {
                    let elapsed = self
                        .last_change
                        .map_or(1.0, |last| (now - last) as f64 / 1_000_000.0);
                    let increase = if self.capacity.estimate.is_some() {
                        let frame_bytes = self.rate / 8.0 / 30.0;
                        let packets = libm::ceil(frame_bytes / 1200.0).max(1.0);
                        let near = (frame_bytes / packets * 8_000_000.0
                            / (2 * (self.rtt_us + 100_000)) as f64)
                            .max(4000.0);
                        near * elapsed
                    } else {
                        (self.rate * (libm::pow(1.08_f64, elapsed.min(1.0)) - 1.0)).max(1000.0)
                    };
                    new_rate = (self.rate + increase).min(limit);
                }
                self.last_change = Some(now);
            }
            State::Decrease => {
                let mut decreased = throughput * self.beta;
                if decreased > 5000.0 {
                    decreased -= 5000.0;
                }
                if decreased > self.rate
                    && let Some(capacity) = self.capacity.estimate
                {
                    decreased = self.beta * capacity;
                }
                new_rate = self.rate.min(decreased);
                if throughput < self.capacity.lower() {
                    self.capacity.estimate = None;
                }
                self.capacity.update(throughput, 0.05);
                self.state = State::Hold;
                self.last_change = Some(now);
                self.last_decrease = Some(now);
            }
        }
        self.rate = self.clamp(new_rate);
        self.rate
    }
}
