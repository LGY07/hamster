//! Transport behavior and wire compatibility regressions.
use super::*;
use rat_backend::security::Chacha20Psk;
fn usb_chunk() -> Bytes {
    use crate::protocol::{Message, WireMessage};
    use rat_core::input::{
        DeviceId,
        usb::{TransferId, UsbData, UsbMessage},
    };
    encode(&WireMessage::Data(Message::Usb(UsbMessage::Data(
        UsbData {
            device: DeviceId(1),
            transfer: TransferId(1),
            offset: 0,
            data: vec![9; 512].into(),
        },
    ))))
    .unwrap()
}
#[test]
fn usb_uses_shared_media_window_and_range_ack_drives_gcc_once() {
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        a.enable_gcc(GccConfig {
            min_bitrate_bps: 256_000,
            initial_bitrate_bps: 2_000_000,
            max_bitrate_bps: 20_000_000,
        })
        .unwrap();
        a.send.enqueue(usb_chunk()).unwrap();
        assert_eq!(a.send.pending[0].class, 2);
        let window = a.send.gcc.as_ref().unwrap().stats().window_bytes;
        let at = a.send.timing.now();
        a.send.flight.sent(999, at, window);
        send_retry(&a.socket, &mut a.send).await.unwrap();
        assert!(a.send.pending[0].last_sent.is_none());
        a.send.flight.cancel(999);
        send_retry(&a.socket, &mut a.send).await.unwrap();
        assert!(a.stats().reliable_in_flight_bytes > 512);
        assert_eq!(a.stats().media_in_flight_bytes, 0);
        assert!(a.send.gcc.as_ref().unwrap().stats().target_bitrate_bps > 0);
        b.receive_test(&read_packet(&b).await).await.unwrap();
        a.receive_test(&read_packet(&a).await).await.unwrap(); // Message ACK.
        assert!(a.send.pending.is_empty());
        assert!(a.stats().reliable_in_flight_bytes > 0); // Independent packet budget.
        let ranges = b.send.received_media.ranges.clone();
        for _ in 0..2 {
            b.send_datagram(&Datagram::MediaAck {
                ranges: ranges.clone(),
                delay_us: 0,
                arrivals: Default::default(),
            })
            .await
            .unwrap();
            a.receive_test(&read_packet(&a).await).await.unwrap();
        }
        assert_eq!(a.stats().reliable_in_flight_bytes, 0);
        assert_eq!(a.stats().acknowledged_reliable_datagrams, 1);
        assert_eq!(a.stats().acknowledged_media_datagrams, 0);
    });
}
#[test]
fn sustained_usb_and_video_share_gcc_and_both_complete_in_order() {
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        a.enable_gcc(GccConfig {
            min_bitrate_bps: 256_000,
            initial_bitrate_bps: 2_000_000,
            max_bitrate_bps: 20_000_000,
        })
        .unwrap();
        let video = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![7; 16000].into(),
        };
        // This test checks eventual delivery and fairness, not a real-time deadline.
        b.stream.reassembly_timeout_ms = 2000;
        let id = a.send.enqueue_media(&video, 2000).unwrap();
        let usb = usb_chunk();
        let send_usb = usb.clone();
        let sender = async {
            let mut produced = 0;
            while produced < 128
                || !a.send.pending.is_empty()
                || a.send.media_pending(video.track, id)
                || a.send.flight.bytes > 0
            {
                while produced < 128 && a.pending_controls() < 28 {
                    a.send.enqueue(send_usb.clone()).unwrap();
                    produced += 1;
                }
                a.poll(Duration::from_millis(2)).await.unwrap();
            }
            assert_eq!(a.stats().acknowledged_reliable_datagrams, 128);
            assert!(a.stats().acknowledged_media_datagrams > 0);
        };
        let receiver = async {
            let mut controls = 0;
            let mut got_video = false;
            while controls < 128 || !got_video {
                match b.poll(Duration::from_millis(2)).await.unwrap() {
                    Some(Event::Control(bytes)) => {
                        assert_eq!(bytes, usb);
                        controls += 1;
                    }
                    Some(Event::Media(bytes)) => {
                        assert_eq!(decode_media(bytes).unwrap(), video);
                        got_video = true;
                    }
                    None => (),
                }
            }
            let ranges = b.send.received_media.ranges.clone();
            b.send_datagram(&Datagram::MediaAck {
                ranges,
                delay_us: 0,
                arrivals: Default::default(),
            })
            .await
            .unwrap();
        };
        rat_backend::io::AsyncNetTimer::timeout(
            Duration::from_secs(5),
            futures_lite::future::zip(sender, receiver),
        )
        .await
        .unwrap();
    });
}
#[test]
fn usb_retry_has_distinct_packet_budget_and_one_message_delivery() {
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        a.enable_gcc(GccConfig {
            min_bitrate_bps: 256_000,
            initial_bitrate_bps: 2_000_000,
            max_bitrate_bps: 20_000_000,
        })
        .unwrap();
        let usb = usb_chunk();
        a.send.enqueue(usb.clone()).unwrap();
        send_retry(&a.socket, &mut a.send).await.unwrap();
        b.receive_test(&read_packet(&b).await).await.unwrap();
        // Lose the message ACK; packet range feedback has not been sent yet.
        let _lost_ack = read_packet(&a).await;
        assert!(matches!(b.pop_event(), Some(Event::Control(data)) if data == usb));
        let first_bytes = a.stats().reliable_in_flight_bytes;
        a.send.pending.front_mut().unwrap().last_sent =
            Some(Instant::now() - Duration::from_secs(1));
        a.send.pacer_at = Instant::now();
        send_retry(&a.socket, &mut a.send).await.unwrap();
        assert_eq!(a.stats().reliable_in_flight_bytes, first_bytes * 2);
        b.receive_test(&read_packet(&b).await).await.unwrap();
        assert!(b.pop_event().is_none());
        a.receive_test(&read_packet(&a).await).await.unwrap();
        assert_eq!(a.pending_controls(), 0);
        // Message acceptance does not release either packet's flight budget.
        assert_eq!(a.stats().reliable_in_flight_bytes, first_bytes * 2);
        let ranges = b.send.received_media.ranges.clone();
        b.send_datagram(&Datagram::MediaAck {
            ranges,
            delay_us: 0,
            arrivals: Default::default(),
        })
        .await
        .unwrap();
        a.receive_test(&read_packet(&a).await).await.unwrap();
        assert_eq!(a.stats().reliable_in_flight_bytes, 0);
        assert_eq!(a.stats().acknowledged_reliable_datagrams, 2);
    });
}
#[test]
fn repair_cache_shares_payload_and_preserves_split_header() {
    futures_lite::future::block_on(async {
        let (mut a, _) = pair(&Chacha20Psk::new([42; 32])).await;
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![3; 64000].into(),
        };
        let mut media = EncodedMedia::new(&packet).unwrap();
        a.send.reserve_protected(&mut media).unwrap();
        let cached = a.send.media_cache.back().unwrap();
        assert_eq!(cached.payload.as_ptr(), packet.data.as_ptr());
        let mut bytes = cached.prefix[..cached.prefix_len].to_vec();
        bytes.extend_from_slice(&cached.payload);
        assert_eq!(bytes, encode(&packet).unwrap());
    });
}
#[test]
fn reliable_scheduler_round_robins_classes_inside_the_ordered_window() {
    futures_lite::future::block_on(async {
        let (mut a, _) = pair(&Chacha20Psk::new([42; 32])).await;
        // Explicit classes isolate queue selection from wire serialization.
        for class in [2, 2, 2, 1, 0] {
            a.send.enqueue(Bytes::from_static(b"test")).unwrap();
            a.send.pending.back_mut().unwrap().class = class;
        }
        assert_eq!(a.send.retry().unwrap().unwrap().0, 4);
        assert_eq!(a.send.retry().unwrap().unwrap().0, 3);
        assert_eq!(a.send.retry().unwrap().unwrap().0, 0);
        assert_eq!(a.send.retry().unwrap().unwrap().0, 1);
        // This synthetic fixture uses only the control sequence space.
        assert_eq!(a.send.next_reliable, [5, 0]);
    });
}
#[test]
fn cancelled_media_dispatch_releases_flight_and_retries_same_fragment() {
    futures_lite::future::block_on(async {
        let (mut a, b) = pair(&Chacha20Psk::new([42; 32])).await;
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![9; 2200].into(),
        };
        let id = a.send.enqueue_media(&packet, 20000).unwrap();
        a.send.media_queue.busy = true;
        a.send.flight.sent(123, 0, 1200);
        {
            let _cancelled = SendReservation {
                tx: &mut a.send,
                sequence: 123,
                committed: false,
                marker: std::marker::PhantomData,
            };
        }
        assert!(!a.send.media_queue.busy);
        assert_eq!(a.send.flight.bytes, 0);
        assert!(a.send.media_pending(packet.track, id));
        assert!(send_queued_media(&a.socket, &mut a.send).await.unwrap());
        let _ = read_packet(&b).await;
        assert_eq!(a.send.media_queue.lanes[0].front().unwrap().index, 1);
    });
}
#[test]
fn fixed_rate_also_gates_reliable_and_repair_traffic() {
    futures_lite::future::block_on(async {
        let (mut a, b) = pair(&Chacha20Psk::new([42; 32])).await;
        a.send.fixed_bitrate_bps = Some(2_000_000);
        a.send.enqueue(Bytes::from_static(b"control")).unwrap();
        a.send.pacer_at = Instant::now() + Duration::from_secs(1);
        send_retry(&a.socket, &mut a.send).await.unwrap();
        assert!(a.send.pending[0].last_sent.is_none());
        let before = Instant::now() - Duration::from_secs(1);
        a.send.pacer_at = before;
        send_retry(&a.socket, &mut a.send).await.unwrap();
        assert!(a.send.pending[0].last_sent.is_some());
        let _ = read_packet(&b).await;
        assert!(a.send.pacer_at > before);
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![3; 2200].into(),
        };
        let mut media = EncodedMedia::new(&packet).unwrap();
        let id = a.send.reserve_protected(&mut media).unwrap();
        let header = a.send.media_cache.back().unwrap().header;
        assert_eq!(header.frame, id);
        a.send.media_queue.repair(crate::scheduling::Repair {
            header,
            index: 1,
            deadline: Instant::now() + Duration::from_secs(1),
        });
        a.send.pacer_at = Instant::now() + Duration::from_secs(1);
        assert!(!send_queued_media(&a.socket, &mut a.send).await.unwrap());
        a.send.pacer_at = Instant::now();
        assert!(send_queued_media(&a.socket, &mut a.send).await.unwrap());
        let _ = read_packet(&b).await;
        assert_eq!(a.send.retransmissions, 1);
    });
}
#[test]
fn replay_window_preserves_reordering_and_clears_wrapped_slots() {
    let mut window = ReplayWindow::default();
    window.record(None, 1);
    window.record(Some(1), 4096);
    assert!(window.contains(1));
    assert!(!window.contains(2000));
    window.record(Some(4096), 2000);
    assert!(window.contains(2000));
    window.record(Some(4096), 8193);
    assert!(!window.contains(8192));
    assert!(window.contains(8193));
    window.record(Some(8193), 20000);
    assert!(!window.contains(2000));
    assert!(window.contains(20000));
}
#[test]
fn media_reservation_accepts_keyframes_larger_than_one_hundred_ms_of_bitrate() {
    futures_lite::future::block_on(async {
        let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
        // At 20 Mbps the former 100 ms gate rejected anything over 250 KB.
        // Real keyframes may exceed that while remaining below the protocol frame cap.
        let id = sender.send.state().reserve_media(500_000).unwrap();
        assert_eq!(id, 0);
    });
}

#[test]
fn media_reservation_enforces_only_the_protocol_frame_size_limit() {
    futures_lite::future::block_on(async {
        let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
        assert!(sender.send.state().reserve_media(0).is_err());
        assert!(sender.send.state().reserve_media(MAX_FRAME + 1).is_err());
    });
}

#[test]
fn feedback_datagram_updates_remote_media_counters() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        sender
            .send_datagram(&Datagram::Feedback {
                received_frames: 17,
                received_bytes: 512_000,
                received_media_fragments: 42,
                received_media_fragment_bytes: 500_000,
                media_backlog_bytes: 123_456,
                feedback_time_ms: 100,
                expired_frames: 2,
                received_datagrams: 10,
                highest_received_sequence: Some(11),
            })
            .await
            .unwrap();
        let mut packet = read_packet(&receiver).await;
        receiver.ingest(&mut packet).await.unwrap();
        let stats = receiver.stats();
        assert_eq!(stats.peer_received_frames, 17);
        assert_eq!(stats.peer_received_bytes, 512_000);
        assert_eq!(stats.peer_received_media_fragments, 42);
        assert_eq!(stats.peer_received_media_fragment_bytes, 500_000);
        assert_eq!(stats.peer_media_backlog_bytes, 123_456);
        assert_eq!(stats.peer_expired_frames, 2);
        assert_eq!(stats.peer_received_datagrams, 10);
        assert_eq!(stats.peer_highest_received_sequence, Some(11));
        assert_eq!(stats.peer_missing_datagrams, 2);
        assert!(stats.peer_feedback_age_ms.is_some());

        sender
            .send_datagram(&Datagram::Feedback {
                received_frames: 9,
                received_bytes: 256_000,
                received_media_fragments: 20,
                received_media_fragment_bytes: 100,
                media_backlog_bytes: 1,
                feedback_time_ms: 50,
                expired_frames: 1,
                received_datagrams: 9,
                highest_received_sequence: Some(10),
            })
            .await
            .unwrap();
        let mut stale = read_packet(&receiver).await;
        receiver.ingest(&mut stale).await.unwrap();
        let stats = receiver.stats();
        assert_eq!(stats.peer_received_frames, 17);
        assert_eq!(stats.peer_received_datagrams, 10);
        assert_eq!(stats.peer_missing_datagrams, 2);
    });
}

#[test]
fn media_fragment_and_backlog_feedback_counters_track_buffer_lifecycle() {
    futures_lite::future::block_on(async {
        let (_, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        receiver
            .receive_media(7, 0, 2, 1001, &vec![1; CHUNK])
            .unwrap();
        assert_eq!(receiver.stats.media_backlog_bytes, 1001);
        assert_eq!(receiver.stats.received_media_fragments, 1);
        receiver.receive_media(7, 1, 2, 1001, &[2]).unwrap();
        assert_eq!(receiver.stats.media_backlog_bytes, 1001);
        assert_eq!(receiver.stats.received_media_fragments, 2);
        assert!(matches!(receiver.pop_event(), Some(Event::Media(_))));
        assert_eq!(receiver.stats.media_backlog_bytes, 0);
    });
}

#[test]
fn feedback_is_periodic_without_media_progress() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        for _ in 0..2 {
            sender.last_feedback_sent = Instant::now() - FEEDBACK_INTERVAL;
            sender.tick().await.unwrap();
            let mut packet = read_packet(&receiver).await;
            receiver.ingest(&mut packet).await.unwrap();
        }
        assert_eq!(sender.stats.received_media_fragments, 0);
    });
}

#[test]
fn feedback_reports_window_loss_and_receiver_rate() {
    futures_lite::future::block_on(async {
        let (mut reporter, mut sender) = pair(&Chacha20Psk::new([42; 32])).await;
        for (received_datagrams, highest, media_bytes, feedback_time_ms) in
            [(1, Some(0), 100_000, 100), (2, Some(2), 150_000, 200)]
        {
            reporter
                .send_datagram(&Datagram::Feedback {
                    received_frames: 0,
                    received_bytes: 0,
                    received_media_fragments: media_bytes / CHUNK as u64,
                    received_media_fragment_bytes: media_bytes,
                    media_backlog_bytes: 0,
                    feedback_time_ms,
                    expired_frames: 0,
                    received_datagrams,
                    highest_received_sequence: highest,
                })
                .await
                .unwrap();
            let mut packet = read_packet(&sender).await;
            sender.ingest(&mut packet).await.unwrap();
        }
        let stats = sender.stats();
        assert_eq!(stats.peer_media_receive_rate_bps, Some(4_000_000));
        assert_eq!(stats.peer_window_lost_datagrams, 1);
    });
}

#[test]
fn feedback_sequence_echo_measures_send_to_feedback_delay() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        sender
            .send_datagram(&Datagram::Ack {
                channel: ReliableChannel::Control,
                id: 0,
            })
            .await
            .unwrap();
        let mut packet = read_packet(&receiver).await;
        receiver.ingest(&mut packet).await.unwrap();
        receiver
            .send_datagram(&Datagram::Feedback {
                received_frames: 0,
                received_bytes: 0,
                received_media_fragments: 0,
                received_media_fragment_bytes: 0,
                media_backlog_bytes: 0,
                feedback_time_ms: 100,
                expired_frames: 0,
                received_datagrams: 1,
                highest_received_sequence: Some(0),
            })
            .await
            .unwrap();
        let mut feedback = read_packet(&sender).await;
        sender.ingest(&mut feedback).await.unwrap();
        assert!(sender.stats().peer_feedback_round_trip_ms.is_some());
    });
}

#[test]
fn audio_completes_between_video_fragments_without_corrupting_either_track() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        let video = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 100,
            keyframe: true,
            data: vec![7; 2500].into(),
        };
        let audio = crate::protocol::MediaPacket {
            track: crate::protocol::Track::SystemAudio,
            timestamp_us: 120,
            keyframe: false,
            data: vec![9; 3840].into(),
        };
        let mut calls = 0;
        sender
            .send_media_scheduled(
                &video,
                20000,
                |_| Ok(false),
                || {
                    calls += 1;
                    Ok((calls == 2).then(|| audio.clone()))
                },
            )
            .await
            .unwrap();
        let Some(Event::Media(bytes)) = receiver.poll(Duration::from_secs(1)).await.unwrap() else {
            panic!("audio must complete before the video frame");
        };
        assert_eq!(decode_media(bytes).unwrap(), audio);
        let Some(Event::Media(bytes)) = receiver.poll(Duration::from_secs(1)).await.unwrap() else {
            panic!("video must still reassemble after interleaved audio");
        };
        assert_eq!(decode_media(bytes).unwrap(), video);
        assert_eq!(sender.stats().sent_media_fragments, 7);
    });
}
#[test]
fn paced_media_dispatches_controls_before_frame_completion() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        receiver
            .send_control(Bytes::from_static(b"input"))
            .await
            .unwrap();
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![0; 2500].into(),
        };
        let mut deliveries = 0;
        sender
            .send_media_with_controls(&packet, 1000, |bytes| {
                assert_eq!(bytes, b"input");
                // At least one media fragment remains unsent at dispatch time.
                deliveries += 1;
                Ok(true)
            })
            .await
            .unwrap();
        assert_eq!(deliveries, 1);
        assert!(
            sender
                .events
                .iter()
                .all(|event| !matches!(event, Event::Control(_)))
        );
        assert_eq!(sender.queued_bytes, 0);
    });
}
#[test]
fn media_control_dispatch_preserves_reliable_barriers_and_byte_budget() {
    futures_lite::future::block_on(async {
        let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
        sender
            .events
            .push_back(Event::Control(Bytes::from_static(b"privacy")));
        sender
            .events
            .push_back(Event::Control(Bytes::from_static(b"input")));
        sender.queued_bytes = 12;
        sender
            .dispatch_controls(&mut |bytes| {
                assert_eq!(bytes, b"privacy");
                Ok(false)
            })
            .unwrap();
        assert_eq!(sender.events.len(), 2);
        assert_eq!(sender.queued_bytes, 12);
        sender.dispatch_controls(&mut |_| Ok(true)).unwrap();
        assert!(sender.events.is_empty());
        assert_eq!(sender.queued_bytes, 0);
    });
}
#[test]
fn timing_exchange_recovers_offset_without_periodic_feedback_wait() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        sender.send.state().timing.origin = Instant::now() - Duration::from_millis(300);
        receiver.send.state().timing.origin = Instant::now() - Duration::from_secs(1);
        sender.tick().await.unwrap();
        let mut probe = read_packet(&receiver).await;
        assert!(probe.len() < 100);
        receiver.ingest(&mut probe).await.unwrap();
        let mut reply = read_packet(&sender).await;
        assert!(reply.len() < 100);
        sender.ingest(&mut reply).await.unwrap();
        let stats = sender.stats().timing;
        assert!(stats.rtt_us.is_some());
        assert!(stats.peer_clock_offset_us.unwrap() > 600_000);
        assert_eq!(stats.sent_datagrams, 1);
        assert_eq!(stats.sent_udp_bytes, probe.len() as u64);
        let captured = receiver.send.view().timing.now().saturating_sub(10_000);
        let (age, uncertainty) = sender.peer_timestamp_age(captured).unwrap();
        assert!(age.abs_diff(10_000) <= uncertainty + 1000);
    });
}

#[test]
fn media_ack_releases_real_window_and_rtt_drives_controller() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        sender
            .enable_gcc(GccConfig {
                min_bitrate_bps: 64_000,
                initial_bitrate_bps: 10_000_000,
                max_bitrate_bps: 20_000_000,
            })
            .unwrap();
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: Bytes::from(vec![1; 20_000]),
        };
        let media = EncodedMedia::new(&packet).unwrap();
        let mut fragments = 0;
        while sender.send.state().media_can_send() {
            assert!(sender.send.state().media_can_send());
            send_media_fragment(&sender.socket, &mut sender.send, &media, 0, fragments)
                .await
                .unwrap();
            let mut fragment = read_packet(&receiver).await;
            receiver.ingest(&mut fragment).await.unwrap();
            fragments += 1;
            assert!(fragments < media.count());
        }
        assert!(!sender.send.state().media_can_send());
        assert!(sender.stats().media_in_flight_bytes > 10_000);
        receiver.send.state().received_media.last_ack = 0;
        // Make the normal batching deadline due without sleeping in the test.
        receiver.send.state().timing.origin = Instant::now() - Duration::from_millis(10);
        receiver.send.state().received_media.largest_at = 10_000;
        receiver.tick().await.unwrap();
        let mut ack = read_packet(&sender).await;
        sender.ingest(&mut ack).await.unwrap();
        assert_eq!(sender.stats().media_in_flight_bytes, 0);
        assert_eq!(
            sender.stats().acknowledged_media_datagrams,
            fragments as u64
        );
        assert!(sender.send.state().media_can_send());
        assert_eq!(receiver.stats().sent_media_ack_datagrams, 1);
    });
}

#[test]
fn media_fragments_match_postcard_without_copying_the_frame() {
    use crate::protocol::{MediaPacket, Track};
    futures_lite::future::block_on(async {
        let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
        let keys = Chacha20Psk::new([42; 32]).derive([1; 32], [2; 32]).unwrap();
        // Pair uses these same fixed nonces.
        for track in [Track::Video, Track::SystemAudio, Track::Microphone] {
            for size in [0, 1, 980, 999, 1000, 1001, 64000, 256001] {
                let packet = MediaPacket {
                    track,
                    timestamp_us: u64::MAX,
                    keyframe: true,
                    data: vec![37; size].into(),
                };
                let encoded = encode(&packet).unwrap();
                let media = EncodedMedia::new(&packet).unwrap();
                assert_eq!(media.len(), encoded.len());
                for (index, expected) in encoded.chunks(CHUNK).enumerate() {
                    let (header, payload) = media.fragment(index);
                    assert_eq!(header, &expected[..header.len()]);
                    assert_eq!(payload, &expected[header.len()..]);
                    if !payload.is_empty() {
                        assert_eq!(
                            payload.as_ptr(),
                            packet.data
                                [index.saturating_mul(CHUNK).saturating_sub(media.header_len)..]
                                .as_ptr()
                        );
                    }
                    let mut datagram = sender.send.prepare_media(&media, 300, index).unwrap();
                    let sequence = u64::from_be_bytes(datagram[20..28].try_into().unwrap());
                    let length = keys
                        .client_to_server
                        .open(sequence, &mut datagram, HEADER)
                        .unwrap();
                    let expected = encode(&Datagram::Media {
                        id: 300,
                        index: index as u32,
                        count: media.count() as u32,
                        total: media.len() as u32,
                        data: expected,
                    })
                    .unwrap();
                    assert_eq!(&datagram[HEADER..length], expected.as_ref());
                    sender.send.recycle(datagram, true);
                }
            }
        }
    });
}

#[test]
fn overlapping_sends_reuse_all_retained_buffers() {
    futures_lite::future::block_on(async {
        let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
        let mut pointers = Vec::new();
        for round in 0..4 {
            let a = sender
                .send
                .prepare(&Datagram::Ack {
                    channel: ReliableChannel::Control,
                    id: 1,
                })
                .unwrap();
            let b = sender
                .send
                .prepare(&Datagram::Ack {
                    channel: ReliableChannel::Control,
                    id: 2,
                })
                .unwrap();
            let c = sender
                .send
                .prepare(&Datagram::Ack {
                    channel: ReliableChannel::Control,
                    id: 3,
                })
                .unwrap();
            let mut current = vec![
                a.as_ptr() as usize,
                b.as_ptr() as usize,
                c.as_ptr() as usize,
            ];
            current.sort_unstable();
            if round == 0 {
                pointers = current;
            } else {
                assert_eq!(current, pointers);
            }
            sender.send.recycle(b, true);
            sender.send.recycle(a, true);
            sender.send.recycle(c, true);
        }
    });
}

#[test]
fn gcc_ack_ranges_and_arrivals_are_bounded_and_roundtrip() {
    for count in [0, 1, 32] {
        let old: Vec<_> = (0..count)
            .map(|i| AckRange {
                first: i * 3,
                last: i * 3 + 1,
            })
            .collect();
        let ranges = old.iter().copied().collect();
        let encoded = encode(&Datagram::MediaAck {
            ranges,
            delay_us: 123,
            arrivals: Default::default(),
        })
        .unwrap();
        // Postcard's enum variant index followed by the old Vec field layout.
        let old_wire =
            postcard::to_allocvec(&(6u32, &old, 123u64, Vec::<crate::flight::Arrival>::new()))
                .unwrap();
        assert_eq!(&encoded[..], &old_wire);
        let Datagram::MediaAck {
            ranges,
            delay_us,
            arrivals,
        } = decode(&old_wire).unwrap()
        else {
            panic!("ACK expected");
        };
        assert_eq!(ranges.len(), count as usize);
        assert_eq!(delay_us, 123);
        assert!(arrivals.is_empty());
        assert!(
            ranges
                .iter()
                .zip(old)
                .all(|(a, b)| a.first == b.first && a.last == b.last)
        );
    }
    let oversized: Vec<_> = (0..33).map(|i| AckRange { first: i, last: i }).collect();
    let wire =
        postcard::to_allocvec(&(6u32, oversized, 0u64, Vec::<crate::flight::Arrival>::new()))
            .unwrap();
    assert!(decode::<Datagram<'_>>(&wire).is_err());
}
#[test]
fn fragment_bitmap_handles_inline_and_heap_boundaries() {
    for count in [1usize, 64, 65, 256, 257, MAX_FRAME.div_ceil(CHUNK)] {
        let mut map = FragmentMap::new(count);
        for index in 0..count {
            assert!(!map.contains(index));
            map.insert(index);
        }
        for index in 0..count {
            assert!(map.contains(index));
        }
    }
}

#[test]
fn owned_transport_remains_send() {
    fn assert_send<T: Send>() {}
    assert_send::<Transport<Chacha20Psk, rat_backend::io::AsyncNetUdpSocket>>();
}

#[test]
fn postcard_wire_vectors_and_decode_validation() {
    use crate::protocol::InputEvent;
    // Postcard enum index followed by unsigned LEB128.
    assert_eq!(
        encode(&Datagram::Ack {
            channel: ReliableChannel::Control,
            id: 300
        })
        .unwrap()
        .as_ref(),
        [1, 0, 0xac, 2]
    );
    assert!(matches!(
        decode::<Datagram>(&[1, 0, 0xac, 2]).unwrap(),
        Datagram::Ack {
            channel: ReliableChannel::Control,
            id: 300
        }
    ));
    // Signed integers use ZigZag before varint encoding.
    let wheel = InputEvent::MouseWheel {
        horizontal: -1,
        vertical: 1,
    };
    assert_eq!(encode(&wheel).unwrap().as_ref(), [4, 1, 2]);
    assert!(matches!(
        decode::<InputEvent>(&[4, 1, 2]).unwrap(),
        InputEvent::MouseWheel {
            horizontal: -1,
            vertical: 1
        }
    ));
    assert!(decode::<Datagram>(&[1, 0xac]).is_err());
    assert!(decode::<Datagram>(&[1, 0xac, 2, 0]).is_err());
    assert!(decode::<Datagram>(&[0xff; 16]).is_err());
    // A claimed collection length without its payload must fail.
    assert!(decode::<Vec<u8>>(&[0xff, 0xff, 0xff, 0xff, 0x0f]).is_err());
}

#[test]
fn postcard_frame_budget_is_enforced() {
    let oversized = vec![0u8; MAX_FRAME + 1];
    assert!(encode(&oversized).is_err());
    assert!(decode::<Vec<u8>>(&oversized).is_err());
}
#[test]
fn media_wire_format_and_shared_decode_storage() {
    use crate::protocol::{MediaPacket, Track};
    let packet = MediaPacket {
        track: Track::Video,
        timestamp_us: 7,
        keyframe: true,
        data: Bytes::from_static(&[1, 2, 3]),
    };
    let encoded = encode(&packet).unwrap();
    // Identical to the previous Vec<u8> Postcard representation.
    assert_eq!(encoded.as_ref(), [0, 7, 1, 3, 1, 2, 3]);
    let expected_pointer = encoded[4..].as_ptr();
    let decoded = decode_media(encoded).unwrap();
    assert_eq!(decoded.data.as_ptr(), expected_pointer);
    assert_eq!(decoded, packet);
    let encoded = encode(&Datagram::Media {
        id: 1,
        index: 0,
        count: 1,
        total: 3,
        data: &packet.data,
    })
    .unwrap();
    assert_eq!(encoded.as_ref(), [2, 1, 0, 1, 3, 3, 1, 2, 3]);
    let mut trailing = encoded.to_vec();
    trailing.push(0);
    assert!(decode::<Datagram>(&trailing).is_err());
}

#[test]
fn successful_io_reuses_packet_buffers() {
    async fn check<S: Security>(security: &S) {
        let (mut a, mut b) = pair(security).await;
        let send_pointer = a.send.view().buffer.as_ptr();
        for _ in 0..2 {
            a.send_control(Bytes::from_static(b"reuse")).await.unwrap();
            assert_eq!(a.send.view().buffer.as_ptr(), send_pointer);
            assert!(matches!(b.poll(Duration::from_secs(1)).await.unwrap(),
                Some(Event::Control(bytes)) if bytes.as_ref() == b"reuse"));
            let ack = read_packet(&a).await;
            a.receive_test(&ack).await.unwrap();
        }
    }
    futures_lite::future::block_on(async {
        check(&Chacha20Psk::new([42; 32])).await;
    });
}

#[test]
fn shared_sender_recycles_buffers_and_direct_delivery_avoids_control_staging() {
    futures_lite::future::block_on(async {
        let (a, b) = pair(&Chacha20Psk::new([42; 32])).await;
        let (mut a, mut tx) = a.share_transmit();
        let (mut b, _) = b.share_transmit();
        let pointer = tx.view().buffer.as_ptr();
        let value = encode(&crate::protocol::WireMessage::Ready).unwrap();
        for _ in 0..4 {
            tx.state().enqueue(value.clone()).unwrap();
            send_retry(&a.socket, &mut tx).await.unwrap();
            assert_eq!(pointer, tx.view().buffer.as_ptr());
            let mut packet = read_packet(&b).await;
            b.ingest(&mut packet).await.unwrap();
            assert!(b.events.is_empty());
            assert_eq!(b.queued_bytes, 0);
            assert!(matches!(
                b.pop_direct(),
                Some(crate::protocol::WireMessage::Ready)
            ));
            let mut ack = read_packet(&a).await;
            a.ingest(&mut ack).await.unwrap();
            assert!(a.idle());
        }
        shared_media_reuse(a, b, tx, pointer).await;
    });
}
async fn shared_media_reuse<S: Security>(
    a: Transport<S, rat_backend::io::AsyncNetUdpSocket, SharedSend<S::Cipher>>,
    mut b: Transport<S, rat_backend::io::AsyncNetUdpSocket, SharedSend<S::Cipher>>,
    mut tx: SharedSend<S::Cipher>,
    pointer: *const u8,
) {
    let data = encode(&crate::protocol::MediaPacket {
        track: crate::protocol::Track::Video,
        timestamp_us: 0,
        keyframe: true,
        data: Bytes::from_static(b"frame"),
    })
    .unwrap();
    for id in 0..4 {
        send_packet(
            &a.socket,
            &mut tx,
            &Datagram::Media {
                id,
                index: 0,
                count: 1,
                total: data.len() as u32,
                data: &data,
            },
        )
        .await
        .unwrap();
        assert_eq!(pointer, tx.view().buffer.as_ptr());
        let mut packet = read_packet(&b).await;
        b.ingest(&mut packet).await.unwrap();
        assert!(b.events.is_empty());
        assert!(matches!(
            b.pop_direct(),
            Some(crate::protocol::WireMessage::Data(
                crate::protocol::Message::Media(_)
            ))
        ));
    }
}

async fn pair<S: Security>(
    security: &S,
) -> (
    Transport<S, rat_backend::io::AsyncNetUdpSocket>,
    Transport<S, rat_backend::io::AsyncNetUdpSocket>,
) {
    let a = rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let b = rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    a.connect(b.local_addr().unwrap()).await.unwrap();
    b.connect(a.local_addr().unwrap()).await.unwrap();
    (
        Transport::new(a, security, [1; 32], [2; 32], true).unwrap(),
        Transport::new(b, security, [1; 32], [2; 32], false).unwrap(),
    )
}
async fn read_packet<S: Security, T: SendAccess<S::Cipher>>(
    receiver: &Transport<S, rat_backend::io::AsyncNetUdpSocket, T>,
) -> Vec<u8> {
    let BufResult(result, mut bytes) = rat_backend::io::AsyncNetTimer::timeout(
        Duration::from_secs(1),
        UdpSocket::recv(&receiver.socket, vec![0; MTU + 1]),
    )
    .await
    .unwrap();
    bytes.truncate(result.unwrap());
    bytes
}
#[test]
fn authentication_tamper_replay_and_direction_separation() {
    futures_lite::future::block_on(async {
        check(&Chacha20Psk::new([42; 32]), false).await;
    });
    async fn check<S: Security>(security: &S, visible: bool) {
        let (mut a, mut b) = pair(security).await;
        a.send_datagram(&Datagram::Reliable {
            channel: ReliableChannel::Control,
            id: 0,
            data: b"secret",
        })
        .await
        .unwrap();
        let valid = read_packet(&b).await;
        assert_eq!(valid.windows(6).any(|bytes| bytes == b"secret"), visible);
        let mut tampered = valid.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(matches!(
            b.receive_test(&tampered).await,
            Err(Error::Authentication)
        ));
        assert!(matches!(
            a.receive_test(&valid).await,
            Err(Error::Authentication)
        ));
        b.receive_test(&valid).await.unwrap();
        assert!(b.receive_test(&valid).await.is_err());
        assert!(
            matches!(b.events.pop_front(), Some(Event::Control(bytes)) if bytes.as_ref() == b"secret")
        );
        assert!(b.events.is_empty());
    }
}
#[test]
fn reliable_window_recovers_hole_and_lost_ack_in_order() {
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        a.send_control(Bytes::from_static(b"first")).await.unwrap();
        a.send_control(Bytes::from_static(b"second")).await.unwrap();
        let _lost_first = read_packet(&b).await;
        let second = read_packet(&b).await;
        b.receive_test(&second).await.unwrap();
        assert!(b.events.is_empty());
        assert_eq!(b.control_reorder[0].len(), 1);
        a.receive_test(&read_packet(&a).await).await.unwrap();
        assert_eq!(a.send.view().pending.len(), 1);
        a.send.state().pending.front_mut().unwrap().last_sent = Some(Instant::now() - RETRY);
        a.tick().await.unwrap();
        b.receive_test(&read_packet(&b).await).await.unwrap();
        let _lost_ack = read_packet(&a).await;
        a.send.state().pending.front_mut().unwrap().last_sent =
            Some(Instant::now() - Duration::from_secs(1));
        a.tick().await.unwrap();
        b.receive_test(&read_packet(&b).await).await.unwrap();
        a.receive_test(&read_packet(&a).await).await.unwrap();
        assert!(a.idle());
        assert_eq!(a.stats().retransmissions, 2);
        assert!(matches!(b.pop_event(), Some(Event::Control(bytes)) if bytes.as_ref() == b"first"));
        assert!(
            matches!(b.pop_event(), Some(Event::Control(bytes)) if bytes.as_ref() == b"second")
        );
        assert!(b.events.is_empty());
    });
}
#[test]
fn nack_repairs_authenticated_media_with_fresh_sequence() {
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![42; 2200].into(),
        };
        let mut media = EncodedMedia::new(&packet).unwrap();
        let id = a.send.state().reserve_protected(&mut media).unwrap();
        for i in 0..media.count() {
            send_media_fragment(&a.socket, &mut a.send, &media, id, i)
                .await
                .unwrap();
            let bytes = read_packet(&b).await;
            if i != 1 {
                b.receive_test(&bytes).await.unwrap();
            }
        }
        b.send_datagram(&Datagram::MediaNack {
            track: packet.track,
            frame: id,
            missing: vec![1],
            remaining_ms: 120,
        })
        .await
        .unwrap();
        a.receive_test(&read_packet(&a).await).await.unwrap();
        a.tick().await.unwrap();
        b.receive_test(&read_packet(&b).await).await.unwrap();
        let recovered = decode_media(b.pop_recovered().unwrap()).unwrap();
        assert_eq!(recovered.data, packet.data);
        assert_eq!(a.stats().retransmissions, 1);
        assert_eq!(b.recovery.bytes, 0);
    });
}
#[test]
fn media_reorders_fragments_expires_loss_and_bounds_allocation() {
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        let data = vec![23; 2501];
        let mut packets = Vec::new();
        for index in 0..3 {
            a.send_datagram(&Datagram::Media {
                id: 1,
                index,
                count: 3,
                total: data.len() as u32,
                data: &data[index as usize * CHUNK..((index as usize + 1) * CHUNK).min(data.len())],
            })
            .await
            .unwrap();
            packets.push(read_packet(&b).await);
        }
        b.receive_test(&packets[2]).await.unwrap();
        let pointer = b.assemblies[&1].data.as_ptr();
        assert!(b.receive_test(&packets[2]).await.is_err());
        b.receive_media(1, 2, 3, data.len() as u32, &data[2000..])
            .unwrap();
        assert_eq!(b.assemblies[&1].received, 1);
        for packet in packets[..2].iter().rev() {
            b.receive_test(packet).await.unwrap();
        }
        let Some(Event::Media(bytes)) = b.events.pop_front() else {
            panic!("missing media");
        };
        assert_eq!(bytes.as_ptr(), pointer); // freeze keeps the reassembly allocation.
        assert_eq!(bytes, data);
        assert_eq!(b.memory_used, 0);
        b.receive_media(2, 0, 2, 2000, &[0; CHUNK]).unwrap();
        b.assemblies.get_mut(&2).unwrap().created = Instant::now() - FRAME_TTL;
        b.tick().await.unwrap();
        assert_eq!(b.memory_used, 0);
        assert_eq!(b.stats.expired_frames, 1);
        assert!(b.receive_media(3, 0, u32::MAX, u32::MAX, &[]).is_err());
        assert!(b.assemblies.is_empty());
        for id in 10..30 {
            b.receive_media(id, 0, 2, 2000, &[0; CHUNK]).unwrap();
        }
        assert_eq!(b.assemblies.len(), MAX_ASSEMBLIES);
    });
}
#[test]
fn configured_reassembly_timeout_retains_and_completes_delayed_frame() {
    futures_lite::future::block_on(async {
        let (_, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        let config = StreamConfig {
            reassembly_timeout_ms: 500,
            ..Default::default()
        };
        config.validate().unwrap();
        config.apply(&mut b);
        b.receive_media(1, 0, 2, 2000, &[1; CHUNK]).unwrap();
        b.assemblies.get_mut(&1).unwrap().created = Instant::now() - Duration::from_millis(200);
        b.tick().await.unwrap();
        assert_eq!(b.stats.expired_frames, 0);
        b.receive_media(1, 1, 2, 2000, &[2; CHUNK]).unwrap();
        assert_eq!(b.stats.received_media_frames, 1);
        assert_eq!(b.memory_used, 0);
        b.receive_media(2, 0, 2, 2000, &[1; CHUNK]).unwrap();
        b.assemblies.get_mut(&2).unwrap().created = Instant::now() - Duration::from_millis(501);
        b.tick().await.unwrap();
        assert_eq!(b.stats.expired_frames, 1);
        assert_eq!(b.memory_used, 0);
    });
}
#[test]
fn protected_wire_loss_reorder_ack_and_keyframe_recovery() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        StreamConfig {
            fec_group_size: 8,
            fec_parity_shards: 1,
            ..Default::default()
        }
        .apply(&mut sender);
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 1,
            keyframe: true,
            data: vec![77; 8500].into(),
        };
        let mut media = EncodedMedia::new(&packet).unwrap();
        let id = sender.send.state().reserve_protected(&mut media).unwrap();
        let mut packets = Vec::new();
        for i in 0..media.count() {
            send_media_fragment(&sender.socket, &mut sender.send, &media, id, i)
                .await
                .unwrap();
            packets.push(read_packet(&receiver).await);
        }
        // One lost shard per group, parity arriving before data, authenticated replay protection.
        for (i, bytes) in packets.into_iter().enumerate().rev() {
            if i == 0 || i == 9 {
                continue;
            }
            receiver.receive_test(&bytes).await.unwrap();
        }
        let Some(Event::Media(bytes)) = receiver.pop_event() else {
            panic!("FEC frame missing")
        };
        assert_eq!(decode_media(bytes).unwrap(), packet);
        assert_eq!(receiver.stats().fec_recovered_fragments, 2);
        assert_eq!(sender.stats().sent_fec_datagrams, 2);
        assert_eq!(receiver.recovery.bytes, 0);
        assert_eq!(receiver.stats().received_media_fragments, 7);
    });
}
#[test]
fn rs_wire_recovers_two_losses_and_short_tail_with_parity_loss() {
    futures_lite::future::block_on(async {
        let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
        StreamConfig {
            fec_group_size: 8,
            fec_parity_shards: 2,
            ..Default::default()
        }
        .apply(&mut sender);
        let packet = crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![57; 8500].into(),
        };
        let mut media = EncodedMedia::new(&packet).unwrap();
        let id = sender.send.state().reserve_protected(&mut media).unwrap();
        let mut packets = Vec::new();
        for i in 0..media.count() {
            send_media_fragment(&sender.socket, &mut sender.send, &media, id, i)
                .await
                .unwrap();
            packets.push(read_packet(&receiver).await);
        }
        // First group loses two data shards; tail group loses data and one repair.
        for (i, bytes) in packets.into_iter().enumerate().rev() {
            if [0, 1, 10, 11].contains(&i) {
                continue;
            }
            receiver.receive_test(&bytes).await.unwrap();
        }
        let Some(Event::Media(bytes)) = receiver.pop_event() else {
            panic!("RS frame missing");
        };
        assert_eq!(decode_media(bytes).unwrap(), packet);
        assert_eq!(receiver.recovery.bytes, 0);
        assert!(receiver.stats().fec_recovered_fragments >= 3);
    });
}
#[test]
#[ignore = "manual local transport performance comparison"]
fn local_transport_performance_comparison() {
    futures_lite::future::block_on(async {
        for group in [255, 0, 8, 0, 8, 255] {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            let config = StreamConfig {
                fec_group_size: if group == 255 { 0 } else { group },
                ..Default::default()
            };
            config.apply(&mut sender);
            let packet = crate::protocol::MediaPacket {
                track: crate::protocol::Track::Video,
                timestamp_us: 0,
                keyframe: true,
                data: vec![42; 64_000].into(),
            };
            let start = Instant::now();
            for _ in 0..120 {
                let mut media = EncodedMedia::new(&packet).unwrap();
                let id = if group == 255 {
                    sender.send.state().reserve_media(media.len()).unwrap()
                } else {
                    sender.send.state().reserve_protected(&mut media).unwrap()
                };
                for i in 0..media.count() {
                    send_media_fragment(&sender.socket, &mut sender.send, &media, id, i)
                        .await
                        .unwrap();
                    receiver
                        .receive_test(&read_packet(&receiver).await)
                        .await
                        .unwrap();
                }
                let Some(Event::Media(bytes)) = receiver.pop_event() else {
                    panic!("missing frame")
                };
                assert_eq!(decode_media(bytes).unwrap(), packet);
            }
            eprintln!(
                "LOCAL group={group} frames=120 payload=64000 elapsed_ms={:.3} parity={} expired={} rejected={}",
                start.elapsed().as_secs_f64() * 1000.0,
                sender.stats().sent_fec_datagrams,
                receiver.stats().expired_frames,
                receiver.stats().rejected_datagrams
            );
        }
    });
}
#[test]
fn wrong_psk_cannot_authenticate() {
    futures_lite::future::block_on(async {
        check(&Chacha20Psk::new([42; 32]), &Chacha20Psk::new([43; 32])).await;
    });
    async fn check<S: Security>(security: &S, other_security: &S) {
        let (mut a, mut b) = pair(security).await;
        let other = Transport::new(
            rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap(),
            other_security,
            [1; 32],
            [2; 32],
            false,
        )
        .unwrap();
        b.rx = other.rx;
        a.send_datagram(&Datagram::Ack {
            channel: ReliableChannel::Control,
            id: 0,
        })
        .await
        .unwrap();
        assert!(b.receive_test(&read_packet(&b).await).await.is_err());
        assert!(b.max_received.is_none());
    }
}

fn take_control<S: Security, U: UdpSocket, T: SendAccess<S::Cipher>>(
    b: &mut Transport<S, U, T>,
    direct: bool,
) -> Option<Bytes> {
    if direct {
        b.pop_direct().map(|wire| encode(&wire).unwrap())
    } else {
        match b.pop_event() {
            Some(Event::Control(bytes)) => Some(bytes),
            _ => None,
        }
    }
}

#[test]
fn usb_hole_does_not_block_input_and_usb_stays_ordered_in_both_delivery_modes() {
    use crate::protocol::{InputEvent, Message, WireMessage};
    futures_lite::future::block_on(async {
        for direct in [false, true] {
            let (mut a, b) = pair(&Chacha20Psk::new([42; 32])).await;
            let (mut b, _shared_sender) = b.share_transmit();
            if !direct {
                b.direct = None;
            }
            let usb = usb_chunk();
            let input = encode(&WireMessage::Data(Message::Input(InputEvent::ReleaseAll))).unwrap();
            // Drop USB id 0, deliver USB id 1 followed by input id 0.
            for (channel, id, data) in [
                (ReliableChannel::Usb, 0, &usb),
                (ReliableChannel::Usb, 1, &usb),
                (ReliableChannel::Control, 0, &input),
            ] {
                a.send_datagram(&Datagram::Reliable { channel, id, data })
                    .await
                    .unwrap();
                let packet = read_packet(&b).await;
                if channel == ReliableChannel::Usb && id == 0 {
                    continue;
                }
                b.receive_test(&packet).await.unwrap();
            }
            assert_eq!(take_control(&mut b, direct), Some(input));
            assert_eq!(b.expected_reliable, [1, 0]);
            assert_eq!(b.control_reorder[1].len(), 1);
            assert!(take_control(&mut b, direct).is_none());
            // Retry id 0 with a fresh authenticated packet sequence, then drain id 1.
            a.send_datagram(&Datagram::Reliable {
                channel: ReliableChannel::Usb,
                id: 0,
                data: &usb,
            })
            .await
            .unwrap();
            b.receive_test(&read_packet(&b).await).await.unwrap();
            assert_eq!(take_control(&mut b, direct), Some(usb.clone()));
            b.drain_controls().unwrap();
            assert_eq!(take_control(&mut b, direct), Some(usb));
            assert_eq!(b.expected_reliable, [1, 2]);
        }
    });
}

#[test]
fn control_hole_does_not_block_usb_and_message_acks_are_channel_scoped() {
    use crate::protocol::{Message, WireMessage};
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        let control = encode(&WireMessage::Data(Message::Ping(7))).unwrap();
        a.send.enqueue(control.clone()).unwrap();
        a.send.enqueue(control).unwrap();
        a.send.enqueue(usb_chunk()).unwrap();
        assert_eq!(a.send.next_reliable, [2, 1]);
        send_retry(&a.socket, &mut a.send).await.unwrap();
        // First control packet is lost; USB id 0 must still be delivered.
        let _lost_control = read_packet(&b).await;
        for _ in 0..2 {
            b.receive_test(&read_packet(&b).await).await.unwrap();
        }
        assert_eq!(take_control(&mut b, false), Some(usb_chunk()));
        assert_eq!(b.expected_reliable, [0, 1]);
        assert_eq!(b.control_reorder[0].len(), 1);
        for _ in 0..2 {
            a.receive_test(&read_packet(&a).await).await.unwrap();
        }
        assert_eq!(a.send.pending.len(), 1);
        assert_eq!(
            (a.send.pending[0].channel, a.send.pending[0].id),
            (ReliableChannel::Control, 0)
        );
        assert!(a.send.reliable_rtt[0].is_some());
        assert!(a.send.reliable_rtt[1].is_some());
    });
}

#[test]
fn usb_window_and_queue_reservations_leave_control_progress() {
    use crate::protocol::{Message, WireMessage};
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        let usb = usb_chunk();
        for _ in 0..28 {
            a.send.enqueue(usb.clone()).unwrap();
        }
        assert!(a.send.enqueue(usb.clone()).is_err());
        let control = encode(&WireMessage::Data(Message::Ping(9))).unwrap();
        for _ in 0..36 {
            a.send.enqueue(control.clone()).unwrap();
        }
        assert_eq!(a.send.pending.len(), MAX_QUEUE);
        assert!(a.send.enqueue(control.clone()).is_err());
        // USB has occupied the sender for longer than the control receive window.
        // Its outstanding id 0 must not stop control id 31 from being selected.
        for pending in &mut a.send.pending {
            pending.last_sent = Some(Instant::now());
        }
        let eligible = a
            .send
            .pending
            .iter_mut()
            .find(|p| p.channel == ReliableChannel::Control && p.id == 31)
            .unwrap();
        eligible.last_sent = None;
        assert_eq!(a.send.retry().unwrap().unwrap().0, 31);
        assert!(a.send.retry().unwrap().is_none()); // control id 32 is outside its own window.
        // Fill USB receive slots. The next USB packet is backpressured without
        // message or range ACK; a control message still has reserved capacity.
        for id in 0..29 {
            a.send_datagram(&Datagram::Reliable {
                channel: ReliableChannel::Usb,
                id,
                data: &usb,
            })
            .await
            .unwrap();
            b.receive_test(&read_packet(&b).await).await.unwrap();
        }
        assert_eq!(b.events.len(), 28);
        assert_eq!(b.expected_reliable[1], 28);
        assert_eq!(b.send.received_media.ranges.last().unwrap().last, 27);
        a.send_datagram(&Datagram::Reliable {
            channel: ReliableChannel::Control,
            id: 0,
            data: &control,
        })
        .await
        .unwrap();
        b.receive_test(&read_packet(&b).await).await.unwrap();
        assert_eq!(b.expected_reliable[0], 1);
        assert_eq!(b.events.len(), 29);
        assert!(matches!(b.events.back(), Some(Event::Control(bytes)) if bytes == &control));
    });
}

#[test]
fn callback_ordering_barriers_apply_only_to_their_channel() {
    use crate::protocol::{InputEvent, Message, WireMessage};
    futures_lite::future::block_on(async {
        let (_, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        let control = encode(&WireMessage::Data(Message::Ping(1))).unwrap();
        let input = encode(&WireMessage::Data(Message::Input(InputEvent::ReleaseAll))).unwrap();
        let usb = usb_chunk();
        for bytes in [&control, &input, &usb] {
            b.queued_bytes += bytes.len();
            b.events.push_back(Event::Control(bytes.clone()));
        }
        let mut delivered = Vec::new();
        b.dispatch_controls(&mut |bytes| {
            if bytes == control.as_ref() {
                return Ok(false);
            }
            delivered.push(Bytes::copy_from_slice(bytes));
            Ok(true)
        })
        .unwrap();
        assert_eq!(delivered, vec![usb]);
        assert_eq!(b.events.len(), 2); // input cannot pass the control barrier.
        delivered.clear();
        b.dispatch_controls(&mut |bytes| {
            delivered.push(Bytes::copy_from_slice(bytes));
            Ok(true)
        })
        .unwrap();
        assert_eq!(delivered, vec![control, input]);
        assert_eq!(b.queued_bytes, 0);
    });
}

#[test]
fn reliable_channel_layout_and_routing_are_validated() {
    use crate::protocol::{InputEvent, Message, WireMessage};
    let input = encode(&WireMessage::Data(Message::Input(InputEvent::ReleaseAll))).unwrap();
    assert_eq!(crate::scheduling::reliable_class(&input), 1);
    assert_eq!(crate::scheduling::reliable_class(&usb_chunk()), 2);
    assert_eq!(
        encode(&Datagram::Ack {
            channel: ReliableChannel::Usb,
            id: 300
        })
        .unwrap()
        .as_ref(),
        [1, 1, 0xac, 2]
    );
    assert!(decode::<Datagram>(&[1, 2, 0]).is_err()); // unknown channel
    assert!(decode::<Datagram>(&[1, 0xac, 2]).is_err()); // old ACK layout
    futures_lite::future::block_on(async {
        let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
        for (channel, data) in [
            (ReliableChannel::Usb, input),
            (ReliableChannel::Control, usb_chunk()),
        ] {
            a.send_datagram(&Datagram::Reliable {
                channel,
                id: 0,
                data: &data,
            })
            .await
            .unwrap();
            assert!(b.receive_test(&read_packet(&b).await).await.is_err());
        }
        assert_eq!(b.expected_reliable, [0, 0]);
        assert!(b.send.received_media.ranges.is_empty());
        assert!(b.events.is_empty());
    });
}

#[test]
fn reliable_channels_estimate_retry_timeouts_independently() {
    futures_lite::future::block_on(async {
        let (mut a, _) = pair(&Chacha20Psk::new([42; 32])).await;
        a.send.enqueue(Bytes::from_static(b"control")).unwrap();
        a.send.enqueue(usb_chunk()).unwrap();
        a.send.reliable_rtt = [Some((0.01, 0.0)), Some((1.0, 0.0))];
        for pending in &mut a.send.pending {
            pending.last_sent = Some(Instant::now() - Duration::from_millis(100));
            pending.attempts = 1;
        }
        let retry = a.send.retry().unwrap().unwrap();
        assert_eq!(retry.2, ReliableChannel::Control);
        assert!(a.send.retry().unwrap().is_none());
        assert_eq!(a.send.pending[1].attempts, 1);
    });
}

#[test]
fn gcc_adapts_fec_within_negotiated_bounds_and_deadline() {
    futures_lite::future::block_on(async {
        let (mut a, _) = pair(&Chacha20Psk::new([42; 32])).await;
        a.send.fec_group_size = 8;
        a.send.fec_parity_shards = 2;
        a.enable_gcc(GccConfig {
            min_bitrate_bps: 5000,
            initial_bitrate_bps: 1_000_000,
            max_bitrate_bps: 10_000_000,
        })
        .unwrap();
        for (rtt, ttl, group, parity) in [
            (20_000, 150, 0, 0),
            (120_000, 150, 8, 2),
            (20_000, 10, 8, 2),
        ] {
            let gcc = a.send.gcc.as_mut().unwrap();
            let feedback = (0..20)
                .map(|i| rat_gcc::PacketFeedback {
                    sequence: i,
                    send_us: i as i64 * 1000,
                    receive_us: Some(100_000 + i as i64 * 1000),
                    bytes: 1000,
                    prior_unacked: 0,
                    received: true,
                    loss_report: true,
                    audio: false,
                    probe: None,
                    ambiguous: false,
                })
                .collect();
            gcc.feedback(
                &crate::flight::Delivery {
                    bytes: 20_000,
                    rtt: Some(rtt),
                    feedback,
                    lost: false,
                    lost_bytes: 0,
                },
                150_000,
                0,
            );
            gcc.tick(150_000);
            a.send.send_ttl = Duration::from_millis(ttl);
            let mut media = EncodedMedia::new(&crate::protocol::MediaPacket {
                track: crate::protocol::Track::Video,
                timestamp_us: 0,
                keyframe: true,
                data: vec![1; 4000].into(),
            })
            .unwrap();
            a.send.reserve_protected(&mut media).unwrap();
            assert_eq!((media.group, media.parity_shards), (group, parity));
        }
        a.send.fec_group_size = 0;
        a.send.fec_parity_shards = 0;
        let mut media = EncodedMedia::new(&crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: vec![1; 4000].into(),
        })
        .unwrap();
        a.send.reserve_protected(&mut media).unwrap();
        assert_eq!((media.group, media.parity_shards), (0, 0));
    });
}
