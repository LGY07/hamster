//! Bounded loopback USB/IP server. Remote transport remains the authenticated rat session.
use super::keyboard::{CONFIG as KEYBOARD_CONFIG, DEVICE as KEYBOARD_DEVICE, Keyboard};
use super::*;
use rat_core::input::{DeviceId, usb::*};
use std::{
    collections::{HashMap, VecDeque},
    io::{Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    time::{Duration, Instant},
};
#[cfg(all(target_os = "windows", feature = "usbip-win2"))]
use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
};

const LIMIT: usize = 32;
const BUDGET: usize = 4 * 1024 * 1024;
struct Device {
    info: UsbDevice,
    config: Vec<u8>,
    endpoints: HashMap<u8, TransferKind>,
    interfaces: Vec<u8>,
    discovery: Option<TransferId>,
    ready: bool,
    keyboard: Option<Keyboard>,
}
struct Client {
    socket: TcpStream,
    input: Vec<u8>,
    output: VecDeque<u8>,
    device: Option<DeviceId>,
    deadline: Instant,
}
struct Pending {
    device: DeviceId,
    client: Option<usize>,
    sequence: u32,
    input: bool,
    length: u32,
    data: Vec<u8>,
    unlink: bool,
    deadline: Instant,
    followups: VecDeque<UsbOperation>,
    short_not_ok: bool,
    management: bool,
    cancel_target: Option<TransferId>,
}
/// Shared server consumed by Linux vhci-hcd and Windows usbip-win2.
/// Call `pump` continuously from a blocking device worker, including during network idle.
pub struct UsbIpBridge {
    listener: TcpListener,
    devices: HashMap<DeviceId, Device>,
    clients: HashMap<usize, Client>,
    pending: HashMap<TransferId, Pending>,
    outbound: VecDeque<UsbMessage>,
    next_id: u64,
    next_client: usize,
    #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
    system_client: Option<PathBuf>,
    #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
    imports: HashMap<DeviceId, Option<Child>>,
    #[cfg(target_os = "linux")]
    linux_system: bool,
    #[cfg(target_os = "linux")]
    linux_imports: HashMap<DeviceId, super::linux::Import>,
}
impl UsbIpBridge {
    pub fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            devices: HashMap::new(),
            clients: HashMap::new(),
            pending: HashMap::new(),
            outbound: VecDeque::new(),
            next_id: 1,
            next_client: 1,
            #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
            system_client: None,
            #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
            imports: HashMap::new(),
            #[cfg(target_os = "linux")]
            linux_system: false,
            #[cfg(target_os = "linux")]
            linux_imports: HashMap::new(),
        })
    }
    /// Enable with Linux vhci sysfs or the Windows driver and CLI. Installation,
    /// module loading and OS authorization remain explicit administrator operations.
    pub fn system() -> io::Result<Option<Self>> {
        #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
        let paths = {
            if !super::installer::driver_running()? {
                return Ok(None);
            }
            vec![
                std::env::var_os("ProgramFiles")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("C:/Program Files"))
                    .join("USBip/usbip.exe"),
            ]
        };
        #[cfg(target_os = "linux")]
        {
            if !super::linux::available() {
                return Ok(None);
            }
            let mut bridge = Self::bind()?;
            bridge.linux_system = true;
            Ok(Some(bridge))
        }
        #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
        {
            let Some(path) = paths.into_iter().find(|path| path.is_file()) else {
                return Ok(None);
            };
            let mut bridge = Self::bind()?;
            bridge.system_client = Some(path);
            bridge.add_keyboard()?;
            Ok(Some(bridge))
        }
        #[cfg(not(any(
            target_os = "linux",
            all(target_os = "windows", feature = "usbip-win2")
        )))]
        {
            Ok(None)
        }
    }
    #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
    fn add_keyboard(&mut self) -> io::Result<()> {
        if self.devices.contains_key(&super::keyboard::ID) {
            return Err(invalid("synthetic keyboard id collision"));
        }
        self.devices.insert(
            super::keyboard::ID,
            Device {
                info: UsbDevice {
                    id: super::keyboard::ID,
                    speed: UsbSpeed::Full,
                    descriptor: KEYBOARD_DEVICE,
                },
                config: KEYBOARD_CONFIG.to_vec(),
                endpoints: HashMap::from([(0x81, TransferKind::Interrupt)]),
                interfaces: vec![0],
                discovery: None,
                ready: true,
                keyboard: Some(Keyboard::default()),
            },
        );
        Ok(())
    }
    /// Update the local HID keyboard state. Windows generates typematic repeats from this held state.
    pub fn set_keyboard_key(&mut self, usage: u16, pressed: bool) -> io::Result<()> {
        let keyboard = self
            .devices
            .get_mut(&super::keyboard::ID)
            .and_then(|device| device.keyboard.as_mut())
            .ok_or_else(|| invalid("synthetic keyboard unavailable"))?;
        if keyboard.set(usage, pressed) {
            Ok(())
        } else {
            Err(invalid("unsupported keyboard usage"))
        }
    }
    pub fn release_keyboard(&mut self) {
        if let Some(keyboard) = self
            .devices
            .get_mut(&super::keyboard::ID)
            .and_then(|device| device.keyboard.as_mut())
        {
            keyboard.release_all();
        }
    }
    pub fn has_keyboard(&self) -> bool {
        self.devices
            .get(&super::keyboard::ID)
            .is_some_and(|device| device.keyboard.is_some())
    }
    pub fn port(&self) -> io::Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }
    pub fn bus_id(device: DeviceId) -> String {
        format!("rat-{}", device.0)
    }
    fn request(
        &mut self,
        device: DeviceId,
        operation: UsbOperation,
        pending: Pending,
    ) -> io::Result<TransferId> {
        if self.pending.len() >= LIMIT
            || self.outbound.len() >= 64
            || self
                .pending
                .values()
                .map(|p| p.length as usize)
                .sum::<usize>()
                + pending.length as usize
                > BUDGET
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "USB bridge queue full",
            ));
        }
        let id = TransferId(self.next_id);
        if matches!(
            operation,
            UsbOperation::ReleaseInterface { .. }
                | UsbOperation::SetConfiguration { .. }
                | UsbOperation::ClaimInterface { .. }
                | UsbOperation::SetAlternateSetting { .. }
        ) {
            eprintln!(
                "USB management device={} transfer={} operation={operation:?}",
                device.0, id.0
            );
        }
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| invalid("USB transfer id exhausted"))?;
        self.pending.insert(id, pending);
        self.outbound.push_back(UsbMessage::Request(UsbRequest {
            device,
            id,
            timeout_ms: 60_000,
            operation,
        }));
        Ok(id)
    }
    fn internal(device: DeviceId, length: u32) -> Pending {
        Pending {
            device,
            client: None,
            sequence: 0,
            input: length != 0,
            length,
            data: Vec::new(),
            unlink: false,
            deadline: Instant::now() + Duration::from_secs(65),
            followups: VecDeque::new(),
            short_not_ok: false,
            management: false,
            cancel_target: None,
        }
    }
    pub fn receive(&mut self, message: &UsbMessage) -> io::Result<()> {
        message
            .validate()
            .map_err(|_| invalid("invalid rat USB message"))?;
        match message {
            UsbMessage::Attach(info) => {
                if self.devices.len() >= 16 || self.devices.contains_key(&info.id) {
                    return Err(invalid("USB attachment limit or duplicate id"));
                }
                let id = self.request(
                    info.id,
                    UsbOperation::Control {
                        setup: [0x80, 6, 0, 2, 0, 0, 9, 0],
                    },
                    Self::internal(info.id, 9),
                )?;
                self.devices.insert(
                    info.id,
                    Device {
                        info: info.clone(),
                        config: Vec::new(),
                        endpoints: HashMap::new(),
                        interfaces: Vec::new(),
                        discovery: Some(id),
                        ready: false,
                        keyboard: None,
                    },
                );
            }
            UsbMessage::Detach { device } => self.detach(*device),
            UsbMessage::Data(data) => {
                if self.pending.values().map(|p| p.data.len()).sum::<usize>() + data.data.len()
                    > BUDGET
                {
                    return Err(invalid("USB IN buffer budget exceeded"));
                }
                let p = self
                    .pending
                    .get_mut(&data.transfer)
                    .ok_or_else(|| invalid("unknown USB IN transfer"))?;
                if p.device != data.device
                    || !p.input
                    || data.offset as usize != p.data.len()
                    || p.data.len() + data.data.len() > p.length as usize
                {
                    return Err(invalid("USB IN direction, offset or length invalid"));
                }
                p.data.extend_from_slice(&data.data);
            }
            UsbMessage::Complete(done) => self.complete(done)?,
            _ => return Err(invalid("unexpected host-bound USB message")),
        }
        Ok(())
    }
    fn complete(&mut self, done: &UsbCompletion) -> io::Result<()> {
        if done.status != UsbStatus::Success {
            eprintln!(
                "USB completion device={} transfer={} status={:?} actual_length={}",
                done.device.0, done.transfer.0, done.status, done.actual_length
            );
        }
        let mut p = self
            .pending
            .remove(&done.transfer)
            .ok_or_else(|| invalid("unknown USB completion"))?;
        if p.device != done.device
            || done.actual_length > p.length
            || (p.input && done.actual_length as usize != p.data.len())
        {
            return Err(invalid("USB completion length or device invalid"));
        }
        if done.status == UsbStatus::Success
            && let Some(target) = p.cancel_target
            && let Some(target) = self.pending.get_mut(&target)
        {
            target.client = None;
        }
        // Successful USB/IP UNLINK replaces the target's RET_SUBMIT. The rat
        // protocol still requires both independent terminal completions.
        if done.status == UsbStatus::Cancelled
            && self
                .pending
                .values()
                .any(|cancel| cancel.cancel_target == Some(done.transfer))
        {
            return Ok(());
        }
        if done.status == UsbStatus::Success
            && let Some(operation) = p.followups.pop_front()
        {
            self.request(done.device, operation, p)?;
            return Ok(());
        }
        if let Some(client) = p.client {
            if let Some(c) = self.clients.get_mut(&client) {
                let mut header = [0_u8; 48];
                header[..4].copy_from_slice(&(if p.unlink { 4_u32 } else { 3_u32 }).to_be_bytes());
                header[4..8].copy_from_slice(&p.sequence.to_be_bytes());
                let code = if p.short_not_ok
                    && done.status == UsbStatus::Success
                    && done.actual_length < p.length
                {
                    -121_i32
                } else if p.unlink && done.status == UsbStatus::Success {
                    -104_i32
                } else {
                    status(done.status)
                };
                header[20..24].copy_from_slice(&code.to_be_bytes());
                if !p.unlink {
                    header[24..28].copy_from_slice(&done.actual_length.to_be_bytes());
                }
                if c.output.len() + 48 + p.data.len() > BUDGET {
                    return Err(invalid("USB client output budget exceeded"));
                }
                c.output.extend(header);
                if p.input {
                    c.output.extend(p.data);
                }
            }
        } else if self
            .devices
            .get(&done.device)
            .is_some_and(|d| d.discovery == Some(done.transfer))
        {
            if done.status != UsbStatus::Success {
                self.detach(done.device);
                return Ok(());
            }
            let d = self.devices.get_mut(&done.device).unwrap();
            if d.config.is_empty() {
                if p.data.len() != 9 || p.data[0] != 9 || p.data[1] != 2 {
                    return Err(invalid("invalid USB configuration header"));
                }
                let len = u16::from_le_bytes([p.data[2], p.data[3]]);
                if !(9..=16384).contains(&len) {
                    return Err(invalid("USB configuration size invalid"));
                }
                d.config = p.data;
                let id = self.request(
                    done.device,
                    UsbOperation::Control {
                        setup: [0x80, 6, 0, 2, 0, 0, len as u8, (len >> 8) as u8],
                    },
                    Self::internal(done.device, len.into()),
                )?;
                self.devices.get_mut(&done.device).unwrap().discovery = Some(id);
            } else {
                let (interfaces, endpoints) = parse_config(&p.data)?;
                d.config = p.data;
                d.interfaces = interfaces;
                d.endpoints = endpoints;
                d.discovery = None;
                d.ready = true;
            }
        }
        Ok(())
    }
    fn detach(&mut self, device: DeviceId) {
        #[cfg(target_os = "linux")]
        self.linux_imports.remove(&device);
        #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
        if let Some(Some(mut child)) = self.imports.remove(&device) {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.devices.remove(&device);
        self.pending.retain(|_, p| p.device != device);
        self.outbound.retain(|m| match m {
            UsbMessage::Request(r) => r.device != device,
            UsbMessage::Data(d) => d.device != device,
            _ => true,
        });
        self.clients.retain(|_, c| {
            if c.device == Some(device) {
                let _ = c.socket.shutdown(Shutdown::Both);
                false
            } else {
                true
            }
        });
    }
    pub fn release(&mut self) {
        #[cfg(target_os = "linux")]
        self.linux_imports.clear();
        #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
        for (_, child) in self.imports.drain() {
            if let Some(mut child) = child {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        for c in self.clients.values() {
            let _ = c.socket.shutdown(Shutdown::Both);
        }
        self.clients.clear();
        self.devices.clear();
        self.pending.clear();
        self.outbound.clear();
    }
    pub fn pump(&mut self) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if self.linux_system {
            for device in self.ready_devices() {
                if !self.linux_imports.contains_key(&device) {
                    let import = super::linux::Import::start(self.port()?, &Self::bus_id(device))?;
                    self.linux_imports.insert(device, import);
                }
            }
            for import in self.linux_imports.values_mut() {
                import.pump()?;
            }
        }
        #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
        if let Some(path) = self.system_client.clone() {
            for device in self.ready_devices() {
                if !self.imports.contains_key(&device) {
                    let mut cmd = Command::new(&path);
                    cmd.args([
                        "-t",
                        &self.port()?.to_string(),
                        "attach",
                        "-r",
                        "127.0.0.1",
                        "-b",
                        &Self::bus_id(device),
                    ]);
                    #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
                    {
                        use std::os::windows::process::CommandExt;
                        cmd.arg("--once");
                        cmd.creation_flags(0x08000000);
                    }
                    let child = cmd
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()?;
                    self.imports.insert(device, Some(child));
                }
            }
            for child in self.imports.values_mut() {
                if let Some(process) = child
                    && let Some(status) = process.try_wait()?
                {
                    if !status.success() {
                        return Err(io::Error::other(
                            "USB/IP attach failed; check driver installation and permissions",
                        ));
                    }
                    *child = None;
                }
            }
        }
        while self.clients.len() < 16 {
            match self.listener.accept() {
                Ok((socket, _)) => {
                    socket.set_nonblocking(true)?;
                    socket.set_nodelay(true)?;
                    let id = self.next_client;
                    self.next_client += 1;
                    self.clients.insert(
                        id,
                        Client {
                            socket,
                            input: Vec::new(),
                            output: VecDeque::new(),
                            device: None,
                            deadline: Instant::now() + Duration::from_secs(10),
                        },
                    );
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        let ids: Vec<_> = self.clients.keys().copied().collect();
        for id in ids {
            if let Err(error) = self.pump_client(id)
                && let Some(c) = self.clients.remove(&id)
            {
                let _ = c.socket.shutdown(Shutdown::Both);
                // End the owning rat session so the physical backend releases all
                // interfaces, rather than allowing an orphaned imported attachment.
                if c.device.is_some() {
                    return Err(error);
                }
            }
        }
        if self.pending.values().any(|p| p.deadline <= Instant::now()) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "USB bridge completion deadline exceeded",
            ));
        }
        Ok(())
    }
    pub fn pop_outbound(&mut self) -> Option<UsbMessage> {
        self.outbound.pop_front()
    }
    pub fn ready_devices(&self) -> Vec<DeviceId> {
        self.devices
            .iter()
            .filter(|(_, d)| d.ready)
            .map(|(id, _)| *id)
            .collect()
    }
    fn pump_client(&mut self, id: usize) -> io::Result<()> {
        // Drain bounded bursts without adding one worker polling period per request.
        // Stop on backpressure or incomplete input, and leave time for other clients.
        for _ in 0..16 {
            let before = {
                let c = &self.clients[&id];
                (c.input.len(), c.output.len(), c.device, self.outbound.len())
            };
            self.pump_client_once(id)?;
            let c = &self.clients[&id];
            let after = (c.input.len(), c.output.len(), c.device, self.outbound.len());
            if before == after {
                break;
            }
        }
        Ok(())
    }
    fn pump_client_once(&mut self, id: usize) -> io::Result<()> {
        let c = self.clients.get_mut(&id).unwrap();
        let mut buf = [0; 8192];
        match c.socket.read(&mut buf) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                if c.input.len() + n > MAX_TRANSFER as usize + 48 {
                    return Err(invalid("USB/IP input budget exceeded"));
                }
                c.input.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if !c.output.is_empty() {
            let (a, _) = c.output.as_slices();
            match c.socket.write(a) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    c.output.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
        }
        if c.device.is_none() {
            if Instant::now() >= c.deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if c.input.len() < 40 {
                return Ok(());
            }
            let import = ImportRequest::decode(c.input[..40].try_into().unwrap())?;
            let device = self
                .devices
                .iter()
                .find(|(_, d)| d.ready && Self::bus_id(d.info.id) == import.bus_id)
                .map(|(id, _)| *id)
                .ok_or_else(|| invalid("USB/IP device unavailable"))?;
            if self
                .clients
                .iter()
                .any(|(other, c)| *other != id && c.device == Some(device))
            {
                return Err(invalid("USB/IP device already imported"));
            }
            let reply = import_reply(&self.devices[&device]);
            let c = self.clients.get_mut(&id).unwrap();
            c.input.drain(..40);
            c.output.extend(reply);
            c.device = Some(device);
            return Ok(());
        }
        if c.input.len() < 48 || self.pending.len() >= LIMIT || self.outbound.len() >= 64 {
            return Ok(());
        }
        let header: [u8; 48] = c.input[..48].try_into().unwrap();
        let device = c.device.unwrap();
        let command = be_u32(&header[..4]);
        let sequence = be_u32(&header[4..8]);
        if command != CMD_UNLINK
            && self
                .pending
                .values()
                .any(|p| p.device == device && p.management)
        {
            return Ok(());
        }
        if self
            .pending
            .values()
            .any(|p| p.client == Some(id) && p.sequence == sequence)
        {
            return Err(invalid("duplicate USB/IP sequence"));
        }
        if command == CMD_UNLINK {
            let target = be_u32(&header[20..24]);
            let transfer = self
                .pending
                .iter()
                .find(|(_, p)| p.client == Some(id) && p.sequence == target && !p.unlink)
                .map(|(id, _)| *id);
            self.clients.get_mut(&id).unwrap().input.drain(..48);
            if let Some(transfer) = transfer {
                let mut p = Self::internal(device, 0);
                p.client = Some(id);
                p.sequence = sequence;
                p.unlink = true;
                p.cancel_target = Some(transfer);
                self.request(device, UsbOperation::Cancel { transfer }, p)?;
            } else {
                let mut reply = [0; 48];
                reply[..4].copy_from_slice(&4_u32.to_be_bytes());
                reply[4..8].copy_from_slice(&sequence.to_be_bytes());
                reply[20..24].copy_from_slice(&(-2_i32).to_be_bytes());
                self.clients.get_mut(&id).unwrap().output.extend(reply);
            }
            return Ok(());
        }
        let submit = SubmitRequest::decode(&header)?;
        // Reserve one request slot for cancellation even at transfer saturation.
        if self.pending.len() >= LIMIT - 1 {
            return Ok(());
        }
        // ZERO_PACKET and other execution flags cannot currently be represented by rat.
        // SHORT_NOT_OK is handled locally when a successful IN transfer is short.
        if submit.transfer_flags & !0x201 != 0 {
            return Err(invalid("unsupported USB/IP transfer flags"));
        }
        if submit.device_id != 0x10001 {
            return Err(invalid("USB/IP device id mismatch"));
        }
        let length = if submit.direction_in {
            0
        } else {
            submit.length as usize
        };
        let c = self.clients.get_mut(&id).unwrap();
        if c.input.len() < 48 + length {
            return Ok(());
        }
        let payload = c.input[48..48 + length].to_vec();
        c.input.drain(..48 + length);
        if device == super::keyboard::ID {
            let response = {
                let keyboard = self
                    .devices
                    .get_mut(&device)
                    .and_then(|device| device.keyboard.as_mut())
                    .ok_or_else(|| invalid("synthetic keyboard unavailable"))?;
                if submit.endpoint == 0 && submit.setup[0] == 0x21 && submit.setup[1] == 0x0b {
                    let value = u16::from_le_bytes([submit.setup[2], submit.setup[3]]);
                    if value > 1 || submit.length != 0 {
                        return Err(invalid("invalid synthetic keyboard protocol"));
                    }
                    keyboard.set_protocol(value as u8);
                }
                local_keyboard_response(
                    submit.endpoint,
                    submit.direction_in,
                    submit.length as usize,
                    submit.setup,
                    keyboard.report(),
                    keyboard.protocol(),
                )?
            };
            let mut reply = [0_u8; 48];
            reply[..4].copy_from_slice(&3_u32.to_be_bytes());
            reply[4..8].copy_from_slice(&sequence.to_be_bytes());
            reply[24..28].copy_from_slice(&(response.len() as u32).to_be_bytes());
            let client = self.clients.get_mut(&id).unwrap();
            client.output.extend(reply);
            client.output.extend(response);
            return Ok(());
        }
        let mut followups = VecDeque::new();
        let operation = if submit.endpoint == 0 {
            if (submit.setup[0] & 0x80 != 0) != submit.direction_in
                || u16::from_le_bytes([submit.setup[6], submit.setup[7]]) as u32 != submit.length
            {
                return Err(invalid("USB/IP control setup mismatch"));
            }
            let s = submit.setup;
            match (s[0], s[1]) {
                (0, 5) if submit.length == 0 => {
                    // The physical device keeps its own bus address; the virtual HCD owns
                    // the virtual address. Never change the physical device's address.
                    let mut reply = [0; 48];
                    reply[..4].copy_from_slice(&3_u32.to_be_bytes());
                    reply[4..8].copy_from_slice(&sequence.to_be_bytes());
                    self.clients.get_mut(&id).unwrap().output.extend(reply);
                    return Ok(());
                }
                (0, 9) if submit.length == 0 => {
                    if s[3] != 0 || (s[2] != 0 && s[2] != self.devices[&device].config[5]) {
                        return Err(invalid("unsupported USB configuration"));
                    }
                    for interface in &self.devices[&device].interfaces {
                        followups.push_back(UsbOperation::ReleaseInterface {
                            interface: *interface,
                        });
                    }
                    followups.push_back(UsbOperation::SetConfiguration {
                        configuration: s[2],
                    });
                    if s[2] != 0 {
                        for interface in &self.devices[&device].interfaces {
                            followups.push_back(UsbOperation::ClaimInterface {
                                interface: *interface,
                            });
                        }
                    }
                    followups.pop_front().unwrap()
                }
                (1, 11) if submit.length == 0 && s[2] == 0 && s[3] == 0 && s[5] == 0 => {
                    UsbOperation::SetAlternateSetting {
                        interface: s[4],
                        alternate: 0,
                    }
                }
                (2, 1) if submit.length == 0 && s[2] == 0 && s[3] == 0 && s[5] == 0 => {
                    UsbOperation::ClearHalt { endpoint: s[4] }
                }
                _ => UsbOperation::Control { setup: s },
            }
        } else {
            let endpoint = submit.endpoint | if submit.direction_in { 0x80 } else { 0 };
            let kind = *self.devices[&device]
                .endpoints
                .get(&endpoint)
                .ok_or_else(|| invalid("USB/IP endpoint unavailable"))?;
            UsbOperation::Transfer {
                endpoint,
                kind,
                length: submit.length,
            }
        };
        let pending = Pending {
            device,
            client: Some(id),
            sequence,
            input: submit.direction_in,
            length: submit.length,
            data: Vec::new(),
            unlink: false,
            deadline: Instant::now() + Duration::from_secs(65),
            followups,
            short_not_ok: submit.transfer_flags & 1 != 0,
            management: matches!(submit.setup[0..2], [0, 9] | [1, 11]) && submit.endpoint == 0,
            cancel_target: None,
        };
        let transfer = self.request(device, operation, pending)?;
        for (index, chunk) in payload.chunks(MAX_USB_CHUNK).enumerate() {
            self.outbound.push_back(UsbMessage::Data(UsbData {
                device,
                transfer,
                offset: (index * MAX_USB_CHUNK) as u32,
                data: chunk.to_vec().into(),
            }));
        }
        Ok(())
    }
}
impl Drop for UsbIpBridge {
    fn drop(&mut self) {
        self.release();
    }
}
fn parse_config(bytes: &[u8]) -> io::Result<(Vec<u8>, HashMap<u8, TransferKind>)> {
    if bytes.len() < 9
        || bytes[0] != 9
        || bytes[1] != 2
        || u16::from_le_bytes([bytes[2], bytes[3]]) as usize != bytes.len()
    {
        return Err(invalid("invalid configuration descriptor"));
    }
    let mut interfaces = Vec::new();
    let mut endpoints = HashMap::new();
    let mut offset = 0;
    let mut active = false;
    while offset < bytes.len() {
        let tail = &bytes[offset..];
        if tail.len() < 2 || tail[0] < 2 || tail[0] as usize > tail.len() {
            return Err(invalid("invalid descriptor length"));
        }
        let d = &tail[..tail[0] as usize];
        if d[1] == 4 {
            if d.len() < 9 {
                return Err(invalid("invalid interface descriptor"));
            }
            active = d[3] == 0;
            if active {
                interfaces.push(d[2]);
            }
        }
        if d[1] == 5 && active {
            if d.len() < 7 {
                return Err(invalid("invalid endpoint descriptor"));
            }
            let kind = match d[3] & 3 {
                2 => TransferKind::Bulk,
                3 => TransferKind::Interrupt,
                _ => return Err(invalid("isochronous USB devices are unsupported")),
            };
            endpoints.insert(d[2], kind);
        }
        offset += d.len();
    }
    Ok((interfaces, endpoints))
}
fn import_reply(d: &Device) -> Vec<u8> {
    let mut reply = vec![0; 320];
    reply[..2].copy_from_slice(&VERSION.to_be_bytes());
    reply[2..4].copy_from_slice(&OP_REP_IMPORT.to_be_bytes());
    let bus = UsbIpBridge::bus_id(d.info.id);
    reply[264..264 + bus.len()].copy_from_slice(bus.as_bytes());
    reply[296..300].copy_from_slice(&1_u32.to_be_bytes());
    reply[300..304].copy_from_slice(&1_u32.to_be_bytes());
    let speed: u32 = match d.info.speed {
        UsbSpeed::Low => 1,
        UsbSpeed::Full => 2,
        UsbSpeed::High => 3,
        UsbSpeed::Super => 5,
        UsbSpeed::SuperPlus => 6,
    };
    reply[304..308].copy_from_slice(&speed.to_be_bytes());
    let raw = &d.info.descriptor;
    for (dst, src) in [(308, 8), (310, 10), (312, 12)] {
        reply[dst..dst + 2]
            .copy_from_slice(&u16::from_le_bytes([raw[src], raw[src + 1]]).to_be_bytes());
    }
    reply[314..317].copy_from_slice(&raw[4..7]);
    reply[317] = d.config[5];
    reply[318] = raw[17];
    reply[319] = d.config[4];
    reply
}

fn local_keyboard_response(
    endpoint: u8,
    direction_in: bool,
    requested: usize,
    setup: [u8; 8],
    report: [u8; 8],
    protocol: u8,
) -> io::Result<Vec<u8>> {
    if endpoint == 1 && direction_in {
        return Ok(report[..requested.min(report.len())].to_vec());
    }
    if endpoint != 0 || direction_in != (setup[0] & 0x80 != 0) {
        return Err(invalid("unsupported synthetic keyboard endpoint request"));
    }
    let request = setup[1];
    let value = u16::from_le_bytes([setup[2], setup[3]]);
    let length = u16::from_le_bytes([setup[6], setup[7]]) as usize;
    let report_bytes: &[u8] = &report;
    let data: &[u8] = match (setup[0], request, value >> 8, value as u8) {
        (0x80, 6, 1, _) => &KEYBOARD_DEVICE,
        (0x80, 6, 2, _) => &KEYBOARD_CONFIG,
        (0x81, 6, 0x22, _) => &super::keyboard::REPORT_DESCRIPTOR,
        (0xa1, 0x03, _, _) => &[protocol],
        (0xa1, 0x01, _, _) => report_bytes, // GET_REPORT (input).
        (0x81, 0x0a, _, _) => &[0],         // GET_INTERFACE.
        (0x80, 0x08, _, _) => &[1],         // Configuration is active.
        (0x21, 0x09, _, _)
        | (0x21, 0x0a, _, _)
        | (0x21, 0x0b, _, _)
        | (0x00, 0x05, _, _)
        | (0x00, 0x09, _, _) => &[],
        _ => return Err(invalid("unsupported synthetic keyboard control request")),
    };
    Ok(data[..requested.min(length).min(data.len())].to_vec())
}

fn status(s: UsbStatus) -> i32 {
    match s {
        UsbStatus::Success => 0,
        UsbStatus::Stall => -32,
        UsbStatus::Cancelled => -104,
        UsbStatus::TimedOut => -110,
        UsbStatus::Disconnected => -19,
        UsbStatus::Unsupported => -95,
        UsbStatus::PermissionDenied => -13,
        UsbStatus::Error => -5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: [u8; 25] = [
        9, 2, 25, 0, 1, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 3, 0, 0, 0, 7, 5, 0x81, 3, 8, 0, 10,
    ];

    fn result(bridge: &mut UsbIpBridge, id: TransferId, data: &[u8]) {
        if !data.is_empty() {
            bridge
                .receive(&UsbMessage::Data(UsbData {
                    device: DeviceId(1),
                    transfer: id,
                    offset: 0,
                    data: data.to_vec().into(),
                }))
                .unwrap();
        }
        bridge
            .receive(&UsbMessage::Complete(UsbCompletion {
                device: DeviceId(1),
                transfer: id,
                status: UsbStatus::Success,
                actual_length: data.len() as u32,
            }))
            .unwrap();
    }
    fn next(bridge: &mut UsbIpBridge) -> UsbRequest {
        match bridge.pop_outbound().unwrap() {
            UsbMessage::Request(r) => r,
            _ => panic!("expected request"),
        }
    }

    #[test]
    fn synthetic_keyboard_serves_hid_descriptors_and_report_requests_locally() {
        assert_eq!(super::super::keyboard::DEVICE[0], 18);
        assert_eq!(parse_config(&KEYBOARD_CONFIG).unwrap().0, [0]);
        let report = [2, 0, 4, 0, 0, 0, 0, 0];
        let descriptor =
            local_keyboard_response(0, true, 255, [0x81, 6, 0, 0x22, 0, 0, 63, 0], report, 0)
                .unwrap();
        assert_eq!(descriptor, super::super::keyboard::REPORT_DESCRIPTOR);
        let input = local_keyboard_response(1, true, 8, [0; 8], report, 0).unwrap();
        assert_eq!(input, report);
        assert!(local_keyboard_response(2, true, 8, [0; 8], report, 0).is_err());
    }

    #[cfg(all(target_os = "windows", feature = "usbip-win2"))]
    #[test]
    fn synthetic_keyboard_usbip_import_reads_current_held_report() {
        let mut bridge = UsbIpBridge::bind().unwrap();
        bridge.add_keyboard().unwrap();
        bridge.set_keyboard_key(0xe1, true).unwrap();
        bridge.set_keyboard_key(42, true).unwrap();
        let mut socket =
            TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, bridge.port().unwrap())).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut import = [0; 40];
        import[..2].copy_from_slice(&VERSION.to_be_bytes());
        import[2..4].copy_from_slice(&OP_REQ_IMPORT.to_be_bytes());
        let bus_id = UsbIpBridge::bus_id(super::super::keyboard::ID);
        import[8..8 + bus_id.len()].copy_from_slice(bus_id.as_bytes());
        socket.write_all(&import).unwrap();
        bridge.pump().unwrap();
        let mut reply = [0; 320];
        socket.read_exact(&mut reply).unwrap();

        let mut submit = [0; 48];
        submit[..4].copy_from_slice(&CMD_SUBMIT.to_be_bytes());
        submit[4..8].copy_from_slice(&1_u32.to_be_bytes());
        submit[8..12].copy_from_slice(&0x10001_u32.to_be_bytes());
        submit[12..16].copy_from_slice(&1_u32.to_be_bytes());
        submit[16..20].copy_from_slice(&1_u32.to_be_bytes());
        submit[24..28].copy_from_slice(&8_u32.to_be_bytes());
        socket.write_all(&submit).unwrap();
        bridge.pump().unwrap();
        let mut response = [0; 56];
        socket.read_exact(&mut response).unwrap();
        assert_eq!(be_u32(&response[..4]), 3);
        assert_eq!(be_u32(&response[24..28]), 8);
        assert_eq!(&response[48..], &[2, 0, 42, 0, 0, 0, 0, 0]);

        bridge.set_keyboard_key(42, false).unwrap();
        bridge.release_keyboard();
        assert_eq!(
            bridge.devices[&super::super::keyboard::ID]
                .keyboard
                .as_ref()
                .unwrap()
                .report(),
            [0; 8]
        );
    }

    fn imported() -> (UsbIpBridge, TcpStream) {
        let mut bridge = UsbIpBridge::bind().unwrap();
        bridge
            .receive(&UsbMessage::Attach(UsbDevice {
                id: DeviceId(1),
                speed: UsbSpeed::High,
                descriptor: [18, 1, 0, 2, 0, 0, 0, 64, 1, 0, 2, 0, 0, 1, 0, 0, 0, 1],
            }))
            .unwrap();
        let request = next(&mut bridge);
        result(&mut bridge, request.id, &CONFIG[..9]);
        let request = next(&mut bridge);
        result(&mut bridge, request.id, &CONFIG);
        let mut socket =
            TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, bridge.port().unwrap())).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut import = [0; 40];
        import[..2].copy_from_slice(&VERSION.to_be_bytes());
        import[2..4].copy_from_slice(&OP_REQ_IMPORT.to_be_bytes());
        import[8..13].copy_from_slice(b"rat-1");
        socket.write_all(&import).unwrap();
        for _ in 0..3 {
            bridge.pump().unwrap();
        }
        let mut reply = [0; 320];
        socket.read_exact(&mut reply).unwrap();
        assert_eq!(&reply[..8], &[1, 17, 0, 3, 0, 0, 0, 0]);
        assert_eq!(&reply[264..269], b"rat-1");
        (bridge, socket)
    }
    fn submit(sequence: u32, endpoint: u32, length: u32, input: bool) -> [u8; 48] {
        let mut h = [0; 48];
        for (offset, value) in [
            (0, CMD_SUBMIT),
            (4, sequence),
            (8, 0x10001),
            (12, u32::from(input)),
            (16, endpoint),
            (24, length),
        ] {
            h[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        }
        h
    }
    #[test]
    fn tcp_burst_drains_multiple_requests_in_one_pump() {
        let (mut bridge, mut socket) = imported();
        let mut burst = Vec::new();
        for sequence in 10..18 {
            burst.extend(submit(sequence, 1, 8, true));
        }
        socket.write_all(&burst).unwrap();
        bridge.pump().unwrap();
        for _ in 10..18 {
            assert!(matches!(
                next(&mut bridge).operation,
                UsbOperation::Transfer { endpoint: 0x81, .. }
            ));
        }
        assert!(bridge.pop_outbound().is_none());
    }
    #[test]
    fn tcp_win2_non_iso_control_then_interrupt_stays_aligned() {
        let (mut bridge, mut socket) = imported();
        let mut control = submit(8, 0, 18, true);
        control[32..36].copy_from_slice(&(-1_i32).to_be_bytes());
        control[40..48].copy_from_slice(&[0x80, 6, 0, 1, 0, 0, 18, 0]);
        let mut interrupt = submit(9, 1, 8, true);
        interrupt[32..36].copy_from_slice(&(-1_i32).to_be_bytes());
        socket.write_all(&[control, interrupt].concat()).unwrap();
        bridge.pump().unwrap();
        let control_request = next(&mut bridge);
        assert!(matches!(
            control_request.operation,
            UsbOperation::Control { .. }
        ));
        let interrupt_request = next(&mut bridge);
        assert!(matches!(
            interrupt_request.operation,
            UsbOperation::Transfer {
                endpoint: 0x81,
                kind: TransferKind::Interrupt,
                length: 8
            }
        ));
        result(&mut bridge, control_request.id, &[0; 18]);
        result(&mut bridge, interrupt_request.id, &[1, 2, 3]);
        bridge.pump().unwrap();
        let mut reply = [0; 117];
        socket.read_exact(&mut reply).unwrap();
        assert_eq!(be_u32(&reply[4..8]), 8);
        assert_eq!(be_u32(&reply[70..74]), 9);
        assert_eq!(&reply[114..], &[1, 2, 3]);
        assert!(bridge.pop_outbound().is_none());
    }
    #[test]
    fn tcp_import_interrupt_in_and_completion() {
        let (mut bridge, mut socket) = imported();
        socket.write_all(&submit(9, 1, 8, true)).unwrap();
        bridge.pump().unwrap();
        let request = next(&mut bridge);
        assert_eq!(
            request.operation,
            UsbOperation::Transfer {
                endpoint: 0x81,
                kind: TransferKind::Interrupt,
                length: 8
            }
        );
        result(&mut bridge, request.id, &[1, 2, 3]);
        bridge.pump().unwrap();
        let mut reply = [0; 51];
        socket.read_exact(&mut reply).unwrap();
        assert_eq!(be_u32(&reply[..4]), 3);
        assert_eq!(be_u32(&reply[4..8]), 9);
        assert_eq!(be_u32(&reply[24..28]), 3);
        assert_eq!(&reply[48..], &[1, 2, 3]);
    }
    #[test]
    fn tcp_unlink_tracks_target_and_independent_cancel_completion() {
        let (mut bridge, mut socket) = imported();
        socket.write_all(&submit(9, 1, 8, true)).unwrap();
        bridge.pump().unwrap();
        let request = next(&mut bridge);
        let mut unlink = [0; 48];
        unlink[..4].copy_from_slice(&CMD_UNLINK.to_be_bytes());
        unlink[4..8].copy_from_slice(&10_u32.to_be_bytes());
        unlink[20..24].copy_from_slice(&9_u32.to_be_bytes());
        socket.write_all(&unlink).unwrap();
        bridge.pump().unwrap();
        let cancel = next(&mut bridge);
        assert_eq!(
            cancel.operation,
            UsbOperation::Cancel {
                transfer: request.id
            }
        );
        bridge
            .receive(&UsbMessage::Complete(UsbCompletion {
                device: DeviceId(1),
                transfer: request.id,
                status: UsbStatus::Cancelled,
                actual_length: 0,
            }))
            .unwrap();
        result(&mut bridge, cancel.id, &[]);
        bridge.pump().unwrap();
        let mut reply = [0; 48];
        socket.read_exact(&mut reply).unwrap();
        assert_eq!(be_u32(&reply[..4]), 4);
        assert_eq!(be_u32(&reply[4..8]), 10);
        assert_eq!(be_u32(&reply[20..24]) as i32, -104);
        assert!(bridge.pending.is_empty());
    }
    #[test]
    fn set_configuration_releases_configures_and_claims_before_reply() {
        let (mut bridge, mut socket) = imported();
        let mut header = submit(3, 0, 0, false);
        header[40..48].copy_from_slice(&[0, 9, 1, 0, 0, 0, 0, 0]);
        socket.write_all(&header).unwrap();
        bridge.pump().unwrap();
        for operation in [
            UsbOperation::ReleaseInterface { interface: 0 },
            UsbOperation::SetConfiguration { configuration: 1 },
            UsbOperation::ClaimInterface { interface: 0 },
        ] {
            let request = next(&mut bridge);
            assert_eq!(request.operation, operation);
            result(&mut bridge, request.id, &[]);
        }
        bridge.pump().unwrap();
        let mut reply = [0; 48];
        socket.read_exact(&mut reply).unwrap();
        assert_eq!(be_u32(&reply[20..24]), 0);
        bridge
            .receive(&UsbMessage::Detach {
                device: DeviceId(1),
            })
            .unwrap();
        assert!(bridge.clients.is_empty());
        assert!(bridge.pending.is_empty());
    }
    #[test]
    fn malformed_descriptors_and_in_chunk_gaps_are_rejected() {
        let mut bad = CONFIG;
        bad[9] = 0;
        assert!(parse_config(&bad).is_err());
        let (mut bridge, mut socket) = imported();
        socket.write_all(&submit(9, 1, 8, true)).unwrap();
        bridge.pump().unwrap();
        let request = next(&mut bridge);
        assert!(
            bridge
                .receive(&UsbMessage::Data(UsbData {
                    device: DeviceId(1),
                    transfer: request.id,
                    offset: 1,
                    data: vec![1].into()
                }))
                .is_err()
        );
    }
    #[test]
    fn tcp_control_out_is_chunked_and_reports_actual_length() {
        let (mut bridge, mut socket) = imported();
        let mut header = submit(11, 0, 600, false);
        header[40..48].copy_from_slice(&[0x40, 0x21, 0, 0, 0, 0, 88, 2]);
        socket.write_all(&header).unwrap();
        socket.write_all(&[0x5a; 600]).unwrap();
        bridge.pump().unwrap();
        let request = next(&mut bridge);
        assert!(matches!(request.operation, UsbOperation::Control { .. }));
        for (offset, length) in [(0, 512), (512, 88)] {
            let UsbMessage::Data(data) = bridge.pop_outbound().unwrap() else {
                panic!("expected OUT data");
            };
            assert_eq!(data.offset, offset);
            assert_eq!(data.data.len(), length);
            assert_eq!(data.transfer, request.id);
        }
        bridge
            .receive(&UsbMessage::Complete(UsbCompletion {
                device: DeviceId(1),
                transfer: request.id,
                status: UsbStatus::Success,
                actual_length: 600,
            }))
            .unwrap();
        bridge.pump().unwrap();
        let mut reply = [0; 48];
        socket.read_exact(&mut reply).unwrap();
        assert_eq!(be_u32(&reply[24..28]), 600);
    }
}
