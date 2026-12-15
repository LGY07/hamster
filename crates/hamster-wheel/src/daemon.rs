use crate::{
    Error, Result,
    backend::{self, AudioCapture, PlatformBackend, VideoCapture},
    config::Config,
};
use async_channel::{Receiver, Sender};
use futures_lite::future;
use hamster_device::{DeviceBackend, DeviceRuntime};
use rat_backend::codec::{OpusBackend, PcmS16Backend};
use rat_backend::io::CompioUdpSocket;
use rat_backend::security::Psk;
use rat_core::codec::Backends;
use rat_core::codec::RawVideoFrame;
use rat_core::codec::VideoCodecBackend;
use rat_core::codec::VideoEncoder;
use rat_core::codec::{AudioCodecBackend, AudioEncoder};
use rat_core::input::usb::UsbMessage;
use rat_core::protocol::InputEvent;
use rat_core::protocol::{Message, PrivacyState};
use rat_core::security::Security;
use rat_session::session::Session;
use rat_session::session::{HostBuilder, Token};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

/// Run on a compio runtime until Ctrl-C or SIGTERM; one authenticated controller at a time.
pub async fn run(config: Config) -> Result<()> {
    run_with_shutdown(config, shutdown_signal()?).await
}

/// Service-owned shutdown uses the same cleanup path as process signals.
pub async fn run_with_shutdown(config: Config, stop: Receiver<()>) -> Result<()> {
    config.validate()?;
    let kind = backend::resolve()?;
    tracing::info!(backend = ?kind, "starting wheel on compio");
    match kind {
        #[cfg(all(target_os = "windows", feature = "windows"))]
        backend::BackendKind::Windows => {
            if hamster_capture::windows::desktop::local_system()? {
                let session = hamster_capture::windows::desktop::session_id()?;
                if session == 0 {
                    return Err(Error::Unsupported("screen capture cannot run in Session 0; use wheel service start to launch the background daemon in the console session".into()));
                }
                tracing::info!(
                    session,
                    "LocalSystem token detected; secure desktop capture enabled"
                );
            } else {
                tracing::warn!(
                    "ordinary desktop permissions; lock/UAC desktops require wheel service start (LocalSystem); no automatic elevation"
                );
            }
            if config.token.iter().any(|token| token.permissions.usb)
                && hamster_device::usbip::UsbIpBridge::system()?.is_none()
            {
                tracing::warn!(
                    "USB forwarding unavailable: enable the usbip-win2 build feature and install the driver/client with hamster-wheel driver install usbip, then restart wheel"
                );
            }
            hamster_capture::windows::desktop::log_context();
            serve(
                config,
                move |_| backend::windows::WindowsBackend::new(),
                stop,
            )
            .await
        }
        #[cfg(all(target_os = "linux", feature = "wayland"))]
        backend::BackendKind::Wayland => {
            serve(config, |_| backend::wayland::WaylandBackend::new(), stop).await
        }
        _ => Err(Error::Unsupported(
            "backend was not compiled for this target".into(),
        )),
    }
}

// Runtime-independent signal bridge; closing wakes all pending receivers, including future ones.
// ctrlc's termination feature also handles SIGTERM/SIGHUP on Unix.
fn shutdown_signal() -> Result<Receiver<()>> {
    let (tx, rx) = async_channel::bounded(1);
    ctrlc::set_handler(move || {
        tx.close();
    })
    .map_err(|_| Error::Backend("could not register process signal handler".into()))?;
    Ok(rx)
}

async fn serve<B: PlatformBackend + 'static>(
    config: Config,
    factory: impl Fn(&Config) -> Result<B>,
    stop: Receiver<()>,
) -> Result<()> {
    while !stop.is_closed() {
        let backend = factory(&config)?;
        let result = accept(&config, backend, stop.clone()).await;
        if let Err(error) = result {
            tracing::warn!(%error, "session ended; retrying");
        }
        future::race(
            compio::time::sleep(Duration::from_millis(config.daemon.retry_delay_ms)),
            async {
                let _ = stop.recv().await;
            },
        )
        .await;
    }
    tracing::info!("shutting down wheel");
    Ok(())
}

async fn accept<B: PlatformBackend + 'static>(
    config: &Config,
    backend: B,
    stop: Receiver<()>,
) -> Result<()> {
    let mut capture = backend.capture_source();
    future::race(capture.prepare(), async {
        let _ = stop.recv().await;
        Err(Error::Backend("screen preparation cancelled".into()))
    })
    .await?;
    let tokens = config
        .decoded_tokens()?
        .into_iter()
        .map(|(id, key, permissions)| Token::new(id, Psk::new(*key), permissions))
        .collect();
    let host = rat_core::config::HostConfig {
        name: config.daemon.name.clone(),
        bind: config.daemon.bind,
        permissions: rat_core::protocol::Permissions {
            keyboard: true,
            mouse: true,
            touchpad: true,
            touchscreen: true,
            usb: true,
            microphone: true,
            privacy: true,
        },
    };
    let listener = HostBuilder::new(host)
        .video(backend.video_codecs().await?)
        .audio(Backends(OpusBackend, PcmS16Backend))
        .tokens(tokens)?
        .input_capabilities(backend.capabilities())
        .build()?
        .bind::<CompioUdpSocket>()
        .await?;
    tracing::info!(address = %listener.local_addr()?, "listening");
    let address = listener.local_addr()?;
    let name = config.daemon.name.clone();
    let publication = crate::worker_task(move || crate::discovery::publish::<Psk>(&name, address))
        .await
        .map_err(|_| Error::Backend("mDNS worker failed".into()))
        .and_then(|result| result);
    let _publication = match publication {
        Ok(publication) => Some(publication),
        Err(error) => {
            tracing::warn!(%error, "mDNS publication failed; UDP listener remains available");
            None
        }
    };
    let session = future::race(
        async {
            let _ = stop.recv().await;
            Ok(None)
        },
        async {
            listener
                .accept_prepared(
                    Duration::from_secs(config.daemon.accept_timeout_secs),
                    |selected| async move {
                        let epoch = Instant::now();
                        let capture = B::audio_source(selected.audio, epoch).await?;
                        Ok((epoch, capture))
                    },
                )
                .await
                .map(Some)
        },
    )
    .await?;
    if let Some((session, (epoch, audio_capture))) = session {
        tracing::info!(peer = %session.peer_addr()?, "controller connected");
        drive(session, backend, stop, epoch, audio_capture, capture).await?;
    }
    Ok(())
}

struct Inputs<B: DeviceBackend>(DeviceRuntime<B>);
impl<B: DeviceBackend> Drop for Inputs<B> {
    fn drop(&mut self) {
        if let Err(error) = self.0.finish() {
            tracing::error!(%error, "failed to release remote devices");
        }
    }
}
enum DeviceWork {
    Input {
        timestamp_us: u64,
        event: InputEvent,
    },
    Usb(UsbMessage),
    Privacy(PrivacyState, Sender<Result<PrivacyState>>),
}
// Drop discards queued device work instead of replaying it after disconnect.
struct InputQueue {
    tx: Sender<DeviceWork>,
    worker: Arc<std::sync::OnceLock<std::thread::Thread>>,
    usb_rx: Receiver<UsbMessage>,
    stopped: Arc<AtomicBool>,
}
impl InputQueue {
    fn try_send(
        &self,
        work: DeviceWork,
    ) -> std::result::Result<(), async_channel::TrySendError<DeviceWork>> {
        self.tx.try_send(work)?;
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
        Ok(())
    }
}
impl Drop for InputQueue {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.tx.close();
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }
}
fn spawn_inputs<B: DeviceBackend + rat_core::backend::HostBackend + 'static>(
    backend: B,
) -> (
    InputQueue,
    Receiver<Error>,
    blocking::Task<std::thread::Result<()>>,
) {
    let (tx, input_rx) = async_channel::bounded::<DeviceWork>(64);
    let (usb_tx, usb_rx) = async_channel::bounded::<UsbMessage>(64);
    let (failed_tx, failed_rx) = async_channel::bounded(1);
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stop = stopped.clone();
    let worker = Arc::new(std::sync::OnceLock::new());
    let worker_handle = worker.clone();
    let input_task = crate::worker_task(move || {
        let _ = worker_handle.set(std::thread::current());
        let mut inputs = Inputs(DeviceRuntime::new(backend));
        let mut last_input_warning = Instant::now() - Duration::from_secs(2);
        loop {
            if worker_stop.load(Ordering::Acquire) {
                break;
            }
            match input_rx.try_recv() {
                Ok(work) => {
                    let operation = match &work {
                        DeviceWork::Input {
                            event: InputEvent::ReleaseAll,
                            ..
                        } => "release-input",
                        DeviceWork::Input { .. } => "inject-input",
                        DeviceWork::Usb(_) => "usb",
                        DeviceWork::Privacy(..) => "privacy",
                    };
                    let result = match work {
                        DeviceWork::Input {
                            timestamp_us,
                            event,
                        } => inputs.0.input(timestamp_us, &event),
                        DeviceWork::Usb(message) => inputs.0.usb(&message),
                        DeviceWork::Privacy(state, reply) => {
                            let backend = inputs.0.backend_mut();
                            let result = backend
                                .set_privacy(state)
                                .and_then(|_| backend.privacy_state());
                            let _ = reply.send_blocking(result);
                            Ok(())
                        }
                    };
                    if let Err(error) = result {
                        if matches!(error, Error::Unsupported(_)) {
                            if last_input_warning.elapsed() >= Duration::from_secs(2) {
                                tracing::warn!(operation, %error, "input operation unavailable; keeping media session alive");
                                last_input_warning = Instant::now();
                            }
                        } else {
                            tracing::error!(operation, %error, "device operation failed; ending session");
                            let _ = failed_tx.send_blocking(error);
                            break;
                        }
                    }
                }
                Err(async_channel::TryRecvError::Closed) => break,
                Err(async_channel::TryRecvError::Empty) => {}
            }
            if let Err(error) = inputs.0.backend_mut().pump_usb() {
                let _ = failed_tx.send_blocking(error);
                break;
            }
            while !usb_tx.is_full() {
                let Some(message) = inputs.0.try_usb_outbound() else {
                    break;
                };
                if usb_tx.try_send(message).is_err() {
                    let _ = failed_tx
                        .send_blocking(Error::Backend("USB outbound queue full or closed".into()));
                    return;
                }
            }
            if input_rx.is_empty() {
                std::thread::park_timeout(Duration::from_millis(2));
            }
        }
    });
    (
        InputQueue {
            tx,
            worker,
            usb_rx,
            stopped,
        },
        failed_rx,
        input_task,
    )
}

async fn drive<
    V: VideoCodecBackend + 'static,
    A: AudioCodecBackend + 'static,
    S: Security + 'static,
    B: PlatformBackend + 'static,
>(
    session: Session<V, A, S, CompioUdpSocket>,
    backend: B,
    stop: Receiver<()>,
    session_start: Instant,
    mut audio_capture: B::Audio,
    mut capture: B::Capture,
) -> Result<()> {
    let format = session.negotiated().video.clone();
    let (mut io, mut codecs) = session.into_parts();
    let capture_origin = io.clock_origin();
    let video_budget = Arc::new(AtomicU64::new(u64::from(format.bitrate_kbps)));
    let encode_budget = video_budget.clone();
    let mut audio_encoder = codecs.take_audio_encoder()?;
    let (inputs, failed_rx, input_task) = spawn_inputs(backend);
    // Encoded media retains ordering and backpressure to preserve reference dependencies.
    let (packet_tx, packet_rx) = async_channel::bounded(1);
    // Audio has its own bounded slot; video cannot occupy its producer queue.
    let (audio_tx, audio_rx) = async_channel::bounded(1);
    let audio = async move {
        loop {
            let chunk = audio_capture.next_chunk().await?;
            let (returned, packets) = crate::worker_task(move || {
                let packets = audio_encoder.encode(chunk.timestamp_us, &chunk.samples);
                (audio_encoder, packets)
            })
            .await
            .map_err(|_| Error::Backend("audio encoder worker failed".into()))?;
            audio_encoder = returned;
            audio_tx
                .send(packets?)
                .await
                .map_err(|_| Error::Backend("media channel closed".into()))?;
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    let keyframe = Arc::new(AtomicBool::new(false));
    let media_keyframe = keyframe.clone();
    // Capture and encode overlap. Only unencoded frames may be replaced when overloaded.
    let (frame_tx, frame_rx) = async_channel::bounded(1);
    let replaced_frames = Arc::new(AtomicU64::new(0));
    let capture_replaced_frames = replaced_frames.clone();
    let capture_format = format.clone();
    let frames = async move {
        let period = Duration::from_secs_f64(1.0 / f64::from(capture_format.fps));
        let mut next_frame = Instant::now();
        loop {
            compio::time::sleep_until(next_frame).await;
            let started = Instant::now();
            let pixels = capture.capture(&capture_format).await?;
            let elapsed = started.elapsed();
            let timestamp_us = started.duration_since(capture_origin).as_micros() as u64;
            if frame_tx
                .force_send((timestamp_us, pixels, elapsed, Instant::now()))
                .map_err(|_| Error::Backend("raw video channel closed".into()))?
                .is_some()
            {
                capture_replaced_frames.fetch_add(1, Ordering::Relaxed);
            }
            next_frame += period;
            if next_frame < Instant::now() {
                next_frame = Instant::now();
            }
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    let media = async move {
        let mut next_encode = Instant::now();
        let mut applied_bitrate = format.bitrate_kbps;
        let mut last_bitrate_update = Instant::now() - Duration::from_secs(1);
        let mut report_started = Instant::now();
        let mut report_frames = 0_u32;
        let mut capture_total = Duration::ZERO;
        let mut encode_total = Duration::ZERO;
        let mut encode_dispatch_total = Duration::ZERO;
        let mut encode_work_total = Duration::ZERO;
        let mut capture_max = Duration::ZERO;
        let mut encode_max = Duration::ZERO;
        let mut raw_wait_total = Duration::ZERO;
        let mut throttle_total = Duration::ZERO;
        let mut packet_queue_wait_total = Duration::ZERO;
        let mut encoded_bytes_total = 0_usize;
        let mut encoded_bytes_max = 0_usize;
        loop {
            // Wait before taking a raw frame, so capture can replace stale work.
            // This also bounds production for encoders without runtime rate control.
            let throttle_wait = next_encode.saturating_duration_since(Instant::now());
            compio::time::sleep_until(next_encode).await;
            let target_kbps = encode_budget.load(Ordering::Relaxed) as u32;
            let update_bitrate = target_kbps.abs_diff(applied_bitrate)
                >= (applied_bitrate / 20).max(1)
                && last_bitrate_update.elapsed() >= Duration::from_millis(250);
            let (timestamp_us, pixels, capture_elapsed, captured_at) = frame_rx
                .recv()
                .await
                .map_err(|_| Error::Backend("raw video channel closed".into()))?;
            raw_wait_total += captured_at.elapsed();
            let encode_started = Instant::now();
            let requested = media_keyframe.clone();
            let (returned, packets, dispatch_elapsed, work_elapsed) =
                crate::worker_task(move || {
                    let dispatch_elapsed = encode_started.elapsed();
                    let work_started = Instant::now();
                    let packets = (|| {
                        if update_bitrate {
                            codecs.video_encoder()?.set_bitrate(target_kbps)?;
                        }
                        if requested.swap(false, Ordering::AcqRel) {
                            codecs.video_encoder()?.request_keyframe()?;
                        }
                        codecs.encode_video(RawVideoFrame {
                            timestamp_us,
                            rgb24: &pixels,
                        })
                    })();
                    (codecs, packets, dispatch_elapsed, work_started.elapsed())
                })
                .await
                .map_err(|_| Error::Backend("encoder worker failed".into()))?;
            codecs = returned;
            if update_bitrate {
                applied_bitrate = target_kbps;
                last_bitrate_update = Instant::now();
            }
            let packets = packets?;
            let encoded_bytes: usize = packets.iter().map(|packet| packet.data.len()).sum();
            encoded_bytes_total += encoded_bytes;
            encoded_bytes_max = encoded_bytes_max.max(encoded_bytes);
            next_encode = encode_started
                + Duration::from_secs_f64(
                    encoded_bytes as f64 * 8.0 / (f64::from(target_kbps) * 1000.0),
                );
            let encode_elapsed = encode_started.elapsed();
            report_frames += 1;
            capture_total += capture_elapsed;
            encode_total += encode_elapsed;
            encode_dispatch_total += dispatch_elapsed;
            encode_work_total += work_elapsed;
            throttle_total += throttle_wait;
            capture_max = capture_max.max(capture_elapsed);
            encode_max = encode_max.max(encode_elapsed);
            if report_started.elapsed() >= Duration::from_secs(2) {
                tracing::info!(
                    frames = report_frames,
                    fps = f64::from(report_frames) / report_started.elapsed().as_secs_f64(),
                    capture_ms = capture_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    encode_worker_queue_ms =
                        encode_dispatch_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    encode_work_ms =
                        encode_work_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    encode_ms = encode_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    capture_max_ms = capture_max.as_secs_f64() * 1000.0,
                    encode_max_ms = encode_max.as_secs_f64() * 1000.0,
                    queued_batches = packet_tx.len(),
                    raw_wait_ms = raw_wait_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    encode_throttle_ms =
                        throttle_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    packet_queue_block_ms =
                        packet_queue_wait_total.as_secs_f64() * 1000.0 / f64::from(report_frames),
                    encoded_kib_per_frame =
                        encoded_bytes_total as f64 / 1024.0 / f64::from(report_frames),
                    largest_frame_kib = encoded_bytes_max as f64 / 1024.0,
                    target_kbps,
                    replaced_raw_frames = replaced_frames.swap(0, Ordering::Relaxed),
                    "video capture and encode timing"
                );
                report_started = Instant::now();
                report_frames = 0;
                capture_total = Duration::ZERO;
                encode_total = Duration::ZERO;
                encode_dispatch_total = Duration::ZERO;
                encode_work_total = Duration::ZERO;
                capture_max = Duration::ZERO;
                encode_max = Duration::ZERO;
                raw_wait_total = Duration::ZERO;
                throttle_total = Duration::ZERO;
                packet_queue_wait_total = Duration::ZERO;
                encoded_bytes_total = 0;
                encoded_bytes_max = 0;
            }
            let packet_queue_started = Instant::now();
            packet_tx
                .send(packets)
                .await
                .map_err(|_| Error::Backend("media channel closed".into()))?;
            packet_queue_wait_total += packet_queue_started.elapsed();
        }
        #[allow(unreachable_code)]
        Ok::<(), Error>(())
    };
    let network = async {
        let mut send_report = Instant::now();
        let mut sent_frames = 0_u32;
        let mut send_total = Duration::ZERO;
        let mut send_max = Duration::ZERO;
        let mut largest_frame = 0_usize;
        let mut pre_send_age_total = 0_u128;
        let mut pre_send_age_max = 0_u128;
        enum Tick {
            Message(Result<Option<Message>>),
            Usb(std::result::Result<UsbMessage, async_channel::RecvError>),
            Packets(std::result::Result<rat_core::codec::MediaPackets, async_channel::RecvError>),
        }
        loop {
            {
                let gcc = io.stats().gcc;
                let wire_rate = gcc.map_or(u64::from(format.bitrate_kbps) * 1000, |c| {
                    c.target_bitrate_bps
                });
                let reserve = if gcc.is_some() {
                    (wire_rate / 10).min(2_000_000)
                } else {
                    0
                };
                // RS consumes the same pacing budget even with congestion control disabled.
                let group = u64::from(io.stream_config().fec_group_size);
                let data_rate = if group == 0 {
                    wire_rate
                } else {
                    wire_rate * group / (group + u64::from(io.stream_config().fec_parity_shards))
                };
                let target = (data_rate * 90 / 100).saturating_sub(reserve) / 1000;
                video_budget.store(
                    target.clamp(64, u64::from(format.bitrate_kbps)),
                    Ordering::Relaxed,
                );
            }
            let usb_capacity = io.pending_controls() < 28;
            let tick = future::race(
                future::race(
                    async { Tick::Message(io.poll(Duration::from_millis(10)).await) },
                    async {
                        // Reserve reliable-control capacity. Large USB OUT transfers must
                        // wait for ACKs instead of overflowing the transport queue.
                        if !usb_capacity {
                            future::pending().await
                        } else {
                            Tick::Usb(inputs.usb_rx.recv().await)
                        }
                    },
                ),
                future::race(async { Tick::Packets(audio_rx.recv().await) }, async {
                    Tick::Packets(packet_rx.recv().await)
                }),
            )
            .await;
            match tick {
                Tick::Packets(packets) => {
                    for packet in
                        packets.map_err(|_| Error::Backend("media channel closed".into()))?
                    {
                        let video = packet.track == rat_core::protocol::Track::Video;
                        let bytes = packet.data.len();
                        let pre_send_age_us = capture_origin
                            .elapsed()
                            .as_micros()
                            .saturating_sub(u128::from(packet.timestamp_us));
                        let started = Instant::now();
                        io.send_media_scheduled(
                            packet,
                            |message| {
                                let work = match message {
                                    Message::Input(event) => DeviceWork::Input {
                                        timestamp_us: session_start.elapsed().as_micros() as u64,
                                        event,
                                    },
                                    Message::Usb(message) => DeviceWork::Usb(message),
                                    _ => unreachable!(),
                                };
                                inputs.try_send(work).map_err(|_| {
                                    Error::Backend("device queue full or closed".into())
                                })
                            },
                            || {
                                match audio_rx.try_recv() {
                                    Ok(mut packets) => {
                                        if packets.len() != 1 {
                                            return Err(Error::Backend(
                                                "audio encoder must produce one frame per chunk"
                                                    .into(),
                                            ));
                                        }
                                        let packet = packets.pop().unwrap();
                                        // Audio timestamps share the capture transport clock.
                                        if session_start
                                            .elapsed()
                                            .as_micros()
                                            .saturating_sub(u128::from(packet.timestamp_us))
                                            > 60_000
                                        {
                                            return Ok(None);
                                        }
                                        Ok(Some(packet))
                                    }
                                    Err(async_channel::TryRecvError::Empty) => Ok(None),
                                    Err(async_channel::TryRecvError::Closed) => {
                                        Err(Error::Backend("audio worker stopped".into()))
                                    }
                                }
                            },
                        )
                        .await?;
                        if video {
                            sent_frames += 1;
                            pre_send_age_total += pre_send_age_us;
                            pre_send_age_max = pre_send_age_max.max(pre_send_age_us);
                            send_total += started.elapsed();
                            send_max = send_max.max(started.elapsed());
                            largest_frame = largest_frame.max(bytes);
                            if send_report.elapsed() >= Duration::from_secs(2) {
                                tracing::info!(
                                    frames = sent_frames,
                                    capture_to_send_start_ms = pre_send_age_total as f64 / f64::from(sent_frames) / 1000.0,
                                    capture_to_send_start_max_ms = pre_send_age_max as f64 / 1000.0,
                                    send_ms =
                                        send_total.as_secs_f64() * 1000.0 / f64::from(sent_frames),
                                    send_max_ms = send_max.as_secs_f64() * 1000.0,
                                    largest_frame,
                                    gcc = ?io.stats().gcc,
                                    in_flight = io.stats().media_in_flight_bytes,
                                    acked = io.stats().acknowledged_media_datagrams,
                                    lost = io.stats().lost_media_datagrams,
                                    rtt_us = ?io.stats().timing.rtt_us,
                                    "video send timing"
                                );
                                send_report = Instant::now();
                                sent_frames = 0;
                                send_total = Duration::ZERO;
                                send_max = Duration::ZERO;
                                largest_frame = 0;
                                pre_send_age_total = 0;
                                pre_send_age_max = 0;
                            }
                        }
                    }
                }
                Tick::Usb(message) => {
                    io.send(Message::Usb(message.map_err(|_| {
                        Error::Backend("USB outbound channel closed".into())
                    })?))
                    .await?;
                }
                Tick::Message(message) => match message? {
                    Some(Message::Input(event)) => {
                        inputs
                            .try_send(DeviceWork::Input {
                                timestamp_us: session_start.elapsed().as_micros() as u64,
                                event,
                            })
                            .map_err(|_| Error::Backend("device queue full or closed".into()))?;
                    }
                    Some(Message::Usb(message)) => {
                        inputs
                            .try_send(DeviceWork::Usb(message))
                            .map_err(|_| Error::Backend("device queue full or closed".into()))?;
                    }
                    Some(Message::SetPrivacy(state)) => {
                        let (reply, applied) = async_channel::bounded(1);
                        inputs
                            .try_send(DeviceWork::Privacy(state, reply))
                            .map_err(|_| Error::Backend("device queue full or closed".into()))?;
                        let state = applied
                            .recv()
                            .await
                            .map_err(|_| Error::Backend("privacy worker stopped".into()))??;
                        io.send(Message::PrivacyApplied(state)).await?;
                    }
                    Some(Message::Close { .. }) => return Ok(()),
                    Some(Message::RequestKeyframe) => {
                        keyframe.store(true, Ordering::Release);
                    }
                    // SDK automatically replies to Ping.
                    Some(Message::Ping(_) | Message::Pong(_)) | None => {}
                    Some(_) => return Err(Error::Unsupported("host operation unavailable".into())),
                },
            }
        }
    };
    let failed = async {
        match failed_rx.recv().await {
            Ok(error) => Err(error),
            Err(_) => future::pending().await,
        }
    };
    let result = future::race(
        async {
            let _ = stop.recv().await;
            Ok(())
        },
        future::race(
            audio,
            future::race(frames, future::race(media, future::race(failed, network))),
        ),
    )
    .await;
    drop(inputs);
    // Signals follow this same path, so process exit waits for input release.
    input_task
        .await
        .map_err(|_| Error::Backend("input worker failed".into()))?;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_core::backend::HostBackend;
    use rat_core::protocol::AudioFormat;
    use rat_core::protocol::MediaPacket;
    use rat_core::protocol::PrivacyState;
    use std::sync::{Mutex, mpsc as sync_mpsc};

    struct FakeInput {
        events: Arc<Mutex<Vec<InputEvent>>>,
        released: Arc<AtomicBool>,
        started: Option<Sender<()>>,
        unblock: sync_mpsc::Receiver<()>,
        privacy: PrivacyState,
        deny_input: bool,
    }
    impl HostBackend for FakeInput {
        fn privacy_state(&mut self) -> Result<PrivacyState> {
            Ok(self.privacy)
        }
        fn set_privacy(&mut self, state: PrivacyState) -> Result<()> {
            self.privacy = state;
            Ok(())
        }
        fn play_microphone(&mut self, _: &AudioFormat, _: &MediaPacket) -> Result<()> {
            Err(Error::Unsupported("audio".into()))
        }
        fn inject_input(&mut self, event: &InputEvent) -> Result<()> {
            self.events.lock().unwrap().push(event.clone());
            if let Some(started) = self.started.take() {
                let _ = started.send_blocking(());
                self.unblock.recv().unwrap();
            }
            Ok(())
        }
        fn release_all(&mut self) -> Result<()> {
            self.released.store(true, Ordering::Release);
            Ok(())
        }
    }
    impl DeviceBackend for FakeInput {
        fn apply_input(&mut self, input: &hamster_device::TimedInput) -> Result<()> {
            self.events.lock().unwrap().push(input.event.clone());
            if let Some(started) = self.started.take() {
                let _ = started.send_blocking(());
                self.unblock.recv().unwrap();
            }
            if self.deny_input {
                return Err(Error::Unsupported("SendInput denied".into()));
            }
            Ok(())
        }
        fn release_input(&mut self) -> Result<()> {
            self.released.store(true, Ordering::Release);
            if self.deny_input {
                return Err(Error::Unsupported("synthetic touch denied".into()));
            }
            Ok(())
        }
    }
    #[test]
    fn sidebar_release_capability_failure_keeps_input_and_privacy_worker_running() {
        crate::runtime().unwrap().block_on(async {
            let (_, unblock) = sync_mpsc::channel();
            let released = Arc::new(AtomicBool::new(false));
            let backend = FakeInput {
                events: Arc::new(Mutex::new(Vec::new())),
                released: released.clone(),
                started: None,
                unblock,
                privacy: PrivacyState::default(),
                deny_input: true,
            };
            let (queue, errors, task) = spawn_inputs(backend);
            queue
                .try_send(DeviceWork::Input {
                    timestamp_us: 0,
                    event: InputEvent::ReleaseAll,
                })
                .unwrap();
            queue
                .try_send(DeviceWork::Input {
                    timestamp_us: 1,
                    event: InputEvent::MouseMove { dx: 1, dy: 0 },
                })
                .unwrap();
            let (reply, applied) = async_channel::bounded(1);
            queue
                .try_send(DeviceWork::Privacy(PrivacyState::default(), reply))
                .unwrap();
            let result = futures_lite::future::race(
                async { applied.recv().await.unwrap().unwrap() },
                async {
                    compio::time::sleep(Duration::from_secs(2)).await;
                    panic!("input worker did not survive ReleaseAll")
                },
            )
            .await;
            assert_eq!(result, PrivacyState::default());
            assert!(released.load(Ordering::Acquire));
            assert!(errors.try_recv().is_err());
            drop(queue);
            task.await.unwrap();
        });
    }

    #[test]
    fn cancellation_discards_queued_input_and_releases_held_keys() {
        crate::runtime().unwrap().block_on(async {
            let events = Arc::new(Mutex::new(Vec::new()));
            let released = Arc::new(AtomicBool::new(false));
            let (started_tx, started_rx) = async_channel::bounded(1);
            let (unblock_tx, unblock_rx) = sync_mpsc::channel();
            let backend = FakeInput {
                events: events.clone(),
                released: released.clone(),
                started: Some(started_tx),
                unblock: unblock_rx,
                deny_input: false,
                privacy: PrivacyState {
                    black_screen: false,
                    mute_local_audio: false,
                },
            };
            let (queue, _, task) = spawn_inputs(backend);
            let first = InputEvent::Key {
                usage: 4,
                pressed: true,
            };
            queue
                .try_send(DeviceWork::Input {
                    timestamp_us: 0,
                    event: first.clone(),
                })
                .unwrap();
            started_rx.recv().await.unwrap();
            queue
                .try_send(DeviceWork::Input {
                    timestamp_us: 1,
                    event: InputEvent::Key {
                        usage: 5,
                        pressed: true,
                    },
                })
                .unwrap();
            drop(queue);
            unblock_tx.send(()).unwrap();
            task.await.unwrap();
            assert_eq!(*events.lock().unwrap(), vec![first]);
            assert!(released.load(Ordering::Acquire));
        });
    }

    #[test]
    fn privacy_worker_reports_applied_state_and_releases_on_disconnect() {
        crate::runtime().unwrap().block_on(async {
            let (_, unblock) = sync_mpsc::channel();
            let released = Arc::new(AtomicBool::new(false));
            let backend = FakeInput {
                events: Arc::new(Mutex::new(Vec::new())),
                released: released.clone(),
                started: None,
                unblock,
                deny_input: false,
                privacy: PrivacyState {
                    black_screen: false,
                    mute_local_audio: false,
                },
            };
            let (queue, _, task) = spawn_inputs(backend);
            for state in [
                PrivacyState {
                    black_screen: true,
                    mute_local_audio: false,
                },
                PrivacyState {
                    black_screen: false,
                    mute_local_audio: true,
                },
                PrivacyState {
                    black_screen: true,
                    mute_local_audio: true,
                },
            ] {
                let (reply, applied) = async_channel::bounded(1);
                queue.try_send(DeviceWork::Privacy(state, reply)).unwrap();
                assert_eq!(applied.recv().await.unwrap().unwrap(), state);
            }
            drop(queue);
            task.await.unwrap();
            assert!(released.load(Ordering::Acquire));
        });
    }
}
