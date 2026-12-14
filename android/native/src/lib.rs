//! JNI calls run on one Kotlin worker thread; async-net/async-io provide the reactor.
mod client;
#[cfg(target_os = "android")]
mod input;
#[cfg(any(target_os = "android", test))]
mod input_mapping;
mod input_queue;
#[cfg(any(target_os = "android", test))]
mod input_start;
mod media_socket;
mod native_frames;
mod pyro;
#[cfg(target_os = "android")]
mod pyro_surface;
mod usb;
mod video;
use client::{Control, Request, Sink};
use jni::{
    Env, EnvUnowned,
    objects::{JClass, JObject, JString, JValue},
    refs::IntoAuto,
    sys::{jboolean, jlong, jstring},
};
use rat_core::Error;
use rat_core::Result;
use rat_core::protocol::InputEvent;
use rat_core::protocol::MediaPacket;
use rat_core::protocol::Negotiated;
use rat_core::protocol::Track;
use rat_session::transport::Stats;
use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
};
use zeroize::Zeroizing;

fn session_error_message(error: &Error) -> String {
    match error {
        Error::CredentialRejected => "共享密钥不正确，请检查实例密钥".into(),
        Error::Authentication => "身份验证失败，请检查实例密钥".into(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
#[test]
fn credential_errors_have_actionable_ui_messages() {
    assert_eq!(
        session_error_message(&Error::CredentialRejected),
        "共享密钥不正确，请检查实例密钥"
    );
    assert_eq!(
        session_error_message(&Error::Authentication),
        "身份验证失败，请检查实例密钥"
    );
    let timeout = Error::Io(std::io::ErrorKind::TimedOut.into());
    assert!(!session_error_message(&timeout).contains("密钥"));
}

static CLIENTS: OnceLock<Mutex<HashMap<i64, Arc<Control>>>> = OnceLock::new();
static NEXT_ID: AtomicI64 = AtomicI64::new(1);
fn clients() -> &'static Mutex<HashMap<i64, Arc<Control>>> {
    CLIENTS.get_or_init(Mutex::default)
}
fn get(id: i64) -> Option<Arc<Control>> {
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_create(
    _: EnvUnowned,
    _: JClass,
) -> jlong {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    clients()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, Arc::new(Control::default()));
    id
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_stop(
    _: EnvUnowned,
    _: JClass,
    id: jlong,
) {
    if let Some(control) = get(id) {
        control.stopped.store(true, Ordering::Release);
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_keyframe(
    _: EnvUnowned,
    _: JClass,
    id: jlong,
) {
    if let Some(control) = get(id) {
        control.keyframe.store(true, Ordering::Release);
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_input(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
    json: JString,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<_> {
        let execute = || {
            let Some(control) = get(id) else {
                return false;
            };
            let Ok(json) = json.mutf8_chars(env) else {
                return false;
            };
            let Ok(input) = serde_json::from_str::<InputEvent>(&String::from(json)) else {
                return false;
            };
            if input.validate().is_err() {
                return false;
            }
            control.enqueue(input)
        };
        Ok(execute())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_run<'local>(
    mut env: EnvUnowned<'local>,
    _: JClass<'local>,
    id: jlong,
    request: JString<'local>,
    key: JString<'local>,
    callback: JObject<'local>,
) -> jstring {
    env.with_env(|env| -> jni::errors::Result<_> {
        let mut execute = || {
            let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
                let control = get(id).ok_or_else(|| Error::Backend("session not found".into()))?;
                let json: String = request.mutf8_chars(env).map_err(jni_error)?.into();
                let request: Request = serde_json::from_str(&json)
                    .map_err(|_| Error::Config("invalid connection settings".into()))?;
                let key = Zeroizing::new(String::from(key.mutf8_chars(env).map_err(jni_error)?));
                let key = client::parse_key(&key)?;
                let mut sink = JniSink {
                    env,
                    callback: &callback,
                    video_timing: None,
                    native_video: false,
                    owner: id,
                };
                futures_lite::future::block_on(client::run(request, key, &control, &mut sink))
            }));
            if let Some(control) = get(id) {
                control.stopped.store(true, Ordering::Release);
            }
            clients()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let message = match outcome {
                Ok(Ok(())) => String::new(),
                Ok(Err(error)) => session_error_message(&error),
                Err(_) => "native session failed".into(),
            };
            // Do not cross JNI with a pending callback exception or a Rust unwind.
            if env.exception_check() {
                env.exception_clear();
            }
            match env.new_string(message) {
                Ok(message) => message.into_raw(),
                Err(_) => std::ptr::null_mut(),
            }
        };
        Ok(execute())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_microphone(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
    pcm: jni::objects::JByteArray,
    timestamp: jlong,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<_> {
        let Some(control) = get(id) else {
            return Ok(false);
        };
        if timestamp < 0 || pcm.len(env)? > 7680 {
            return Ok(false);
        }
        Ok(control.enqueue_microphone(timestamp as u64, env.convert_byte_array(&pcm)?))
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

fn jni_error(_: jni::errors::Error) -> Error {
    Error::Backend("Android media callback failed".into())
}
struct JniSink<'a, 'local> {
    native_video: bool,
    owner: i64,
    video_timing: Option<(u64, u64, std::time::Instant)>,
    env: &'a mut Env<'local>,
    callback: &'a JObject<'local>,
}
impl Sink for JniSink<'_, '_> {
    fn video_timing(&mut self, age: Option<(u64, u64)>) {
        self.video_timing =
            age.map(|(age, uncertainty)| (age, uncertainty, std::time::Instant::now()));
    }
    fn prepare(&mut self, negotiated: &Negotiated) -> Result<()> {
        self.native_video = negotiated.video.codec == rat_core::config::VideoCodec::PyroWave;
        let json = serde_json::to_string(negotiated)
            .map_err(|_| Error::Backend("negotiated format serialization".into()))?;
        let json = self.env.new_string(json).map_err(jni_error)?.auto();
        self.env
            .call_method(
                self.callback,
                jni::jni_str!("onPrepare"),
                jni::jni_sig!((java.lang.String) -> void),
                &[JValue::Object(json.as_ref())],
            )
            .map_err(jni_error)?;
        Ok(())
    }
    fn connected(&mut self, negotiated: &Negotiated) -> Result<()> {
        let json = serde_json::to_string(negotiated)
            .map_err(|_| Error::Backend("negotiated format serialization".into()))?;
        let json = self.env.new_string(json).map_err(jni_error)?;
        let json = json.auto();
        self.env
            .call_method(
                self.callback,
                jni::jni_str!("onConnected"),
                jni::jni_sig!((java.lang.String) -> void),
                &[JValue::Object(json.as_ref())],
            )
            .map_err(jni_error)?;
        Ok(())
    }
    fn media(&mut self, packet: &MediaPacket) -> Result<()> {
        if self.native_video && packet.track == Track::Video {
            let timing = self.video_timing.take().map(|(age, uncertainty, at)| {
                (
                    age.saturating_add(at.elapsed().as_micros() as u64) as i64,
                    uncertainty as i64,
                )
            });
            let token = native_frames::retain(self.owner, packet)?;
            let result = self
                .env
                .call_method(
                    self.callback,
                    jni::jni_str!("onNativeVideo"),
                    jni::jni_sig!((long, long, boolean, long, long) -> void),
                    &[
                        JValue::Long(token),
                        JValue::Long(packet.timestamp_us as i64),
                        JValue::Bool(packet.keyframe),
                        JValue::Long(timing.map_or(-1, |value| value.0)),
                        JValue::Long(timing.map_or(-1, |value| value.1)),
                    ],
                )
                .map_err(jni_error);
            if result.is_err() {
                native_frames::release(token);
            }
            return result.map(|_| ());
        }
        let bytes = self
            .env
            .byte_array_from_slice(&packet.data)
            .map_err(jni_error)?;
        let bytes = bytes.auto();
        if packet.track == Track::Video {
            let timing = self.video_timing.take().map(|(age, uncertainty, at)| {
                (
                    age.saturating_add(at.elapsed().as_micros() as u64) as i64,
                    uncertainty as i64,
                )
            });
            self.env
                .call_method(
                    self.callback,
                    jni::jni_str!("onVideo"),
                    jni::jni_sig!((byte[], long, boolean, long, long) -> void),
                    &[
                        JValue::Object(bytes.as_ref()),
                        JValue::Long(packet.timestamp_us as i64),
                        JValue::Bool(packet.keyframe),
                        JValue::Long(timing.map_or(-1, |value| value.0)),
                        JValue::Long(timing.map_or(-1, |value| value.1)),
                    ],
                )
                .map_err(jni_error)?;
        } else {
            self.env
                .call_method(
                    self.callback,
                    jni::jni_str!("onAudio"),
                    jni::jni_sig!((byte[]) -> void),
                    &[JValue::Object(bytes.as_ref())],
                )
                .map_err(jni_error)?;
        }
        Ok(())
    }
    fn stats(&mut self, stats: Stats) -> Result<()> {
        self.env
            .call_method(
                self.callback,
                jni::jni_str!("onStats"),
                jni::jni_sig!((long, long, long) -> void),
                &[
                    JValue::Long(stats.received_datagrams as i64),
                    JValue::Long(stats.retransmissions as i64),
                    JValue::Long(stats.expired_frames as i64),
                ],
            )
            .map_err(jni_error)?;
        Ok(())
    }
}
