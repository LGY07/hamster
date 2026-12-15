//! Native PipeWire sink monitor capture; callbacks run on the worker loop.
use super::*;
use ::pipewire::{self as pw, properties::properties, spa};
use std::{cell::RefCell, collections::VecDeque, rc::Rc, time::Duration};

#[derive(Default)]
struct State {
    error: Option<Error>,
    streaming: bool,
    negotiated: bool,
    samples: VecDeque<u8>,
}

pub(super) fn capture(
    format: &AudioFormat,
    epoch: Instant,
    stop: &AtomicBool,
    delivery: &Delivery,
    ready: &Sender<()>,
) -> Result<()> {
    if !matches!(format.channels, 1 | 2)
        || !matches!(
            format.sample_rate,
            8000 | 12000 | 16000 | 24000 | 44100 | 48000 | 96000
        )
    {
        return Err(failure("unsupported monitor format"));
    }
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(failure)?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(failure)?;
    let core = context.connect_rc(None).map_err(failure)?;
    // Sink capture prevents session policy from selecting a microphone.
    let stream = pw::stream::StreamBox::new(
        &core,
        "hamster-system-audio",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
            "stream.capture.sink" => "true",
            "node.latency" => format!("{}/{}", format.sample_rate / 50, format.sample_rate),
        },
    )
    .map_err(failure)?;
    let shared = Rc::new(RefCell::new(State::default()));
    let core_state = shared.clone();
    let stream_state = shared.clone();
    let param_state = shared.clone();
    let process_state = shared.clone();
    let expected = format.clone();
    let size = frame_bytes(format);
    let sample_stride = i32::from(format.channels) * 2;
    let _core_listener = core
        .add_listener_local()
        .error(move |_, _, _, message| {
            core_state.borrow_mut().error = Some(failure(message));
        })
        .register();
    let _listener = stream
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, _, state| {
            let mut shared = stream_state.borrow_mut();
            shared.streaming = matches!(state, pw::stream::StreamState::Streaming);
            match state {
                pw::stream::StreamState::Error(error) => shared.error = Some(failure(error)),
                pw::stream::StreamState::Unconnected => {
                    shared.error = Some(failure("monitor disconnected"))
                }
                _ => {}
            }
        })
        .param_changed(move |_, _, id, param| {
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let mut shared = param_state.borrow_mut();
            shared.negotiated = false;
            shared.samples.clear();
            let Some(param) = param else { return };
            let mut info = spa::param::audio::AudioInfoRaw::new();
            if let Err(error) = info.parse(param) {
                shared.error = Some(failure(error));
            } else if info.format() != spa::param::audio::AudioFormat::S16LE
                || info.rate() != expected.sample_rate
                || info.channels() != u32::from(expected.channels)
            {
                shared.error = Some(failure("unexpected negotiated monitor format"));
            } else {
                shared.negotiated = true;
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let mut shared = process_state.borrow_mut();
            if !shared.negotiated {
                return;
            }
            let result = (|| -> Result<()> {
                let planes = buffer.datas_mut();
                if planes.len() != 1 {
                    return Err(failure("expected one interleaved audio plane"));
                }
                let data = &mut planes[0];
                let offset = data.chunk().offset() as usize;
                let count = data.chunk().size() as usize;
                let stride = data.chunk().stride();
                if data
                    .chunk()
                    .flags()
                    .contains(spa::buffer::ChunkFlags::CORRUPTED)
                {
                    return Err(failure("corrupted audio buffer"));
                }
                if count == 0 {
                    return Ok(());
                }
                if (stride != 0 && stride != sample_stride)
                    || !count.is_multiple_of(sample_stride as usize)
                {
                    return Err(failure("invalid audio plane stride or size"));
                }
                if shared.samples.len().saturating_add(count) > size * 16 {
                    return Err(failure("capture backlog exceeded"));
                }
                let bytes = data
                    .data()
                    .ok_or_else(|| failure("audio plane is not CPU-mapped"))?;
                let end = offset
                    .checked_add(count)
                    .ok_or_else(|| failure("audio plane size overflow"))?;
                let bytes = bytes
                    .get(offset..end)
                    .ok_or_else(|| failure("audio plane exceeds mapping"))?;
                shared.samples.extend(bytes);
                Ok(())
            })();
            if let Err(error) = result {
                shared.error = Some(error);
            }
        })
        .register()
        .map_err(failure)?;
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::S16LE);
    info.set_rate(format.sample_rate);
    info.set_channels(u32::from(format.channels));
    let mut positions = [0; 64];
    if format.channels == 1 {
        positions[0] = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    } else {
        positions[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
        positions[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    }
    info.set_position(positions);
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    let pod = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(failure)?
    .0
    .into_inner();
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [spa::pod::Pod::from_bytes(&pod)
                .ok_or_else(|| failure("invalid audio format pod"))?],
        )
        .map_err(failure)?;
    let mut clock = None;
    let mut index = 0u64;
    while !stop.load(Ordering::Acquire) {
        if mainloop
            .loop_()
            .iterate(pw::loop_::Timeout::Finite(Duration::from_millis(10)))
            < 0
        {
            return Err(failure("PipeWire audio event loop failed"));
        }
        let mut shared = shared.borrow_mut();
        if let Some(error) = shared.error.take() {
            return Err(error);
        }
        if !shared.negotiated {
            continue;
        }
        if clock.is_none() && shared.streaming {
            ready.try_send(()).map_err(failure)?;
            clock = Some((Instant::now(), epoch.elapsed().as_micros() as u64));
        }
        let Some((started, origin)) = clock else {
            continue;
        };
        // Keep an idle sink's media clock alive with silence.
        if shared.samples.len() < size
            && started.elapsed() >= Duration::from_micros((index + 1) * 20_000)
        {
            shared.samples.resize(size, 0);
        }
        while shared.samples.len() >= size {
            delivery.send(Chunk {
                timestamp_us: origin + index * 20_000,
                samples: shared.samples.drain(..size).collect(),
            })?;
            index += 1;
        }
    }
    stream.disconnect().map_err(failure)?;
    Ok(())
}
