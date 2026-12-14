//! Windows Raw Input on a dedicated message thread, including HID digitizers.
//! One collector per process: Raw Input registrations are process-global. This backend
//! observes input; it does not suppress local Windows keyboard/mouse delivery.
use crate::{
    DeviceId, InputEvent,
    capture::{CaptureEvent, InputCapture, InputDevice, InputKind},
    hub::{Hub, descriptor},
    keys::windows_usage,
};
use rat_core::input::{ContactPhase, MAX_CONTACTS, TouchContact, TouchFrame, TouchpadEvent};
use std::{
    collections::HashMap,
    io,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};
use windows_sys::Win32::{
    Devices::HumanInterfaceDevice::*,
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::*, WindowsAndMessaging::*},
};
static COLLECTOR: AtomicBool = AtomicBool::new(false);
const CLASS: &[u16] = &[72, 97, 109, 115, 116, 101, 114, 73, 110, 112, 117, 116, 0];
pub struct WindowsInputCapture {
    hub: Arc<Hub>,
    hwnd: usize,
    worker: Option<JoinHandle<()>>,
}
impl WindowsInputCapture {
    pub async fn new() -> io::Result<Self> {
        if COLLECTOR.swap(true, Ordering::AcqRel) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Windows Raw Input collector already exists",
            ));
        }
        let hub = Hub::new();
        let worker_hub = hub.clone();
        let (tx, rx) = async_channel::bounded(1);
        let worker = std::thread::Builder::new()
            .name("hamster-raw-input".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(|| run(worker_hub.clone(), tx.clone()));
                if !matches!(result, Ok(Ok(()))) {
                    worker_hub.fail();
                    let _ = tx.try_send(Err(io::Error::other("Windows Raw Input thread failed")));
                }
                worker_hub.close();
                COLLECTOR.store(false, Ordering::Release);
            })
            .inspect_err(|_| {
                COLLECTOR.store(false, Ordering::Release);
            })?;
        match rx.recv().await {
            Ok(Ok(hwnd)) => Ok(Self {
                hub,
                hwnd,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(_) => {
                let _ = worker.join();
                Err(io::Error::other("Raw Input initialization failed"))
            }
        }
    }
}
impl InputCapture for WindowsInputCapture {
    fn devices(&self) -> io::Result<Vec<InputDevice>> {
        self.hub.list()
    }
    async fn start(&mut self, id: DeviceId) -> io::Result<()> {
        self.hub.start(id)
    }
    async fn stop(&mut self, id: DeviceId) -> io::Result<()> {
        self.hub.stop(id);
        Ok(())
    }
    async fn next_event(&mut self) -> io::Result<Option<CaptureEvent>> {
        self.hub.next().await
    }
}
impl Drop for WindowsInputCapture {
    fn drop(&mut self) {
        // SAFETY: hwnd belongs to the live worker; PostMessage never dereferences application data.
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
struct Node {
    id: DeviceId,
    kind: InputKind,
    hid: Option<Digitizer>,
    wheel_x: i32,
    wheel_y: i32,
}
struct Context {
    hub: Arc<Hub>,
    nodes: HashMap<usize, Node>,
    next_id: u64,
}
fn run(hub: Arc<Hub>, ready: async_channel::Sender<io::Result<usize>>) -> io::Result<()> {
    // SAFETY: all window handles and Context pointers remain on this thread. The stack Context
    // outlives CreateWindow/DestroyWindow and is never moved while the window can call wndproc.
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: CLASS.as_ptr(),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != 1410 {
            return Err(io::Error::last_os_error());
        }
        let mut context = Context {
            hub,
            nodes: HashMap::new(),
            next_id: 1,
        };
        let hwnd = CreateWindowExW(
            0,
            CLASS.as_ptr(),
            CLASS.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            instance,
            (&mut context as *mut Context).cast(),
        );
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut registered = false;
        let result = (|| {
            let mut count = 0;
            if GetRegisteredRawInputDevices(
                null_mut(),
                &mut count,
                size_of::<RAWINPUTDEVICE>() as u32,
            ) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            if count != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "host already owns Raw Input registrations; use a single collector per process",
                ));
            }
            let usages = [(1, 6), (1, 2), (13, 4), (13, 5)];
            let devices: Vec<_> = usages
                .iter()
                .map(|(page, usage)| RAWINPUTDEVICE {
                    usUsagePage: *page,
                    usUsage: *usage,
                    dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
                    hwndTarget: hwnd,
                })
                .collect();
            if RegisterRawInputDevices(
                devices.as_ptr(),
                devices.len() as u32,
                size_of::<RAWINPUTDEVICE>() as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            registered = true;
            let mut count = 0;
            if GetRawInputDeviceList(
                null_mut(),
                &mut count,
                size_of::<RAWINPUTDEVICELIST>() as u32,
            ) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            let mut list = vec![RAWINPUTDEVICELIST::default(); count as usize];
            let read = GetRawInputDeviceList(
                list.as_mut_ptr(),
                &mut count,
                size_of::<RAWINPUTDEVICELIST>() as u32,
            );
            if read == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            for device in list.into_iter().take(read as usize) {
                context.add(device.hDevice)?;
            }
            if ready.try_send(Ok(hwnd as usize)).is_err() {
                return Ok(());
            }
            let mut message: MSG = zeroed();
            loop {
                let status = GetMessageW(&mut message, null_mut(), 0, 0);
                if status == 0 {
                    break;
                }
                if status == -1 {
                    return Err(io::Error::last_os_error());
                }
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            Ok(())
        })();
        DestroyWindow(hwnd);
        // DestroyWindow removes registrations targeting this HWND. Explicitly remove ours.
        let devices: Vec<_> = [(1, 6), (1, 2), (13, 4), (13, 5)]
            .iter()
            .map(|(p, u)| RAWINPUTDEVICE {
                usUsagePage: *p,
                usUsage: *u,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: null_mut(),
            })
            .collect();
        if registered {
            RegisterRawInputDevices(
                devices.as_ptr(),
                devices.len() as u32,
                size_of::<RAWINPUTDEVICE>() as u32,
            );
        }
        if let Err(ref e) = result {
            let _ = ready.try_send(Err(io::Error::new(e.kind(), e.to_string())));
        }
        result
    }
}
unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: WM_NCCREATE receives CREATESTRUCTW from Windows. Subsequent pointer accesses
    // refer to run's Context on the same thread and are cleared before the window dies.
    unsafe {
        if message == WM_NCCREATE {
            let create = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let context = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Context;
        if !context.is_null() {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let context = &mut *context;
                match message {
                    WM_INPUT => context.input(lparam as HRAWINPUT),
                    WM_INPUT_DEVICE_CHANGE => {
                        if wparam == 1 {
                            context.add(lparam as HANDLE)
                        } else {
                            if let Some(node) = context.nodes.remove(&(lparam as usize)) {
                                context.hub.remove(node.id);
                            }
                            Ok(())
                        }
                    }
                    _ => Ok(()),
                }
            }));
            if !matches!(result, Ok(Ok(()))) {
                (*context).hub.fail();
            }
        }
        if message == WM_CLOSE {
            DestroyWindow(hwnd);
            return 0;
        }
        if message == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        }
        // Raw Input foreground packets require DefWindowProc for OS cleanup.
        DefWindowProcW(hwnd, message, wparam, lparam)
    }
}
impl Context {
    unsafe fn add(&mut self, handle: HANDLE) -> io::Result<()> {
        unsafe {
            if self.nodes.contains_key(&(handle as usize)) {
                return Ok(());
            }
            let mut info = RID_DEVICE_INFO {
                cbSize: size_of::<RID_DEVICE_INFO>() as u32,
                ..zeroed()
            };
            let mut size = info.cbSize;
            if GetRawInputDeviceInfoW(
                handle,
                RIDI_DEVICEINFO,
                (&mut info as *mut RID_DEVICE_INFO).cast(),
                &mut size,
            ) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            let kind = match info.dwType {
                RIM_TYPEKEYBOARD => InputKind::Keyboard,
                RIM_TYPEMOUSE => InputKind::Mouse,
                RIM_TYPEHID => {
                    let hid = info.Anonymous.hid;
                    if hid.usUsagePage != 13 {
                        return Ok(());
                    }
                    match hid.usUsage {
                        4 => InputKind::Touchscreen,
                        5 => InputKind::Touchpad,
                        _ => return Ok(()),
                    }
                }
                _ => return Ok(()),
            };
            let hid = if matches!(kind, InputKind::Touchpad | InputKind::Touchscreen) {
                Some(Digitizer::new(handle)?)
            } else {
                None
            };
            let mut count = 0;
            GetRawInputDeviceInfoW(handle, RIDI_DEVICENAME, null_mut(), &mut count);
            let mut name = vec![0u16; count as usize + 1];
            if GetRawInputDeviceInfoW(
                handle,
                RIDI_DEVICENAME,
                name.as_mut_ptr().cast(),
                &mut count,
            ) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            let name = String::from_utf16_lossy(&name[..count as usize]);
            let id = DeviceId(self.next_id);
            self.next_id = self
                .next_id
                .checked_add(1)
                .ok_or_else(|| io::Error::other("input IDs exhausted"))?;
            self.hub.add(descriptor(id, name, vec![kind]));
            self.nodes.insert(
                handle as usize,
                Node {
                    id,
                    kind,
                    hid,
                    wheel_x: 0,
                    wheel_y: 0,
                },
            );
            Ok(())
        }
    }
    unsafe fn input(&mut self, handle: HRAWINPUT) -> io::Result<()> {
        unsafe {
            let mut count = 0;
            let header = size_of::<RAWINPUTHEADER>() as u32;
            if GetRawInputData(handle, RID_INPUT, null_mut(), &mut count, header) == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            if count as usize > 1024 * 1024 || (count as usize) < size_of::<RAWINPUTHEADER>() {
                return Err(io::Error::other("invalid Raw Input packet length"));
            }
            let mut storage = vec![
                0usize;
                (count as usize)
                    .max(size_of::<RAWINPUT>())
                    .div_ceil(size_of::<usize>())
            ];
            let read = GetRawInputData(
                handle,
                RID_INPUT,
                storage.as_mut_ptr().cast(),
                &mut count,
                header,
            );
            if read == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            let raw_header = &*storage.as_ptr().cast::<RAWINPUTHEADER>();
            let minimum = std::mem::offset_of!(RAWINPUT, data)
                + match raw_header.dwType {
                    RIM_TYPEKEYBOARD => size_of::<RAWKEYBOARD>(),
                    RIM_TYPEMOUSE => size_of::<RAWMOUSE>(),
                    RIM_TYPEHID => 8,
                    _ => return Ok(()),
                };
            if (read as usize) < minimum {
                return Err(io::Error::other("truncated Raw Input packet"));
            }
            let raw = &*storage.as_ptr().cast::<RAWINPUT>();
            if raw.header.hDevice.is_null() {
                return Ok(());
            }
            if !self.nodes.contains_key(&(raw.header.hDevice as usize)) {
                self.add(raw.header.hDevice)?;
            }
            let Some(node) = self.nodes.get_mut(&(raw.header.hDevice as usize)) else {
                return Ok(());
            };
            if !self.hub.active.lock().unwrap().contains(&node.id) {
                if let Some(hid) = &mut node.hid {
                    hid.previous.clear();
                }
                return Ok(());
            }
            match raw.header.dwType {
                RIM_TYPEKEYBOARD => {
                    let k = raw.data.keyboard;
                    if k.VKey != 255
                        && let Some(usage) =
                            windows_usage(k.MakeCode, k.Flags & 2 != 0, k.Flags & 4 != 0)
                    {
                        self.hub.input(
                            node.id,
                            InputEvent::Key {
                                usage,
                                pressed: k.Flags & 1 == 0,
                            },
                        );
                    }
                }
                RIM_TYPEMOUSE => {
                    let m = raw.data.mouse;
                    let b = m.Anonymous.Anonymous;
                    if m.usFlags & MOUSE_MOVE_ABSOLUTE != 0 {
                        self.hub.input(
                            node.id,
                            InputEvent::MouseAbsolute {
                                x: m.lLastX.clamp(0, 65535) as u16,
                                y: m.lLastY.clamp(0, 65535) as u16,
                            },
                        );
                    } else if m.lLastX != 0 || m.lLastY != 0 {
                        self.hub.input(
                            node.id,
                            InputEvent::MouseMove {
                                dx: m.lLastX,
                                dy: m.lLastY,
                            },
                        );
                    }
                    for button in 0..5 {
                        let down = 1u16 << (button * 2);
                        let up = down << 1;
                        if b.usButtonFlags & down != 0 {
                            self.hub.input(
                                node.id,
                                InputEvent::MouseButton {
                                    button,
                                    pressed: true,
                                },
                            );
                        }
                        if b.usButtonFlags & up != 0 {
                            self.hub.input(
                                node.id,
                                InputEvent::MouseButton {
                                    button,
                                    pressed: false,
                                },
                            );
                        }
                    }
                    if b.usButtonFlags & 0x400 != 0 {
                        node.wheel_y += i32::from(b.usButtonData as i16);
                        let vertical = node.wheel_y / 120;
                        node.wheel_y %= 120;
                        if vertical != 0 {
                            self.hub.input(
                                node.id,
                                InputEvent::MouseWheel {
                                    horizontal: 0,
                                    vertical: vertical as i16,
                                },
                            );
                        }
                    }
                    if b.usButtonFlags & 0x800 != 0 {
                        node.wheel_x += i32::from(b.usButtonData as i16);
                        let horizontal = node.wheel_x / 120;
                        node.wheel_x %= 120;
                        if horizontal != 0 {
                            self.hub.input(
                                node.id,
                                InputEvent::MouseWheel {
                                    horizontal: horizontal as i16,
                                    vertical: 0,
                                },
                            );
                        }
                    }
                }
                RIM_TYPEHID => {
                    let hid = &raw.data.hid;
                    let size = hid.dwSizeHid as usize;
                    let length = size
                        .checked_mul(hid.dwCount as usize)
                        .ok_or_else(|| io::Error::other("invalid HID report length"))?;
                    let offset =
                        std::ptr::addr_of!(hid.bRawData) as usize - storage.as_ptr() as usize;
                    if size == 0 || offset + length > read as usize {
                        return Err(io::Error::other("truncated HID report"));
                    }
                    let reports = std::slice::from_raw_parts(
                        std::ptr::addr_of!(hid.bRawData).cast::<u8>(),
                        length,
                    );
                    if let Some(parser) = &mut node.hid {
                        for report in reports.chunks_exact(size) {
                            for event in parser.report(node.id, node.kind, report)? {
                                self.hub.input(node.id, event);
                            }
                        }
                    }
                }
                _ => (),
            }
            Ok(())
        }
    }
}
struct Digitizer {
    preparsed: Vec<usize>,
    values: Vec<HIDP_VALUE_CAPS>,
    previous: HashMap<u16, TouchContact>,
}
impl Digitizer {
    unsafe fn new(handle: HANDLE) -> io::Result<Self> {
        unsafe {
            let mut size = 0;
            if GetRawInputDeviceInfoW(handle, RIDI_PREPARSEDDATA, null_mut(), &mut size) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            let mut preparsed = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
            if GetRawInputDeviceInfoW(
                handle,
                RIDI_PREPARSEDDATA,
                preparsed.as_mut_ptr().cast(),
                &mut size,
            ) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
            let data = preparsed.as_ptr() as PHIDP_PREPARSED_DATA;
            let mut caps: HIDP_CAPS = zeroed();
            if HidP_GetCaps(data, &mut caps) != HIDP_STATUS_SUCCESS {
                return Err(io::Error::other("HID capabilities unavailable"));
            }
            let mut count = caps.NumberInputValueCaps;
            let mut values = vec![HIDP_VALUE_CAPS::default(); count as usize];
            if HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut count, data)
                != HIDP_STATUS_SUCCESS
            {
                return Err(io::Error::other("HID value capabilities unavailable"));
            }
            values.truncate(count as usize);
            Ok(Self {
                preparsed,
                values,
                previous: HashMap::new(),
            })
        }
    }
    unsafe fn report(
        &mut self,
        device: DeviceId,
        kind: InputKind,
        report: &[u8],
    ) -> io::Result<Vec<InputEvent>> {
        unsafe {
            let data = self.preparsed.as_ptr() as PHIDP_PREPARSED_DATA;
            let mut contacts = vec![];
            let collections: Vec<u16> = self
                .values
                .iter()
                .filter(|c| c.UsagePage == 1 && has_usage(c, 0x30))
                .map(|c| c.LinkCollection)
                .collect();
            for link in collections {
                let value = |page, usage| -> Option<(u32, &HIDP_VALUE_CAPS)> {
                    let cap = self.values.iter().find(|c| {
                        c.LinkCollection == link && c.UsagePage == page && has_usage(c, usage)
                    })?;
                    let mut value = 0;
                    let status = HidP_GetUsageValue(
                        HidP_Input,
                        page,
                        link,
                        usage,
                        &mut value,
                        data,
                        report.as_ptr(),
                        report.len() as u32,
                    );
                    (status == HIDP_STATUS_SUCCESS).then_some((value, cap))
                };
                let (Some((x, xc)), Some((y, yc))) = (value(1, 0x30), value(1, 0x31)) else {
                    continue;
                };
                let mut usages = [0u16; 32];
                let mut count = usages.len() as u32;
                let status = HidP_GetUsages(
                    HidP_Input,
                    13,
                    link,
                    usages.as_mut_ptr(),
                    &mut count,
                    data,
                    report.as_ptr() as *mut u8,
                    report.len() as u32,
                );
                if status != HIDP_STATUS_SUCCESS {
                    continue;
                }
                let tip = usages[..count as usize].contains(&0x42);
                if !tip {
                    if let Some(mut old) = self.previous.remove(&link) {
                        old.phase = ContactPhase::Up;
                        contacts.push(old);
                    }
                    continue;
                }
                let id = value(13, 0x51).map(|v| v.0).unwrap_or(link.into());
                if let Some(old) = self.previous.get(&link)
                    && old.id != id
                {
                    let mut old = old.clone();
                    old.phase = ContactPhase::Up;
                    contacts.push(old);
                }
                let phase = if self.previous.get(&link).is_some_and(|c| c.id == id) {
                    ContactPhase::Move
                } else {
                    ContactPhase::Down
                };
                let contact = TouchContact {
                    id,
                    phase,
                    x: normalize(x, xc),
                    y: normalize(y, yc),
                    pressure: value(13, 0x30).map(|(p, c)| normalize(p, c)),
                };
                if self.previous.get(&link).is_none_or(|old| {
                    old.id != id
                        || old.x != contact.x
                        || old.y != contact.y
                        || old.pressure != contact.pressure
                }) {
                    contacts.push(contact.clone());
                }
                self.previous.insert(link, contact);
            }
            if self.previous.len() > MAX_CONTACTS {
                return Err(io::Error::other("HID contact limit exceeded"));
            }
            Ok(contacts
                .chunks(MAX_CONTACTS)
                .map(|c| {
                    if kind == InputKind::Touchpad {
                        InputEvent::Touchpad {
                            device,
                            event: TouchpadEvent::Contacts(c.to_vec()),
                        }
                    } else {
                        InputEvent::Touchscreen(TouchFrame {
                            device,
                            contacts: c.to_vec(),
                        })
                    }
                })
                .collect())
        }
    }
}
unsafe fn has_usage(cap: &HIDP_VALUE_CAPS, usage: u16) -> bool {
    unsafe {
        if cap.IsRange != 0 {
            let r = cap.Anonymous.Range;
            (r.UsageMin..=r.UsageMax).contains(&usage)
        } else {
            cap.Anonymous.NotRange.Usage == usage
        }
    }
}
fn normalize(value: u32, cap: &HIDP_VALUE_CAPS) -> u16 {
    let value = if cap.LogicalMin < 0 {
        if cap.BitSize > 0 && cap.BitSize < 32 {
            ((value << (32 - cap.BitSize)) as i32 >> (32 - cap.BitSize)) as i64
        } else {
            (value as i32) as i64
        }
    } else {
        value as i64
    };
    let min = i64::from(cap.LogicalMin);
    let max = i64::from(cap.LogicalMax);
    if max <= min {
        0
    } else {
        ((value.clamp(min, max) - min) * 65535 / (max - min)) as u16
    }
}
