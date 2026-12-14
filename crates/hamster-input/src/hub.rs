use crate::{
    DeviceId, InputEvent,
    capture::{CaptureEvent, InputDevice, InputKind},
};
use async_channel::{Receiver, Sender};
use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub(crate) struct Hub {
    pub(crate) devices: Mutex<HashMap<DeviceId, InputDevice>>,
    pub(crate) active: Mutex<HashSet<DeviceId>>,
    tx: Sender<CaptureEvent>,
    pub(crate) rx: Receiver<CaptureEvent>,
    failed: AtomicBool,
    epoch: Instant,
}
impl Hub {
    pub(crate) fn new() -> Arc<Self> {
        let (tx, rx) = async_channel::bounded(256);
        Arc::new(Self {
            devices: Mutex::default(),
            active: Mutex::default(),
            tx,
            rx,
            failed: AtomicBool::new(false),
            epoch: Instant::now(),
        })
    }
    pub(crate) fn push(&self, event: CaptureEvent) {
        if self.tx.try_send(event).is_err() {
            self.failed.store(true, Ordering::Release);
            self.tx.close();
        }
    }
    pub(crate) fn add(&self, device: InputDevice) {
        self.devices
            .lock()
            .unwrap()
            .insert(device.id, device.clone());
        self.push(CaptureEvent::Added(device));
    }
    pub(crate) fn remove(&self, device: DeviceId) {
        self.active.lock().unwrap().remove(&device);
        if self.devices.lock().unwrap().remove(&device).is_some() {
            self.push(CaptureEvent::Removed(device));
        }
    }
    pub(crate) fn input(&self, device: DeviceId, event: InputEvent) {
        if self.active.lock().unwrap().contains(&device) && event.validate().is_ok() {
            self.push(CaptureEvent::Input {
                device,
                timestamp_us: self.epoch.elapsed().as_micros().min(u64::MAX as u128) as u64,
                event,
            });
        }
    }
    pub(crate) fn list(&self) -> io::Result<Vec<InputDevice>> {
        self.check()?;
        Ok(self.devices.lock().unwrap().values().cloned().collect())
    }
    pub(crate) fn start(&self, device: DeviceId) -> io::Result<()> {
        self.check()?;
        if !self.devices.lock().unwrap().contains_key(&device) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "input device detached",
            ));
        }
        self.active.lock().unwrap().insert(device);
        Ok(())
    }
    pub(crate) fn stop(&self, device: DeviceId) {
        if self.active.lock().unwrap().remove(&device) {
            self.push(CaptureEvent::Input {
                device,
                timestamp_us: self.epoch.elapsed().as_micros() as u64,
                event: InputEvent::ReleaseAll,
            });
        }
    }
    pub(crate) fn check(&self) -> io::Result<()> {
        if self.failed.load(Ordering::Acquire) {
            Err(io::Error::other(
                "input queue overflow or platform source failed; release remote input and recreate capture",
            ))
        } else {
            Ok(())
        }
    }
    pub(crate) fn fail(&self) {
        self.failed.store(true, Ordering::Release);
        self.tx.close();
    }
    pub(crate) fn close(&self) {
        self.tx.close();
    }
    #[cfg(any(target_os = "windows", target_os = "android", test))]
    pub(crate) async fn next(&self) -> io::Result<Option<CaptureEvent>> {
        self.check()?;
        let result = self.rx.recv().await.ok();
        self.check()?;
        Ok(result)
    }
}
// Keep public descriptors free from wire-format ownership; OS adapters construct them locally.
pub(crate) fn descriptor(id: DeviceId, name: String, kinds: Vec<InputKind>) -> InputDevice {
    InputDevice { id, name, kinds }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overflow_is_observable_before_any_further_input() {
        let hub = Hub::new();
        for _ in 0..257 {
            hub.push(CaptureEvent::Removed(DeviceId(1)));
        }
        assert!(futures_lite::future::block_on(hub.next()).is_err());
    }
    #[test]
    fn stopped_devices_do_not_emit_and_release_is_idempotent() {
        let hub = Hub::new();
        let id = DeviceId(1);
        hub.add(descriptor(id, "test".into(), vec![InputKind::Keyboard]));
        hub.rx.try_recv().unwrap();
        hub.start(id).unwrap();
        hub.stop(id);
        hub.stop(id);
        assert!(matches!(
            hub.rx.try_recv().unwrap(),
            CaptureEvent::Input {
                event: InputEvent::ReleaseAll,
                ..
            }
        ));
        hub.input(
            id,
            InputEvent::Key {
                usage: 4,
                pressed: true,
            },
        );
        assert!(hub.rx.try_recv().is_err());
        hub.remove(id);
        assert!(hub.start(id).is_err());
    }
}
