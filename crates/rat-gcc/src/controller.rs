// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
//! Ports GoogCcNetworkController / DelayBasedBwe / SendSideBandwidthEstimation
//! event coordination. WebRTC-specific logs, RTP, FieldTrial strings and injected
//! network predictors are replaced by typed inputs and externally supplied time.
use crate::{
    aimd::Aimd,
    alr::AlrDetector,
    bitrate::BitrateEstimator,
    inter_arrival::InterArrival,
    loss::{LossBasedBwe, LossState, Packet},
    probe::{LimitedCause, ProbeCluster, ProbeController, ProbeEstimator, ProbeInfo},
    throughput::{RobustThroughput, Sample},
    trendline::{BandwidthUsage, Trendline},
};
use alloc::{boxed::Box, collections::VecDeque, string::String, vec, vec::Vec};
#[derive(Debug, Clone)]
pub struct Config {
    pub minimum_bps: u64,
    pub initial_bps: u64,
    pub maximum_bps: u64,
    pub initial_rtt_us: i64,
    pub trendline: crate::trendline::Settings,
    pub alr: crate::alr::Settings,
    pub throughput: crate::throughput::Settings,
    pub loss: crate::loss::Settings,
    pub probing: crate::probe::ControllerSettings,
    pub robust_throughput: bool,
    pub legacy_throughput: crate::bitrate::Settings,
    pub add_pacing_to_pushback: bool,
    pub periodic_alr_probing: bool,
    pub repeated_initial_probing: bool,
    pub separate_audio: bool,
    pub congestion_window: bool,
    pub pushback: bool,
    pub pacing_factor: f64,
    pub additional_window_us: i64,
    pub initial_window_bytes: Option<u64>,
    pub minimum_pushback_bps: u64,
    pub drop_frame_only: bool,
    pub rtt_limit_us: Option<i64>,
    pub rtt_drop_fraction: f64,
    pub rtt_drop_interval_us: i64,
    pub rtt_floor_bps: u64,
    pub aimd_beta: f64,
    pub no_increase_in_alr: bool,
    pub disable_estimate_bounded_increase: bool,
    pub current_estimate_as_minimum_upper_bound: bool,
    pub audio_packet_threshold: u32,
    pub audio_time_threshold_us: i64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            minimum_bps: 5000,
            initial_bps: 300_000,
            maximum_bps: 1_000_000_000,
            initial_rtt_us: 200_000,
            trendline: Default::default(),
            alr: Default::default(),
            throughput: Default::default(),
            loss: Default::default(),
            probing: Default::default(),
            robust_throughput: true,
            legacy_throughput: Default::default(),
            add_pacing_to_pushback: false,
            periodic_alr_probing: false,
            repeated_initial_probing: false,
            separate_audio: false,
            congestion_window: true,
            pushback: true,
            pacing_factor: 1.1,
            additional_window_us: 350_000,
            initial_window_bytes: None,
            minimum_pushback_bps: 30_000,
            drop_frame_only: true,
            rtt_limit_us: Some(3_000_000),
            rtt_drop_fraction: 0.8,
            rtt_drop_interval_us: 1_000_000,
            rtt_floor_bps: 5000,
            aimd_beta: 0.85,
            no_increase_in_alr: false,
            disable_estimate_bounded_increase: false,
            current_estimate_as_minimum_upper_bound: true,
            audio_packet_threshold: 10,
            audio_time_threshold_us: 1_000_000,
        }
    }
}
#[derive(Debug, Clone, Copy)]
pub struct PacketFeedback {
    pub sequence: u64,
    pub send_us: i64,
    pub receive_us: Option<i64>,
    pub bytes: u64,
    pub prior_unacked: u64,
    pub received: bool,
    pub loss_report: bool,
    pub audio: bool,
    pub probe: Option<ProbeInfo>,
    pub ambiguous: bool,
}
#[derive(Debug, Clone, Copy)]
pub struct NetworkEstimate {
    pub target_bps: u64,
    pub encoder_bps: u64,
    pub pacing_bps: u64,
    pub padding_bps: u64,
    pub acknowledged_bps: Option<u64>,
    pub rtt_us: i64,
    pub loss_ratio: f64,
    pub usage: BandwidthUsage,
    pub application_limited: bool,
    pub congestion_window: Option<u64>,
    pub loss_state: LossState,
    pub trendline: f64,
    pub threshold: f64,
    pub pushback_ratio: f64,
}
#[derive(Debug, Clone)]
pub struct Update {
    pub estimate: NetworkEstimate,
    pub probes: Vec<ProbeCluster>,
}
/// Optional upstream api/network_state_predictor hook; no predictor is enabled by default.
pub trait NetworkStatePredictor: Send {
    fn update(
        &mut self,
        send_time_ms: i64,
        arrival_time_ms: i64,
        state: BandwidthUsage,
    ) -> BandwidthUsage;
}
/// Optional upstream NetworkStateEstimator injection point.
pub trait NetworkStateEstimator: Send {
    fn feedback(&mut self, packets: &[PacketFeedback], now_us: i64);
    fn estimate(&self) -> Option<(Option<f64>, Option<f64>)>;
    fn route_change(&mut self, now_us: i64);
}
#[derive(Default, Debug, Clone)]
pub struct StreamsConfig {
    pub periodic_alr_probing: Option<bool>,
    pub maximum_allocation_bps: Option<u64>,
    pub minimum_allocation_bps: Option<u64>,
    pub maximum_padding_bps: Option<u64>,
    pub pacing_factor: Option<f64>,
}
pub struct Controller {
    config: Config,
    predictor: Option<Box<dyn NetworkStatePredictor>>,
    network_estimator: Option<Box<dyn NetworkStateEstimator>>,
    minimum_allocation: u64,
    maximum_padding: u64,
    predicted: BandwidthUsage,
    aimd: Aimd,
    video: Trendline,
    audio: Trendline,
    video_arrival: InterArrival,
    audio_arrival: InterArrival,
    throughput: RobustThroughput,
    legacy: BitrateEstimator,
    alr: AlrDetector,
    loss: LossBasedBwe,
    probes: ProbeController,
    probe_estimator: ProbeEstimator,
    target: f64,
    pushback_target: f64,
    encoding_ratio: f64,
    last_seen: Option<i64>,
    last_video_receive: i64,
    audio_count: u32,
    active_audio: bool,
    feedback_rtts: VecDeque<i64>,
    window: Option<u64>,
    rtt: i64,
    last_propagation: i64,
    last_propagation_update: Option<i64>,
    last_sent: Option<i64>,
    last_rtt_backoff: Option<i64>,
    outstanding: u64,
    pacer_queue: u64,
    first_feedback: bool,
    last_usage: BandwidthUsage,
    loss_count: u64,
    packet_count: u64,
    fraction_loss: f64,
    first_report: Option<i64>,
    last_loss_report: Option<i64>,
    last_legacy_decrease: Option<i64>,
    legacy_decreased: bool,
    history: VecDeque<(i64, f64)>,
    network_lower: Option<f64>,
    network_upper: Option<f64>,
    receiver_limit: f64,
    previously_alr: bool,
    alr_ended: Option<i64>,
}
impl Controller {
    pub fn new(config: Config, now: i64) -> Result<(Self, Update), String> {
        if config.minimum_bps == 0
            || config.minimum_bps > config.initial_bps
            || config.initial_bps > config.maximum_bps
            || config.maximum_bps > 1_000_000_000
            || config.initial_rtt_us <= 0
            || !config.pacing_factor.is_finite()
            || config.pacing_factor < 1.0
            || config.additional_window_us < 0
            || !config.loss.validate()
            || config.rtt_limit_us.is_some_and(|v| v <= 0)
            || !(0.0..1.0).contains(&config.rtt_drop_fraction)
            || config.rtt_drop_interval_us <= 0
            || config.rtt_floor_bps == 0
            || !(0.0..1.0).contains(&config.aimd_beta)
            || config.aimd_beta == 0.0
            || config.audio_time_threshold_us < 0
            || !config.alr.bandwidth_usage.is_finite()
            || !(0.0..=1.0).contains(&config.alr.bandwidth_usage)
            || !config.alr.start_ratio.is_finite()
            || !config.alr.stop_ratio.is_finite()
            || config.alr.stop_ratio >= config.alr.start_ratio
        {
            return Err("invalid GCC configuration".into());
        }
        let mut aimd = Aimd::new(config.minimum_bps as f64, config.initial_bps as f64);
        aimd.rtt_us = config.initial_rtt_us;
        aimd.beta = config.aimd_beta;
        aimd.no_increase_in_alr = config.no_increase_in_alr;
        aimd.disable_estimate_bounded_increase = config.disable_estimate_bounded_increase;
        aimd.current_estimate_as_minimum_upper_bound =
            config.current_estimate_as_minimum_upper_bound;
        let mut alr = AlrDetector::with_settings(config.alr.clone());
        alr.set_bitrate(config.initial_bps as f64);
        let mut probes = ProbeController::new(config.probing.clone(), now);
        probes.periodic_alr = config.periodic_alr_probing;
        probes.repeated_initial = config.repeated_initial_probing;
        probes.set_bitrates(
            config.minimum_bps as f64,
            config.initial_bps as f64,
            config.maximum_bps as f64,
            now,
        );
        let initial_probes = probes.availability(true, now);
        let mut loss = LossBasedBwe::new(
            config.loss.clone(),
            config.minimum_bps as f64,
            config.maximum_bps as f64,
        );
        loss.set_estimate(config.initial_bps as f64);
        let initial_window = config.initial_window_bytes;
        let controller = Self {
            predictor: None,
            network_estimator: None,
            minimum_allocation: 0,
            maximum_padding: 0,
            predicted: BandwidthUsage::Normal,
            video: Trendline::new(config.trendline.clone()),
            audio: Trendline::new(config.trendline.clone()),
            video_arrival: Default::default(),
            audio_arrival: Default::default(),
            throughput: RobustThroughput::new(config.throughput.clone()),
            legacy: BitrateEstimator::with_settings(config.legacy_throughput.clone()),
            rtt: config.initial_rtt_us,
            target: config.initial_bps as f64,
            pushback_target: config.initial_bps as f64,
            config,
            aimd,
            alr,
            loss,
            probes,
            probe_estimator: Default::default(),
            encoding_ratio: 1.0,
            last_seen: None,
            last_video_receive: i64::MIN / 2,
            audio_count: 0,
            active_audio: false,
            feedback_rtts: VecDeque::new(),
            window: initial_window,
            last_propagation: 0,
            last_propagation_update: None,
            last_sent: None,
            last_rtt_backoff: None,
            outstanding: 0,
            pacer_queue: 0,
            first_feedback: false,
            last_usage: BandwidthUsage::Normal,
            loss_count: 0,
            packet_count: 0,
            fraction_loss: 0.0,
            first_report: None,
            last_loss_report: None,
            last_legacy_decrease: None,
            legacy_decreased: false,
            history: VecDeque::new(),
            network_lower: None,
            network_upper: None,
            receiver_limit: f64::INFINITY,
            previously_alr: false,
            alr_ended: None,
        };
        let update = Update {
            estimate: controller.estimate(),
            probes: initial_probes,
        };
        Ok((controller, update))
    }
    pub fn set_predictor(&mut self, predictor: Option<Box<dyn NetworkStatePredictor>>) {
        self.predictor = predictor;
    }
    fn detector_usage(&self) -> BandwidthUsage {
        if self.active_audio {
            self.audio.state
        } else {
            self.video.state
        }
    }
    fn usage(&self) -> BandwidthUsage {
        if self.predictor.is_some() {
            self.predicted
        } else {
            self.detector_usage()
        }
    }
    fn ack_rate(&self) -> Option<f64> {
        if self.config.robust_throughput {
            self.throughput.bitrate()
        } else {
            self.legacy.bitrate()
        }
    }
    fn rtt_high(&self) -> bool {
        self.config.rtt_limit_us.is_some_and(|limit| {
            self.last_propagation_update.is_some_and(|update| {
                self.last_sent
                    .unwrap_or(update)
                    .saturating_sub(update)
                    .max(0)
                    + self.last_propagation
                    > limit
            })
        })
    }
    pub fn estimate(&self) -> NetworkEstimate {
        let trend = if self.active_audio {
            &self.audio
        } else {
            &self.video
        };
        NetworkEstimate {
            target_bps: if self.config.drop_frame_only {
                self.target
            } else {
                self.pushback_target
            } as u64,
            encoder_bps: self.pushback_target as u64,
            pacing_bps: ((self.target.max(self.minimum_allocation as f64)
                * self.config.pacing_factor) as u64)
                .min(self.config.maximum_bps),
            padding_bps: (if self.loss.state == LossState::IncreaseUsingPadding {
                self.target.max(self.maximum_padding as f64)
            } else {
                self.maximum_padding as f64
            })
            .min(self.pushback_target) as u64,
            acknowledged_bps: self.ack_rate().map(|v| v as u64),
            rtt_us: self.rtt,
            loss_ratio: self.fraction_loss,
            usage: self.usage(),
            application_limited: self.alr.started.is_some(),
            congestion_window: self.window,
            loss_state: self.loss.state,
            trendline: trend.modified_trend,
            threshold: trend.threshold,
            pushback_ratio: if self.target > 0.0 {
                1.0 - self.pushback_target / self.target
            } else {
                0.0
            },
        }
    }
    pub fn on_sent(&mut self, bytes: u64, now: i64, outstanding: u64) {
        self.alr.sent(bytes, now);
        self.outstanding = outstanding;
        self.last_sent = Some(now);
        if self.last_propagation_update.is_none() {
            self.last_propagation_update = Some(now);
        }
        self.pushback();
    }
    pub fn on_rtt(&mut self, rtt: i64) {
        if rtt > 0 {
            self.rtt = rtt;
            self.aimd.rtt_us = rtt;
        }
    }
    pub fn on_network_available(&mut self, available: bool, now: i64) -> Update {
        let probes = self.probes.availability(available, now);
        Update {
            estimate: self.estimate(),
            probes,
        }
    }
    pub fn on_network_estimate(&mut self, lower: Option<f64>, upper: Option<f64>) {
        self.network_lower = lower;
        self.network_upper = upper;
        self.aimd.network_lower = lower;
        self.aimd.network_upper = upper;
        self.probes.network_estimate(upper);
    }
    pub fn set_network_estimator(&mut self, estimator: Option<Box<dyn NetworkStateEstimator>>) {
        self.network_estimator = estimator;
    }
    pub fn on_streams_config(
        &mut self,
        streams: StreamsConfig,
        now: i64,
    ) -> Result<Update, String> {
        if streams
            .pacing_factor
            .is_some_and(|v| !v.is_finite() || v < 1.0)
        {
            return Err("invalid pacing factor".into());
        }
        if let Some(v) = streams.periodic_alr_probing {
            self.probes.periodic_alr = v;
        }
        if let Some(v) = streams.pacing_factor {
            self.config.pacing_factor = v;
        }
        if let Some(v) = streams.minimum_allocation_bps {
            self.minimum_allocation = v.min(self.config.maximum_bps);
            self.aimd
                .set_minimum(self.config.minimum_bps.max(self.minimum_allocation) as f64);
            self.loss.set_bounds(
                self.config.minimum_bps.max(self.minimum_allocation) as f64,
                self.config.maximum_bps as f64,
            );
        }
        if let Some(v) = streams.maximum_padding_bps {
            self.maximum_padding = v;
        }
        let probes = streams
            .maximum_allocation_bps
            .map_or_else(Vec::new, |v| self.probes.allocation(v as f64, now));
        Ok(Update {
            estimate: self.estimate(),
            probes,
        })
    }
    pub fn on_constraints(
        &mut self,
        minimum: u64,
        starting: Option<u64>,
        maximum: u64,
        now: i64,
    ) -> Result<Update, String> {
        if minimum == 0
            || minimum > maximum
            || maximum > 1_000_000_000
            || starting.is_some_and(|v| v < minimum || v > maximum)
        {
            return Err("invalid bitrate constraints".into());
        }
        self.config.minimum_bps = minimum;
        self.config.maximum_bps = maximum;
        self.config.initial_bps = self.config.initial_bps.clamp(minimum, maximum);
        self.aimd.set_minimum(minimum as f64);
        self.loss.set_bounds(minimum as f64, maximum as f64);
        if let Some(start) = starting {
            self.config.initial_bps = start;
            self.aimd.set_estimate(start as f64, now);
            self.loss.set_estimate(start as f64);
            self.target = start as f64;
        }
        self.target = self.target.clamp(minimum as f64, maximum as f64);
        self.pushback();
        let probes = self.probes.set_bitrates(
            minimum as f64,
            starting.map_or(0.0, |v| v as f64),
            maximum as f64,
            now,
        );
        Ok(Update {
            estimate: self.estimate(),
            probes,
        })
    }
    pub fn on_allocation(&mut self, max: u64, now: i64) -> Update {
        let probes = self.probes.allocation(max as f64, now);
        Update {
            estimate: self.estimate(),
            probes,
        }
    }
    pub fn on_receiver_limit(&mut self, limit: Option<u64>) {
        self.receiver_limit = limit.filter(|v| *v > 0).map_or(f64::INFINITY, |v| v as f64);
        self.target = self.target.min(self.receiver_limit);
        self.pushback();
    }
    pub fn on_route_change(&mut self, now: i64) -> Result<Update, String> {
        let start = self
            .ack_rate()
            .unwrap_or(self.target)
            .min(self.config.initial_bps as f64)
            .max(self.config.minimum_bps as f64);
        let mut config = self.config.clone();
        config.initial_bps = start as u64;
        let (new, update) = Self::new(config, now)?;
        let predictor = self.predictor.take();
        let mut estimator = self.network_estimator.take();
        if let Some(e) = &mut estimator {
            e.route_change(now);
        }
        *self = new;
        self.predictor = predictor;
        self.network_estimator = estimator;
        Ok(update)
    }
    fn delay_sample(&mut self, p: &PacketFeedback, receive: i64, now: i64) {
        if self.last_seen.is_none_or(|last| now - last > 2_000_000) {
            self.video_arrival = Default::default();
            self.audio_arrival = Default::default();
            self.video = Trendline::new(self.config.trendline.clone());
            self.audio = Trendline::new(self.config.trendline.clone());
            self.active_audio = false;
        }
        self.last_seen = Some(now);
        if self.config.separate_audio {
            if p.audio {
                self.audio_count += 1;
                if self.audio_count > self.config.audio_packet_threshold
                    && receive - self.last_video_receive > self.config.audio_time_threshold_us
                {
                    self.active_audio = true;
                }
            } else {
                self.audio_count = 0;
                self.last_video_receive = self.last_video_receive.max(receive);
                self.active_audio = false;
            }
        }
        let audio = self.config.separate_audio && p.audio;
        let arrival = if audio {
            &mut self.audio_arrival
        } else {
            &mut self.video_arrival
        };
        if let Some(d) = arrival.compute(p.send_us, receive, now, p.bytes) {
            let trend = if audio {
                &mut self.audio
            } else {
                &mut self.video
            };
            trend.update(
                d.arrival_us as f64 / 1000.0,
                d.send_us as f64 / 1000.0,
                receive / 1000,
            );
        }
    }
    pub fn on_feedback(
        &mut self,
        packets: &[PacketFeedback],
        now: i64,
        outstanding: u64,
    ) -> Update {
        if packets.is_empty() {
            return Update {
                estimate: self.estimate(),
                probes: vec![],
            };
        }
        self.first_feedback = true;
        self.outstanding = outstanding;
        let mut received = packets
            .iter()
            .filter(|p| p.receive_us.is_some())
            .copied()
            .collect::<Vec<_>>();
        received.sort_by_key(|p| (p.receive_us, p.send_us));
        let max_receive = received.iter().filter_map(|p| p.receive_us).max();
        let mut max_rtt = 0;
        let mut min_propagation = i64::MAX;
        for p in &received {
            if p.ambiguous {
                continue;
            }
            let receive = p.receive_us.unwrap();
            let rtt = now - p.send_us;
            if rtt > 0 {
                max_rtt = max_rtt.max(rtt);
                min_propagation = min_propagation.min(rtt - (max_receive.unwrap() - receive));
            }
        }
        if max_rtt > 0 {
            if self.feedback_rtts.len() == 32 {
                self.feedback_rtts.pop_front();
            }
            self.feedback_rtts.push_back(max_rtt);
            self.last_propagation = min_propagation;
            self.last_propagation_update = Some(now);
        }
        let samples = received
            .iter()
            .map(|p| Sample {
                send_us: p.send_us,
                receive_us: p.receive_us.unwrap(),
                bytes: p.bytes,
                prior_unacked: p.prior_unacked,
            })
            .collect::<Vec<_>>();
        let in_alr = self.alr.started.is_some();
        if self.previously_alr && !in_alr {
            self.alr_ended = Some(now);
        }
        self.previously_alr = in_alr;
        self.throughput.update(&samples);
        for p in &samples {
            if self.alr_ended.is_some_and(|at| p.send_us > at) {
                self.legacy.expect_fast_change();
                self.alr_ended = None;
            }
            self.legacy.update(
                p.receive_us / 1000,
                p.bytes + p.prior_unacked,
                self.alr.started.is_some(),
            );
        }
        let network = if let Some(estimator) = &mut self.network_estimator {
            estimator.feedback(packets, now);
            estimator.estimate()
        } else {
            None
        };
        if let Some((lower, upper)) = network {
            self.on_network_estimate(lower, upper);
        }
        let ack = self.ack_rate();
        self.loss.set_acknowledged(ack);
        let mut probe = None;
        let mut recovered = false;
        for p in &received {
            if !p.ambiguous {
                let previous = self.usage();
                self.delay_sample(p, p.receive_us.unwrap(), now);
                let detected = self.detector_usage();
                if let Some(predictor) = &mut self.predictor {
                    self.predicted =
                        predictor.update(p.send_us / 1000, p.receive_us.unwrap() / 1000, detected);
                }
                recovered |= previous == BandwidthUsage::Underusing
                    && self.usage() == BandwidthUsage::Normal;
                if let Some(info) = p.probe {
                    probe = self
                        .probe_estimator
                        .update(info, p.send_us, p.receive_us.unwrap(), p.bytes)
                        .or(probe);
                }
            }
        }
        if let Some(rate) = &mut probe {
            if self
                .network_lower
                .is_some_and(|lower| *rate < self.aimd.rate && *rate < lower)
            {
                probe = None;
            } else if let Some(ack) = ack {
                *rate = rate.max(self.aimd.rate.min(ack * 0.85));
            }
        }
        if !received.is_empty() {
            if self.usage() == BandwidthUsage::Overusing {
                if ack.is_some_and(|ack| self.aimd.time_to_reduce(now, ack)) {
                    self.aimd
                        .update(self.usage(), ack, now, self.alr.started.is_some());
                } else if ack.is_none() && self.aimd.time_to_reduce(now, self.aimd.rate * 0.5 - 1.0)
                {
                    self.aimd.set_estimate(self.aimd.rate * 0.5, now);
                }
            } else if let Some(probe) = probe {
                self.aimd.set_estimate(probe, now);
                self.loss.set_estimate(probe);
            } else {
                self.aimd
                    .update(self.usage(), ack, now, self.alr.started.is_some());
            }
        }
        self.first_report.get_or_insert(now);
        self.packet_count += packets.iter().filter(|p| p.loss_report).count() as u64;
        self.loss_count += packets
            .iter()
            .filter(|p| p.loss_report && !p.received)
            .count() as u64;
        if self.packet_count >= 20 {
            self.fraction_loss =
                libm::floor((self.loss_count as f64 * 256.0 / self.packet_count as f64).min(255.0))
                    / 256.0;
            self.packet_count = 0;
            self.loss_count = 0;
            self.last_loss_report = Some(now);
            self.legacy_decreased = false;
        }
        let loss_packets = packets
            .iter()
            .filter(|p| p.loss_report)
            .map(|p| Packet {
                sequence: p.sequence,
                send_us: p.send_us,
                bytes: p.bytes,
                received: p.received,
                ambiguous: p.ambiguous,
            })
            .collect::<Vec<_>>();
        self.loss
            .update(&loss_packets, self.aimd.rate, self.alr.started.is_some());
        self.update_target(now);
        self.update_window();
        self.pushback();
        let mut probes = self.update_probes(now);
        if recovered {
            probes.extend(self.probes.request_recovery(now));
        }
        self.last_usage = self.usage();
        Update {
            estimate: self.estimate(),
            probes,
        }
    }
    fn update_target(&mut self, now: i64) {
        if self.rtt_high() {
            if self
                .last_rtt_backoff
                .is_none_or(|last| now - last >= self.config.rtt_drop_interval_us)
                && self.target > self.config.rtt_floor_bps as f64
            {
                self.target = (self.target * self.config.rtt_drop_fraction)
                    .max(self.config.rtt_floor_bps as f64);
                self.last_rtt_backoff = Some(now);
            }
        } else if self.loss.ready()
            && (self.loss.settings.use_in_start
                || self
                    .first_report
                    .is_some_and(|first| now - first >= 2_000_000))
        {
            self.target = self.loss.rate;
        } else if self.fraction_loss == 0.0
            && self
                .first_report
                .is_none_or(|first| now - first < 2_000_000)
        {
            self.target = self.target.max(self.aimd.rate);
        } else if self
            .last_loss_report
            .is_some_and(|last| now - last < 6_000_000)
        {
            while self.history.front().is_some_and(|p| now - p.0 > 1_000_000) {
                self.history.pop_front();
            }
            if self.fraction_loss <= 0.02 {
                let min = self.history.iter().map(|p| p.1).fold(self.target, f64::min);
                self.target = libm::floor(min * 1.08 + 0.5) + 1000.0;
            } else if self.fraction_loss > 0.1
                && !self.legacy_decreased
                && self
                    .last_legacy_decrease
                    .is_none_or(|last| now - last >= 300_000 + self.rtt)
            {
                self.target *= 1.0 - self.fraction_loss * 0.5;
                self.last_legacy_decrease = Some(now);
                self.legacy_decreased = true;
            }
        }
        self.target = self
            .target
            .min(self.aimd.rate)
            .min(self.receiver_limit)
            .clamp(
                self.config.minimum_bps as f64,
                self.config.maximum_bps as f64,
            );
        if self.history.back().is_none_or(|p| now - p.0 >= 25_000) {
            self.history.push_back((now, self.target));
        }
        while self.history.len() > 64 {
            self.history.pop_front();
        }
        self.alr.set_bitrate(self.target);
    }
    fn update_window(&mut self) {
        if !self.config.congestion_window {
            return;
        }
        if let Some(rtt) = self.feedback_rtts.iter().min() {
            let bytes = (self.target * (*rtt + self.config.additional_window_us) as f64
                / 8_000_000.0) as u64;
            self.window = Some(
                self.window
                    .map_or(bytes, |old| bytes.saturating_add(old) / 2)
                    .max(3000),
            );
        }
    }
    fn pushback(&mut self) {
        self.pushback_target = self.target;
        if !self.config.pushback {
            return;
        }
        let Some(window) = self.window.filter(|v| *v > 0) else {
            return;
        };
        let total = self
            .outstanding
            .saturating_add(if self.config.add_pacing_to_pushback {
                self.pacer_queue
            } else {
                0
            });
        let fill = total as f64 / window as f64;
        if fill > 1.5 {
            self.encoding_ratio *= 0.9;
        } else if fill > 1.0 {
            self.encoding_ratio *= 0.95;
        } else if fill < 0.1 {
            self.encoding_ratio = 1.0;
        } else {
            self.encoding_ratio = (self.encoding_ratio * 1.05).min(1.0);
        }
        self.pushback_target = (self.target * self.encoding_ratio)
            .max(self.target.min(self.config.minimum_pushback_bps as f64));
    }
    fn update_probes(&mut self, now: i64) -> Vec<ProbeCluster> {
        self.probes.set_alr(
            if self.first_feedback {
                self.alr.started
            } else {
                None
            },
            now,
        );
        let cause = if self.usage() != BandwidthUsage::Normal {
            LimitedCause::DelayIncreased
        } else if self.rtt_high() {
            LimitedCause::HighRtt
        } else {
            match self.loss.state {
                LossState::Decreasing | LossState::IncreaseUsingPadding => LimitedCause::Loss,
                LossState::Increasing => LimitedCause::LossIncreasing,
                LossState::DelayBasedEstimate => LimitedCause::Delay,
            }
        };
        self.probes.set_estimate(self.target, cause, now)
    }
    pub fn process(&mut self, now: i64, pacer_queue: u64) -> Update {
        self.pacer_queue = pacer_queue;
        self.update_target(now);
        self.update_window();
        self.pushback();
        let mut probes = self.update_probes(now);
        probes.extend(self.probes.process(now));
        Update {
            estimate: self.estimate(),
            probes,
        }
    }
}
