// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
// Upstream revision: 8c5615205550ae8701066fb6eb4953cdbd3d4fc1
//! Ports of pacing/interval_budget and goog_cc/alr_detector (default settings).
#[derive(Debug, Clone)]
pub struct Settings {
    pub bandwidth_usage: f64,
    pub start_ratio: f64,
    pub stop_ratio: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            bandwidth_usage: 0.65,
            start_ratio: 0.8,
            stop_ratio: 0.5,
        }
    }
}
#[derive(Default)]
pub struct AlrDetector {
    settings: Settings,
    target_kbps: i64,
    maximum: i64,
    remaining: i64,
    last_send: Option<i64>,
    pub started: Option<i64>,
}
impl AlrDetector {
    pub fn with_settings(settings: Settings) -> Self {
        Self {
            settings,
            ..Default::default()
        }
    }
    pub fn set_bitrate(&mut self, bps: f64) {
        self.target_kbps = (bps * self.settings.bandwidth_usage / 1000.0) as i64;
        self.maximum = 500 * self.target_kbps / 8;
        self.remaining = self.remaining.clamp(-self.maximum, self.maximum);
    }
    pub fn sent(&mut self, bytes: u64, now_us: i64) {
        let previous = self.last_send.replace(now_us);
        let Some(previous) = previous else {
            return;
        };
        self.remaining = (self.remaining - bytes as i64).max(-self.maximum);
        self.remaining = (self.remaining + self.target_kbps * ((now_us - previous) / 1000) / 8)
            .min(self.maximum);
        let ratio = if self.maximum == 0 {
            0.0
        } else {
            self.remaining as f64 / self.maximum as f64
        };
        if ratio > self.settings.start_ratio && self.started.is_none() {
            self.started = Some(now_us);
        } else if ratio < self.settings.stop_ratio && self.started.is_some() {
            self.started = None;
        }
    }
}
