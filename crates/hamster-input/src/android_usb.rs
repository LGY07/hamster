//! Authorized Android USB attachments backed by the shared nusb implementation.
#![allow(unsafe_code)]
use crate::{
    DeviceId,
    nusb::{NusbCapture, UsbAccess},
    usb::{UsbCapture, UsbData, UsbMessage, UsbRequest},
};
use jni::{
    JavaVM,
    objects::{JObject, JString, JValue},
    refs::Global,
};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    sync::Arc,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    name: String,
    lease: u64,
    interfaces: Vec<u8>,
}
type Key = (String, u64);

/// Holds only locally selected and OS-authorized devices. The application notifies selection changes.
pub struct AndroidUsbCapture {
    vm: JavaVM,
    bridge: Arc<Global<JObject<'static>>>,
    usb: Option<NusbCapture>,
    attached: HashMap<Key, DeviceId>,
    ownership: HashMap<Key, Ownership>,
}
impl AndroidUsbCapture {
    pub fn new(vm: JavaVM, bridge: Arc<Global<JObject<'static>>>) -> io::Result<Self> {
        Ok(Self {
            vm,
            bridge,
            usb: Some(NusbCapture::new()?),
            attached: HashMap::new(),
            ownership: HashMap::new(),
        })
    }
    /// Synchronize after a local authorization, selection, or physical attachment change.
    pub async fn synchronize(&mut self) -> io::Result<()> {
        let vm = self.vm.clone();
        let bridge = self.bridge.clone();
        let json: String = blocking::unblock(move || {
            vm.attach_current_thread(|env| {
                let object = env
                    .call_method(
                        bridge.as_obj(),
                        jni::jni_str!("sessionDevices"),
                        jni::jni_sig!(() -> java.lang.String),
                        &[],
                    )?
                    .l()?;
                let string: JString = env.cast_local::<JString>(object)?;
                Ok(String::from(string.mutf8_chars(env)?))
            })
            .map_err(jni_error)
        })
        .await?;
        let selected: Vec<Selection> = serde_json::from_str(&json).map_err(io::Error::other)?;
        if selected.len() > 32
            || selected.iter().any(|s| {
                s.name.len() > 256
                    || s.lease == 0
                    || s.interfaces.is_empty()
                    || s.interfaces.len() > 32
                    || s.interfaces.iter().collect::<HashSet<_>>().len() != s.interfaces.len()
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid Android USB selection",
            ));
        }
        let keys: HashSet<_> = selected.iter().map(|s| (s.name.clone(), s.lease)).collect();
        let removed: Vec<_> = self
            .attached
            .keys()
            .filter(|k| !keys.contains(*k))
            .cloned()
            .collect();
        for key in removed {
            let id = self.attached.remove(&key).expect("existing attachment");
            self.usb
                .as_mut()
                .expect("open USB backend")
                .release(id)
                .await?;
            self.ownership.remove(&key);
        }
        for selection in selected {
            let key = (selection.name.clone(), selection.lease);
            if self.attached.contains_key(&key) {
                continue;
            }
            let vm = self.vm.clone();
            let bridge = self.bridge.clone();
            let name = selection.name.clone();
            let lease = selection.lease;
            let (fd, ownership) = blocking::unblock(move || {
                let fd = vm
                    .attach_current_thread(|env| {
                        let name = env.new_string(&name)?;
                        env.call_method(
                            bridge.as_obj(),
                            jni::jni_str!("openSessionDevice"),
                            jni::jni_sig!((java.lang.String, long) -> int),
                            &[JValue::Object(name.as_ref()), JValue::Long(lease as i64)],
                        )?
                        .i()
                    })
                    .map_err(jni_error)?;
                if fd < 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "Android USB authorization expired",
                    ));
                }
                // SAFETY: the companion returns one duplicated descriptor and transfers ownership.
                Ok((
                    unsafe { OwnedFd::from_raw_fd(fd) },
                    Ownership {
                        vm,
                        bridge,
                        key: (name, lease),
                        drivers: None,
                    },
                ))
            })
            .await?;
            let mut ownership = ownership;
            ownership.drivers = Some(DriverLease::detach(&fd, &selection.interfaces)?);
            self.ownership.insert(key.clone(), ownership);
            let result = self
                .usb
                .as_mut()
                .expect("open USB backend")
                .authorize_fd(
                    fd,
                    UsbAccess {
                        interfaces: selection.interfaces,
                        device_control: true,
                    },
                )
                .await;
            match result {
                Ok(id) => {
                    self.attached.insert(key, id);
                }
                Err(error) => {
                    self.ownership.remove(&key);
                    return Err(error);
                }
            }
        }
        Ok(())
    }
    pub async fn close(&mut self) -> io::Result<()> {
        let attached = std::mem::take(&mut self.attached);
        let mut result = Ok(());
        for (key, id) in attached {
            if let Err(error) = self
                .usb
                .as_mut()
                .expect("open USB backend")
                .release(id)
                .await
            {
                result = Err(error);
            }
            self.ownership.remove(&key);
        }
        result
    }
}
impl UsbCapture for AndroidUsbCapture {
    async fn devices(&mut self) -> io::Result<Vec<crate::usb::UsbDevice>> {
        self.usb.as_mut().expect("open USB backend").devices().await
    }
    async fn submit(&mut self, request: UsbRequest) -> io::Result<()> {
        self.usb
            .as_mut()
            .expect("open USB backend")
            .submit(request)
            .await
    }
    async fn write_data(&mut self, data: UsbData) -> io::Result<()> {
        self.usb
            .as_mut()
            .expect("open USB backend")
            .write_data(data)
            .await
    }
    async fn next_event(&mut self) -> io::Result<Option<UsbMessage>> {
        let event = self
            .usb
            .as_mut()
            .expect("open USB backend")
            .next_event()
            .await?;
        if let Some(UsbMessage::Detach { device }) = &event {
            let keys: Vec<_> = self
                .attached
                .iter()
                .filter(|(_, id)| *id == device)
                .map(|(key, _)| key.clone())
                .collect();
            for key in keys {
                self.attached.remove(&key);
                self.ownership.remove(&key);
            }
        }
        Ok(event)
    }
    async fn release(&mut self, device: DeviceId) -> io::Result<()> {
        self.usb
            .as_mut()
            .expect("open USB backend")
            .release(device)
            .await?;
        let keys: Vec<_> = self
            .attached
            .iter()
            .filter(|(_, id)| **id == device)
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            self.attached.remove(&key);
            self.ownership.remove(&key);
        }
        Ok(())
    }
}
impl Drop for AndroidUsbCapture {
    fn drop(&mut self) {
        // Drop transfers and claimed interfaces before allowing parsed input again.
        self.usb.take();
        self.ownership.clear();
    }
}
fn jni_error(_: jni::errors::Error) -> io::Error {
    io::Error::other("Android USB bridge failed")
}

struct Ownership {
    vm: JavaVM,
    bridge: Arc<Global<JObject<'static>>>,
    key: Key,
    drivers: Option<DriverLease>,
}
impl Drop for Ownership {
    fn drop(&mut self) {
        self.drivers.take();
        let key = &self.key;
        let _: jni::errors::Result<()> = self.vm.attach_current_thread(|env| {
            let name = env.new_string(&key.0)?;
            env.call_method(
                self.bridge.as_obj(),
                jni::jni_str!("releaseSessionDevice"),
                jni::jni_sig!((java.lang.String, long) -> void),
                &[JValue::Object(name.as_ref()), JValue::Long(key.1 as i64)],
            )?;
            Ok(())
        });
    }
}

// nusb 0.2.9's public detach_kernel_driver is a no-op on Android. Use
// USBDEVFS_IOCTL on the already-authorized FD, and restore drivers at release.
struct DriverLease {
    fd: OwnedFd,
    interfaces: Vec<u8>,
}
impl DriverLease {
    fn detach(fd: &OwnedFd, interfaces: &[u8]) -> io::Result<Self> {
        let mut lease = Self {
            fd: fd.try_clone()?,
            interfaces: vec![],
        };
        for &interface in interfaces {
            match lease.command(interface, 0x5516 /* USBDEVFS_DISCONNECT */) {
                Ok(()) => lease.interfaces.push(interface),
                // No kernel driver is attached.
                Err(e) if matches!(e.raw_os_error(), Some(61 | 19 | 2)) => (),
                Err(e) => return Err(e),
            }
        }
        Ok(lease)
    }
    fn command(&self, interface: u8, code: i32) -> io::Result<()> {
        #[repr(C)]
        struct Command {
            interface: u32,
            code: i32,
            data: *mut std::ffi::c_void,
        }
        unsafe extern "C" {
            fn ioctl(fd: i32, request: std::ffi::c_ulong, ...) -> i32;
        }
        let mut command = Command {
            interface: interface.into(),
            code,
            data: std::ptr::null_mut(),
        };
        let request =
            0xc0005500 | ((std::mem::size_of::<Command>() as std::ffi::c_ulong) << 16) | 18;
        // SAFETY: USBDEVFS_IOCTL receives the ABI-sized command and no data pointer.
        let result = unsafe { ioctl(self.fd.as_raw_fd(), request, &mut command) };
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
}
impl Drop for DriverLease {
    fn drop(&mut self) {
        for &interface in &self.interfaces {
            let _ = self.command(interface, 0x5517 /* USBDEVFS_CONNECT */);
        }
    }
}
