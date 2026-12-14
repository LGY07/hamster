//! Retry asynchronous platform focus without blocking capture of other devices.
use hamster_input::{DeviceId, capture::InputCapture};
use std::{collections::HashMap, io};

pub(crate) async fn retry_pending(
    capture: &mut impl InputCapture,
    pending: &mut HashMap<DeviceId, String>,
) -> io::Result<()> {
    let ids: Vec<_> = pending.keys().copied().collect();
    for id in ids {
        match capture.start(id).await {
            Ok(()) => {
                pending.remove(&id);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                pending.remove(&id);
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => (),
            Err(error) => return Err(io::Error::other(format!("{}: {error}", pending[&id]))),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hamster_input::capture::{CaptureEvent, InputDevice};
    use std::collections::VecDeque;

    struct Capture(HashMap<DeviceId, VecDeque<io::Result<()>>>);
    impl InputCapture for Capture {
        fn devices(&self) -> io::Result<Vec<InputDevice>> {
            Ok(Vec::new())
        }
        async fn start(&mut self, id: DeviceId) -> io::Result<()> {
            self.0
                .get_mut(&id)
                .unwrap()
                .pop_front()
                .expect("unexpected start retry")
        }
        async fn stop(&mut self, _: DeviceId) -> io::Result<()> {
            Ok(())
        }
        async fn next_event(&mut self) -> io::Result<Option<CaptureEvent>> {
            Ok(None)
        }
    }

    #[test]
    fn pending_pointer_capture_does_not_prevent_other_devices_and_recovers() {
        futures_lite::future::block_on(async {
            let mouse = DeviceId(1);
            let keyboard = DeviceId(2);
            let detached = DeviceId(3);
            let mut capture = Capture(HashMap::from([
                (
                    mouse,
                    VecDeque::from([Err(io::ErrorKind::PermissionDenied.into()), Ok(())]),
                ),
                (keyboard, VecDeque::from([Ok(())])),
                (
                    detached,
                    VecDeque::from([Err(io::ErrorKind::NotFound.into())]),
                ),
            ]));
            let mut pending = HashMap::from([
                (mouse, "mouse".into()),
                (keyboard, "keyboard".into()),
                (detached, "removed".into()),
            ]);
            retry_pending(&mut capture, &mut pending).await.unwrap();
            assert_eq!(pending.len(), 1);
            assert!(pending.contains_key(&mouse));
            retry_pending(&mut capture, &mut pending).await.unwrap();
            assert!(pending.is_empty());
        });
    }

    #[test]
    fn actual_capture_faults_still_propagate_with_device_context() {
        futures_lite::future::block_on(async {
            let id = DeviceId(1);
            let mut capture = Capture(HashMap::from([(
                id,
                VecDeque::from([Err(io::Error::other("queue overflow"))]),
            )]));
            let mut pending = HashMap::from([(id, "keyboard".into())]);
            let error = retry_pending(&mut capture, &mut pending).await.unwrap_err();
            assert_eq!(error.to_string(), "keyboard: queue overflow");
        });
    }
}
