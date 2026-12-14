//! Linux evdev capture. Requires read access to /dev/input/event*; no compositor helpers.
use crate::{
    DeviceId, InputEvent,
    capture::{CaptureEvent, InputCapture, InputKind},
    hub::{Hub, descriptor},
    keys::evdev_usage,
};
use evdev::{AbsoluteAxisCode as Abs, Device, KeyCode, PropType};
use rat_core::input::{ContactPhase, MAX_CONTACTS, TouchContact, TouchFrame, TouchpadEvent};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    os::fd::{AsFd, OwnedFd},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

struct Node {
    path: PathBuf,
    device: Device,
    readiness: async_io::Async<OwnedFd>,
    id: DeviceId,
    decoder: Decoder,
}
pub struct LinuxInputCapture {
    hub: Arc<Hub>,
    nodes: Vec<Node>,
    root: PathBuf,
    next_id: u64,
    scan_at: Instant,
    exclusive: bool,
}
impl LinuxInputCapture {
    /// exclusive=true uses EVIOCGRAB while started, stopping local OS delivery.
    pub async fn new(exclusive: bool) -> io::Result<Self> {
        Self::from_directory("/dev/input", exclusive).await
    }
    pub async fn from_directory(path: impl Into<PathBuf>, exclusive: bool) -> io::Result<Self> {
        let mut this = Self {
            hub: Hub::new(),
            nodes: vec![],
            root: path.into(),
            next_id: 1,
            scan_at: Instant::now(),
            exclusive,
        };
        this.rescan().await?;
        Ok(this)
    }
    async fn rescan(&mut self) -> io::Result<()> {
        let root = self.root.clone();
        let known: Vec<_> = self.nodes.iter().map(|n| n.path.clone()).collect();
        let (paths, opened) = blocking::unblock(move || -> io::Result<_> {
            let mut paths = vec![];
            let mut opened = vec![];
            for entry in std::fs::read_dir(root)? {
                let path = entry?.path();
                if !path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("event"))
                {
                    continue;
                }
                paths.push(path.clone());
                if !known.contains(&path) {
                    // Permission failures are surfaced rather than reporting a usable device.
                    let device = Device::open(&path)?;
                    device.set_nonblocking(true)?;
                    let decoder = Decoder::new(&device)?;
                    opened.push((path, device, decoder));
                }
            }
            Ok((paths, opened))
        })
        .await?;
        self.nodes.retain(|n| {
            if paths.contains(&n.path) {
                true
            } else {
                self.hub.remove(n.id);
                false
            }
        });
        for (path, device, decoder) in opened {
            let kinds = decoder.kinds();
            if kinds.is_empty() {
                continue;
            }
            let id = DeviceId(self.next_id);
            self.next_id = self
                .next_id
                .checked_add(1)
                .ok_or_else(|| io::Error::other("device IDs exhausted"))?;
            let readiness = async_io::Async::new_nonblocking(device.as_fd().try_clone_to_owned()?)?;
            self.hub.add(descriptor(
                id,
                device.name().unwrap_or("evdev").to_owned(),
                kinds,
            ));
            self.nodes.push(Node {
                path,
                device,
                readiness,
                id,
                decoder,
            });
        }
        self.scan_at = Instant::now() + Duration::from_secs(1);
        Ok(())
    }
    pub fn path(&self, device: DeviceId) -> Option<&Path> {
        self.nodes
            .iter()
            .find(|n| n.id == device)
            .map(|n| n.path.as_path())
    }
}
impl InputCapture for LinuxInputCapture {
    fn devices(&self) -> io::Result<Vec<crate::capture::InputDevice>> {
        self.hub.list()
    }
    async fn start(&mut self, id: DeviceId) -> io::Result<()> {
        self.hub.check()?;
        let node = self
            .nodes
            .iter_mut()
            .find(|n| n.id == id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "input device detached"))?;
        if self.hub.active.lock().unwrap().contains(&id) {
            return Ok(());
        }
        // Drain events from before start, so stale presses are never replayed.
        while node.device.fetch_events().is_ok() {}
        node.decoder.reset();
        if self.exclusive {
            node.device.grab()?;
        }
        self.hub.start(id)
    }
    async fn stop(&mut self, id: DeviceId) -> io::Result<()> {
        self.hub.stop(id);
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == id) {
            if node.device.is_grabbed() {
                node.device.ungrab()?;
            }
            node.decoder.reset();
        }
        Ok(())
    }
    async fn next_event(&mut self) -> io::Result<Option<CaptureEvent>> {
        loop {
            self.hub.check()?;
            if let Ok(event) = self.hub.rx.try_recv() {
                return Ok(Some(event));
            }
            if Instant::now() >= self.scan_at {
                self.rescan().await?;
            }
            let mut removed = vec![];
            for node in &mut self.nodes {
                match node
                    .device
                    .fetch_events()
                    .map(|events| events.collect::<Vec<_>>())
                {
                    Ok(events) => {
                        for event in events {
                            for input in node.decoder.feed(
                                node.id,
                                event.event_type().0,
                                event.code(),
                                event.value(),
                            )? {
                                self.hub.input(node.id, input);
                            }
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
                    Err(e) if matches!(e.raw_os_error(), Some(19) | Some(6)) => {
                        removed.push(node.id)
                    }
                    Err(e) => {
                        self.hub.fail();
                        return Err(e);
                    }
                }
            }
            self.nodes.retain(|n| {
                if removed.contains(&n.id) {
                    self.hub.remove(n.id);
                    false
                } else {
                    true
                }
            });
            if let Ok(event) = self.hub.rx.try_recv() {
                return Ok(Some(event));
            }
            // The duplicated descriptor observes the same evdev queue. Reads remain on
            // Device; Async owns registration and unregisters before closing its FD.
            let ready = std::future::poll_fn(|cx| {
                let mut result = std::task::Poll::Pending;
                for node in &self.nodes {
                    if let std::task::Poll::Ready(value) = node.readiness.poll_readable(cx) {
                        if let Err(error) = value {
                            return std::task::Poll::Ready(Err(error));
                        }
                        result = std::task::Poll::Ready(Ok(()));
                    }
                }
                result
            });
            let rescan = async {
                async_io::Timer::at(self.scan_at).await;
                Ok::<(), io::Error>(())
            };
            futures_lite::future::race(ready, rescan).await?;
        }
    }
}
impl Drop for LinuxInputCapture {
    fn drop(&mut self) {
        for node in &mut self.nodes {
            if node.device.is_grabbed() {
                let _ = node.device.ungrab();
            }
        }
        self.hub.close();
    }
}
#[derive(Clone, Copy)]
struct Range {
    min: i32,
    max: i32,
}
impl Range {
    fn normalize(self, value: i32) -> u16 {
        if self.max <= self.min {
            return 0;
        }
        ((i64::from(value).clamp(self.min.into(), self.max.into()) - i64::from(self.min)) * 65535
            / (i64::from(self.max) - i64::from(self.min))) as u16
    }
}
#[derive(Default, Clone)]
struct Slot {
    id: Option<u32>,
    x: i32,
    y: i32,
    pressure: Option<i32>,
}
struct Decoder {
    keyboard: bool,
    mouse: bool,
    pad: bool,
    touch: bool,
    mt: bool,
    ranges: HashMap<u16, Range>,
    slot: i32,
    slots: BTreeMap<i32, Slot>,
    previous: HashMap<u32, TouchContact>,
}
impl Decoder {
    fn new(device: &Device) -> io::Result<Self> {
        let keys = device.supported_keys();
        let axes = device.supported_absolute_axes();
        let pad = device.properties().contains(PropType::POINTER)
            && keys.is_some_and(|k| k.contains(KeyCode::BTN_TOOL_FINGER));
        let direct = device.properties().contains(PropType::DIRECT);
        let mt = axes.is_some_and(|a| a.contains(Abs::ABS_MT_SLOT));
        let touch = (direct || pad)
            && (mt || axes.is_some_and(|a| a.contains(Abs::ABS_X) && a.contains(Abs::ABS_Y)));
        let keyboard = keys.is_some_and(|k| k.contains(KeyCode::KEY_A));
        let mouse = !pad && device.supported_relative_axes().is_some();
        let ranges = device
            .get_absinfo()?
            .map(|(axis, info)| {
                (
                    axis.0,
                    Range {
                        min: info.minimum(),
                        max: info.maximum(),
                    },
                )
            })
            .collect();
        Ok(Self {
            keyboard,
            mouse,
            pad,
            touch,
            mt,
            ranges,
            slot: 0,
            slots: BTreeMap::new(),
            previous: HashMap::new(),
        })
    }
    fn kinds(&self) -> Vec<InputKind> {
        let mut k = vec![];
        if self.keyboard {
            k.push(InputKind::Keyboard);
        }
        if self.mouse {
            k.push(InputKind::Mouse);
        }
        if self.pad {
            k.push(InputKind::Touchpad);
        } else if self.touch {
            k.push(InputKind::Touchscreen);
        }
        k
    }
    fn reset(&mut self) {
        self.slots.clear();
        self.previous.clear();
        self.slot = 0;
    }
    fn frame(&mut self, device: DeviceId) -> io::Result<Vec<InputEvent>> {
        let mut current = HashMap::new();
        let mut changed = vec![];
        for slot in self.slots.values() {
            if let Some(id) = slot.id {
                let x = self
                    .ranges
                    .get(&(if self.mt { 53 } else { 0 }))
                    .ok_or_else(|| io::Error::other("touch X range unavailable"))?
                    .normalize(slot.x);
                let y = self
                    .ranges
                    .get(&(if self.mt { 54 } else { 1 }))
                    .ok_or_else(|| io::Error::other("touch Y range unavailable"))?
                    .normalize(slot.y);
                let pressure = slot.pressure.and_then(|p| {
                    self.ranges
                        .get(&(if self.mt { 58 } else { 24 }))
                        .map(|r| r.normalize(p))
                });
                let phase = if self.previous.contains_key(&id) {
                    ContactPhase::Move
                } else {
                    ContactPhase::Down
                };
                let c = TouchContact {
                    id,
                    phase,
                    x,
                    y,
                    pressure,
                };
                if self
                    .previous
                    .get(&id)
                    .is_none_or(|p| p.x != x || p.y != y || p.pressure != pressure)
                {
                    changed.push(c.clone());
                }
                current.insert(id, c);
            }
        }
        for (id, old) in &self.previous {
            if !current.contains_key(id) {
                let mut c = old.clone();
                c.phase = ContactPhase::Up;
                changed.push(c);
            }
        }
        if current.len() > MAX_CONTACTS {
            return Err(io::Error::other("too many active touch contacts"));
        }
        self.previous = current;
        Ok(changed
            .chunks(MAX_CONTACTS)
            .map(|contacts| {
                if self.pad {
                    InputEvent::Touchpad {
                        device,
                        event: TouchpadEvent::Contacts(contacts.to_vec()),
                    }
                } else {
                    InputEvent::Touchscreen(TouchFrame {
                        device,
                        contacts: contacts.to_vec(),
                    })
                }
            })
            .collect())
    }
    fn feed(
        &mut self,
        device: DeviceId,
        kind: u16,
        code: u16,
        value: i32,
    ) -> io::Result<Vec<InputEvent>> {
        let mut out = vec![];
        match kind {
            0 if code == 0 => {
                if self.touch {
                    return self.frame(device);
                }
            }
            0 if code == 3 => {
                self.reset();
                out.push(InputEvent::ReleaseAll);
            }
            1 => {
                if code == 330 && self.touch && !self.mt {
                    self.slots.entry(0).or_default().id = if value != 0 { Some(0) } else { None };
                } else if (272..=276).contains(&code) {
                    let event = if self.pad {
                        InputEvent::Touchpad {
                            device,
                            event: TouchpadEvent::Button {
                                button: (code - 272) as u8,
                                pressed: value != 0,
                            },
                        }
                    } else {
                        InputEvent::MouseButton {
                            button: (code - 272) as u8,
                            pressed: value != 0,
                        }
                    };
                    out.push(event);
                } else if value != 2 && self.keyboard {
                    if let Some(usage) = evdev_usage(code) {
                        out.push(InputEvent::Key {
                            usage,
                            pressed: value != 0,
                        });
                    }
                }
            }
            2 => {
                let event = match code {
                    0 | 1 => {
                        if self.pad {
                            InputEvent::Touchpad {
                                device,
                                event: TouchpadEvent::Motion {
                                    dx: if code == 0 { value } else { 0 },
                                    dy: if code == 1 { value } else { 0 },
                                },
                            }
                        } else {
                            InputEvent::MouseMove {
                                dx: if code == 0 { value } else { 0 },
                                dy: if code == 1 { value } else { 0 },
                            }
                        }
                    }
                    6 | 8 => {
                        let horizontal = if code == 6 {
                            value.clamp(i16::MIN.into(), i16::MAX.into()) as i16
                        } else {
                            0
                        };
                        let vertical = if code == 8 {
                            value.clamp(i16::MIN.into(), i16::MAX.into()) as i16
                        } else {
                            0
                        };
                        if self.pad {
                            InputEvent::Touchpad {
                                device,
                                event: TouchpadEvent::Scroll {
                                    horizontal,
                                    vertical,
                                },
                            }
                        } else {
                            InputEvent::MouseWheel {
                                horizontal,
                                vertical,
                            }
                        }
                    }
                    _ => return Ok(out),
                };
                out.push(event);
            }
            3 if self.touch => {
                if code == 47 {
                    if !(0..64).contains(&value) {
                        return Err(io::Error::other("invalid MT slot"));
                    }
                    self.slot = value;
                } else {
                    let slot = self.slots.entry(self.slot).or_default();
                    match code {
                        57 if self.mt => {
                            slot.id = if value < 0 { None } else { Some(value as u32) }
                        }
                        53 if self.mt => slot.x = value,
                        54 if self.mt => slot.y = value,
                        58 if self.mt => slot.pressure = Some(value),
                        0 if !self.mt => slot.x = value,
                        1 if !self.mt => slot.y = value,
                        24 if !self.mt => slot.pressure = Some(value),
                        _ => (),
                    }
                }
            }
            _ => (),
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_handles_nonzero_and_extreme_ranges() {
        assert_eq!(
            Range {
                min: -100,
                max: 100
            }
            .normalize(0),
            32767
        );
        assert_eq!(
            Range {
                min: i32::MIN,
                max: i32::MAX
            }
            .normalize(i32::MAX),
            65535
        );
    }
}
