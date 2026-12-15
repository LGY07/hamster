// Copyright The WebRTC project authors. BSD-3-Clause; translated upstream fixtures.
use rat_gcc::{
    aimd::Aimd,
    alr::AlrDetector,
    probe::{ProbeController, ProbeEstimator, ProbeInfo},
    throughput::{RobustThroughput, Sample},
    trendline::{BandwidthUsage, Trendline},
    *,
};
#[test]
fn upstream_inter_arrival_oracle() {
    let mut e = inter_arrival::InterArrival::default();
    for (line, row) in include_str!("oracle/inter_arrival.txt").lines().enumerate() {
        let n = row
            .split_whitespace()
            .map(|s| s.parse::<i64>().unwrap())
            .collect::<Vec<_>>();
        let out = e.compute(n[0], n[1], n[2], n[3] as u64);
        assert_eq!(out.is_some(), n[4] != 0, "row {line}");
        if let Some(d) = out {
            assert_eq!(
                (d.send_us, d.arrival_us, d.size),
                (n[5], n[6], n[7]),
                "row {line}"
            );
        }
    }
}
fn samples(n: usize, sd: i64, rd: i64) -> Vec<Sample> {
    (0..n)
        .map(|i| Sample {
            send_us: 100_000_000 + i as i64 * sd,
            receive_us: 10_000_000 + i as i64 * rd,
            bytes: 1000,
            prior_unacked: 0,
        })
        .collect()
}
#[test]
fn upstream_throughput_initial_estimate() {
    let mut e = RobustThroughput::new(Default::default());
    let s = samples(25, 10_000, 10_000);
    e.update(&s[..9]);
    assert!(e.bitrate().is_none());
    e.update(&s[9..10]);
    assert_eq!(e.bitrate(), Some(800_000.0));
    e.update(&s[10..]);
    assert_eq!(e.bitrate(), Some(800_000.0));
}
#[test]
fn throughput_bounds_ack_compression_and_congestion() {
    for (send, recv, expected) in [(10_000, 1000, 800_000.0), (1000, 10_000, 800_000.0)] {
        let mut e = RobustThroughput::new(Default::default());
        e.update(&samples(30, send, recv));
        assert_eq!(e.bitrate(), Some(expected));
    }
}
#[test]
fn throughput_handles_one_receive_gap() {
    let mut s = samples(30, 10_000, 10_000);
    for p in &mut s[15..] {
        p.receive_us += 500_000;
    }
    let mut e = RobustThroughput::new(Default::default());
    e.update(&s);
    assert_eq!(e.bitrate(), Some(800_000.0));
}
#[test]
fn throughput_severe_reordering_resets() {
    let mut e = RobustThroughput::new(Default::default());
    e.update(&samples(30, 10_000, 10_000));
    let mut old = samples(1, 1, 1);
    old[0].receive_us -= 2_000_000;
    e.update(&old);
    assert!(e.bitrate().is_none());
}
#[test]
fn trendline_detects_queue_growth_and_drain() {
    for (delta, state) in [
        (0.0, BandwidthUsage::Normal),
        (5.0, BandwidthUsage::Overusing),
        (-5.0, BandwidthUsage::Underusing),
    ] {
        let mut e = Trendline::new(Default::default());
        for i in 0..150 {
            e.update(20.0 + delta, 20.0, i * 20);
        }
        assert_eq!(e.state, state);
        assert!((6.0..=600.0).contains(&e.threshold));
    }
}
#[test]
fn trendline_sort_cap_and_invalid_window_are_safe() {
    let mut e = Trendline::new(trendline::Settings {
        sort: true,
        cap: true,
        window_size: 20,
        ..Default::default()
    });
    for i in 0..150 {
        e.update(25.0, 20.0, i * 20 - (i % 3) * 5);
    }
    assert!(e.modified_trend.is_finite());
}
#[test]
fn alr_enters_on_underuse_and_leaves_on_supply() {
    let mut e = AlrDetector::default();
    e.set_bitrate(1_000_000.0);
    for i in 0..100 {
        e.sent(100, i * 20_000);
    }
    assert!(e.started.is_some());
    for i in 100..150 {
        e.sent(4000, i * 20_000);
    }
    assert!(e.started.is_none());
}
#[test]
fn aimd_decreases_on_overuse_holds_underuse_and_ramps() {
    let mut e = Aimd::new(5000.0, 1_000_000.0);
    let r = e.update(BandwidthUsage::Overusing, Some(800_000.0), 0, false);
    assert_eq!(r, 675_000.0);
    assert_eq!(
        e.update(BandwidthUsage::Underusing, Some(800_000.0), 100_000, false),
        r
    );
    e.update(BandwidthUsage::Normal, Some(800_000.0), 200_000, false);
    assert!(e.update(BandwidthUsage::Normal, Some(800_000.0), 1_200_000, false) > r);
}
#[test]
fn probe_estimator_uses_send_receive_min_and_utilization() {
    for (rd, expected) in [(1000, 8_000_000.0), (2000, 3_800_000.0)] {
        let mut e = ProbeEstimator::default();
        let info = ProbeInfo {
            id: 1,
            min_probes: 5,
            min_bytes: 5000,
        };
        let mut rate = None;
        for i in 0..5 {
            rate = e.update(info, i * 1000, 100_000 + i * rd, 1000).or(rate);
        }
        assert_eq!(rate, Some(expected));
    }
}
#[test]
fn probe_rejects_ack_compression() {
    let mut e = ProbeEstimator::default();
    for i in 0..5 {
        assert!(
            e.update(
                ProbeInfo {
                    id: 1,
                    min_probes: 5,
                    min_bytes: 5000
                },
                i * 10_000,
                i * 1000,
                1000
            )
            .is_none()
        );
    }
}
#[test]
fn upstream_probe_startup_and_maximum() {
    let mut p = ProbeController::new(Default::default(), 0);
    assert!(p.set_bitrates(5000.0, 300_000.0, 2_000_000.0, 0).is_empty());
    let clusters = p.availability(true, 0);
    assert_eq!(
        clusters.iter().map(|c| c.rate_bps).collect::<Vec<_>>(),
        vec![900_000, 1_800_000]
    );
    assert!(p.availability(true, 1).is_empty());
}
fn packet(i: u64, lost: bool) -> PacketFeedback {
    PacketFeedback {
        sequence: i,
        send_us: i as i64 * 10_000,
        receive_us: (!lost).then_some(100_000 + i as i64 * 10_000),
        bytes: 1000,
        prior_unacked: 0,
        received: !lost,
        loss_report: true,
        audio: false,
        probe: None,
        ambiguous: false,
    }
}
#[test]
fn controller_feedback_route_reset_and_bounds() {
    let (mut c, initial) = Controller::new(Config::default(), 0).unwrap();
    assert_eq!(initial.probes.len(), 2);
    for batch in 0..30 {
        let p = (batch * 20..(batch + 1) * 20)
            .map(|i| packet(i, i % 37 == 0))
            .collect::<Vec<_>>();
        let u = c.on_feedback(&p, (batch + 1) as i64 * 200_000 + 100_000, 1000);
        assert!((5000..=1_000_000_000).contains(&u.estimate.target_bps));
        assert!(u.estimate.loss_ratio.is_finite());
    }
    assert!(c.estimate().acknowledged_bps.is_some());
    assert_eq!(c.on_route_change(10_000_000).unwrap().probes.len(), 2);
}
#[test]
fn controller_rejects_invalid_bounds() {
    assert!(
        Controller::new(
            Config {
                minimum_bps: 400_000,
                ..Default::default()
            },
            0
        )
        .is_err()
    );
    assert!(
        Controller::new(
            Config {
                loss: loss::Settings {
                    window: 0,
                    ..Default::default()
                },
                ..Default::default()
            },
            0
        )
        .is_err()
    );
}
#[test]
fn loss_estimator_observations_are_required() {
    let mut e = loss::LossBasedBwe::new(Default::default(), 5000.0, 10_000_000.0);
    e.set_estimate(1_000_000.0);
    assert!(!e.ready());
    for batch in 0..10 {
        let p = (0..30)
            .map(|i| loss::Packet {
                sequence: batch * 30 + i,
                send_us: (batch * 30 + i) as i64 * 10_000,
                bytes: 1000,
                received: i % 20 != 0,
                ambiguous: false,
            })
            .collect::<Vec<_>>();
        e.update(&p, 1_000_000.0, false);
    }
    assert!(e.ready());
    assert!((5000.0..=1_000_000.0).contains(&e.rate));
    assert!(e.average_loss > 0.0);
}
#[test]
fn legacy_bayesian_window_estimate() {
    let mut e = bitrate::BitrateEstimator::new();
    for i in 0..51 {
        e.update(i * 10, 1000, false);
    }
    assert_eq!(e.bitrate(), Some(800_000.0));
}

#[test]
fn predictor_is_called_without_group_delta_and_survives_route_change() {
    struct Predictor;
    impl NetworkStatePredictor for Predictor {
        fn update(&mut self, _: i64, _: i64, _: BandwidthUsage) -> BandwidthUsage {
            BandwidthUsage::Underusing
        }
    }
    let (mut c, _) = Controller::new(Default::default(), 0).unwrap();
    c.set_predictor(Some(Box::new(Predictor)));
    assert_eq!(
        c.on_feedback(&[packet(0, false)], 100_000, 0)
            .estimate
            .usage,
        BandwidthUsage::Underusing
    );
    c.on_route_change(200_000).unwrap();
    assert_eq!(
        c.on_feedback(&[packet(1, false)], 210_000, 0)
            .estimate
            .usage,
        BandwidthUsage::Underusing
    );
}
#[test]
fn delayed_timestamps_do_not_replace_explicit_rtt() {
    let (mut c, _) = Controller::new(Default::default(), 0).unwrap();
    c.on_rtt(20_000);
    let mut p = packet(0, false);
    p.loss_report = false;
    c.on_feedback(&[p], 1_000_000, 0);
    assert_eq!(c.estimate().rtt_us, 20_000);
}
#[test]
fn window_default_and_pushback_minimum_match_upstream() {
    let cfg = Config::default();
    assert_eq!(cfg.additional_window_us, 350_000);
    let (mut c, _) = Controller::new(
        Config {
            initial_window_bytes: Some(3000),
            ..cfg
        },
        0,
    )
    .unwrap();
    for i in 0..100 {
        c.on_sent(1000, i, 100_000);
    }
    let e = c.estimate();
    assert_eq!(e.target_bps, 300_000);
    assert_eq!(e.encoder_bps, 30_000);
    assert!((e.pushback_ratio - 0.9).abs() < 1e-9);
}

#[test]
fn deterministic_link_bandwidth_step_drains_queue() {
    use std::collections::VecDeque;
    let (mut c, _) = Controller::new(
        Config {
            initial_bps: 1_000_000,
            maximum_bps: 3_000_000,
            ..Default::default()
        },
        0,
    )
    .unwrap();
    let mut pending = VecDeque::new();
    let mut sequence = 0u64;
    let mut finish = 0i64;
    let mut next_send = 0i64;
    let mut last_rate = 0;
    for now in (0i64..12_000_000).step_by(1000) {
        let outstanding = pending.len() as u64 * 1000;
        if now >= next_send
            && outstanding + 1000 <= c.estimate().congestion_window.unwrap_or(12_000)
        {
            let capacity = if now < 3_000_000 { 1_500_000 } else { 300_000 };
            finish = finish.max(now) + 8_000_000_000 / capacity;
            let p = PacketFeedback {
                sequence,
                send_us: now,
                receive_us: Some(finish + 20_000 + 1_000_000),
                bytes: 1000,
                prior_unacked: 0,
                received: true,
                loss_report: true,
                audio: false,
                probe: None,
                ambiguous: false,
            };
            pending.push_back((finish + 40_000, p));
            sequence += 1;
            c.on_sent(1000, now, outstanding + 1000);
            next_send = now + 8_000_000_000 / c.estimate().encoder_bps.max(5000) as i64;
        }
        if now % 20_000 == 0 {
            let mut feedback = Vec::new();
            while pending.front().is_some_and(|(at, _)| *at <= now) {
                let (_, p) = pending.pop_front().unwrap();
                c.on_rtt(now - p.send_us);
                feedback.push(p);
            }
            if !feedback.is_empty() {
                last_rate = c
                    .on_feedback(&feedback, now, pending.len() as u64 * 1000)
                    .estimate
                    .encoder_bps;
            }
        }
        if now % 25_000 == 0 {
            c.process(now, 0);
        }
    }
    assert!(
        (100_000..=450_000).contains(&last_rate),
        "final encoder rate {last_rate}"
    );
    assert!(finish < 12_500_000, "queue did not drain, finish={finish}");
}

#[test]
fn changing_constraints_and_stream_configuration() {
    let (mut c, _) = Controller::new(Default::default(), 0).unwrap();
    let u = c
        .on_constraints(100_000, Some(500_000), 2_000_000, 1000)
        .unwrap();
    assert_eq!(u.estimate.target_bps, 500_000);
    assert!(c.on_constraints(3_000_000, None, 2_000_000, 2000).is_err());
    let u = c
        .on_streams_config(
            StreamsConfig {
                pacing_factor: Some(2.0),
                minimum_allocation_bps: Some(600_000),
                maximum_padding_bps: Some(40_000),
                ..Default::default()
            },
            2000,
        )
        .unwrap();
    assert_eq!(u.estimate.pacing_bps, 1_200_000);
    assert_eq!(u.estimate.padding_bps, 40_000);
}
#[test]
fn injected_network_estimator_receives_feedback_and_route_changes() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Estimator(Arc<AtomicUsize>);
    impl NetworkStateEstimator for Estimator {
        fn feedback(&mut self, _: &[PacketFeedback], _: i64) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
        fn estimate(&self) -> Option<(Option<f64>, Option<f64>)> {
            Some((Some(100_000.0), Some(1_000_000.0)))
        }
        fn route_change(&mut self, _: i64) {
            self.0.fetch_add(10, Ordering::Relaxed);
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let (mut c, _) = Controller::new(Default::default(), 0).unwrap();
    c.set_network_estimator(Some(Box::new(Estimator(count.clone()))));
    c.on_feedback(&[packet(0, false)], 100_000, 0);
    c.on_route_change(200_000).unwrap();
    c.on_feedback(&[packet(1, false)], 210_000, 0);
    assert_eq!(count.load(Ordering::Relaxed), 12);
}

#[test]
fn lowering_constraints_then_route_change_remains_valid() {
    let (mut c, _) = Controller::new(Default::default(), 0).unwrap();
    c.on_constraints(5000, None, 100_000, 1000).unwrap();
    assert!(c.on_route_change(2000).unwrap().estimate.target_bps <= 100_000);
}
