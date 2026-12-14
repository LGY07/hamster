//! Shared physical USB backend for Linux, Windows and authorized Android file descriptors.
//! Poll next_event continuously: it drives transfers, OUT deadlines and desktop hotplug.
use crate::{DeviceId, usb::UsbCapture};
use ::nusb::{
    Device, DeviceInfo, Interface, Speed,
    transfer::{
        Buffer, Bulk, BulkOrInterrupt, ControlIn, ControlOut, ControlType, EndpointDirection, In,
        Interrupt, Out, Recipient, TransferError,
    },
};
use futures_util::{
    future::{AbortHandle, Abortable, LocalBoxFuture},
    stream::{FuturesUnordered, StreamExt},
};
use rat_core::input::usb::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    io,
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 32;
const BUFFER_BUDGET: usize = 4 * 1024 * 1024;
/// Local authorization, never derived from a network request. Stop parsed capture from the
/// selected interfaces before authorizing passthrough. Re-enable it only after release.
#[derive(Clone, Debug)]
pub struct UsbAccess {
    pub interfaces: Vec<u8>,
    /// Device-wide vendor/control/reset/configuration requests affect all interfaces.
    /// Enable only if all local users of this physical device have been stopped.
    pub device_control: bool,
}
struct Attachment {
    device: Device,
    info: UsbDevice,
    native_id: Option<::nusb::DeviceId>,
    access: UsbAccess,
    claimed: BTreeMap<u8, Interface>,
    seen: HashSet<TransferId>,
    endpoints: HashMap<u8, Arc<futures_util::lock::Mutex<()>>>,
}
struct Pending {
    request: UsbRequest,
    output: Vec<u8>,
    length: usize,
    input: bool,
    deadline: Instant,
    abort: Option<AbortHandle>,
    rejected: Option<UsbStatus>,
}
struct Finished {
    key: (DeviceId, TransferId),
    result: TransferResult,
    claim: Option<(u8, Interface)>,
}
#[derive(Debug)]
struct TransferResult {
    status: UsbStatus,
    data: Vec<u8>,
    actual: u32,
}
impl TransferResult {
    fn status(status: UsbStatus) -> Self {
        Self {
            status,
            data: vec![],
            actual: 0,
        }
    }
}
pub struct NusbCapture {
    attached: HashMap<DeviceId, Attachment>,
    next_id: u64,
    pending: HashMap<(DeviceId, TransferId), Pending>,
    tasks: FuturesUnordered<LocalBoxFuture<'static, Option<Finished>>>,
    events: VecDeque<UsbMessage>,
    #[cfg(not(target_os = "android"))]
    watch: Option<::nusb::hotplug::HotplugWatch>,
}
impl NusbCapture {
    pub fn new() -> io::Result<Self> {
        #[cfg(not(target_os = "android"))]
        let watch = Some(::nusb::watch_devices()?);

        Ok(Self {
            attached: HashMap::new(),
            next_id: 1,
            pending: HashMap::new(),
            tasks: FuturesUnordered::new(),
            events: VecDeque::new(),
            #[cfg(not(target_os = "android"))]
            watch,
        })
    }
    /// Physical candidates, not remotely available until locally authorized.
    #[cfg(not(target_os = "android"))]
    pub async fn available() -> io::Result<Vec<DeviceInfo>> {
        Ok(::nusb::list_devices().await?.collect())
    }
    pub async fn authorize(&mut self, info: DeviceInfo, access: UsbAccess) -> io::Result<DeviceId> {
        if self
            .attached
            .values()
            .any(|a| a.native_id == Some(info.id()))
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "USB attachment already authorized",
            ));
        }
        let device = info.open().await?;
        self.attach(device, Some(info.id()), access)
    }
    /// Takes ownership of a duplicated usbfs FD obtained from Android UsbManager.openDevice.
    /// The application retains/closes its Java connection independently; no path enumeration
    /// or permission bypass is attempted. Android must forward detach to detach().
    #[cfg(any(target_os = "android", target_os = "linux"))]
    pub async fn authorize_fd(
        &mut self,
        fd: std::os::fd::OwnedFd,
        access: UsbAccess,
    ) -> io::Result<DeviceId> {
        let device = Device::from_fd(fd).await?;
        self.attach(device, None, access)
    }
    fn attach(
        &mut self,
        device: Device,
        native_id: Option<::nusb::DeviceId>,
        access: UsbAccess,
    ) -> io::Result<DeviceId> {
        if access.interfaces.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "authorize at least one USB interface",
            ));
        }
        if self.attached.len() >= 32 || self.events.len() >= 64 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "USB attachment queue full",
            ));
        }
        let speed = match device.speed() {
            Some(Speed::Low) => UsbSpeed::Low,
            Some(Speed::Full) => UsbSpeed::Full,
            Some(Speed::High) => UsbSpeed::High,
            Some(Speed::Super) => UsbSpeed::Super,
            Some(Speed::SuperPlus) => UsbSpeed::SuperPlus,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "USB connection speed unavailable",
                ));
            }
        };
        let id = DeviceId(self.next_id);
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("USB device IDs exhausted"))?;
        let info = UsbDevice {
            id,
            speed,
            descriptor: device
                .device_descriptor()
                .as_bytes()
                .try_into()
                .map_err(io::Error::other)?,
        };
        self.events.push_back(UsbMessage::Attach(info.clone()));
        diagnostic(&format!("USB attachment {id:?} authorized"));
        self.attached.insert(
            id,
            Attachment {
                device,
                info,
                native_id,
                access,
                claimed: BTreeMap::new(),
                seen: HashSet::new(),
                endpoints: HashMap::new(),
            },
        );
        Ok(id)
    }
    pub async fn detach(&mut self, id: DeviceId) -> io::Result<()> {
        self.release(id).await
    }
    fn complete(&mut self, key: (DeviceId, TransferId), result: TransferResult) {
        if result.status == UsbStatus::Disconnected {
            diagnostic(&format!("USB disconnected completion {key:?}"));
        }
        if self.pending.remove(&key).is_none() {
            return;
        }
        for (index, chunk) in result.data.chunks(MAX_USB_CHUNK).enumerate() {
            self.events.push_back(UsbMessage::Data(UsbData {
                device: key.0,
                transfer: key.1,
                offset: (index * MAX_USB_CHUNK) as u32,
                data: chunk.to_vec().into(),
            }));
        }
        self.events.push_back(UsbMessage::Complete(UsbCompletion {
            device: key.0,
            transfer: key.1,
            status: result.status,
            actual_length: result.actual,
        }));
    }
    fn cancel(&mut self, key: (DeviceId, TransferId), status: UsbStatus) {
        if let Some(p) = self.pending.get_mut(&key)
            && let Some(abort) = p.abort.take()
        {
            abort.abort();
        }
        self.complete(key, TransferResult::status(status));
    }
    fn schedule(&mut self, key: (DeviceId, TransferId)) -> io::Result<()> {
        let p = self.pending.get_mut(&key).unwrap();
        let a = self
            .attached
            .get_mut(&key.0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "USB device detached"))?;
        let device = a.device.clone();
        let claimed = a.claimed.clone();
        let request = p.request.clone();
        let endpoint = match request.operation {
            UsbOperation::Transfer { endpoint, .. } | UsbOperation::ClearHalt { endpoint } => {
                Some(a.endpoints.entry(endpoint).or_default().clone())
            }
            _ => None,
        };
        let output = std::mem::take(&mut p.output);
        let deadline = p.deadline;
        let (abort, registration) = AbortHandle::new_pair();
        p.abort = Some(abort);
        self.tasks.push(Box::pin(async move {
            Abortable::new(
                async move {
                    let result = futures_lite::future::race(
                        async move {
                            // Wait locally without blocking OUT data or cancellation delivery.
                            // nusb permits only one live handle per endpoint.
                            let _guard = match endpoint.as_ref() {
                                Some(gate) => Some(gate.lock().await),
                                None => None,
                            };
                            execute(device, claimed, request, output).await
                        },
                        async move {
                            async_io::Timer::at(deadline).await;
                            TransferResult::status(UsbStatus::TimedOut)
                        },
                    )
                    .await;
                    Finished {
                        key,
                        result,
                        claim: None,
                    }
                },
                registration,
            )
            .await
            .ok()
        }));
        Ok(())
    }
    fn expired(&mut self) {
        let now = Instant::now();
        let expired: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(k, _)| *k)
            .collect();
        for key in expired {
            self.cancel(key, UsbStatus::TimedOut);
        }
    }
}
impl UsbCapture for NusbCapture {
    async fn devices(&mut self) -> io::Result<Vec<UsbDevice>> {
        Ok(self.attached.values().map(|a| a.info.clone()).collect())
    }
    async fn submit(&mut self, request: UsbRequest) -> io::Result<()> {
        UsbMessage::Request(request.clone())
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        if self.pending.len() >= MAX_PENDING || !self.events.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "drain USB events before submitting more work",
            ));
        }
        let key = (request.device, request.id);
        if self.pending.values().any(|p| {
            p.request.device == request.device
                && matches!(
                    p.request.operation,
                    UsbOperation::ClaimInterface { .. }
                        | UsbOperation::ReleaseInterface { .. }
                        | UsbOperation::SetConfiguration { .. }
                        | UsbOperation::SetAlternateSetting { .. }
                        | UsbOperation::Reset
                )
        }) && !matches!(request.operation, UsbOperation::Cancel { .. })
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "USB interface state change in progress",
            ));
        }
        // A state change must wait for earlier URBs, rather than report a
        // fabricated device error while descriptor/control reads are finishing.
        if matches!(
            request.operation,
            UsbOperation::ClaimInterface { .. }
                | UsbOperation::ReleaseInterface { .. }
                | UsbOperation::SetConfiguration { .. }
                | UsbOperation::SetAlternateSetting { .. }
                | UsbOperation::Reset
        ) && self.pending.keys().any(|k| k.0 == request.device)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "USB transfers before state change are still active",
            ));
        }
        let a = self.attached.get_mut(&request.device).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("USB device {:?} not locally authorized", request.device),
            )
        })?;
        // Limit retained IDs as well as active requests. Reauthorize with a new attachment ID
        // after one million requests rather than allowing unbounded replay bookkeeping.
        if a.seen.len() >= 1_000_000 {
            return Err(io::Error::other(
                "USB attachment request ID budget exhausted",
            ));
        }
        if a.seen.contains(&request.id) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "USB request ID reused",
            ));
        }
        let (input, length) = transfer_shape(&request.operation);
        if self.pending.values().map(|p| p.length).sum::<usize>() + length > BUFFER_BUDGET {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "USB buffer budget exceeded",
            ));
        }
        a.seen.insert(request.id);
        if a.info.descriptor[8..10] == [0x37, 0x35] && a.seen.len() <= 40 {
            diagnostic(&format!(
                "USB gamepad request {key:?}: {:?}",
                request.operation
            ));
        }
        self.pending.insert(
            key,
            Pending {
                request: request.clone(),
                output: vec![],
                length,
                input,
                deadline: Instant::now() + Duration::from_millis(request.timeout_ms.into()),
                abort: None,
                rejected: None,
            },
        );
        if let UsbOperation::Cancel { transfer } = request.operation {
            let target = (request.device, transfer);
            let exists = self.pending.contains_key(&target);
            self.cancel(target, UsbStatus::Cancelled);
            self.complete(
                key,
                TransferResult::status(if exists {
                    UsbStatus::Success
                } else {
                    UsbStatus::Error
                }),
            );
            return Ok(());
        }
        let management = matches!(
            request.operation,
            UsbOperation::ClaimInterface { .. }
                | UsbOperation::ReleaseInterface { .. }
                | UsbOperation::SetConfiguration { .. }
                | UsbOperation::SetAlternateSetting { .. }
                | UsbOperation::Reset
        );
        if management {
            let busy = self
                .pending
                .keys()
                .any(|k| k.0 == request.device && *k != key);
            if busy {
                self.complete(key, TransferResult::status(UsbStatus::Error));
                return Ok(());
            }
            self.schedule_management(key)?;
            return Ok(());
        }
        if !authorized(a, &request.operation) {
            if !input && length != 0 {
                // OUT data follows the request on the reliable stream. Consume
                // its bounded payload before completing a rejected transfer.
                self.pending.get_mut(&key).unwrap().rejected = Some(UsbStatus::PermissionDenied);
            } else {
                self.complete(key, TransferResult::status(UsbStatus::PermissionDenied));
            }
            return Ok(());
        }
        if input || length == 0 {
            self.schedule(key)?;
        }
        Ok(())
    }
    async fn write_data(&mut self, data: UsbData) -> io::Result<()> {
        UsbMessage::Data(data.clone())
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let key = (data.device, data.transfer);
        let p = self
            .pending
            .get_mut(&key)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "unknown USB OUT request"))?;
        if p.input
            || p.abort.is_some()
            || data.offset as usize != p.output.len()
            || p.output.len() + data.data.len() > p.length
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "USB OUT direction, offset or length invalid",
            ));
        }
        p.output.extend_from_slice(&data.data);
        if p.output.len() == p.length {
            if let Some(status) = p.rejected {
                self.complete(key, TransferResult::status(status));
            } else {
                self.schedule(key)?;
            }
        }
        Ok(())
    }
    async fn next_event(&mut self) -> io::Result<Option<UsbMessage>> {
        loop {
            self.expired();
            if let Some(event) = self.events.pop_front() {
                return Ok(Some(event));
            }
            enum Wake {
                Task(Option<Finished>),
                #[cfg(not(target_os = "android"))]
                Hotplug(Box<::nusb::hotplug::HotplugEvent>),
                Tick,
            }
            let deadline = self.pending.values().map(|p| p.deadline).min();
            let tasks = &mut self.tasks;
            #[cfg(not(target_os = "android"))]
            let watch = &mut self.watch;
            let task = async {
                if tasks.is_empty() {
                    std::future::pending::<Wake>().await
                } else {
                    Wake::Task(tasks.next().await.flatten())
                }
            };
            #[cfg(not(target_os = "android"))]
            let hotplug = async {
                if let Some(watch) = watch
                    && let Some(event) = watch.next().await
                {
                    return Wake::Hotplug(Box::new(event));
                }
                std::future::pending::<Wake>().await
            };
            #[cfg(target_os = "android")]
            let hotplug = std::future::pending::<Wake>();
            let tick = async {
                if let Some(deadline) = deadline {
                    async_io::Timer::at(deadline).await;
                    Wake::Tick
                } else {
                    std::future::pending::<Wake>().await
                }
            };
            match futures_lite::future::race(task, futures_lite::future::race(hotplug, tick)).await
            {
                Wake::Task(Some(done)) => {
                    let disconnected = done.result.status == UsbStatus::Disconnected;
                    if self.pending.contains_key(&done.key) {
                        if let Some((interface, claim)) = done.claim
                            && let Some(a) = self.attached.get_mut(&done.key.0)
                        {
                            a.claimed.insert(interface, claim);
                        }
                        self.complete(done.key, done.result);
                    }
                    if disconnected {
                        self.release(done.key.0).await?;
                    }
                }
                #[cfg(not(target_os = "android"))]
                Wake::Hotplug(event) => {
                    let ::nusb::hotplug::HotplugEvent::Disconnected(native) = *event else {
                        continue;
                    };
                    let ids: Vec<_> = self
                        .attached
                        .iter()
                        .filter(|(_, a)| a.native_id == Some(native))
                        .map(|(id, _)| *id)
                        .collect();
                    for id in ids {
                        self.release(id).await?;
                    }
                }
                _ => (),
            }
        }
    }
    async fn release(&mut self, id: DeviceId) -> io::Result<()> {
        diagnostic(&format!("USB release attachment {id:?}"));
        let keys: Vec<_> = self.pending.keys().filter(|k| k.0 == id).copied().collect();
        for key in keys {
            self.cancel(key, UsbStatus::Disconnected);
        }
        // Poll aborted tasks once to drop their endpoint/interface handles before returning.
        while let Some(Some(finished)) = self.tasks.next().now_or_never() {
            if let Some(done) = finished
                && self.pending.contains_key(&done.key)
            {
                if let Some((interface, claim)) = done.claim
                    && let Some(a) = self.attached.get_mut(&done.key.0)
                {
                    a.claimed.insert(interface, claim);
                }
                self.complete(done.key, done.result);
            }
        }
        if self.attached.remove(&id).is_some() {
            self.events.push_back(UsbMessage::Detach { device: id });
        }
        Ok(())
    }
}
use futures_util::FutureExt;
impl NusbCapture {
    fn schedule_management(&mut self, key: (DeviceId, TransferId)) -> io::Result<()> {
        let p = self.pending.get_mut(&key).unwrap();
        let a = self.attached.get_mut(&key.0).unwrap();
        if !authorized(a, &p.request.operation) {
            self.complete(key, TransferResult::status(UsbStatus::PermissionDenied));
            return Ok(());
        }
        let operation = p.request.operation.clone();
        if matches!(
            operation,
            UsbOperation::SetConfiguration { .. } | UsbOperation::Reset
        ) && !a.claimed.is_empty()
        {
            self.complete(key, TransferResult::status(UsbStatus::Error));
            return Ok(());
        }
        if let UsbOperation::ClaimInterface { interface } = operation
            && a.claimed.contains_key(&interface)
        {
            self.complete(key, TransferResult::status(UsbStatus::Success));
            return Ok(());
        }
        let interface = match operation {
            UsbOperation::ReleaseInterface { interface } => a.claimed.remove(&interface),
            UsbOperation::SetAlternateSetting { interface, .. } => {
                a.claimed.get(&interface).cloned()
            }
            _ => None,
        };
        let device = a.device.clone();
        let deadline = p.deadline;
        let (abort, registration) = AbortHandle::new_pair();
        p.abort = Some(abort);
        self.tasks.push(Box::pin(async move {
            Abortable::new(
                async move {
                    let management = async move {
                        let mut claim = None;
                        let result: Result<(), ::nusb::Error> = match operation {
                            UsbOperation::ClaimInterface { interface } => {
                                match device.detach_and_claim_interface(interface).await {
                                    Ok(i) => {
                                        claim = Some((interface, i));
                                        Ok(())
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                            UsbOperation::ReleaseInterface { .. } => {
                                if let Some(i) = interface {
                                    i.release().await
                                } else {
                                    Ok(())
                                }
                            }
                            UsbOperation::SetAlternateSetting { alternate, .. } => {
                                if let Some(i) = interface {
                                    i.set_alt_setting(alternate).await
                                } else {
                                    return Finished {
                                        key,
                                        result: TransferResult::status(UsbStatus::PermissionDenied),
                                        claim: None,
                                    };
                                }
                            }
                            UsbOperation::SetConfiguration { configuration } => {
                                device.set_configuration(configuration).await
                            }
                            UsbOperation::Reset => device.reset().await,
                            _ => {
                                return Finished {
                                    key,
                                    result: TransferResult::status(UsbStatus::Unsupported),
                                    claim: None,
                                };
                            }
                        };
                        let status = match result {
                            Ok(()) => UsbStatus::Success,
                            Err(e) => {
                                diagnostic(&format!("USB management {key:?}: {e:?}"));
                                io_status(e.into())
                            }
                        };
                        Finished {
                            key,
                            result: TransferResult::status(status),
                            claim,
                        }
                    };
                    futures_lite::future::race(management, async move {
                        async_io::Timer::at(deadline).await;
                        Finished {
                            key,
                            result: TransferResult::status(UsbStatus::TimedOut),
                            claim: None,
                        }
                    })
                    .await
                },
                registration,
            )
            .await
            .ok()
        }));
        Ok(())
    }
}
fn transfer_shape(operation: &UsbOperation) -> (bool, usize) {
    match operation {
        UsbOperation::Control { setup } => (
            setup[0] & 0x80 != 0,
            u16::from_le_bytes([setup[6], setup[7]]) as usize,
        ),
        UsbOperation::Transfer {
            endpoint, length, ..
        } => (endpoint & 0x80 != 0, *length as usize),
        _ => (false, 0),
    }
}
fn endpoint_interface(a: &Attachment, endpoint: u8) -> Option<&Interface> {
    a.claimed.values().find(|i| {
        i.descriptor()
            .is_some_and(|d| d.endpoints().any(|e| e.address() == endpoint))
    })
}
fn authorized(a: &Attachment, operation: &UsbOperation) -> bool {
    match operation {
        UsbOperation::ClaimInterface { interface }
        | UsbOperation::ReleaseInterface { interface }
        | UsbOperation::SetAlternateSetting { interface, .. } => {
            a.access.interfaces.contains(interface)
        }
        UsbOperation::Transfer { endpoint, .. } | UsbOperation::ClearHalt { endpoint } => {
            endpoint_interface(a, *endpoint).is_some()
        }
        UsbOperation::Control { setup } => match setup[0] & 0x1f {
            1 => a.claimed.contains_key(&setup[4]),
            2 => endpoint_interface(a, setup[4]).is_some(),
            _ => a.access.device_control,
        },
        UsbOperation::SetConfiguration { .. } | UsbOperation::Reset => a.access.device_control,
        UsbOperation::Cancel { .. } => true,
    }
}
fn io_status(error: io::Error) -> UsbStatus {
    match error.kind() {
        io::ErrorKind::PermissionDenied => UsbStatus::PermissionDenied,
        io::ErrorKind::Unsupported => UsbStatus::Unsupported,
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionAborted => UsbStatus::Disconnected,
        _ => UsbStatus::Error,
    }
}
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
fn diagnostic(message: &str) {
    unsafe extern "C" {
        fn __android_log_write(
            priority: i32,
            tag: *const std::ffi::c_char,
            text: *const std::ffi::c_char,
        ) -> i32;
    }
    if let Ok(message) = std::ffi::CString::new(message) {
        // SAFETY: Android logging consumes both NUL-terminated strings during the call.
        unsafe {
            __android_log_write(5, c"HamsterUsb".as_ptr(), message.as_ptr());
        }
    }
}
#[cfg(not(target_os = "android"))]
fn diagnostic(message: &str) {
    eprintln!("{message}");
}
fn transfer_status(error: TransferError) -> UsbStatus {
    match error {
        TransferError::Cancelled => UsbStatus::TimedOut,
        TransferError::Stall => UsbStatus::Stall,
        TransferError::Disconnected => UsbStatus::Disconnected,
        TransferError::InvalidArgument => UsbStatus::Unsupported,
        _ => UsbStatus::Error,
    }
}
async fn endpoint_transfer<E: BulkOrInterrupt, D: EndpointDirection>(
    interface: &Interface,
    address: u8,
    length: usize,
    output: Vec<u8>,
) -> TransferResult {
    let mut endpoint = match interface.endpoint::<E, D>(address) {
        Ok(e) => e,
        Err(e) => return TransferResult::status(io_status(e.into())),
    };
    let input = address & 0x80 != 0;
    // usbfs/nusb receive whole packets, including for short protocol records
    // such as mass-storage CSW (13 bytes). Preserve short packets, and report
    // overflow rather than silently discarding bytes beyond the host buffer.
    let buffer = if input {
        Buffer::new(length.max(1).div_ceil(endpoint.max_packet_size()) * endpoint.max_packet_size())
    } else {
        Buffer::from(output)
    };
    endpoint.submit(buffer);
    let done = endpoint.next_complete().await;
    if input && done.actual_len > length {
        return TransferResult::status(UsbStatus::Error);
    }
    TransferResult {
        status: done
            .status
            .err()
            .map(transfer_status)
            .unwrap_or(UsbStatus::Success),
        data: if input {
            done.buffer[..done.actual_len].to_vec()
        } else {
            vec![]
        },
        actual: done.actual_len as u32,
    }
}
async fn execute(
    _device: Device,
    claimed: BTreeMap<u8, Interface>,
    request: UsbRequest,
    output: Vec<u8>,
) -> TransferResult {
    let timeout = Duration::from_millis(request.timeout_ms.into());
    match request.operation {
        UsbOperation::Transfer {
            endpoint,
            kind,
            length,
        } => {
            let interface = claimed.values().find(|i| {
                i.descriptor()
                    .is_some_and(|d| d.endpoints().any(|e| e.address() == endpoint))
            });
            let Some(i) = interface else {
                return TransferResult::status(UsbStatus::PermissionDenied);
            };
            match (kind, endpoint & 0x80 != 0) {
                (TransferKind::Bulk, true) => {
                    endpoint_transfer::<Bulk, In>(i, endpoint, length as usize, output).await
                }
                (TransferKind::Bulk, false) => {
                    endpoint_transfer::<Bulk, Out>(i, endpoint, length as usize, output).await
                }
                (TransferKind::Interrupt, true) => {
                    endpoint_transfer::<Interrupt, In>(i, endpoint, length as usize, output).await
                }
                (TransferKind::Interrupt, false) => {
                    endpoint_transfer::<Interrupt, Out>(i, endpoint, length as usize, output).await
                }
            }
        }
        UsbOperation::Control { setup } => {
            let control_type = match (setup[0] >> 5) & 3 {
                0 => ControlType::Standard,
                1 => ControlType::Class,
                2 => ControlType::Vendor,
                _ => return TransferResult::status(UsbStatus::Unsupported),
            };
            let recipient = match setup[0] & 31 {
                0 => Recipient::Device,
                1 => Recipient::Interface,
                2 => Recipient::Endpoint,
                3 => Recipient::Other,
                _ => return TransferResult::status(UsbStatus::Unsupported),
            };
            let value = u16::from_le_bytes([setup[2], setup[3]]);
            let index = u16::from_le_bytes([setup[4], setup[5]]);
            let length = u16::from_le_bytes([setup[6], setup[7]]);
            // Standard state-changing requests must use dedicated operations so bookkeeping
            // and OS driver state cannot be bypassed through a raw setup packet.
            if control_type == ControlType::Standard && matches!(setup[1], 1 | 3 | 5 | 9 | 11) {
                return TransferResult::status(UsbStatus::Unsupported);
            }
            let interface = if recipient == Recipient::Interface {
                claimed.get(&setup[4])
            } else if recipient == Recipient::Endpoint {
                claimed.values().find(|i| {
                    i.descriptor()
                        .is_some_and(|d| d.endpoints().any(|e| e.address() == setup[4]))
                })
            } else {
                claimed.values().next()
            };
            if setup[0] & 0x80 != 0 {
                let control = ControlIn {
                    control_type,
                    recipient,
                    request: setup[1],
                    value,
                    index,
                    length,
                };
                let result = if let Some(i) = interface {
                    i.control_in(control, timeout).await
                } else {
                    #[cfg(not(target_os = "windows"))]
                    {
                        _device.control_in(control, timeout).await
                    }
                    #[cfg(target_os = "windows")]
                    {
                        return TransferResult::status(UsbStatus::Unsupported);
                    }
                };
                match result {
                    Ok(data) => TransferResult {
                        actual: data.len() as u32,
                        data,
                        status: UsbStatus::Success,
                    },
                    Err(e) => TransferResult::status(transfer_status(e)),
                }
            } else {
                let control = ControlOut {
                    control_type,
                    recipient,
                    request: setup[1],
                    value,
                    index,
                    data: &output,
                };
                let result = if let Some(i) = interface {
                    i.control_out(control, timeout).await
                } else {
                    #[cfg(not(target_os = "windows"))]
                    {
                        _device.control_out(control, timeout).await
                    }
                    #[cfg(target_os = "windows")]
                    {
                        return TransferResult::status(UsbStatus::Unsupported);
                    }
                };
                match result {
                    Ok(()) => TransferResult {
                        actual: output.len() as u32,
                        data: vec![],
                        status: UsbStatus::Success,
                    },
                    Err(e) => TransferResult::status(transfer_status(e)),
                }
            }
        }
        UsbOperation::ClearHalt { endpoint } => {
            let Some(i) = claimed.values().find(|i| {
                i.descriptor()
                    .is_some_and(|d| d.endpoints().any(|e| e.address() == endpoint))
            }) else {
                return TransferResult::status(UsbStatus::PermissionDenied);
            };
            // Use a bulk endpoint only when its descriptor says bulk; interrupt otherwise.
            macro_rules! clear {
                ($ty:ty,$dir:ty) => {
                    match i.endpoint::<$ty, $dir>(endpoint) {
                        Ok(mut ep) => match ep.clear_halt().await {
                            Ok(()) => UsbStatus::Success,
                            Err(e) => io_status(e.into()),
                        },
                        Err(e) => io_status(e.into()),
                    }
                };
            }
            let bulk = i.descriptor().unwrap().endpoints().any(|e| {
                e.address() == endpoint
                    && e.transfer_type() == ::nusb::descriptors::TransferType::Bulk
            });
            let status = match (bulk, endpoint & 0x80 != 0) {
                (true, true) => clear!(Bulk, In),
                (true, false) => clear!(Bulk, Out),
                (false, true) => clear!(Interrupt, In),
                (false, false) => clear!(Interrupt, Out),
            };
            TransferResult::status(status)
        }
        _ => TransferResult::status(UsbStatus::Unsupported),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoint_wait_does_not_block_other_endpoints_or_cancellation() {
        futures_lite::future::block_on(async {
            let endpoint = Arc::new(futures_util::lock::Mutex::new(()));
            let other = futures_util::lock::Mutex::new(());
            let active = endpoint.lock().await;
            let mut waiting = Box::pin(endpoint.lock());
            assert!(waiting.as_mut().now_or_never().is_none());
            assert!(other.lock().now_or_never().is_some());
            // A cancelled queued URB must not retain ownership or block reuse.
            drop(waiting);
            drop(active);
            assert!(endpoint.lock().now_or_never().is_some());
        });
    }
    #[test]
    fn rejected_out_consumes_all_chunks_before_terminal_completion() {
        futures_lite::future::block_on(async {
            let mut usb = NusbCapture {
                attached: HashMap::new(),
                next_id: 1,
                pending: HashMap::new(),
                tasks: FuturesUnordered::new(),
                events: VecDeque::new(),
                #[cfg(not(target_os = "android"))]
                watch: None,
            };
            let request = UsbRequest {
                device: DeviceId(1),
                id: TransferId(7),
                timeout_ms: 1000,
                operation: UsbOperation::Transfer {
                    endpoint: 1,
                    kind: TransferKind::Bulk,
                    length: 4,
                },
            };
            usb.pending.insert(
                (request.device, request.id),
                Pending {
                    request,
                    output: vec![],
                    length: 4,
                    input: false,
                    deadline: Instant::now() + Duration::from_secs(1),
                    abort: None,
                    rejected: Some(UsbStatus::PermissionDenied),
                },
            );
            for offset in [0, 2] {
                usb.write_data(UsbData {
                    device: DeviceId(1),
                    transfer: TransferId(7),
                    offset,
                    data: vec![1, 2].into(),
                })
                .await
                .unwrap();
                if offset == 0 {
                    assert!(usb.events.is_empty());
                }
            }
            assert!(usb.pending.is_empty());
            assert!(matches!(
                usb.events.pop_front(),
                Some(UsbMessage::Complete(UsbCompletion {
                    status: UsbStatus::PermissionDenied,
                    actual_length: 0,
                    ..
                }))
            ));
            assert!(usb.events.is_empty());
        });
    }
    #[test]
    fn setup_direction_and_zero_length_are_preserved() {
        assert_eq!(
            transfer_shape(&UsbOperation::Control {
                setup: [0x80, 6, 0, 1, 0, 0, 18, 0]
            }),
            (true, 18)
        );
        assert_eq!(
            transfer_shape(&UsbOperation::Transfer {
                endpoint: 1,
                kind: TransferKind::Bulk,
                length: 0
            }),
            (false, 0)
        );
    }
}
