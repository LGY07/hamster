//! CDG delay-gradient control for paced datagrams.
//!
//! Independently implemented from Hayes and Armitage (2011). RTT rounds retain
//! minimum/maximum gradients, probabilistic delay backoff, additive window growth,
//! a shadow window and ineffectual-backoff detection. Selective media ACKs
//! drive flight-limited windows and RTT rounds, without media retransmission.
//! This distinction matters: this is a CDG adaptation, not TCP CDG wire behavior.
use crate::{Error, Result};

const MSS: f64 = 1200.0;
const WINDOW: usize = 8;
#[cfg(test)]
const DELAY_BACKOFF_INTERVAL_US: u64 = 500_000;

pub use rat_core::transport::CdgParameters;

/// All rates include datagram overhead. Bounds are application policy, not estimates.
#[derive(Debug, Clone, Copy)]
pub struct CdgConfig {
    pub min_bitrate_bps: u64,
    pub initial_bitrate_bps: u64,
    pub max_bitrate_bps: u64,
}
impl CdgConfig {
    pub(crate) fn validate(self) -> Result<Self> {
        if self.min_bitrate_bps < 64_000
            || self.min_bitrate_bps > self.initial_bitrate_bps
            || self.initial_bitrate_bps > self.max_bitrate_bps
            || self.max_bitrate_bps > 1_000_000_000
        {
            return Err(Error::Config("invalid CDG bitrate bounds".into()));
        }
        Ok(self)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CdgStats {
    pub slow_start: bool,
    pub application_limited: bool,
    pub recovery: bool,
    pub target_bitrate_bps: u64,
    pub window_bytes: u64,
    pub smoothed_rtt_us: u64,
    pub gradient_us: i64,
    pub delay_backoffs: u64,
    pub loss_backoffs: u64,
    pub hystart_exits: u64,
    pub bandwidth_probes: u64,
    pub accepted_probes: u64,
    pub rejected_probes: u64,
}

pub(crate) struct Cdg {
    config: CdgConfig,
    parameters: CdgParameters,
    cwnd: f64,
    shadow: f64,
    srtt: f64,
    initialized: bool,
    round_start: u64,
    round_min: u64,
    round_max: u64,
    previous: Option<(u64, u64)>,
    gradients: [(i64, i64); WINDOW],
    cursor: usize,
    filled: usize,
    ineffective: u32,
    delivered: u64,
    sent: u64,
    last_media_sent: Option<u64>,
    last_feedback: u64,
    last_reduction: u64,
    rng: u64,
    stats: CdgStats,
    slow_start: bool,
    baseline_rtt: u64,
    round_samples: u32,
    round_end: u64,
    recovery_until: u64,
    window_limited: bool,
    pacing_wait_us: u64,
    last_rtt_sample: u64,
    backoff_observation: Option<(u64, u64)>,
    delay_suppressed_until: u64,
    probe: Option<(f64, f64, u64)>,
    last_probe: u64,
    loss_epoch: u64,
    epoch_acked: u64,
    epoch_lost: u64,
    epoch_min_rtt: u64,
    epoch_lost_sent: u64,
}
impl Cdg {
    #[cfg(test)]
    pub(crate) fn new(config: CdgConfig, seed: u64, now: u64) -> Self {
        Self::with_parameters(config, CdgParameters::default(), seed, now)
    }
    pub(crate) fn with_parameters(
        config: CdgConfig,
        parameters: CdgParameters,
        seed: u64,
        now: u64,
    ) -> Self {
        let cwnd = (config.initial_bitrate_bps as f64 * parameters.initial_rtt_ms as f64 / 8000.0)
            .min(parameters.initial_window_packets as f64 * MSS);
        Self {
            config,
            parameters,
            cwnd,
            shadow: cwnd,
            srtt: parameters.initial_rtt_ms as f64 * 1000.0,
            initialized: false,
            round_start: now,
            round_min: u64::MAX,
            round_max: 0,
            previous: None,
            gradients: [(0, 0); WINDOW],
            cursor: 0,
            filled: 0,
            ineffective: 0,
            delivered: 0,
            sent: 0,
            last_media_sent: None,
            last_feedback: now,
            last_reduction: now,
            rng: seed.max(1),
            stats: CdgStats::default(),
            slow_start: true,
            baseline_rtt: u64::MAX,
            round_samples: 0,
            round_end: now,
            recovery_until: 0,
            window_limited: false,
            pacing_wait_us: 0,
            last_rtt_sample: now,
            backoff_observation: None,
            delay_suppressed_until: 0,
            probe: None,
            last_probe: now,
            loss_epoch: now,
            epoch_acked: 0,
            epoch_lost: 0,
            epoch_min_rtt: u64::MAX,
            epoch_lost_sent: 0,
        }
    }
    pub(crate) fn rate(&self) -> u64 {
        ((self.cwnd * 8_000_000.0 / self.srtt) as u64)
            .clamp(self.config.min_bitrate_bps, self.config.max_bitrate_bps)
    }
    pub(crate) fn stats(&self) -> CdgStats {
        CdgStats {
            slow_start: self.slow_start,
            application_limited: self.stats.application_limited,
            recovery: self.stats.recovery,
            target_bitrate_bps: self.rate(),
            // ACK batching holds delivered bytes for up to 5 ms. Include that
            // bounded feedback allowance without increasing the pacing rate.
            window_bytes: self.cwnd as u64 + self.rate() * 5000 / 8_000_000,
            smoothed_rtt_us: self.srtt as u64,
            ..self.stats
        }
    }
    pub(crate) fn sent(&mut self, bytes: u64, now: u64) {
        self.sent = self.sent.saturating_add(bytes);
        self.last_media_sent = Some(now);
    }
    pub(crate) fn window_blocked(&mut self) {
        self.window_limited = true;
    }
    pub(crate) fn pacing_blocked(&mut self, wait_us: u64) {
        self.pacing_wait_us = self.pacing_wait_us.saturating_add(wait_us);
    }
    pub(crate) fn media_ack(&mut self, bytes: u64, rtt: Option<u64>, newest_sent: u64, now: u64) {
        if bytes > 0 {
            self.last_feedback = now;
        }
        if bytes == 0 {
            return;
        }
        // A round ends only when an ACK reaches traffic sent after its boundary.
        // Packets from recovery cannot grow the window or cause another reduction.
        if self.recovery_until != 0 && newest_sent <= self.recovery_until {
            return;
        }
        self.stats.recovery = false;
        self.delivered = self.delivered.saturating_add(bytes);
        if let Some(rtt) = rtt {
            self.sample(rtt, now, newest_sent > self.round_end);
        }
    }
    #[cfg(test)]
    pub(crate) fn delivered(&mut self, bytes: u64, now: u64) {
        self.stats.recovery = false;
        self.delivered = self.delivered.saturating_add(bytes);
        if bytes > 0 {
            self.last_feedback = now;
        }
    }
    /// Distinguish sparse erasures under a demonstrably low queue from congestion.
    /// Aggregate for a full RTT: one lost packet alone is not a loss-rate sample.
    pub(crate) fn delivery_loss(
        &mut self,
        acked: u64,
        lost: u64,
        rtt: Option<u64>,
        newest_lost: u64,
        now: u64,
    ) {
        self.epoch_acked = self.epoch_acked.saturating_add(acked);
        self.epoch_lost = self.epoch_lost.saturating_add(lost);
        self.epoch_lost_sent = self.epoch_lost_sent.max(newest_lost);
        if let Some(rtt) = rtt {
            self.epoch_min_rtt = self.epoch_min_rtt.min(rtt);
        }
        if now.saturating_sub(self.loss_epoch) < (self.srtt as u64 * 8).max(1_000_000) {
            return;
        }
        let enough = self.epoch_acked >= 8 * MSS as u64;
        let sparse = self.epoch_lost.saturating_mul(100)
            <= self
                .epoch_acked
                .saturating_add(self.epoch_lost)
                .saturating_mul(3);
        let low_queue = self.baseline_rtt != u64::MAX
            && self.epoch_min_rtt
                <= self.baseline_rtt.saturating_add(
                    (self.parameters.probe_queue_budget_ms as u64 * 2000).max(10_000),
                );
        #[cfg(feature = "tracing")]
        if self.epoch_lost > 0 {
            tracing::debug!(
                acked = self.epoch_acked,
                lost = self.epoch_lost,
                minimum = self.epoch_min_rtt,
                baseline = self.baseline_rtt,
                enough,
                sparse,
                low_queue,
                "CDG loss observation"
            );
        }
        if self.epoch_lost > 0 && !(enough && sparse && low_queue) {
            self.loss(now, self.epoch_lost_sent);
        }
        self.loss_epoch = now;
        self.epoch_acked = 0;
        self.epoch_lost = 0;
        self.epoch_min_rtt = u64::MAX;
        self.epoch_lost_sent = 0;
    }
    // Each recovery covers all media sent before its packet-time boundary.
    pub(crate) fn loss(&mut self, now: u64, newest_lost_sent: u64) {
        if (self.recovery_until != 0 && newest_lost_sent <= self.recovery_until)
            || now.saturating_sub(self.last_reduction) < (self.srtt as u64).max(100_000)
        {
            return;
        }
        self.cancel_probe();
        self.cwnd *= self.parameters.loss_backoff_multiplier;
        self.shadow = self.cwnd;
        self.backoff_observation = None;
        self.delay_suppressed_until = 0;
        self.last_reduction = now;
        self.recovery_until = self.last_media_sent.unwrap_or(now);
        self.stats.recovery = true;
        self.slow_start = false;
        self.clamp_window();
        self.stats.loss_backoffs += 1;
        self.reset_gradients();
    }
    pub(crate) fn tick(&mut self, now: u64) {
        // No delivery feedback: never maintain a stale high rate indefinitely.
        let timeout = (self.srtt as u64 * 4).max(500_000);
        if self
            .last_media_sent
            .is_some_and(|at| now.saturating_sub(at) <= timeout)
            && now.saturating_sub(self.last_feedback) > timeout
        {
            self.cancel_probe();
            self.cwnd *= self.parameters.loss_backoff_multiplier;
            self.shadow = self.cwnd;
            self.backoff_observation = None;
            self.delay_suppressed_until = 0;
            self.last_feedback = now;
            self.last_reduction = now;
            self.stats.loss_backoffs += 1;
            self.clamp_window();
            self.reset_gradients();
        }
    }
    #[cfg(test)]
    pub(crate) fn rtt(&mut self, rtt_us: u64, now: u64) {
        self.sample(rtt_us, now, true);
    }
    fn sample(&mut self, rtt_us: u64, now: u64, completes_round: bool) {
        if rtt_us == 0 || rtt_us > 5_000_000 {
            return;
        }
        if !self.initialized {
            self.srtt = rtt_us as f64;
            self.cwnd = (self.config.initial_bitrate_bps.min(2_000_000) as f64 * self.srtt
                / 8_000_000.0)
                .max(self.parameters.initial_window_packets as f64 * MSS);
            self.shadow = self.cwnd;
            self.backoff_observation = None;
            self.delay_suppressed_until = 0;
            self.round_start = now;
            self.initialized = true;
        } else {
            // Time-based smoothing is independent of ACK rate and codec frame rate.
            let elapsed = now.saturating_sub(self.last_rtt_sample);
            let weight = 1.0
                - (-(elapsed as f64) / (self.parameters.rtt_smoothing_ms as f64 * 1000.0)).exp();
            self.srtt += (rtt_us as f64 - self.srtt) * weight;
        }
        self.last_rtt_sample = now;
        self.round_min = self.round_min.min(rtt_us);
        self.round_max = self.round_max.max(rtt_us);
        self.round_samples += 1;
        // Batched media ACKs need multiple samples during startup. A single Wi-Fi
        // scheduling sample must not act as both the round minimum and maximum.
        if !completes_round
            || self.round_samples < if self.slow_start { 8 } else { 2 }
            || now.saturating_sub(self.round_start) < (self.srtt as u64).max(25_000)
        {
            return;
        }
        let interval = now.saturating_sub(self.round_start);
        // Do not grow a window from timing probes or from application-limited traffic.
        let limited = !self.window_limited
            && self.pacing_wait_us < interval / 4
            && self.sent as f64 * 8_000_000.0 < self.rate() as f64 * interval as f64 * 0.85;
        self.stats.application_limited = limited;
        let current = (self.round_min, self.round_max);
        self.observe_backoff(current.0, now);
        // HyStart delay exit: compare round minima, not individual ACK spikes.
        // ACK-train timing is intentionally omitted because ACKs are batched.
        let threshold = (self.baseline_rtt / 8).clamp(4000, 16000);
        if self.slow_start
            && self.baseline_rtt != u64::MAX
            && self.round_samples >= 8
            && current.0 > self.baseline_rtt.saturating_add(threshold)
        {
            self.slow_start = false;
            self.stats.hystart_exits += 1;
        }
        self.baseline_rtt = self.baseline_rtt.min(current.0);
        let mut backoff = false;
        if let Some(previous) = self.previous {
            self.gradients[self.cursor] = (
                current.0 as i64 - previous.0 as i64,
                current.1 as i64 - previous.1 as i64,
            );
            self.cursor = (self.cursor + 1) % WINDOW;
            self.filled = (self.filled + 1).min(WINDOW);
            let (gmin, gmax) = self
                .gradients
                .iter()
                .fold((0i64, 0i64), |sum, g| (sum.0 + g.0, sum.1 + g.1));
            let gradient = if gmin > 0 { gmin } else { gmax };
            self.stats.gradient_us = gradient / self.filled as i64;
            if gmin < -(self.filled as i64 * (self.parameters.delay_gradient_ms as i64 * 1000)) {
                self.ineffective = 0;
            }
            // Keep probabilistic delay yielding conservative: wireless RTT gradients
            // often persist briefly after a scheduling spike without sustained queueing.
            let probability = 1.0
                - (-(gradient.max(0) as f64) * WINDOW as f64 / self.filled as f64
                    * self.parameters.delay_probability_factor
                    / 1_000_000.0)
                    .exp();
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            // User-space wakeups and wireless scheduling have millisecond noise.
            // Require a sustained mean gradient beyond the noise floor and avoid
            // repeatedly cutting bitrate during one transient queue episode.
            if gradient > self.filled as i64 * (self.parameters.delay_gradient_ms as i64 * 1000)
                && now.saturating_sub(self.last_reduction)
                    >= self.parameters.delay_backoff_interval_ms * 1000
                && (self.rng as f64 / u64::MAX as f64) < probability
            {
                // Never suppress a persistently growing minimum queue delay.
                if now >= self.delay_suppressed_until || gmin > self.filled as i64 * 1000 {
                    self.cancel_probe();
                    self.shadow = self.shadow.max(self.cwnd);
                    self.backoff_observation.get_or_insert((now, current.0));
                    self.cwnd *= self.parameters.delay_backoff_multiplier;
                    self.last_reduction = now;
                    self.recovery_until = self.last_media_sent.unwrap_or(now);
                    self.stats.recovery = true;
                    self.slow_start = false;
                    self.stats.delay_backoffs += 1;
                    backoff = true;
                }
            }
        }
        let probing = self.probe_round(now, interval, limited, backoff, current.0);
        if !backoff && !limited && !probing {
            let increment = if self.slow_start {
                (self.delivered as f64).min(self.cwnd)
            } else {
                MSS * self.delivered as f64 / self.cwnd.max(MSS)
            };
            // Recover cautiously toward the shadow only after measured ineffective
            // delay backoffs; loss always resets the shadow and disables this path.
            let increment = if now < self.delay_suppressed_until && self.shadow > self.cwnd {
                increment.max((self.shadow - self.cwnd).min(MSS))
            } else {
                increment
            };
            self.cwnd += increment;
            self.shadow = self.shadow.max(self.cwnd);
        }
        self.clamp_window();
        self.shadow = self.shadow.min(self.cwnd * if limited { 1.0 } else { 2.0 });
        if backoff {
            self.reset_gradients();
        } else {
            self.previous = Some(current);
        }
        self.round_min = u64::MAX;
        self.round_max = 0;
        self.round_start = now;
        self.round_end = now;
        self.round_samples = 0;
        self.window_limited = false;
        self.pacing_wait_us = 0;
        self.sent = 0;
        self.delivered = 0;
    }
    fn cancel_probe(&mut self) {
        if let Some((base, _, _)) = self.probe.take() {
            self.cwnd = self.cwnd.min(base);
            self.stats.rejected_probes += 1;
        }
    }
    // One RTT of bounded extra flight, then measure useful delivery rather than ACK peaks.
    // Failed probes roll back and leave a cooldown for draining; losses remain visible.
    fn probe_round(
        &mut self,
        now: u64,
        interval: u64,
        limited: bool,
        backoff: bool,
        minimum: u64,
    ) -> bool {
        if backoff || limited {
            self.cancel_probe();
            return false;
        }
        let delivery_rate = self.delivered as f64 * 1_000_000.0 / interval.max(1) as f64;
        let budget = self.parameters.probe_queue_budget_ms as u64 * 1000;
        if let Some((base, before, previous_min)) = self.probe.take() {
            let queue = minimum.saturating_sub(self.baseline_rtt);
            if queue <= budget
                && minimum <= previous_min.saturating_add(budget / 2)
                && delivery_rate > before * 1.02
            {
                self.stats.accepted_probes += 1;
            } else {
                self.cwnd = self.cwnd.min(base);
                self.stats.rejected_probes += 1;
            }
            self.last_probe = now;
            return true;
        }
        if self.parameters.bandwidth_probe
            && !self.slow_start
            && now.saturating_sub(self.last_reduction) >= (self.srtt as u64 * 4).max(500_000)
            && now.saturating_sub(self.last_probe) >= self.parameters.probe_interval_ms * 1000
            && minimum.saturating_sub(self.baseline_rtt) <= budget / 2
            && self.stats.gradient_us <= 0
            && delivery_rate > 0.0
        {
            let extra = (self.cwnd * 0.1).min(self.rate() as f64 * budget as f64 / 8_000_000.0);
            if extra >= 1.0 {
                self.probe = Some((self.cwnd, delivery_rate, minimum));
                self.cwnd += extra;
                self.last_probe = now;
                self.stats.bandwidth_probes += 1;
                return true;
            }
        }
        false
    }
    fn observe_backoff(&mut self, minimum: u64, now: u64) {
        let Some((started, before)) = self.backoff_observation else {
            return;
        };
        if now.saturating_sub(started) < (self.srtt as u64 * 4).max(200_000) {
            return;
        }
        self.backoff_observation = None;
        if minimum.saturating_add(1000) < before {
            self.ineffective = 0;
            self.delay_suppressed_until = 0;
        } else if minimum <= before.saturating_add(1000) {
            // A flat queue after backoff suggests delay unrelated to our sending.
            self.ineffective += 1;
            if self.ineffective >= 5 {
                self.delay_suppressed_until = now.saturating_add(500_000);
                self.ineffective = 0;
            }
        } else {
            // A growing queue is not evidence that yielding was unnecessary.
            self.ineffective = 0;
            self.delay_suppressed_until = 0;
        }
    }
    fn clamp_window(&mut self) {
        self.cwnd = self.cwnd.clamp(
            (self.config.min_bitrate_bps as f64 * self.srtt / 8_000_000.0).max(2496.0),
            (self.config.max_bitrate_bps as f64 * self.srtt / 8_000_000.0).max(2496.0),
        );
    }
    fn reset_gradients(&mut self) {
        self.gradients = [(0, 0); WINDOW];
        self.cursor = 0;
        self.filled = 0;
        self.previous = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn controller() -> Cdg {
        Cdg::new(
            CdgConfig {
                min_bitrate_bps: 64_000,
                initial_bitrate_bps: 10_000_000,
                max_bitrate_bps: 20_000_000,
            },
            1234,
            0,
        )
    }
    #[test]
    fn custom_parameters_control_startup_loss_and_reject_invalid_values() {
        let mut parameters = CdgParameters {
            initial_rtt_ms: 100,
            initial_window_packets: 20,
            loss_backoff_multiplier: 0.75,
            ..Default::default()
        };
        parameters.validate().unwrap();
        let mut c = Cdg::with_parameters(controller().config, parameters, 1234, 0);
        assert_eq!(c.srtt, 100_000.0);
        assert_eq!(c.cwnd, 24_000.0);
        c.loss(200_000, 199_000);
        assert_eq!(c.cwnd, 18_000.0);
        parameters.delay_probability_factor = f64::NAN;
        assert!(parameters.validate().is_err());
        parameters = CdgParameters::default();
        parameters.loss_backoff_multiplier = 1.0;
        assert!(parameters.validate().is_err());
    }
    #[test]
    fn sparse_low_queue_erasure_does_not_collapse_but_congestion_yields() {
        let mut c = controller();
        c.rtt(100_000, 100_000);
        c.baseline_rtt = 100_000;
        let before = c.cwnd;
        for i in 1..=20 {
            c.delivery_loss(
                20_000,
                if i % 5 == 0 { 1000 } else { 0 },
                Some(102_000),
                i * 100_000,
                i * 100_000,
            );
        }
        assert_eq!(c.cwnd, before);
        assert_eq!(c.stats.loss_backoffs, 0);
        for i in 21..=30 {
            c.delivery_loss(20_000, 1000, Some(120_000), i * 100_000, i * 100_000);
        }
        assert!(c.cwnd < before);
        assert!(c.stats.loss_backoffs > 0);
    }
    #[test]
    fn high_loss_or_missing_queue_evidence_still_reduces_window() {
        let mut c = controller();
        c.rtt(100_000, 100_000);
        c.baseline_rtt = 100_000;
        let before = c.cwnd;
        c.delivery_loss(100_000, 10_000, Some(100_000), 900_000, 1_000_000);
        assert!(c.cwnd < before);
        let before = c.cwnd;
        c.delivery_loss(100_000, 1000, None, 1_900_000, 2_000_000);
        assert!(c.cwnd < before);
    }
    #[test]
    fn increasing_delay_reduces_rate_and_remains_bounded() {
        let mut c = controller();
        for i in 1..30 {
            c.sent(100_000, i * 50_000);
            c.delivered(100_000, i * 50_000);
            c.rtt(10_000 + i * 2_000, i * 50_000);
        }
        assert!(c.stats().delay_backoffs > 0);
        assert!(c.rate() < 10_000_000);
        assert!(c.rate() >= 64_000);
    }
    #[test]
    fn sustained_delay_backoff_is_less_frequent_and_less_severe() {
        let mut c = controller();
        let mut last_backoff = None;
        let mut largest_reduction_ratio: f64 = 1.0;
        for i in 1..=200 {
            let now = i * 25_000;
            let before = c.cwnd;
            c.sent(100_000, now);
            c.delivered(100_000, now);
            c.rtt(10_000 + i * 1_000, now);
            if c.stats.delay_backoffs > 0
                && last_backoff.is_none_or(|(count, _)| count < c.stats.delay_backoffs)
            {
                if let Some((_, previous_at)) = last_backoff {
                    assert!(now.saturating_sub(previous_at) >= DELAY_BACKOFF_INTERVAL_US);
                }
                largest_reduction_ratio = largest_reduction_ratio.min(c.cwnd / before);
                last_backoff = Some((c.stats.delay_backoffs, now));
            }
        }
        assert!(c.stats.delay_backoffs > 0);
        assert!((largest_reduction_ratio - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.001);
    }
    #[test]
    fn bounded_probe_accepts_delivery_gain_and_rolls_back_queue_growth() {
        let mut c = controller();
        c.slow_start = false;
        c.srtt = 100_000.0;
        c.baseline_rtt = 100_000;
        c.cwnd = 100_000.0;
        c.delivered = 100_000;
        assert!(c.probe_round(1_000_000, 100_000, false, false, 100_000));
        let extra = c.cwnd - 100_000.0;
        assert!(extra > 0.0 && extra <= 5000.0);
        c.delivered = 104_000;
        assert!(c.probe_round(1_100_000, 100_000, false, false, 100_000));
        assert_eq!(c.stats.accepted_probes, 1);
        let base = c.cwnd;
        assert!(c.probe_round(2_200_000, 100_000, false, false, 100_000));
        c.delivered = 100_000;
        assert!(c.probe_round(2_300_000, 100_000, false, false, 110_000));
        assert_eq!(c.cwnd, base);
        assert_eq!(c.stats.rejected_probes, 1);
        assert!(!c.probe_round(4_000_000, 100_000, true, false, 100_000));
        assert!(c.probe_round(4_000_000, 100_000, false, false, 100_000));
        c.loss(4_100_000, 4_000_001);
        assert!(c.probe.is_none());
        assert_eq!(c.cwnd, base * 0.5);
    }
    #[test]
    fn probes_alone_do_not_grow_window() {
        let mut c = controller();
        for i in 1..100 {
            c.rtt(10_000, i * 25_000);
        }
        assert!(c.rate() <= 10_000_000);
    }
    #[test]
    fn delivery_grows_stable_window_but_not_above_policy() {
        let mut c = controller();
        for i in 1..1000 {
            c.sent(100_000, i * 25_000);
            c.delivered(100_000, i * 25_000);
            c.rtt(10_000, i * 25_000);
        }
        assert_eq!(c.rate(), 20_000_000);
    }
    #[test]
    fn feedback_outage_reduces_rate() {
        let mut c = controller();
        c.sent(100_000, 600_000);
        c.tick(600_000);
        assert_eq!(c.rate(), 2_400_000);
    }
    #[test]
    fn bounded_wireless_jitter_does_not_trigger_delay_backoff() {
        let mut c = controller();
        for i in 1..400 {
            let now = i * 25_000;
            c.sent(30_000, now);
            c.delivered(30_000, now);
            c.rtt(10_000 + (i % 4) * 1000, now);
        }
        assert_eq!(c.stats().delay_backoffs, 0);
    }
    #[test]
    fn high_rtt_feedback_timeout_scales_without_masking_blackhole() {
        let mut c = controller();
        c.rtt(300_000, 10_000);
        let rate = c.rate();
        c.sent(10_000, 600_000);
        c.tick(600_000);
        assert_eq!(c.rate(), rate);
        c.sent(10_000, 1_300_000);
        c.tick(1_300_000);
        assert!(c.rate() < rate);
    }
    #[test]
    fn idle_sender_does_not_backoff_and_empty_feedback_cannot_hide_blackhole() {
        let mut idle = controller();
        idle.tick(1_000_000);
        assert_eq!(idle.rate(), 4_800_000);
        let mut blackhole = controller();
        blackhole.sent(10_000, 600_000);
        blackhole.delivered(0, 600_000);
        blackhole.tick(600_000);
        assert_eq!(blackhole.rate(), 2_400_000);
        blackhole.sent(10_000, 1_200_000);
        blackhole.delivered(0, 1_200_000);
        blackhole.tick(1_200_000);
        assert_eq!(blackhole.rate(), 1_200_000);
    }
    #[test]
    fn hystart_exits_on_sustained_round_minimum_increase() {
        let mut c = controller();
        for i in 1..=24 {
            let now = i * 5000;
            c.sent(20_000, now);
            c.window_blocked();
            c.media_ack(
                20_000,
                Some(if i <= 16 { 10_000 } else { 20_000 }),
                now - 1,
                now,
            );
        }
        assert!(!c.slow_start);
        assert_eq!(c.stats.hystart_exits, 1);
    }
    #[test]
    fn loss_halves_real_window_even_with_large_shadow() {
        let mut c = controller();
        c.shadow = c.cwnd * 2.0;
        let before = c.cwnd;
        c.loss(200_000, 199_000);
        assert_eq!(c.cwnd, before * 0.5);
        assert_eq!(c.shadow, c.cwnd);
    }
    #[test]
    fn ack_batch_allowance_does_not_raise_pacing_rate() {
        let c = controller();
        assert_eq!(c.rate(), 4_800_000);
        assert_eq!(c.stats().window_bytes, 15_000);
    }
    #[test]
    fn rtt_smoothing_is_independent_of_ack_frequency() {
        fn run(step: u64) -> f64 {
            let mut c = controller();
            c.rtt(10_000, 1);
            for now in (step..=100_000).step_by(step as usize) {
                c.rtt(20_000, now + 1);
            }
            c.srtt
        }
        assert!((run(5000) - run(25_000)).abs() < 1.0);
    }
    #[test]
    fn growing_queue_never_counts_as_ineffective_backoff() {
        let mut c = controller();
        for index in 1..=10 {
            c.backoff_observation = Some((index * 300_000, 10_000));
            c.observe_backoff(20_000, index * 300_000 + 250_000);
        }
        assert_eq!(c.delay_suppressed_until, 0);
        assert_eq!(c.ineffective, 0);
    }
    #[test]
    fn flat_backoff_observations_allow_only_temporary_shadow_recovery() {
        let mut c = controller();
        for index in 1..=5 {
            c.backoff_observation = Some((index * 300_000, 10_000));
            c.observe_backoff(10_000, index * 300_000 + 250_000);
        }
        assert_eq!(c.delay_suppressed_until, 2_250_000);
        c.loss(2_000_000, 1_999_999);
        assert_eq!(c.delay_suppressed_until, 0);
        assert_eq!(c.shadow, c.cwnd);
    }
    #[test]
    fn recovery_ignores_old_delivery_and_repeated_loss() {
        let mut c = controller();
        c.loss(200_000, 199_000);
        let window = c.cwnd;
        c.loss(201_000, 199_000);
        c.loss(500_000, 199_000);
        c.media_ack(100_000, Some(10_000), 199_000, 205_000);
        assert_eq!(c.cwnd, window);
        assert_eq!(c.delivered, 0);
        assert_eq!(c.stats.loss_backoffs, 1);
    }
}
