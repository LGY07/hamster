//! Android API capture via the companion Kotlin InputBridge (android/src/main/java).
//! Construct on the Android UI thread after loading the JNI library; async start/stop
//! attach a blocking worker to the JVM so platform callbacks never block the executor.
use crate::{
    DeviceId, InputEvent,
    capture::{CaptureEvent, InputCapture, InputDevice, InputKind},
    hub::{Hub, descriptor},
    keys::evdev_usage,
    nusb::{NusbCapture, UsbAccess},
};
use jni::{
    Env, EnvUnowned, JavaVM,
    objects::{JClass, JObject, JString, JValue},
    refs::Global,
    sys::{jboolean, jlong},
};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicI64, Ordering},
    },
};

struct State {
    hub: Arc<Hub>,
    devices: Mutex<HashMap<i32, DeviceId>>,
    next_id: Mutex<u64>,
    key_aliases: Mutex<HashMap<i32, u16>>,
}
static STATES: OnceLock<Mutex<HashMap<i64, Weak<State>>>> = OnceLock::new();
static NEXT: AtomicI64 = AtomicI64::new(1);
fn states() -> &'static Mutex<HashMap<i64, Weak<State>>> {
    STATES.get_or_init(Mutex::default)
}
pub struct AndroidInputCapture {
    state: Arc<State>,
    vm: Arc<JavaVM>,
    bridge: Arc<Global<JObject<'static>>>,
    token: i64,
}
impl AndroidInputCapture {
    /// context and view must belong to the application and be used on its main looper.
    /// InputBridge installs listeners on this view. Use a dedicated streaming view.
    pub fn new(env: &mut Env<'_>, context: &JObject<'_>, view: &JObject<'_>) -> io::Result<Self> {
        let vm = Arc::new(env.get_java_vm().map_err(jni_error)?);
        let state = Arc::new(State {
            hub: Hub::new(),
            devices: Mutex::default(),
            next_id: Mutex::new(1),
            key_aliases: Mutex::default(),
        });
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        states()
            .lock()
            .unwrap()
            .insert(token, Arc::downgrade(&state));
        let result = (|| {
            let object = env
                .new_object(
                    jni::jni_str!("dev/hamster/input/InputBridge"),
                    jni::jni_sig!((android.content.Context, android.view.View, long) -> void),
                    &[
                        JValue::Object(context),
                        JValue::Object(view),
                        JValue::Long(token),
                    ],
                )
                .map_err(jni_error)?;
            env.new_global_ref(object).map(Arc::new).map_err(jni_error)
        })();
        match result {
            Ok(bridge) => Ok(Self {
                state,
                vm,
                bridge,
                token,
            }),
            Err(error) => {
                states().lock().unwrap().remove(&token);
                Err(error)
            }
        }
    }
    /// Convert a physical Android/Linux scan code using the same table as capture events.
    pub fn key_usage(scan_code: u16) -> Option<u16> {
        evdev_usage(scan_code)
    }
    /// Assign local source identities to custom Android keys before starting capture.
    /// Negative scan codes identify physical keys; -(65536 + keyCode) identifies scan-less keys.
    /// The caller must translate these local identities before sending input to a remote host.
    pub fn set_key_aliases(&mut self, aliases: HashMap<i32, u16>) {
        *self.state.key_aliases.lock().unwrap() = aliases;
    }
    /// Stable Android descriptor for application configuration. Call on a worker thread.
    pub fn device_descriptor(&self, id: DeviceId) -> io::Result<String> {
        let os_id = self.os_id(id)?;
        self.vm
            .attach_current_thread(|env| {
                let value = env
                    .call_method(
                        self.bridge.as_obj(),
                        jni::jni_str!("descriptor"),
                        jni::jni_sig!((int) -> java.lang.String),
                        &[JValue::Int(os_id)],
                    )?
                    .l()?;
                let value: JString = env.cast_local::<JString>(value)?;
                Ok(value.mutf8_chars(env)?.into())
            })
            .map_err(jni_error)
    }
    fn os_id(&self, id: DeviceId) -> io::Result<i32> {
        self.state
            .devices
            .lock()
            .unwrap()
            .iter()
            .find(|(_, v)| **v == id)
            .map(|(k, _)| *k)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Android input device detached"))
    }
    async fn platform(&self, method: &'static jni::strings::JNIStr, id: i32) -> io::Result<()> {
        let vm = self.vm.clone();
        let bridge = self.bridge.clone();
        blocking::unblock(move || {
            let success = vm
                .attach_current_thread(|env| {
                    let success = env
                        .call_method(
                            bridge.as_obj(),
                            method,
                            jni::jni_sig!((int) -> boolean),
                            &[JValue::Int(id)],
                        )?
                        .z()?;
                    Ok(success)
                })
                .map_err(jni_error)?;
            if success {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Android focus/pointer capture unavailable",
                ))
            }
        })
        .await
    }
    /// Stop all started devices and remove view/device listeners. Call before destroying View.
    pub async fn close(&mut self) -> io::Result<()> {
        let ids: Vec<_> = self
            .state
            .hub
            .active
            .lock()
            .unwrap()
            .iter()
            .copied()
            .collect();
        for id in ids {
            self.stop(id).await?;
        }
        let vm = self.vm.clone();
        let bridge = self.bridge.clone();
        blocking::unblock(move || {
            vm.attach_current_thread(|env| {
                env.call_method(
                    bridge.as_obj(),
                    jni::jni_str!("close"),
                    jni::jni_sig!(() -> void),
                    &[],
                )?;
                Ok(())
            })
            .map_err(jni_error)
        })
        .await?;
        self.state.hub.close();
        Ok(())
    }
    /// Uses Android USB API only after the application has obtained UsbManager permission.
    /// This duplicates the authorized FD and closes the temporary Java connection.
    pub async fn open_usb(
        &self,
        usb: &mut NusbCapture,
        name: String,
        access: UsbAccess,
    ) -> io::Result<DeviceId> {
        use std::os::fd::{FromRawFd, OwnedFd};
        let vm = self.vm.clone();
        let bridge = self.bridge.clone();
        let fd = blocking::unblock(move || {
            let fd = vm
                .attach_current_thread(|env| {
                    let name = env.new_string(name)?;
                    let fd = env
                        .call_method(
                            bridge.as_obj(),
                            jni::jni_str!("openUsbFd"),
                            jni::jni_sig!((java.lang.String) -> int),
                            &[JValue::Object(name.as_ref())],
                        )?
                        .i()?;
                    Ok(fd)
                })
                .map_err(jni_error)?;
            if fd < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Android USB permission or openDevice failed",
                ));
            }
            // SAFETY: openUsbFd returns a newly duplicated, detached FD; ownership transfers
            // exactly once. Wrapping inside the worker closes it even if the future is dropped.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        })
        .await?;
        usb.authorize_fd(fd, access).await
    }
    /// Nonblocking forwarding of ACTION_USB_DEVICE_DETACHED must be connected by the host
    /// to NusbCapture::detach for the DeviceId returned by open_usb.
    pub fn bridge(&self) -> &Global<JObject<'static>> {
        &self.bridge
    }
}
impl InputCapture for AndroidInputCapture {
    fn devices(&self) -> io::Result<Vec<InputDevice>> {
        self.state.hub.list()
    }
    async fn start(&mut self, id: DeviceId) -> io::Result<()> {
        if self.state.hub.active.lock().unwrap().contains(&id) {
            return Ok(());
        }
        let os_id = self.os_id(id)?;
        self.platform(jni::jni_str!("start"), os_id).await?;
        self.state.hub.start(id)
    }
    async fn stop(&mut self, id: DeviceId) -> io::Result<()> {
        self.state.hub.stop(id);
        if let Ok(os_id) = self.os_id(id) {
            self.platform(jni::jni_str!("stop"), os_id).await?;
        }
        Ok(())
    }
    async fn next_event(&mut self) -> io::Result<Option<CaptureEvent>> {
        self.state.hub.next().await
    }
}
impl Drop for AndroidInputCapture {
    fn drop(&mut self) {
        states().lock().unwrap().remove(&self.token);
        self.state.hub.close();
        let vm = self.vm.clone();
        let bridge = self.bridge.clone();
        let _ = std::thread::Builder::new()
            .name("hamster-input-close".into())
            .spawn(move || {
                let _ = vm.attach_current_thread(|env| {
                    env.call_method(
                        bridge.as_obj(),
                        jni::jni_str!("close"),
                        jni::jni_sig!(() -> void),
                        &[],
                    )?;
                    Ok::<_, jni::errors::Error>(())
                });
            });
    }
}
fn jni_error(_: jni::errors::Error) -> io::Error {
    io::Error::other("Android input JNI call failed")
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Callback {
    Added {
        os_id: i32,
        name: String,
        kinds: Vec<String>,
    },
    Removed {
        os_id: i32,
    },
    Key {
        os_id: i32,
        scan_code: u16,
        #[serde(default)]
        key_code: u16,
        pressed: bool,
    },
    Input {
        os_id: i32,
        event: InputEvent,
    },
    FocusLost,
    Fault,
}
impl State {
    fn callback(&self, callback: Callback) {
        match callback {
            Callback::Added { os_id, name, kinds } => {
                if let Some(id) = self.devices.lock().unwrap().remove(&os_id) {
                    self.hub.remove(id);
                }
                let kinds: Vec<_> = kinds
                    .iter()
                    .filter_map(|k| match k.as_str() {
                        "keyboard" => Some(InputKind::Keyboard),
                        "mouse" => Some(InputKind::Mouse),
                        "touchpad" => Some(InputKind::Touchpad),
                        "touchscreen" => Some(InputKind::Touchscreen),
                        _ => None,
                    })
                    .collect();
                if kinds.is_empty() {
                    return;
                }
                let mut next = self.next_id.lock().unwrap();
                let id = DeviceId(*next);
                let Some(value) = next.checked_add(1) else {
                    self.hub.fail();
                    return;
                };
                *next = value;
                self.devices.lock().unwrap().insert(os_id, id);
                self.hub.add(descriptor(id, name, kinds));
            }
            Callback::Removed { os_id } => {
                if let Some(id) = self.devices.lock().unwrap().remove(&os_id) {
                    self.hub.remove(id);
                }
            }
            Callback::Key {
                os_id,
                scan_code,
                key_code,
                pressed,
            } => {
                let source = if scan_code != 0 {
                    -i32::from(scan_code)
                } else {
                    -(65536 + i32::from(key_code))
                };
                let usage = self
                    .key_aliases
                    .lock()
                    .unwrap()
                    .get(&source)
                    .copied()
                    .or_else(|| evdev_usage(scan_code));
                if let Some(usage) = usage {
                    if let Some(id) = self.devices.lock().unwrap().get(&os_id) {
                        self.hub.input(*id, InputEvent::Key { usage, pressed });
                    }
                }
            }
            Callback::Input { os_id, mut event } => {
                if let Some(id) = self.devices.lock().unwrap().get(&os_id) {
                    match &mut event {
                        InputEvent::Touchpad { device, .. } => *device = *id,
                        InputEvent::Touchscreen(frame) => frame.device = *id,
                        _ => (),
                    }
                    self.hub.input(*id, event);
                }
            }
            Callback::FocusLost => {
                let ids: Vec<_> = self.hub.active.lock().unwrap().iter().copied().collect();
                for id in ids {
                    self.hub.input(id, InputEvent::ReleaseAll);
                }
            }
            Callback::Fault => self.hub.fail(),
        }
    }
}
/// Exported by the application JNI library linking hamster-input. The constructor references
/// this symbol so the linker retains it even when archive dead-code elimination is enabled.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_hamster_input_InputBridge_nativeEvent(
    mut env: EnvUnowned<'_>,
    _: JClass<'_>,
    token: jlong,
    json: JString<'_>,
) -> jboolean {
    env.with_env(|env| -> jni::errors::Result<_> {
        let execute = || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let state = states().lock().unwrap().get(&token).and_then(Weak::upgrade);
                let Some(state) = state else {
                    return false;
                };
                let Ok(json) = json.mutf8_chars(env) else {
                    state.hub.fail();
                    return false;
                };
                let Ok(callback) = serde_json::from_str::<Callback>(&String::from(json)) else {
                    state.hub.fail();
                    return false;
                };
                state.callback(callback);
                state.hub.check().is_ok()
            }))
            .unwrap_or(false)
        };
        Ok(execute())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
