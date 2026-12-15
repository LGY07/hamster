//! Protocol adapter around the independently reusable WebRTC GCC port.
use crate::{Error, Result, flight::Delivery};
pub use rat_core::transport::GccParameters;
use std::collections::VecDeque;
#[derive(Debug, Clone, Copy)]
pub struct GccConfig {
    pub min_bitrate_bps: u64,
    pub initial_bitrate_bps: u64,
    pub max_bitrate_bps: u64,
}
impl GccConfig {
    pub(crate) fn validate(self) -> Result<Self> {
        if self.min_bitrate_bps < 5000
            || self.min_bitrate_bps > self.initial_bitrate_bps
            || self.initial_bitrate_bps > self.max_bitrate_bps
            || self.max_bitrate_bps > 1_000_000_000
        {
            return Err(Error::Config("invalid GCC bitrate bounds".into()));
        }
        Ok(self)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecoveryPreference {
    #[default]
    Balanced,
    Arq,
    Fec,
}
#[derive(Debug, Clone, Copy, Default)]
pub struct GccStats {
    pub application_limited: bool,
    pub target_bitrate_bps: u64,
    pub pacing_bitrate_bps: u64,
    pub acknowledged_bitrate_bps: u64,
    pub window_bytes: u64,
    pub smoothed_rtt_us: u64,
    pub loss_ratio: f64,
    pub overusing: bool,
    pub trendline: f64,
    pub threshold: f64,
    pub feedback_timeouts: u64,
    pub recovery_preference: RecoveryPreference,
}
struct ActiveProbe {
    cluster: rat_gcc::probe::ProbeCluster,
    first: Option<u64>,
    bytes: u64,
    packets: u32,
}
pub(crate) struct Gcc {
    controller: rat_gcc::Controller,
    active: VecDeque<ActiveProbe>,
    last_feedback: u64,
    last_sent: Option<u64>,
    last_timeout: u64,
    timeouts: u64,
    config: GccConfig,
    initial_window: u64,
    probing_enabled: bool,
    preference: RecoveryPreference,
    padding_next: u64,
}
impl Gcc {
    pub(crate) fn with_parameters(config: GccConfig, parameters: GccParameters, now: u64) -> Self {
        let gcc_config = rat_gcc::Config {
            minimum_bps: config.min_bitrate_bps,
            initial_bps: config.initial_bitrate_bps,
            maximum_bps: config.max_bitrate_bps,
            initial_rtt_us: (parameters.initial_rtt_ms * 1000) as i64,
            periodic_alr_probing: parameters.bandwidth_probe,
            repeated_initial_probing: parameters.bandwidth_probe,
            ..Default::default()
        };
        let (controller, update) =
            rat_gcc::Controller::new(gcc_config, now as i64).expect("validated GCC parameters");
        let mut result = Self {
            controller,
            active: VecDeque::new(),
            last_feedback: now,
            last_sent: None,
            last_timeout: now,
            timeouts: 0,
            config,
            initial_window: u64::from(parameters.initial_window_packets) * 1248,
            probing_enabled: parameters.bandwidth_probe,
            preference: RecoveryPreference::Balanced,
            padding_next: now,
        };
        result.enqueue(update.probes);
        result
    }
    fn enqueue(&mut self, clusters: Vec<rat_gcc::probe::ProbeCluster>) {
        if !self.probing_enabled {
            return;
        }
        for cluster in clusters {
            if self.active.len() < 8 {
                self.active.push_back(ActiveProbe {
                    cluster,
                    first: None,
                    bytes: 0,
                    packets: 0,
                });
            }
        }
    }
    pub(crate) fn rate(&self) -> u64 {
        self.controller
            .estimate()
            .encoder_bps
            .max(self.config.min_bitrate_bps)
    }
    pub(crate) fn pacing_rate(&self) -> u64 {
        self.active
            .front()
            .map_or(self.controller.estimate().pacing_bps, |p| {
                p.cluster.rate_bps
            })
            .max(self.config.min_bitrate_bps)
    }
    pub(crate) fn probe_info(&self) -> Option<rat_gcc::probe::ProbeInfo> {
        self.active.front().map(|p| p.cluster.info)
    }
    pub(crate) fn has_probe(&self) -> bool {
        !self.active.is_empty()
    }
    pub(crate) fn has_padding(&self) -> bool {
        self.controller.estimate().padding_bps > 0
    }
    pub(crate) fn padding_ready(&self, now: u64) -> bool {
        self.has_probe() || (self.has_padding() && now >= self.padding_next)
    }
    pub(crate) fn stats(&self) -> GccStats {
        let e = self.controller.estimate();
        GccStats {
            application_limited: e.application_limited,
            target_bitrate_bps: self.rate(),
            pacing_bitrate_bps: self.pacing_rate(),
            acknowledged_bitrate_bps: e.acknowledged_bps.unwrap_or(0),
            window_bytes: e.congestion_window.unwrap_or(self.initial_window).max(3000),
            smoothed_rtt_us: e.rtt_us.max(1000) as u64,
            loss_ratio: e.loss_ratio,
            overusing: e.usage == rat_gcc::trendline::BandwidthUsage::Overusing,
            trendline: e.trendline,
            threshold: e.threshold,
            feedback_timeouts: self.timeouts,
            recovery_preference: self.preference,
        }
    }
    pub(crate) fn sent(&mut self, bytes: u64, now: u64, outstanding: u64) {
        self.last_sent = Some(now);
        self.controller.on_sent(bytes, now as i64, outstanding);
        let padding = self.controller.estimate().padding_bps;
        if let Some(interval) = bytes.saturating_mul(8_000_000).checked_div(padding) {
            self.padding_next = now.saturating_add(interval);
        }
        if let Some(probe) = self.active.front_mut() {
            let first = *probe.first.get_or_insert(now);
            probe.bytes += bytes;
            probe.packets += 1;
            if (probe.bytes >= probe.cluster.info.min_bytes
                && probe.packets >= probe.cluster.info.min_probes
                && now.saturating_sub(first) >= probe.cluster.duration_us as u64)
                || now.saturating_sub(first) > 1_000_000
            {
                self.active.pop_front();
            }
        }
    }
    pub(crate) fn window_blocked(&mut self) {}
    pub(crate) fn pacing_blocked(&mut self, _wait: u64) {}
    pub(crate) fn feedback(&mut self, d: &Delivery, now: u64, outstanding: u64) {
        if d.bytes > 0 {
            self.last_feedback = now;
        }
        if let Some(rtt) = d.rtt {
            self.controller.on_rtt(rtt as i64);
        }
        let update = self
            .controller
            .on_feedback(&d.feedback, now as i64, outstanding);
        self.enqueue(update.probes);
    }
    pub(crate) fn expired(
        &mut self,
        packets: &[rat_gcc::PacketFeedback],
        now: u64,
        outstanding: u64,
    ) {
        let update = self
            .controller
            .on_feedback(packets, now as i64, outstanding);
        self.enqueue(update.probes);
    }
    pub(crate) fn tick(&mut self, now: u64) {
        let e = self.controller.estimate();
        self.preference = match self.preference {
            RecoveryPreference::Arq if e.rtt_us < 60_000 => RecoveryPreference::Arq,
            RecoveryPreference::Fec if e.rtt_us > 60_000 => RecoveryPreference::Fec,
            _ if e.rtt_us <= 40_000 => RecoveryPreference::Arq,
            _ if e.rtt_us >= 80_000 => RecoveryPreference::Fec,
            _ => RecoveryPreference::Balanced,
        };
        let update = self.controller.process(now as i64, 0);
        self.enqueue(update.probes);
        // Protocol safety extension: an authenticated feedback black hole must not
        // sustain unlimited sending. Upstream RTT backoff also remains enabled.
        let timeout = (self.stats().smoothed_rtt_us * 4).max(500_000);
        if self
            .last_sent
            .is_some_and(|s| s >= self.last_feedback && s > self.last_timeout)
            && now.saturating_sub(self.last_feedback) > timeout
            && now.saturating_sub(self.last_timeout) > timeout
        {
            self.active.clear();
            let reduced = (self.rate() / 2).max(self.config.min_bitrate_bps);
            self.controller.on_receiver_limit(Some(reduced));
            self.last_timeout = now;
            self.timeouts += 1;
        }
        if self.last_feedback > self.last_timeout {
            self.controller.on_receiver_limit(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn gcc(probe: bool) -> Gcc {
        Gcc::with_parameters(
            GccConfig {
                min_bitrate_bps: 5000,
                initial_bitrate_bps: 1_000_000,
                max_bitrate_bps: 10_000_000,
            },
            GccParameters {
                bandwidth_probe: probe,
                ..Default::default()
            },
            0,
        )
    }
    #[test]
    fn probes_can_be_disabled() {
        let mut g = gcc(false);
        assert!(!g.has_probe());
        g.tick(5_000_000);
        assert!(!g.has_probe());
    }
    #[test]
    fn recovery_rtt_hysteresis() {
        let mut g = gcc(false);
        for (rtt, expected) in [
            (20_000, RecoveryPreference::Arq),
            (50_000, RecoveryPreference::Arq),
            (90_000, RecoveryPreference::Fec),
            (70_000, RecoveryPreference::Fec),
            (20_000, RecoveryPreference::Arq),
        ] {
            g.controller.on_rtt(rtt);
            g.tick(1000);
            assert_eq!(g.stats().recovery_preference, expected);
        }
    }
    #[test]
    fn feedback_blackhole_reduces_rate_and_recovery_removes_cap() {
        let mut g = gcc(false);
        g.sent(1000, 1, 1000);
        g.tick(600_001);
        assert_eq!(g.stats().feedback_timeouts, 1);
        assert_eq!(g.rate(), 500_000);
        g.feedback(
            &Delivery {
                bytes: 1000,
                rtt: Some(20_000),
                feedback: vec![],
                lost: false,
                lost_bytes: 0,
            },
            610_000,
            0,
        );
        g.tick(620_000);
        assert_eq!(g.controller.estimate().target_bps, 500_000);
        g.controller.on_network_estimate(Some(1_000_000.0), None);
        assert_eq!(g.stats().feedback_timeouts, 1);
    }
}
