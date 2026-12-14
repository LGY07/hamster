#![cfg(feature = "opus")]
use rat_backend::{
    codec::{AudioCodecBackend, AudioDecoder, AudioEncoder, OpusBackend},
    config::AudioCodec,
    protocol::{AudioFormat, MediaPacket, Track},
};

fn format(channels: u8) -> AudioFormat {
    AudioFormat {
        codec: AudioCodec::Opus,
        sample_rate: 48_000,
        channels,
    }
}
fn signal(frames: usize, channels: u8) -> Vec<i16> {
    (0..frames)
        .flat_map(|i| {
            let sample =
                ((i as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin() * 12_000.0) as i16;
            (0..channels).map(move |channel| if channel == 0 { sample } else { -sample })
        })
        .collect()
}
fn pcm(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}
fn packet(track: Track, data: Vec<u8>) -> MediaPacket {
    MediaPacket {
        track,
        timestamp_us: 123,
        keyframe: false,
        data: data.into(),
    }
}
fn channels(count: u8) -> opus::Channels {
    if count == 1 {
        opus::Channels::Mono
    } else {
        opus::Channels::Stereo
    }
}

#[test]
fn all_frame_sizes_and_tracks_interoperate_with_libopus() {
    for count in [1, 2] {
        for track in [Track::SystemAudio, Track::Microphone] {
            for frame_samples in [120, 240, 480, 960, 1920, 2880] {
                let mut encoder = OpusBackend.create_encoder(format(count), track).unwrap();
                let mut decoder = OpusBackend.create_decoder(format(count), track).unwrap();
                let mut reference = opus::Decoder::new(48_000, channels(count)).unwrap();
                let mut reference_encoder =
                    opus::Encoder::new(48_000, channels(count), opus::Application::Audio).unwrap();
                reference_encoder
                    .set_bitrate(opus::Bitrate::Bits(64_000 * i32::from(count)))
                    .unwrap();
                assert_eq!(encoder.format(), &format(count));
                let input = pcm(&signal(frame_samples, count));
                for frame in 0..3 {
                    let timestamp = 123 + frame * frame_samples as u64 * 1_000_000 / 48_000;
                    let packets = encoder.encode(timestamp, &input).unwrap();
                    assert_eq!(packets.len(), 1);
                    assert!(!packets.spilled());
                    let p = &packets[0];
                    let expected_packet = reference_encoder
                        .encode_vec(&signal(frame_samples, count), 4000)
                        .unwrap();
                    assert_eq!(p.data.as_ref(), expected_packet.as_slice());
                    assert_eq!(p.timestamp_us, timestamp);
                    assert_eq!(p.track, track);
                    assert!(!p.keyframe);
                    assert!(!p.data.is_empty());
                    assert_eq!(reference.get_nb_samples(&p.data).unwrap(), frame_samples);
                    let decoded = decoder.decode(p).unwrap();
                    let mut expected = vec![0; frame_samples * count as usize];
                    assert_eq!(
                        reference.decode(&p.data, &mut expected, false).unwrap(),
                        frame_samples
                    );
                    assert_eq!(decoded, expected);
                    if frame == 2 {
                        assert!(decoded.iter().any(|s| s.abs() > 100));
                    }
                }
            }
        }
    }
}

#[test]
fn decodes_external_packets_up_to_120_ms() {
    for count in [1, 2] {
        let mut encoder =
            opus::Encoder::new(48_000, channels(count), opus::Application::Audio).unwrap();
        let mut decoder = OpusBackend
            .create_decoder(format(count), Track::SystemAudio)
            .unwrap();
        let mut repacketizer = opus::Repacketizer::new().unwrap();
        let input = signal(960, count);
        let packets: Vec<_> = (0..6)
            .map(|_| encoder.encode_vec(&input, 4000).unwrap())
            .collect();
        let mut state = repacketizer.begin();
        for p in &packets {
            state.cat(p).unwrap();
        }
        let mut data = vec![0; 24_000];
        let length = state.out(&mut data).unwrap();
        data.truncate(length);
        let decoded = decoder.decode(&packet(Track::SystemAudio, data)).unwrap();
        assert_eq!(decoded.len(), 5760 * count as usize);
    }
}

#[test]
fn rejects_invalid_formats_and_video_tracks() {
    for count in [0, 3] {
        assert!(
            OpusBackend
                .create_encoder(format(count), Track::SystemAudio)
                .is_err()
        );
        assert!(
            OpusBackend
                .create_decoder(format(count), Track::SystemAudio)
                .is_err()
        );
    }
    for rate in [8_000, 44_100, 96_000] {
        let f = AudioFormat {
            sample_rate: rate,
            ..format(2)
        };
        assert!(
            OpusBackend
                .create_encoder(f.clone(), Track::Microphone)
                .is_err()
        );
        assert!(OpusBackend.create_decoder(f, Track::Microphone).is_err());
    }
    let f = AudioFormat {
        codec: AudioCodec::PcmS16Le,
        ..format(2)
    };
    assert!(
        OpusBackend
            .create_encoder(f.clone(), Track::SystemAudio)
            .is_err()
    );
    assert!(OpusBackend.create_decoder(f, Track::SystemAudio).is_err());
    assert!(OpusBackend.create_encoder(format(2), Track::Video).is_err());
    assert!(OpusBackend.create_decoder(format(2), Track::Video).is_err());
}

#[test]
fn rejects_partial_frames_and_malformed_packets_then_recovers() {
    let mut encoder = OpusBackend
        .create_encoder(format(2), Track::SystemAudio)
        .unwrap();
    let mut decoder = OpusBackend
        .create_decoder(format(2), Track::SystemAudio)
        .unwrap();
    for bytes in [0, 1, 2, 479, 482, 3844, 23_040] {
        assert!(encoder.encode(0, &vec![0; bytes]).is_err());
    }
    let valid = encoder
        .encode(123, &pcm(&signal(960, 2)))
        .unwrap()
        .remove(0);
    for data in [vec![], vec![0xff], vec![0x03, 0x3f]] {
        assert!(decoder.decode(&packet(Track::SystemAudio, data)).is_err());
    }
    let mut invalid = valid.clone();
    invalid.track = Track::Microphone;
    assert!(decoder.decode(&invalid).is_err());
    invalid.track = Track::Video;
    assert!(decoder.decode(&invalid).is_err());
    invalid = valid.clone();
    invalid.keyframe = true;
    assert!(decoder.decode(&invalid).is_err());
    assert_eq!(decoder.decode(&valid).unwrap().len(), 1920);
}

#[cfg(feature = "pcm")]
#[test]
fn composes_with_pcm_registry() {
    use rat_backend::codec::{Backends, PcmS16Backend};
    let backend = Backends(PcmS16Backend, OpusBackend);
    let mut encoder = backend
        .create_encoder(format(2), Track::Microphone)
        .unwrap();
    let mut decoder = backend
        .create_decoder(format(2), Track::Microphone)
        .unwrap();
    let p = encoder.encode(0, &pcm(&signal(960, 2))).unwrap().remove(0);
    assert_eq!(decoder.decode(&p).unwrap().len(), 1920);
    let f = AudioFormat {
        codec: AudioCodec::PcmS16Le,
        ..format(2)
    };
    let mut encoder = backend
        .create_encoder(f.clone(), Track::Microphone)
        .unwrap();
    let mut decoder = backend.create_decoder(f, Track::Microphone).unwrap();
    let input = signal(960, 2);
    let p = encoder.encode(0, &pcm(&input)).unwrap().remove(0);
    assert_eq!(decoder.decode(&p).unwrap(), input);
}
