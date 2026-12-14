//! Persistent, user-authorized PipeWire screen stream. No external capture process.
use crate::{Error, Result};
use ashpd::desktop::{
    Session,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use pipewire::{self as pw, spa};
use rat_core::protocol::VideoFormat;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

fn failure(e: impl std::fmt::Display) -> Error {
    Error::Backend(format!("portal screen capture failed: {e}"))
}

pub struct Capture {
    frames: async_channel::Receiver<Result<ffmpeg_next::frame::Video>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    // Keep the portal authorization alive for exactly the lifetime of the stream.
    _session: PortalSession,
    last: Option<ffmpeg_next::frame::Video>,
}
struct PortalSession(Option<Session<Screencast>>);
impl Drop for PortalSession {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            // Session has no automatic Close. A separate executor also works when
            // cancellation drops this guard while the compio runtime is stopping.
            let _ = std::thread::Builder::new()
                .name("wheel-portal-close".into())
                .spawn(move || {
                    futures_lite::future::block_on(futures_lite::future::race(
                        async {
                            let _ = session.close().await;
                        },
                        async {
                            async_io::Timer::after(Duration::from_secs(2)).await;
                        },
                    ));
                });
        }
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.frames.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Capture {
    pub async fn start() -> Result<Self> {
        let proxy = Screencast::new().await.map_err(failure)?;
        let session = PortalSession(Some(
            proxy
                .create_session(Default::default())
                .await
                .map_err(failure)?,
        ));
        let handle = session.0.as_ref().expect("live portal session");
        proxy
            .select_sources(
                handle,
                SelectSourcesOptions::default()
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(false)
                    .set_cursor_mode(CursorMode::EMBEDDED),
            )
            .await
            .map_err(failure)?
            .response()
            .map_err(failure)?;
        let response = proxy
            .start(handle, None, Default::default())
            .await
            .map_err(failure)?
            .response()
            .map_err(failure)?;
        let streams = response.streams();
        if streams.len() != 1 {
            return Err(failure("expected exactly one selected monitor"));
        }
        let node = streams[0].pipe_wire_node_id();
        let fd = proxy
            .open_pipe_wire_remote(handle, Default::default())
            .await
            .map_err(failure)?;
        let (tx, frames) = async_channel::bounded(1);
        let oldest = frames.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let thread = std::thread::Builder::new()
            .name("wheel-screen".into())
            .spawn(move || {
                if let Err(error) = run(fd, node, &cancelled, &tx, oldest) {
                    let _ = tx.send_blocking(Err(error));
                }
            })?;
        let mut capture = Self {
            frames,
            stop,
            thread: Some(thread),
            _session: session,
            last: None,
        };
        capture.last = Some(capture.next().await?);
        Ok(capture)
    }
    async fn next(&self) -> Result<ffmpeg_next::frame::Video> {
        futures_lite::future::race(
            async { self.frames.recv().await.map_err(failure)? },
            async {
                compio::time::sleep(Duration::from_secs(5)).await;
                Err(failure("screen stream stalled"))
            },
        )
        .await
    }
    pub async fn pixels(&mut self, format: &VideoFormat) -> Result<Vec<u8>> {
        // PipeWire may only deliver damage frames. Reuse the last frame while idle.
        loop {
            match self.frames.try_recv() {
                Ok(frame) => self.last = Some(frame?),
                Err(async_channel::TryRecvError::Empty) => break,
                Err(async_channel::TryRecvError::Closed) => {
                    return Err(failure("screen stream closed"));
                }
            }
        }
        let source = self
            .last
            .clone()
            .ok_or_else(|| failure("no screen frame"))?;
        let format = format.clone();
        compio::runtime::spawn_blocking(move || super::native::rgb24(&source, &format))
            .await
            .map_err(failure)?
    }
}

fn run(
    fd: std::os::fd::OwnedFd,
    node: u32,
    stop: &AtomicBool,
    tx: &async_channel::Sender<Result<ffmpeg_next::frame::Video>>,
    oldest: async_channel::Receiver<Result<ffmpeg_next::frame::Video>>,
) -> Result<()> {
    use pw::properties::properties;
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(failure)?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(failure)?;
    let core = context.connect_fd_rc(fd, None).map_err(failure)?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "hamster-screen",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(failure)?;
    let sender = tx.clone();
    let terminal = std::rc::Rc::new(std::cell::RefCell::new(None::<Error>));
    let state_error = terminal.clone();
    let format_error = terminal.clone();
    let frame_error = terminal.clone();
    let core_error = terminal.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |_, _, _, message| {
            *core_error.borrow_mut() = Some(failure(message));
        })
        .register();
    let _listener = stream
        .add_local_listener_with_user_data(spa::param::video::VideoInfoRaw::default())
        .state_changed(move |_, _, _, state| {
            if let pw::stream::StreamState::Error(error) = state {
                *state_error.borrow_mut() = Some(failure(error));
            } else if matches!(state, pw::stream::StreamState::Unconnected) {
                *state_error.borrow_mut() = Some(failure("screen stream disconnected"));
            }
        })
        .param_changed(move |_, info, id, param| {
            if id == spa::param::ParamType::Format.as_raw()
                && let Some(param) = param
                && let Err(error) = info.parse(param)
            {
                *format_error.borrow_mut() = Some(failure(error));
            }
        })
        .process(move |stream, info| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let result: Result<Option<ffmpeg_next::frame::Video>> = (|| {
                let data = buffer
                    .datas_mut()
                    .first_mut()
                    .ok_or_else(|| failure("missing video plane"))?;
                let offset = data.chunk().offset() as usize;
                let size = data.chunk().size() as usize;
                if size == 0 {
                    return Ok(None);
                }
                let stride = data.chunk().stride();
                let bytes = data
                    .data()
                    .ok_or_else(|| failure("video plane is not CPU-mapped"))?;
                let bytes = bytes
                    .get(
                        offset
                            ..offset
                                .checked_add(size)
                                .ok_or_else(|| failure("plane size overflow"))?,
                    )
                    .ok_or_else(|| failure("video plane exceeds mapping"))?;
                let pixel =
                    match info.format() {
                        spa::param::video::VideoFormat::BGRx
                        | spa::param::video::VideoFormat::BGRA => ffmpeg_next::format::Pixel::BGRA,
                        spa::param::video::VideoFormat::RGBx
                        | spa::param::video::VideoFormat::RGBA => ffmpeg_next::format::Pixel::RGBA,
                        _ => return Err(failure("unsupported negotiated video format")),
                    };
                super::native::packed_frame(
                    bytes,
                    info.size().width,
                    info.size().height,
                    stride,
                    pixel,
                )
                .map(Some)
            })();
            let result = match result {
                Ok(Some(frame)) => Ok(frame),
                Ok(None) => return,
                Err(error) => {
                    *frame_error.borrow_mut() = Some(error);
                    return;
                }
            };
            if sender.is_full() {
                let _ = oldest.try_recv();
            }
            let _ = sender.try_send(result);
        })
        .register()
        .map_err(failure)?;
    let object = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRA,
            spa::param::video::VideoFormat::RGBx,
            spa::param::video::VideoFormat::RGBA
        )
    );
    let values = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(failure)?
    .0
    .into_inner();
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(node),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [spa::pod::Pod::from_bytes(&values).ok_or_else(|| failure("invalid format pod"))?],
        )
        .map_err(failure)?;
    while !stop.load(Ordering::Acquire) {
        if mainloop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(50)))
            < 0
        {
            return Err(failure("PipeWire event loop failed"));
        }
        if let Some(error) = terminal.borrow_mut().take() {
            return Err(error);
        }
    }
    Ok(())
}
