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
const DELAY_BACKOFF_INTERVAL_US: u64 = 500_000;
const DELAY_GRADIENT_FLOOR_US: i64 = 2_000;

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
}

pub(crate) struct Cdg {
    config: CdgConfig,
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
}
impl Cdg {
    pub(crate) fn new(config: CdgConfig, seed: u64, now: u64) -> Self {
        let cwnd = (config.initial_bitrate_bps as f64 * 0.020 / 8.0).min(10.0 * MSS);
        Self {
            config,
            cwnd,
            shadow: cwnd,
            srtt: 20_000.0,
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
    // Each recovery covers all media sent before its packet-time boundary.
    pub(crate) fn loss(&mut self, now: u64, newest_lost_sent: u64) {
        if (self.recovery_until != 0 && newest_lost_sent <= self.recovery_until)
            || now.saturating_sub(self.last_reduction) < (self.srtt as u64).max(100_000)
        {
            return;
        }
        self.cwnd *= 0.5;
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
        if self
            .last_media_sent
            .is_some_and(|at| now.saturating_sub(at) <= 500_000)
            && now.saturating_sub(self.last_feedback) > 500_000
        {
            self.cwnd *= 0.5;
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
                .max(10.0 * MSS);
            self.shadow = self.cwnd;
            self.backoff_observation = None;
            self.delay_suppressed_until = 0;
            self.round_start = now;
            self.initialized = true;
        } else {
            // Time-based smoothing is independent of ACK rate and codec frame rate.
            let elapsed = now.saturating_sub(self.last_rtt_sample);
            let weight = 1.0 - (-(elapsed as f64) / 100_000.0).exp();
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
            if gmin < -(self.filled as i64 * DELAY_GRADIENT_FLOOR_US) {
                self.ineffective = 0;
            }
            // Keep probabilistic delay yielding conservative: wireless RTT gradients
            // often persist briefly after a scheduling spike without sustained queueing.
            let probability = 1.0
                - (-(gradient.max(0) as f64) * WINDOW as f64 / self.filled as f64 * 18.0
                    / 1_000_000.0)
                    .exp();
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            // User-space wakeups and wireless scheduling have millisecond noise.
            // Require a sustained mean gradient beyond the noise floor and avoid
            // repeatedly cutting bitrate during one transient queue episode.
            if gradient > self.filled as i64 * DELAY_GRADIENT_FLOOR_US
                && now.saturating_sub(self.last_reduction) >= DELAY_BACKOFF_INTERVAL_US
                && (self.rng as f64 / u64::MAX as f64) < probability
            {
                // Never suppress a persistently growing minimum queue delay.
                if now >= self.delay_suppressed_until || gmin > self.filled as i64 * 1000 {
                    self.shadow = self.shadow.max(self.cwnd);
                    self.backoff_observation.get_or_insert((now, current.0));
                    self.cwnd *= std::f64::consts::FRAC_1_SQRT_2;
                    self.last_reduction = now;
                    self.recovery_until = self.last_media_sent.unwrap_or(now);
                    self.stats.recovery = true;
                    self.slow_start = false;
                    self.stats.delay_backoffs += 1;
                    backoff = true;
                }
            }
        }
        if !backoff && !limited {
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
