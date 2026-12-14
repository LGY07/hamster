//! Direct vhci-hcd attachment. All handshake progress is nonblocking on the device worker.
use super::{OP_REP_IMPORT, OP_REQ_IMPORT, VERSION, invalid};
use std::{
    fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpStream},
    os::fd::AsRawFd,
    path::PathBuf,
    time::{Duration, Instant},
};

const ROOT: &str = "/sys/devices/platform/vhci_hcd.0";

pub(super) fn available() -> bool {
    let root = PathBuf::from(ROOT);
    root.join("status").is_file() && root.join("attach").is_file() && root.join("detach").is_file()
}

struct Port {
    number: u32,
    superspeed: bool,
    state: u32,
    identity: String,
}
fn ports() -> io::Result<Vec<Port>> {
    let mut ports = Vec::new();
    // status.N describes additional controllers; port numbers are global to vhci_hcd.0.
    for entry in fs::read_dir(ROOT)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != "status"
            && !name
                .strip_prefix("status.")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        {
            continue;
        }
        for line in fs::read_to_string(entry.path())?.lines().skip(1) {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.is_empty() {
                continue;
            }
            let modern = matches!(fields[0], "hs" | "ss");
            let offset = usize::from(modern);
            if fields.len() < offset + 6 {
                return Err(invalid("invalid vhci status row"));
            }
            let number = fields[offset]
                .parse()
                .map_err(|_| invalid("invalid vhci port"))?;
            let state = fields[offset + 1]
                .parse()
                .map_err(|_| invalid("invalid vhci state"))?;
            ports.push(Port {
                number,
                state,
                superspeed: modern && fields[0] == "ss",
                identity: format!("{}:{}", fields[offset + 3], fields[offset + 4]),
            });
        }
    }
    ports.sort_by_key(|p| p.number);
    ports.dedup_by_key(|p| p.number);
    Ok(ports)
}
fn write_attribute(name: &str, value: &str) -> io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .open(PathBuf::from(ROOT).join(name))?
        .write_all(value.as_bytes())
}

pub(super) struct Import {
    socket: TcpStream,
    request: [u8; 40],
    written: usize,
    reply: [u8; 320],
    received: usize,
    deadline: Instant,
    attached: Option<(u32, String)>,
}
impl Import {
    pub(super) fn start(port: u16, bus: &str) -> io::Result<Self> {
        if bus.len() >= 32 {
            return Err(invalid("USB/IP bus id too long"));
        }
        // Loopback connect has a short bound; IMPORT itself is driven by pump, never read_exact.
        let socket = TcpStream::connect_timeout(
            &(Ipv4Addr::LOCALHOST, port).into(),
            Duration::from_millis(100),
        )?;
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        let mut request = [0; 40];
        request[..2].copy_from_slice(&VERSION.to_be_bytes());
        request[2..4].copy_from_slice(&OP_REQ_IMPORT.to_be_bytes());
        request[8..8 + bus.len()].copy_from_slice(bus.as_bytes());
        Ok(Self {
            socket,
            request,
            written: 0,
            reply: [0; 320],
            received: 0,
            deadline: Instant::now() + Duration::from_secs(10),
            attached: None,
        })
    }
    pub(super) fn pump(&mut self) -> io::Result<()> {
        if self.attached.is_some() {
            return Ok(());
        }
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "vhci import timed out",
            ));
        }
        while self.written < self.request.len() {
            match self.socket.write(&self.request[self.written..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "vhci import closed",
                    ));
                }
                Ok(n) => self.written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        while self.received < self.reply.len() {
            match self.socket.read(&mut self.reply[self.received..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "vhci import closed",
                    ));
                }
                Ok(n) => self.received += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        if self.reply[..2] != VERSION.to_be_bytes()
            || self.reply[2..4] != OP_REP_IMPORT.to_be_bytes()
            || self.reply[4..8] != [0; 4]
            || self.reply[264..296] != self.request[8..40]
        {
            return Err(invalid("invalid vhci import reply"));
        }
        let number = |start| {
            u32::from_be_bytes(
                self.reply[start..start + 4]
                    .try_into()
                    .expect("fixed reply"),
            )
        };
        let (bus, device, speed) = (number(296), number(300), number(304));
        if bus > 65535 || device > 65535 || !matches!(speed, 1 | 2 | 3 | 5 | 6) {
            return Err(invalid("invalid vhci import device"));
        }
        let devid = (bus << 16) | device;
        // VDEV_ST_NULL = 4. The kernel arbitrates concurrent attach attempts atomically.
        for port in ports()?
            .into_iter()
            .filter(|p| p.state == 4 && p.superspeed == (speed >= 5))
        {
            let command = format!(
                "{} {} {} {}",
                port.number,
                self.socket.as_raw_fd(),
                devid,
                speed
            );
            match write_attribute("attach", &command) {
                Ok(()) => {
                    // Capture kernel socket identity so Drop does not detach a subsequently reused port.
                    match ports().and_then(|ports| {
                        ports
                            .into_iter()
                            .find(|p| p.number == port.number)
                            .ok_or_else(|| invalid("attached vhci port missing"))
                    }) {
                        Ok(current) if current.state != 4 => {
                            self.attached = Some((port.number, current.identity))
                        }
                        _ => {
                            let _ = write_attribute("detach", &port.number.to_string());
                            return Err(io::Error::other("cannot verify vhci attachment"));
                        }
                    }
                    return Ok(());
                }
                Err(e) if e.raw_os_error() == Some(16) => continue, // EBUSY: another importer won this port.
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no free vhci port for device speed"))
    }
}
impl Drop for Import {
    fn drop(&mut self) {
        if let Some((number, identity)) = &self.attached
            && ports().is_ok_and(|ports| {
                ports
                    .iter()
                    .any(|p| p.number == *number && p.state != 4 && p.identity == *identity)
            })
        {
            let _ = write_attribute("detach", &number.to_string());
        }
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}
