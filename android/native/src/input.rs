//! UI-thread construction, independent capture worker and bounded session queue.
use crate::{
    client::Control,
    get,
    input_mapping::{KeyMapper, prepare_mappings},
};
use hamster_input::{
    DeviceId, InputEvent,
    android::AndroidInputCapture,
    capture::{CaptureEvent, InputCapture},
};
use jni::{
    EnvUnowned,
    objects::{JClass, JObject, JString},
    sys::{jint, jlong},
};
use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
static NEXT: AtomicI64 = AtomicI64::new(1);
static NEXT_DEVICE: AtomicU64 = AtomicU64::new(1);
static CAPTURES: OnceLock<Mutex<HashMap<i64, Arc<AtomicBool>>>> = OnceLock::new();
fn captures() -> &'static Mutex<HashMap<i64, Arc<AtomicBool>>> {
    CAPTURES.get_or_init(Mutex::default)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_captureStart(
    mut env: EnvUnowned,
    _: JClass,
    session: jlong,
    context: JObject,
    view: JObject,
    mappings: JString,
) -> jlong {
    env.with_env(|env| -> jni::errors::Result<_> {
        let mut execute = || {
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> io::Result<i64> {
                    let control = get(session).ok_or_else(|| io::Error::other("Session closed"))?;
                    let mappings: String = mappings
                        .mutf8_chars(env)
                        .map_err(|_| io::Error::other("Invalid keyboard mappings"))?
                        .into();
                    let mappings: HashMap<i32, u16> =
                        serde_json::from_str(&mappings).map_err(io::Error::other)?;
                    let (aliases, mappings) = prepare_mappings(mappings)?;
                    let mut capture = AndroidInputCapture::new(env, &context, &view)?;
                    capture.set_key_aliases(aliases);
                    let id = NEXT.fetch_add(1, Ordering::Relaxed);
                    let stop = Arc::new(AtomicBool::new(false));
                    captures().lock().unwrap().insert(id, stop.clone());
                    let spawned = std::thread::Builder::new()
                        .name("hamster-capture".into())
                        .spawn(move || {
                            let result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    futures_lite::future::block_on(drive(
                                        capture, mappings, &stop, &control,
                                    ))
                                }));
                            if !matches!(result, Ok(Ok(())))
                                && !stop.load(Ordering::Acquire)
                                && !control.stopped.load(Ordering::Acquire)
                            {
                                let detail = match result {
                                    Ok(Err(error)) => error.to_string(),
                                    Err(_) => "capture worker panicked".into(),
                                    Ok(Ok(())) => unreachable!(),
                                };
                                *control
                                    .input_error
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = Some(format!(
                                    "Android input capture failed: {detail}; remote input released"
                                ));
                                control.stopped.store(true, Ordering::Release);
                            }
                            captures().lock().unwrap().remove(&id);
                        });
                    if let Err(error) = spawned {
                        captures().lock().unwrap().remove(&id);
                        return Err(error);
                    }
                    Ok(id)
                }));
            match outcome {
                Ok(Ok(id)) => id,
                _ => {
                    if env.exception_check() {
                        return 0;
                    }
                    let _ = env.throw_new(
                        jni::jni_str!("java/lang/IllegalStateException"),
                        jni::jni_str!("Android input capture initialization failed"),
                    );
                    0
                }
            }
        };
        Ok(execute())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_captureStop(
    _: EnvUnowned,
    _: JClass,
    id: jlong,
) {
    if let Some(stop) = captures().lock().unwrap().get(&id) {
        stop.store(true, Ordering::Release);
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_keyUsage(
    _: EnvUnowned,
    _: JClass,
    scan_code: jint,
) -> jint {
    u16::try_from(scan_code)
        .ok()
        .and_then(AndroidInputCapture::key_usage)
        .map(i32::from)
        .unwrap_or(0)
}
async fn drive(
    mut capture: AndroidInputCapture,
    mappings: HashMap<u16, u16>,
    stop: &AtomicBool,
    control: &Control,
) -> io::Result<()> {
    let result = async {
        let mut mapper = KeyMapper::default();
        let mut remote_devices = HashMap::new();
        let mut pending = HashMap::new();
        let mut next_start = Instant::now();
        let empty = HashMap::new();
        while !stop.load(Ordering::Acquire) && !control.stopped.load(Ordering::Acquire) {
            if Instant::now() >= next_start {
                // Focus and pointer capture are asynchronous and may be unavailable for virtual
                // mouse interfaces. Retry each device without ending video or delaying other inputs.
                crate::input_start::retry_pending(&mut capture, &mut pending).await?;
                next_start = Instant::now() + Duration::from_millis(150);
            }
            let event =
                futures_lite::future::race(async { capture.next_event().await.map(Some) }, async {
                    async_io::Timer::after(Duration::from_millis(20)).await;
                    Ok(None)
                })
                .await?;
            let Some(event) = event else { continue };
            let Some(event) = event else { break };
            match event {
                CaptureEvent::Added(device) => {
                    remote_devices.insert(
                        device.id,
                        DeviceId(NEXT_DEVICE.fetch_add(1, Ordering::Relaxed)),
                    );
                    pending.insert(device.id, device.name);
                }
                CaptureEvent::Removed(device) => {
                    pending.remove(&device);
                    remote_devices.remove(&device);
                    mapper.map(device, InputEvent::ReleaseAll, &empty);
                    if !control.enqueue(InputEvent::ReleaseAll) {
                        return Err(io::Error::other("Input queue full"));
                    }
                }
                CaptureEvent::Input {
                    device, mut event, ..
                } => {
                    if let Some(remote) = remote_devices.get(&device) {
                        match &mut event {
                            InputEvent::Touchpad { device, .. } => *device = *remote,
                            InputEvent::Touchscreen(frame) => frame.device = *remote,
                            _ => (),
                        }
                    }
                    if let Some(event) = mapper.map(device, event, &mappings)
                        && !control.enqueue(event)
                    {
                        return Err(io::Error::other("Input queue full"));
                    }
                }
            }
        }
        Ok(())
    }
    .await;
    let closed = capture.close().await;
    if !control.stopped.load(Ordering::Acquire) && !control.enqueue(InputEvent::ReleaseAll) {
        *control
            .input_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) =
            Some("Android input queue full; remote input released".into());
        control.stopped.store(true, Ordering::Release);
    }
    result.and(closed)
}
