// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
//! Port of goog_cc/bitrate_estimator; optional legacy Bayesian ACK estimator.
#[derive(Debug, Clone)]
pub struct Settings {
    pub initial_window_ms: i64,
    pub window_ms: i64,
    pub scale: f64,
    pub alr_scale: f64,
    pub small_scale: f64,
    pub small_threshold: u64,
    pub symmetry_cap_bps: f64,
    pub floor_bps: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            initial_window_ms: 500,
            window_ms: 150,
            scale: 10.0,
            alr_scale: 10.0,
            small_scale: 10.0,
            small_threshold: 0,
            symmetry_cap_bps: 0.0,
            floor_bps: 0.0,
        }
    }
}
#[derive(Default)]
pub struct BitrateEstimator {
    settings: Settings,
    sum: u64,
    window: i64,
    previous: Option<i64>,
    estimate: Option<f64>,
    variance: f64,
}
impl BitrateEstimator {
    pub fn new() -> Self {
        Self {
            variance: 50.0,
            ..Self::default()
        }
    }
    pub fn with_settings(mut settings: Settings) -> Self {
        settings.initial_window_ms = settings.initial_window_ms.clamp(150, 1000);
        settings.window_ms = settings.window_ms.clamp(150, 1000);
        Self {
            settings,
            ..Self::new()
        }
    }
    pub fn update(&mut self, now_ms: i64, bytes: u64, in_alr: bool) {
        let duration = if self.estimate.is_none() {
            self.settings.initial_window_ms
        } else {
            self.settings.window_ms
        };
        if self.previous.is_some_and(|p| now_ms < p) {
            self.previous = None;
            self.sum = 0;
            self.window = 0;
        }
        if let Some(previous) = self.previous {
            self.window += now_ms - previous;
            if now_ms - previous > duration {
                self.sum = 0;
                self.window %= duration;
            }
        }
        self.previous = Some(now_ms);
        if self.window >= duration {
            let sample = 8.0 * self.sum as f64 / duration as f64;
            self.window -= duration;
            let small = self.sum < self.settings.small_threshold;
            self.sum = 0;
            if let Some(estimate) = self.estimate {
                let scale = if small && sample < estimate {
                    self.settings.small_scale
                } else if in_alr && sample < estimate {
                    self.settings.alr_scale
                } else {
                    self.settings.scale
                };
                let uncertainty = scale * (estimate - sample).abs()
                    / (estimate + sample.min(self.settings.symmetry_cap_bps / 1000.0))
                        .max(f64::MIN_POSITIVE);
                let sample_var = crate::math::powi(uncertainty, 2);
                let predicted = self.variance + 5.0;
                self.estimate = Some(
                    ((sample_var * estimate + predicted * sample) / (sample_var + predicted))
                        .max(self.settings.floor_bps / 1000.0),
                );
                self.variance = sample_var * predicted / (sample_var + predicted);
            } else {
                self.estimate = Some(sample);
            }
        }
        self.sum += bytes;
    }
    pub fn bitrate(&self) -> Option<f64> {
        self.estimate.map(|v| v * 1000.0)
    }
    pub fn peek_rate(&self) -> Option<f64> {
        (self.window > 0).then_some(self.sum as f64 * 8000.0 / self.window as f64)
    }
    pub fn expect_fast_change(&mut self) {
        self.variance += 200.0;
    }
}
