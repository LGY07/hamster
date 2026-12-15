//! System output capture. Workers own platform handles and stop before session teardown.
use crate::{Error, Result};
use async_channel::Receiver;
#[cfg(any(
    test,
    all(target_os = "windows", feature = "windows"),
    all(target_os = "linux", feature = "pipewire-audio")
))]
use async_channel::Sender;
use rat_core::protocol::AudioFormat;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

#[cfg(all(target_os = "linux", feature = "pipewire-audio"))]
mod pipewire;

#[derive(Debug)]
pub struct Chunk {
    pub timestamp_us: u64,
    pub samples: Vec<u8>,
}

#[cfg(any(
    test,
    all(target_os = "windows", feature = "windows"),
    all(target_os = "linux", feature = "pipewire-audio")
))]
struct Delivery {
    tx: Sender<Result<Chunk>>,
    oldest: Receiver<Result<Chunk>>,
}
#[cfg(any(
    test,
    all(target_os = "windows", feature = "windows"),
    all(target_os = "linux", feature = "pipewire-audio")
))]
impl Delivery {
    fn send(&self, chunk: Chunk) -> Result<()> {
        match self.tx.try_send(Ok(chunk)) {
            Ok(()) => Ok(()),
            Err(async_channel::TrySendError::Full(chunk)) => {
                // Keep recent audio during handshake and transient network congestion.
                // Timestamps expose any gap; never replay a growing stale backlog.
                let _ = self.oldest.try_recv();
                self.tx.try_send(chunk).map_err(failure)
            }
            Err(error) => Err(failure(error)),
        }
    }
}

pub struct Capture {
    pub(crate) receiver: Receiver<Result<Chunk>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.receiver.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn failure(error: impl std::fmt::Display) -> Error {
    Error::Backend(format!("system audio capture failed: {error}"))
}

// Keep encoder framing independent of OS callback chunk sizes.
#[cfg(any(
    test,
    all(target_os = "windows", feature = "windows"),
    all(target_os = "linux", feature = "pipewire-audio")
))]
fn frame_bytes(format: &AudioFormat) -> usize {
    (format.sample_rate / 50) as usize * usize::from(format.channels) * 2
}

pub async fn start(format: AudioFormat, epoch: Instant) -> Result<Capture> {
    let (tx, receiver) = async_channel::bounded(3);
    let (ready_tx, ready_rx) = async_channel::bounded(1);
    let stop = Arc::new(AtomicBool::new(false));
    let cancelled = stop.clone();
    #[cfg(any(
        test,
        all(target_os = "windows", feature = "windows"),
        all(target_os = "linux", feature = "pipewire-audio")
    ))]
    let delivery = Delivery {
        tx: tx.clone(),
        oldest: receiver.clone(),
    };
    let thread = std::thread::Builder::new()
        .name("wheel-system-audio".into())
        .spawn(move || {
            #[cfg(all(target_os = "windows", feature = "windows"))]
            let result =
                windows_capture_resilient(&format, epoch, &cancelled, &delivery, &ready_tx);
            #[cfg(all(target_os = "linux", feature = "pipewire-audio"))]
            let result = pipewire::capture(&format, epoch, &cancelled, &delivery, &ready_tx);
            #[cfg(not(any(
                all(target_os = "linux", feature = "pipewire-audio"),
                all(target_os = "windows", feature = "windows")
            )))]
            let result: Result<()> = {
                let _ = (format, epoch, cancelled);
                #[cfg(test)]
                let _ = delivery;
                Err(Error::Unsupported(
                    "system audio capture unavailable".into(),
                ))
            };
            if let Err(error) = result {
                let _ = tx.send_blocking(Err(error));
            }
            // Dropping readiness also wakes startup if initialization failed.
            drop(ready_tx);
        })?;
    let capture = Capture {
        receiver,
        stop,
        thread: Some(thread),
    };
    futures_lite::future::race(
        async {
            ready_rx
                .recv()
                .await
                .map_err(|_| failure("could not initialize output monitor"))
        },
        async {
            async_io::Timer::after(std::time::Duration::from_secs(5)).await;
            Err(failure("output monitor initialization timed out"))
        },
    )
    .await?;
    Ok(capture)
}

#[cfg(all(target_os = "windows", feature = "windows"))]
fn windows_capture_resilient(
    format: &AudioFormat,
    epoch: Instant,
    stop: &AtomicBool,
    tx: &Delivery,
    ready: &Sender<()>,
) -> Result<()> {
    let system = super::windows::desktop::local_system()?;
    loop {
        let result = windows_capture(format, epoch, stop, tx, ready);
        if !system || stop.load(Ordering::Acquire) || result.is_ok() {
            return result;
        }
        tracing::warn!(error = %result.unwrap_err(), "user audio unavailable; supplying silence and retrying");
        // Login/desktop transitions must not prevent the media handshake. Use
        // normal bounded audio delivery and retry endpoint discovery after 2 s.
        let _ = ready.try_send(());
        for _ in 0..100 {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            tx.send(Chunk {
                timestamp_us: epoch.elapsed().as_micros() as u64,
                samples: vec![0; frame_bytes(format)],
            })?;
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(all(target_os = "windows", feature = "windows"))]
fn windows_capture(
    format: &AudioFormat,
    epoch: Instant,
    stop: &AtomicBool,
    tx: &Delivery,
    ready: &Sender<()>,
) -> Result<()> {
    use std::collections::VecDeque;
    use wasapi::*;
    let _user = super::windows::desktop::console_user()?;
    initialize_mta().ok().map_err(failure)?;
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: Balanced with this worker's successful COM initialization;
            // all COM interfaces have already been dropped on the same thread.
            unsafe {
                deinitialize();
            }
        }
    }
    let _com = Com;
    let device = DeviceEnumerator::new()
        .map_err(failure)?
        .get_default_device(Direction::Render)
        .map_err(failure)?;
    let mut client = device.get_iaudioclient().map_err(failure)?;
    let wave = WaveFormat::new(
        16,
        16,
        SampleType::Int,
        format.sample_rate as usize,
        format.channels as usize,
        None,
    );
    client
        .initialize_client(
            &wave,
            Direction::Capture,
            StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: 200_000,
            },
            None,
        )
        .map_err(failure)?;
    let event = client.set_get_eventhandle().map_err(failure)?;
    let reader = client.get_audiocaptureclient().map_err(failure)?;
    client.start_stream().map_err(failure)?;
    let result = (|| {
        // Readiness is a one-shot startup notification. On endpoint recovery
        // the receiver has already been consumed/dropped; that is not an error.
        let _ = ready.try_send(());
        let origin = epoch.elapsed().as_micros() as u64;
        let started = Instant::now();
        let mut frames = 0u64;
        let size = frame_bytes(format);
        let mut queue = VecDeque::new();
        while !stop.load(Ordering::Acquire) {
            // Loopback produces no events when the endpoint is idle. A bounded timeout
            // also lets cancellation progress; clocked silence keeps the media track alive.
            let _ = event.wait_for_event(20);
            while reader.get_next_packet_size().map_err(failure)?.unwrap_or(0) != 0 {
                reader
                    .read_from_device_to_deque(&mut queue)
                    .map_err(failure)?;
                if queue.len() > size * 16 {
                    return Err(failure("capture backlog exceeded"));
                }
            }
            // Windows event timeouts can wake late. Fill every elapsed frame, not
            // just one frame per wake, or idle loopback steadily underfeeds playback.
            let due = (started.elapsed().as_micros() / 20_000) as u64;
            let missing = due.saturating_sub(frames).min(16) as usize;
            if queue.len() < missing * size {
                queue.resize(missing * size, 0);
            }
            if queue.len() > size * 16 {
                return Err(failure("capture backlog exceeded"));
            }
            while queue.len() >= size {
                let samples = queue.drain(..size).collect();
                tx.send(Chunk {
                    timestamp_us: origin + frames * 20_000,
                    samples,
                })?;
                frames += 1;
            }
        }
        Ok(())
    })();
    let stopped = client.stop_stream().map_err(failure);
    result.and(stopped)
}

impl crate::AudioCapture for Capture {
    async fn next_chunk(&mut self) -> Result<Chunk> {
        self.receiver
            .recv()
            .await
            .map_err(|_| failure("audio worker stopped"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn audio_trait_survives_cancelled_read_bounds_backlog_and_closes_on_drop() {
        use crate::AudioCapture;
        futures_lite::future::block_on(async {
            let (tx, receiver) = async_channel::bounded(3);
            let delivery = Delivery {
                tx: tx.clone(),
                oldest: receiver.clone(),
            };
            let stop = Arc::new(AtomicBool::new(false));
            let mut capture = Capture {
                receiver,
                stop: stop.clone(),
                thread: None,
            };
            assert!(
                futures_lite::future::poll_once(capture.next_chunk())
                    .await
                    .is_none()
            );
            for timestamp_us in 0..4 {
                delivery
                    .send(Chunk {
                        timestamp_us,
                        samples: vec![0; 4],
                    })
                    .unwrap();
            }
            for expected in 1..4 {
                assert_eq!(capture.next_chunk().await.unwrap().timestamp_us, expected);
            }
            tx.send(Err(Error::Backend("endpoint failed".into())))
                .await
                .unwrap();
            assert!(
                capture
                    .next_chunk()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("endpoint failed")
            );
            drop(capture);
            assert!(stop.load(Ordering::Acquire));
            assert!(tx.is_closed());
        });
    }

    #[test]
    fn frames_are_twenty_ms_s16le_at_every_protocol_rate() {
        for rate in [8000, 12000, 16000, 24000, 44100, 48000, 96000] {
            for channels in [1, 2] {
                let f = AudioFormat {
                    codec: rat_core::config::AudioCodec::PcmS16Le,
                    sample_rate: rate,
                    channels,
                };
                assert_eq!(frame_bytes(&f) * 50, rate as usize * channels as usize * 2);
            }
        }
    }

    #[cfg(all(target_os = "windows", feature = "windows"))]
    #[test]
    #[ignore = "requires an active Windows render endpoint"]
    fn real_loopback_encodes_and_decodes_opus_and_stops() {
        use rat_core::{
            codec::{AudioCodecBackend, AudioDecoder, AudioEncoder},
            protocol::Track,
        };
        futures_lite::future::block_on(async {
            let format = AudioFormat {
                codec: rat_core::config::AudioCodec::Opus,
                sample_rate: 48000,
                channels: 2,
            };
            let capture = start(format.clone(), Instant::now()).await.unwrap();
            let mut encoder = rat_backend::codec::OpusBackend
                .create_encoder(format.clone(), Track::SystemAudio)
                .unwrap();
            let mut decoder = rat_backend::codec::OpusBackend
                .create_decoder(format, Track::SystemAudio)
                .unwrap();
            let mut previous = None;
            for _ in 0..3 {
                let chunk = futures_lite::future::race(
                    async { capture.receiver.recv().await.unwrap().unwrap() },
                    async {
                        async_io::Timer::after(std::time::Duration::from_secs(2)).await;
                        panic!("loopback did not deliver a frame");
                    },
                )
                .await;
                assert_eq!(chunk.samples.len(), 3840);
                if let Some(previous) = previous {
                    assert_eq!(chunk.timestamp_us, previous + 20_000);
                }
                previous = Some(chunk.timestamp_us);
                let packets = encoder.encode(chunk.timestamp_us, &chunk.samples).unwrap();
                assert_eq!(packets.len(), 1);
                assert_eq!(packets[0].track, Track::SystemAudio);
                assert_eq!(decoder.decode(&packets[0]).unwrap().len(), 1920);
            }
            let stopping = Instant::now();
            drop(capture);
            assert!(stopping.elapsed() < std::time::Duration::from_secs(1));
        });
    }
}
