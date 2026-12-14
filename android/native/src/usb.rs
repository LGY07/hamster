//! Session-local physical USB relay; no USB backend crosses runtime threads.
use crate::client::Control;
#[cfg(any(target_os = "android", test))]
use hamster_input::usb::UsbCapture;
use hamster_input::usb::UsbMessage;
use rat_core::{Error, Result};
use std::sync::atomic::Ordering;

#[cfg(target_os = "android")]
#[derive(Clone)]
pub struct Binding {
    pub vm: jni::JavaVM,
    pub bridge: std::sync::Arc<jni::refs::Global<jni::objects::JObject<'static>>>,
}

pub struct SessionUsb {
    #[cfg(target_os = "android")]
    capture: Option<hamster_input::android_usb::AndroidUsbCapture>,
    revision: u64,
    #[cfg(target_os = "android")]
    relay: UsbRelay,
}
impl SessionUsb {
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "android")]
            capture: None,
            revision: u64::MAX,
            #[cfg(target_os = "android")]
            relay: UsbRelay::default(),
        }
    }
    pub fn prepare(&mut self, enabled: bool, control: &Control) -> Result<()> {
        if !enabled {
            return Ok(());
        }
        #[cfg(target_os = "android")]
        {
            let binding = control
                .usb_binding
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| Error::Backend("Android USB bridge is missing".into()))?;
            self.capture = Some(hamster_input::android_usb::AndroidUsbCapture::new(
                binding.vm,
                binding.bridge,
            )?);
            Ok(())
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = control;
            Err(Error::Unsupported(
                "Android physical USB is unavailable on this platform".into(),
            ))
        }
    }
    pub async fn synchronize(&mut self, control: &Control) -> Result<()> {
        let revision = control.usb_revision.load(Ordering::Acquire);
        if revision == self.revision {
            return Ok(());
        }
        #[cfg(target_os = "android")]
        if let Some(capture) = self.capture.as_mut() {
            capture.synchronize().await?;
        }
        self.revision = revision;
        Ok(())
    }
    pub async fn receive(&mut self, message: UsbMessage) -> Result<()> {
        #[cfg(target_os = "android")]
        if self.capture.is_some() {
            return self.relay.enqueue(message);
        }
        let _ = message;
        Err(Error::Unsupported(
            "Physical USB backend is unavailable".into(),
        ))
    }
    pub async fn next(&mut self) -> Result<Option<UsbMessage>> {
        #[cfg(target_os = "android")]
        if let Some(capture) = self.capture.as_mut() {
            return self.relay.next(capture).await;
        }
        Ok(None)
    }
    pub async fn close(&mut self) -> Result<()> {
        #[cfg(target_os = "android")]
        if let Some(mut capture) = self.capture.take() {
            capture.close().await?;
        }
        Ok(())
    }
}
#[cfg(any(target_os = "android", test))]
#[derive(Default)]
struct UsbRelay {
    pending: std::collections::VecDeque<DeviceQueue>,
    messages: usize,
    bytes: usize,
}
#[cfg(any(target_os = "android", test))]
struct DeviceQueue {
    device: hamster_input::DeviceId,
    messages: std::collections::VecDeque<UsbMessage>,
    bytes: usize,
}
#[cfg(any(target_os = "android", test))]
impl UsbRelay {
    fn enqueue(&mut self, message: UsbMessage) -> Result<()> {
        message
            .validate()
            .map_err(|e| Error::Config(e.to_string()))?;
        let device = match &message {
            UsbMessage::Request(request) => request.device,
            UsbMessage::Data(data) => data.device,
            _ => {
                return Err(Error::Config(
                    "Invalid host-to-controller USB message".into(),
                ));
            }
        };
        let bytes = Self::data_bytes(&message);
        if self.messages >= 16_384 || self.bytes + bytes > 4 * 1024 * 1024 {
            return Err(Error::Backend("USB relay queue budget exceeded".into()));
        }
        let index = match self.pending.iter().position(|queue| queue.device == device) {
            Some(index) => index,
            None => {
                if self.pending.len() >= 32 {
                    return Err(Error::Backend("USB relay device budget exceeded".into()));
                }
                self.pending.push_back(DeviceQueue {
                    device,
                    messages: Default::default(),
                    bytes: 0,
                });
                self.pending.len() - 1
            }
        };
        let queue = &mut self.pending[index];
        if queue.messages.len() >= 8192 || queue.bytes + bytes > 2 * 1024 * 1024 {
            return Err(Error::Backend("USB device queue budget exceeded".into()));
        }
        queue.messages.push_back(message);
        queue.bytes += bytes;
        self.messages += 1;
        self.bytes += bytes;
        Ok(())
    }
    fn data_bytes(message: &UsbMessage) -> usize {
        match message {
            UsbMessage::Data(data) => data.data.len(),
            _ => 0,
        }
    }
    async fn next(&mut self, capture: &mut impl UsbCapture) -> Result<Option<UsbMessage>> {
        loop {
            // Drain completions before submitting work, including completions
            // produced synchronously by a preceding management request.
            if let Some(event) = futures_lite::future::poll_once(capture.next_event()).await {
                return Ok(event?);
            }
            let mut blocked = 0;
            for _ in 0..32 {
                let Some(queue) = self.pending.front() else {
                    return Ok(capture.next_event().await?);
                };
                let message = queue.messages.front().expect("nonempty device queue");
                let result = match message {
                    UsbMessage::Request(request) => capture.submit(request.clone()).await,
                    UsbMessage::Data(data) => capture.write_data(data.clone()).await,
                    _ => unreachable!("validated USB relay message"),
                };
                match result {
                    Ok(()) => {
                        let mut queue = self.pending.pop_front().expect("submitted device");
                        let message = queue.messages.pop_front().expect("submitted message");
                        let bytes = Self::data_bytes(&message);
                        queue.bytes -= bytes;
                        self.bytes -= bytes;
                        self.messages -= 1;
                        if !queue.messages.is_empty() {
                            self.pending.push_back(queue);
                        }
                        blocked = 0;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        // Keep this device's order but try the next device.
                        let queue = self.pending.pop_front().expect("blocked device");
                        self.pending.push_back(queue);
                        blocked += 1;
                    }
                    Err(error) => return Err(error.into()),
                }
                if let Some(event) = futures_lite::future::poll_once(capture.next_event()).await {
                    return Ok(event?);
                }
                if blocked != 0 && blocked == self.pending.len() {
                    // Every device is blocked: wait for progress without spinning.
                    return Ok(capture.next_event().await?);
                }
            }
            futures_lite::future::yield_now().await;
        }
    }
}
#[cfg(test)]
async fn relay(capture: &mut impl UsbCapture, message: UsbMessage) -> Result<()> {
    match message {
        UsbMessage::Request(request) => capture.submit(request).await?,
        UsbMessage::Data(data) => capture.write_data(data).await?,
        _ => {
            return Err(Error::Config(
                "Invalid host-to-controller USB message".into(),
            ));
        }
    }
    Ok(())
}
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_usbBind(
    mut env: jni::EnvUnowned,
    _: jni::objects::JClass,
    id: jni::sys::jlong,
    bridge: jni::objects::JObject,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        if let Some(control) = crate::get(id) {
            let binding = Binding {
                vm: env.get_java_vm()?,
                bridge: std::sync::Arc::new(env.new_global_ref(bridge)?),
            };
            *control
                .usb_binding
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(binding);
        }
        Ok(())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>();
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_usbChanged(
    _: jni::EnvUnowned,
    _: jni::objects::JClass,
    id: jni::sys::jlong,
) {
    if let Some(control) = crate::get(id) {
        control.usb_revision.fetch_add(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hamster_input::{
        DeviceId,
        usb::{UsbData, UsbDevice, UsbOperation, UsbRequest},
    };
    use rat_core::input::usb::TransferId;
    use std::io;
    #[derive(Default)]
    struct Capture {
        received: Vec<UsbMessage>,
        blocked: bool,
        blocked_device: Option<DeviceId>,
        events: std::collections::VecDeque<UsbMessage>,
    }
    impl UsbCapture for Capture {
        async fn devices(&mut self) -> io::Result<Vec<UsbDevice>> {
            Ok(vec![])
        }
        async fn submit(&mut self, request: UsbRequest) -> io::Result<()> {
            if self.blocked_device == Some(request.device) {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            if self.blocked {
                self.blocked = false;
                self.events.push_back(UsbMessage::Detach {
                    device: DeviceId(2),
                });
                return Err(io::ErrorKind::WouldBlock.into());
            }
            self.received.push(UsbMessage::Request(request));
            Ok(())
        }
        async fn write_data(&mut self, data: UsbData) -> io::Result<()> {
            if self.received.is_empty() {
                return Err(io::Error::other("Unknown transfer"));
            }
            self.received.push(UsbMessage::Data(data));
            Ok(())
        }
        async fn next_event(&mut self) -> io::Result<Option<UsbMessage>> {
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            std::future::pending().await
        }
        async fn release(&mut self, _: DeviceId) -> io::Result<()> {
            Ok(())
        }
    }
    #[test]
    fn blocked_device_does_not_hold_other_devices_and_preserves_out_order() {
        futures_lite::future::block_on(async {
            let mut capture = Capture {
                blocked_device: Some(DeviceId(1)),
                ..Default::default()
            };
            let mut queue = UsbRelay::default();
            let request = |device, id| {
                UsbMessage::Request(UsbRequest {
                    device: DeviceId(device),
                    id: TransferId(id),
                    timeout_ms: 1000,
                    operation: UsbOperation::Control {
                        setup: [0x40, 1, 0, 0, 0, 0, 2, 0],
                    },
                })
            };
            let data = |device, id| {
                UsbMessage::Data(UsbData {
                    device: DeviceId(device),
                    transfer: TransferId(id),
                    offset: 0,
                    data: vec![1, 2].into(),
                })
            };
            for message in [request(1, 1), data(1, 1), request(2, 2), data(2, 2)] {
                queue.enqueue(message).unwrap();
            }
            // Cancel the poll while device 1 remains blocked. Device 2 progresses.
            assert!(
                futures_lite::future::poll_once(queue.next(&mut capture))
                    .await
                    .is_none()
            );
            assert_eq!(capture.received, vec![request(2, 2), data(2, 2)]);
            assert_eq!(queue.messages, 2);
            assert_eq!(queue.bytes, 2);
            capture.blocked_device = None;
            assert!(
                futures_lite::future::poll_once(queue.next(&mut capture))
                    .await
                    .is_none()
            );
            assert_eq!(
                capture.received,
                vec![request(2, 2), data(2, 2), request(1, 1), data(1, 1)]
            );
            assert!(queue.pending.is_empty());
            assert_eq!((queue.messages, queue.bytes), (0, 0));
        });
    }
    #[test]
    fn backpressure_retains_request_and_out_data_across_cancelled_polls() {
        futures_lite::future::block_on(async {
            let mut capture = Capture {
                blocked: true,
                ..Capture::default()
            };
            let mut queue = UsbRelay::default();
            let request = UsbMessage::Request(UsbRequest {
                device: DeviceId(1),
                id: TransferId(7),
                timeout_ms: 1000,
                operation: UsbOperation::Control {
                    setup: [0, 9, 1, 0, 0, 0, 2, 0],
                },
            });
            let data = UsbMessage::Data(UsbData {
                device: DeviceId(1),
                transfer: TransferId(7),
                offset: 0,
                data: vec![3, 4].into(),
            });
            queue.enqueue(request.clone()).unwrap();
            queue.enqueue(data.clone()).unwrap();
            assert!(matches!(
                queue.next(&mut capture).await.unwrap(),
                Some(UsbMessage::Detach { .. })
            ));
            assert!(capture.received.is_empty());
            assert_eq!(queue.messages, 2);
            assert!(
                futures_lite::future::poll_once(queue.next(&mut capture))
                    .await
                    .is_none()
            );
            assert_eq!(capture.received, vec![request, data]);
            assert!(queue.pending.is_empty());
            assert_eq!(queue.bytes, 0);
            assert!(
                futures_lite::future::poll_once(queue.next(&mut capture))
                    .await
                    .is_none()
            );
            assert_eq!(capture.received.len(), 2);
        });
    }
    #[test]
    fn forwards_requests_before_out_data_and_propagates_backend_errors() {
        futures_lite::future::block_on(async {
            let mut capture = Capture::default();
            let data = UsbMessage::Data(UsbData {
                device: DeviceId(1),
                transfer: TransferId(7),
                offset: 0,
                data: vec![3, 4].into(),
            });
            assert!(relay(&mut capture, data.clone()).await.is_err());
            let request = UsbMessage::Request(UsbRequest {
                device: DeviceId(1),
                id: TransferId(7),
                timeout_ms: 1000,
                operation: UsbOperation::Control {
                    setup: [0, 9, 1, 0, 0, 0, 2, 0],
                },
            });
            relay(&mut capture, request.clone()).await.unwrap();
            relay(&mut capture, data.clone()).await.unwrap();
            assert_eq!(capture.received, vec![request, data]);
            assert!(
                relay(
                    &mut capture,
                    UsbMessage::Detach {
                        device: DeviceId(1)
                    }
                )
                .await
                .is_err()
            );
            assert_eq!(capture.received.len(), 2);
            assert!(
                futures_lite::future::poll_once(capture.next_event())
                    .await
                    .is_none()
            );
        });
    }
}
