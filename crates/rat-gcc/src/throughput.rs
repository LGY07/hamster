// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
// Upstream revision: 8c5615205550ae8701066fb6eb4953cdbd3d4fc1
//! Port of goog_cc/robust_throughput_estimator.{h,cc}.
use alloc::collections::VecDeque;
#[derive(Debug, Clone, Copy)]
pub struct Sample {
    pub send_us: i64,
    pub receive_us: i64,
    pub bytes: u64,
    pub prior_unacked: u64,
}
#[derive(Debug, Clone)]
pub struct Settings {
    pub window_packets: usize,
    pub max_window_packets: usize,
    pub min_duration_us: i64,
    pub max_duration_us: i64,
    pub required_packets: usize,
    pub unacked_weight: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            window_packets: 20,
            max_window_packets: 500,
            min_duration_us: 1_000_000,
            max_duration_us: 5_000_000,
            required_packets: 10,
            unacked_weight: 1.0,
        }
    }
}
pub struct RobustThroughput {
    settings: Settings,
    window: VecDeque<Sample>,
    discarded_send: i64,
}
impl RobustThroughput {
    pub fn new(mut settings: Settings) -> Self {
        if !(10..=1000).contains(&settings.window_packets) {
            settings.window_packets = 20;
        }
        if !(10..=1000).contains(&settings.max_window_packets) {
            settings.max_window_packets = 500;
        }
        settings.max_window_packets = settings.max_window_packets.max(settings.window_packets);
        if !(10..=1000).contains(&settings.required_packets) {
            settings.required_packets = 10;
        }
        settings.required_packets = settings.required_packets.min(settings.window_packets);
        if !(100_000..=3_000_000).contains(&settings.min_duration_us) {
            settings.min_duration_us = 750_000;
        }
        if !(1_000_000..=15_000_000).contains(&settings.max_duration_us) {
            settings.max_duration_us = 5_000_000;
        }
        settings.min_duration_us = settings.min_duration_us.min(settings.max_duration_us);
        if !(0.0..=1.0).contains(&settings.unacked_weight) {
            settings.unacked_weight = 1.0;
        }
        Self {
            settings,
            window: VecDeque::new(),
            discarded_send: i64::MIN,
        }
    }
    pub fn update(&mut self, samples: &[Sample]) {
        for &sample in samples {
            let mut weighted = sample;
            weighted.prior_unacked =
                (sample.prior_unacked as f64 * self.settings.unacked_weight) as u64;
            self.window.push_back(weighted);
            let w = self.window.make_contiguous();
            for i in (1..w.len()).rev() {
                if w[i].receive_us < w[i - 1].receive_us {
                    w.swap(i, i - 1);
                } else {
                    break;
                }
            }
            if self.window.back().unwrap().receive_us - sample.receive_us > 1_000_000 {
                self.window.clear();
                self.discarded_send = i64::MIN;
            }
        }
        while !self.window.is_empty() {
            let duration =
                self.window.back().unwrap().receive_us - self.window.front().unwrap().receive_us;
            if self.window.len() <= self.settings.max_window_packets
                && duration <= self.settings.max_duration_us
                && (self.window.len() <= self.settings.window_packets
                    || duration <= self.settings.min_duration_us)
            {
                break;
            }
            self.discarded_send = self
                .discarded_send
                .max(self.window.pop_front().unwrap().send_us);
        }
    }
    pub fn bitrate(&self) -> Option<f64> {
        if self.window.len() < self.settings.required_packets {
            return None;
        }
        let mut largest = 0;
        let mut second = 0;
        for i in 1..self.window.len() {
            let gap = self.window[i].receive_us - self.window[i - 1].receive_us;
            if gap > largest {
                second = largest;
                largest = gap;
            } else if gap > second {
                second = gap;
            }
        }
        let mut first_send = i64::MAX;
        let mut last_send = i64::MIN;
        let mut send_bytes = 0;
        let mut recv_bytes = 0;
        let mut last_size = 0;
        let mut sent_count = 0;
        for p in &self.window {
            recv_bytes += p.bytes + p.prior_unacked;
            if p.send_us < self.discarded_send {
                continue;
            }
            if p.send_us > last_send {
                last_send = p.send_us;
                last_size = p.bytes + p.prior_unacked;
            }
            first_send = first_send.min(p.send_us);
            send_bytes += p.bytes + p.prior_unacked;
            sent_count += 1;
        }
        let first = self.window.front().unwrap();
        recv_bytes -= first.bytes + first.prior_unacked;
        let duration = (self.window.back().unwrap().receive_us - first.receive_us - largest
            + second)
            .max(1000);
        let recv_rate = recv_bytes as f64 * 8_000_000.0 / duration as f64;
        if sent_count < self.settings.required_packets {
            return Some(recv_rate);
        }
        Some(recv_rate.min(
            (send_bytes - last_size) as f64 * 8_000_000.0
                / (last_send - first_send).max(1000) as f64,
        ))
    }
}
