// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
// Upstream revision: 8c5615205550ae8701066fb6eb4953cdbd3d4fc1
//! Port of goog_cc/trendline_estimator.{h,cc}, including sort and slope cap settings.
use alloc::collections::VecDeque;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BandwidthUsage {
    #[default]
    Normal,
    Underusing,
    Overusing,
}
#[derive(Debug, Clone)]
pub struct Settings {
    pub window_size: usize,
    pub sort: bool,
    pub cap: bool,
    pub beginning_packets: usize,
    pub end_packets: usize,
    pub cap_uncertainty: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            window_size: 20,
            sort: false,
            cap: false,
            beginning_packets: 7,
            end_packets: 7,
            cap_uncertainty: 0.0,
        }
    }
}
#[derive(Clone, Copy)]
struct Timing {
    arrival: f64,
    smooth: f64,
    raw: f64,
}
pub struct Trendline {
    settings: Settings,
    count: u32,
    first: Option<i64>,
    accumulated: f64,
    smoothed: f64,
    history: VecDeque<Timing>,
    pub threshold: f64,
    pub modified_trend: f64,
    previous_trend: f64,
    last_update: Option<i64>,
    overusing_time: f64,
    overuse_count: u32,
    pub state: BandwidthUsage,
}
impl Trendline {
    pub fn new(mut settings: Settings) -> Self {
        if !(10..=200).contains(&settings.window_size) {
            settings.window_size = 20;
        }
        if settings.beginning_packets < 1
            || settings.end_packets < 1
            || settings.beginning_packets + settings.end_packets > settings.window_size
        {
            settings.cap = false;
        }
        if !(0.0..=0.025).contains(&settings.cap_uncertainty) {
            settings.cap_uncertainty = 0.0;
        }
        Self {
            settings,
            count: 0,
            first: None,
            accumulated: 0.0,
            smoothed: 0.0,
            history: VecDeque::new(),
            threshold: 12.5,
            modified_trend: f64::NAN,
            previous_trend: 0.0,
            last_update: None,
            overusing_time: -1.0,
            overuse_count: 0,
            state: BandwidthUsage::Normal,
        }
    }
    pub fn update(&mut self, receive_delta_ms: f64, send_delta_ms: f64, arrival_ms: i64) {
        self.count = (self.count + 1).min(1000);
        let first = *self.first.get_or_insert(arrival_ms);
        self.accumulated += receive_delta_ms - send_delta_ms;
        self.smoothed = 0.9 * self.smoothed + 0.1 * self.accumulated;
        self.history.push_back(Timing {
            arrival: (arrival_ms - first) as f64,
            smooth: self.smoothed,
            raw: self.accumulated,
        });
        if self.settings.sort {
            let h = self.history.make_contiguous();
            for i in (1..h.len()).rev() {
                if h[i].arrival < h[i - 1].arrival {
                    h.swap(i, i - 1);
                } else {
                    break;
                }
            }
        }
        if self.history.len() > self.settings.window_size {
            self.history.pop_front();
        }
        let mut trend = self.previous_trend;
        if self.history.len() == self.settings.window_size {
            let n = self.history.len() as f64;
            let x = self.history.iter().map(|p| p.arrival).sum::<f64>() / n;
            let y = self.history.iter().map(|p| p.smooth).sum::<f64>() / n;
            let numerator = self
                .history
                .iter()
                .map(|p| (p.arrival - x) * (p.smooth - y))
                .sum::<f64>();
            let denominator = self
                .history
                .iter()
                .map(|p| crate::math::powi(p.arrival - x, 2))
                .sum::<f64>();
            if denominator != 0.0 {
                trend = numerator / denominator;
            }
            if self.settings.cap {
                let early = self
                    .history
                    .iter()
                    .take(self.settings.beginning_packets)
                    .min_by(|a, b| a.raw.total_cmp(&b.raw))
                    .unwrap();
                let late = self
                    .history
                    .iter()
                    .skip(self.history.len() - self.settings.end_packets)
                    .min_by(|a, b| a.raw.total_cmp(&b.raw))
                    .unwrap();
                if late.arrival - early.arrival >= 1.0 {
                    let cap = (late.raw - early.raw) / (late.arrival - early.arrival)
                        + self.settings.cap_uncertainty;
                    if trend >= 0.0 && trend > cap {
                        trend = cap;
                    }
                }
            }
        }
        self.detect(trend, send_delta_ms, arrival_ms);
    }
    fn detect(&mut self, trend: f64, delta: f64, now: i64) {
        if self.count < 2 {
            self.state = BandwidthUsage::Normal;
            return;
        }
        let modified = f64::from(self.count.min(60)) * trend * 4.0;
        self.modified_trend = modified;
        if modified > self.threshold {
            if self.overusing_time < 0.0 {
                self.overusing_time = delta / 2.0;
            } else {
                self.overusing_time += delta;
            }
            self.overuse_count += 1;
            if self.overusing_time > 10.0 && self.overuse_count > 1 && trend >= self.previous_trend
            {
                self.overusing_time = 0.0;
                self.overuse_count = 0;
                self.state = BandwidthUsage::Overusing;
            }
        } else {
            self.overusing_time = -1.0;
            self.overuse_count = 0;
            self.state = if modified < -self.threshold {
                BandwidthUsage::Underusing
            } else {
                BandwidthUsage::Normal
            };
        }
        self.previous_trend = trend;
        let previous = *self.last_update.get_or_insert(now);
        if modified.abs() <= self.threshold + 15.0 {
            let k = if modified.abs() < self.threshold {
                0.039
            } else {
                0.0087
            };
            self.threshold = (self.threshold
                + k * (modified.abs() - self.threshold) * (now - previous).min(100) as f64)
                .clamp(6.0, 600.0);
        }
        self.last_update = Some(now);
    }
}
