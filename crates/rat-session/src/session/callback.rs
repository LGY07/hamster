//! Shared-port host listener. Only the driver receives; callbacks never await.
use super::*;
use crate::io::{BufResult, IoBuf, IoBufMut, Timer};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    io,
    pin::Pin,
    rc::Rc,
};

/// Local identifier, never reused during a listener's lifetime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId(pub u64);

#[derive(Debug, Clone, Copy)]
pub struct ListenerLimits {
    pub sessions: usize,
    pub handshakes: usize,
}
impl Default for ListenerLimits {
    fn default() -> Self {
        Self {
            sessions: 16,
            handshakes: 32,
        }
    }
}

/// A completed handshake, a complete message, or termination of one peer.
/// Invocation transfers ownership synchronously and unconditionally accepts delivery.
/// Slow processing must be handed to the application's own bounded scheduler.
pub enum ListenerEvent<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> {
    Connected {
        session: CallbackSession<S, U>,
        codecs: SessionCodecs<V, A>,
    },
    Message {
        session: SessionId,
        message: Message,
    },
    Disconnected {
        session: SessionId,
        error: Option<Error>,
    },
}

struct PeerSocket<U: UdpSocket> {
    socket: Rc<U>,
    peer: SocketAddr,
}
impl<U: UdpSocket> Clone for PeerSocket<U> {
    fn clone(&self) -> Self {
        Self {
            socket: self.socket.clone(),
            peer: self.peer,
        }
    }
}
impl<U: UdpSocket> UdpSocket for PeerSocket<U> {
    type Timer = U::Timer;
    async fn bind(_: SocketAddr) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
    async fn connect(&self, _: SocketAddr) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.peer)
    }
    async fn send<B: IoBuf>(&self, buffer: B) -> BufResult<usize, B> {
        self.socket.send_to(buffer, self.peer).await
    }
    async fn send_to<B: IoBuf>(&self, buffer: B, _: SocketAddr) -> BufResult<usize, B> {
        self.send(buffer).await
    }
    async fn recv<B: IoBufMut>(&self, buffer: B) -> BufResult<usize, B> {
        BufResult(Err(io::ErrorKind::Unsupported.into()), buffer)
    }
    async fn recv_from<B: IoBufMut>(&self, buffer: B) -> BufResult<(usize, SocketAddr), B> {
        BufResult(Err(io::ErrorKind::Unsupported.into()), buffer)
    }
}
struct SessionStatus {
    receive_stats: Cell<Stats>,
    ready: Cell<bool>,
    closed: Cell<bool>,
}
struct Shared<S: Security, U: UdpSocket> {
    transport: Transport<S, PeerSocket<U>, transport::SharedSend<S::Cipher>>,
    send: transport::SharedSend<S::Cipher>,
    negotiated: Option<Negotiated>,
    status: Rc<SessionStatus>,
}
/// Cloneable sender. No channel or application send queue; all peers share one socket.
/// Kept local to its executor so !Send socket backends remain supported.
pub struct CallbackSession<S: Security, U: UdpSocket> {
    id: SessionId,
    token_id: crate::security::TokenId,
    peer: PeerSocket<U>,
    negotiated: Rc<Negotiated>,
    alive: Rc<Cell<bool>>,
    send: transport::SharedSend<S::Cipher>,
    status: Rc<SessionStatus>,
}
impl<S: Security, U: UdpSocket> Clone for CallbackSession<S, U> {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            token_id: self.token_id,
            peer: self.peer.clone(),
            negotiated: self.negotiated.clone(),
            alive: self.alive.clone(),
            send: self.send.clone(),
            status: self.status.clone(),
        }
    }
}
impl<S: Security, U: UdpSocket> CallbackSession<S, U> {
    /// Enable session-wide pacing, shared by every clone of this callback handle.
    pub fn enable_cdg(&self, config: crate::congestion::CdgConfig) -> Result<()> {
        use transport::SendAccess;
        self.send.clone().state().enable_cdg(config)
    }
    pub fn token_id(&self) -> crate::security::TokenId {
        self.token_id
    }
    pub fn id(&self) -> SessionId {
        self.id
    }
    pub fn negotiated(&self) -> &Negotiated {
        &self.negotiated
    }
    pub fn peer_addr(&self) -> SocketAddr {
        self.peer.peer
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.peer.local_addr()
    }
    pub async fn send(&self, message: Message) -> Result<()> {
        use transport::SendAccess;
        self.check_ready()?;
        validate_message(self.negotiated.permissions, Role::Host, &message)?;
        let mut tx = self.send.clone();
        if let Message::Media(packet) = message {
            let bitrate = if packet.track == Track::Video {
                self.negotiated.video.bitrate_kbps
            } else {
                2000
            };
            let id = tx.state().enqueue_media(&packet, bitrate)?;
            while tx.view().media_pending(packet.track, id) {
                self.check_ready()?;
                transport::send_retry(&self.peer, &mut tx).await?;
                if !transport::send_queued_media(&self.peer, &mut tx).await? {
                    let wait = tx
                        .state()
                        .pacing_deadline()
                        .map(|at| at.saturating_duration_since(Instant::now()))
                        .unwrap_or(Duration::from_millis(1))
                        .clamp(Duration::from_micros(100), Duration::from_millis(1));
                    U::Timer::sleep(wait).await;
                }
            }
            Ok(())
        } else {
            let close = matches!(message, Message::Close { .. });
            tx.state()
                .enqueue(transport::encode(&WireMessage::Data(message))?)?;
            if close {
                self.status.closed.set(true);
            }
            transport::send_retry(&self.peer, &mut tx).await
        }
    }
    fn check_ready(&self) -> Result<()> {
        if !self.alive.get() || !self.status.ready.get() || self.status.closed.get() {
            Err(Error::Protocol("session closed or not ready".into()))
        } else {
            Ok(())
        }
    }
    /// Queue a reliable Close; the listener drives its acknowledgment and termination.
    pub async fn close(&self, reason: impl Into<String>) -> Result<()> {
        self.send(Message::Close {
            reason: reason.into(),
        })
        .await
    }
    pub fn stats(&self) -> Stats {
        self.send.stats(self.status.receive_stats.get())
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Authenticate,
    Selection,
    Ready,
    Established,
    Rejecting,
    Closing,
}
struct Peer<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> {
    id: SessionId,
    permissions: Permissions,
    socket: PeerSocket<U>,
    shared: Shared<S, U>,
    phase: Phase,
    deadline: Instant,
    last_received: Instant,
    last_ping: Instant,
    codecs: Option<SessionCodecs<V, A>>,
    rejection: Option<Error>,
    notified: bool,
}
type ReceiveResult = BufResult<(usize, SocketAddr), Vec<u8>>;
// One boxed coroutine per listener. It retains the same allocation across datagrams.
struct Receive {
    task: Pin<Box<dyn Future<Output = ()>>>,
    result: Rc<RefCell<Option<ReceiveResult>>>,
    buffer: Rc<RefCell<Vec<u8>>>,
}
impl Receive {
    fn new<U: UdpSocket>(socket: Rc<U>) -> Self {
        let result = Rc::new(RefCell::new(None));
        let buffer = Rc::new(RefCell::new(vec![0; 1201]));
        let output = result.clone();
        let pool = buffer.clone();
        let task = Box::pin(async move {
            loop {
                let mut bytes = std::mem::take(&mut *pool.borrow_mut());
                bytes.resize(1201, 0);
                let received = socket.recv_from(bytes).await;
                *output.borrow_mut() = Some(received);
                // Yield once per completed receive; the driver returns its buffer before
                // polling again. This also keeps cancellation from consuming another packet.
                let mut yielded = false;
                std::future::poll_fn(|_| {
                    if !yielded {
                        yielded = true;
                        std::task::Poll::Pending
                    } else {
                        std::task::Poll::Ready(())
                    }
                })
                .await;
            }
        });
        Self {
            task,
            result,
            buffer,
        }
    }
    async fn next(&mut self) -> ReceiveResult {
        std::future::poll_fn(|cx| {
            let _ = self.task.as_mut().poll(cx);
            match self.result.borrow_mut().take() {
                Some(value) => std::task::Poll::Ready(value),
                None => std::task::Poll::Pending,
            }
        })
        .await
    }
}
// Return the receive allocation on normal completion, errors and poll cancellation.
struct ReceiveBuffer {
    bytes: Vec<u8>,
    pool: Rc<RefCell<Vec<u8>>>,
}
impl Drop for ReceiveBuffer {
    fn drop(&mut self) {
        *self.pool.borrow_mut() = std::mem::take(&mut self.bytes);
    }
}

/// Persistent, single-port receiver for multiple independently authenticated sessions.
/// Repeatedly await poll; callbacks run inline and must return promptly. Dropping a poll
/// future retains the underlying receive operation. No task or runtime is spawned internally.
pub struct CallbackListener<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> {
    socket: Rc<U>,
    video: V,
    audio: A,
    security: S,
    capabilities: Capabilities,
    policies: Vec<(crate::security::TokenId, Permissions)>,
    limits: ListenerLimits,
    stream: transport::StreamConfig,
    peers: HashMap<SocketAddr, Peer<V, A, S, U>>,
    next_id: u64,
    reserved: usize,
    receive: Receive,
    alive: Rc<Cell<bool>>,
    addresses: Vec<SocketAddr>,
    removals: Vec<(SocketAddr, Option<Error>)>,
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket>
    CallbackListener<V, A, S, U>
{
    pub(super) async fn bind(
        address: SocketAddr,
        video: V,
        audio: A,
        security: S,
        capabilities: Capabilities,
        policies: Vec<(crate::security::TokenId, Permissions)>,
        policy: (ListenerLimits, transport::StreamConfig),
    ) -> Result<Self> {
        let (limits, stream) = policy;
        if limits.sessions == 0
            || limits.handshakes == 0
            || limits.sessions > 1024
            || limits.handshakes > 1024
        {
            return Err(Error::Config("listener limits must be 1..1024".into()));
        }
        capabilities.validate()?;
        let socket = Rc::new(U::bind(address).await?);
        let receive = Receive::new(socket.clone());
        Ok(Self {
            socket,
            video,
            audio,
            security,
            capabilities,
            policies,
            limits,
            stream,
            peers: HashMap::new(),
            next_id: 0,
            reserved: 0,
            receive,
            alive: Rc::new(Cell::new(true)),
            addresses: Vec::new(),
            removals: Vec::new(),
        })
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    pub fn session_count(&self) -> usize {
        self.peers
            .values()
            .filter(|p| p.phase == Phase::Established)
            .count()
    }
    /// Drive network input, retries and heartbeat for up to timeout; callbacks receive owned events.
    /// Peer failures are callbacks; socket failures are returned. Callback panics propagate.
    pub async fn poll(
        &mut self,
        timeout: Duration,
        mut callback: impl FnMut(ListenerEvent<V, A, S, U>),
    ) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            self.maintain(&mut callback).await;
            let remaining = deadline.saturating_duration_since(Instant::now());
            let mut wait = remaining.min(Duration::from_millis(20));
            for peer in self.peers.values_mut() {
                wait = peer.shared.transport.send_wait(wait);
            }
            match U::Timer::timeout(wait, self.receive.next()).await {
                Ok(BufResult(result, bytes)) => {
                    let mut buffer = ReceiveBuffer {
                        bytes,
                        pool: self.receive.buffer.clone(),
                    };
                    let (n, address) = match result {
                        Ok(received) => received,
                        // A shared UDP socket can report ICMP errors from a departed peer.
                        // These must not terminate listening for every other peer.
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::ConnectionReset
                                    | io::ErrorKind::ConnectionRefused
                                    | io::ErrorKind::Interrupted
                            ) =>
                        {
                            continue;
                        }
                        Err(error) => return Err(error.into()),
                    };
                    if n <= 1200 {
                        self.process(address, &mut buffer.bytes[..n], &mut callback)
                            .await;
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) => {}
                Err(error) => return Err(error.into()),
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
        }
    }
    async fn process(
        &mut self,
        address: SocketAddr,
        bytes: &mut [u8],
        callback: &mut impl FnMut(ListenerEvent<V, A, S, U>),
    ) {
        if !self.peers.contains_key(&address) {
            if bytes.len() != 53 || &bytes[..4] != b"RSH1" {
                return;
            }
            let Ok(mode) = crate::config::Encryption::from_wire_tag(bytes[4]) else {
                return;
            };
            if !S::supports(mode)
                || self
                    .peers
                    .values()
                    .filter(|p| p.phase != Phase::Established)
                    .count()
                    >= self.limits.handshakes
            {
                return;
            }
            let mut client = [0; 32];
            client.copy_from_slice(&bytes[5..37]);
            let token_id: crate::security::TokenId =
                bytes[37..53].try_into().expect("fixed token id");
            if !self.security.accepts_token(token_id) {
                #[cfg(feature = "tracing")]
                tracing::warn!(%address, "handshake rejected: credential not configured; check the shared key");
                let _ = self
                    .socket
                    .send_to(
                        transport::credential_rejection(mode, client, token_id),
                        address,
                    )
                    .await;
                return;
            }
            let Ok(server) = transport::random_nonce() else {
                return;
            };
            let Ok(permissions) =
                token::scoped_permissions(self.capabilities.input, &self.policies, token_id)
            else {
                return;
            };
            let socket = PeerSocket {
                socket: self.socket.clone(),
                peer: address,
            };
            let Ok(mut transport) = Transport::new_with_mode(
                socket.clone(),
                &self.security,
                client,
                server,
                false,
                mode,
                token_id,
            ) else {
                return;
            };
            self.stream.apply(&mut transport);
            let reply = transport::hello_reply(mode, client, server, token_id);
            transport.set_hello_reply(bytes.try_into().expect("fixed hello"), reply);
            if socket.send(reply).await.0.is_err() {
                return;
            }
            let Some(next_id) = self.next_id.checked_add(1) else {
                return;
            };
            let id = SessionId(self.next_id);
            self.next_id = next_id;
            let (transport, send) = transport.share_transmit();
            let now = Instant::now();
            self.peers.insert(
                address,
                Peer {
                    id,
                    permissions,
                    socket,
                    shared: Shared {
                        transport,
                        send,
                        negotiated: None,
                        status: Rc::new(SessionStatus {
                            receive_stats: Cell::new(Stats::default()),
                            ready: Cell::new(false),
                            closed: Cell::new(false),
                        }),
                    },
                    phase: Phase::Authenticate,
                    deadline: now + Duration::from_secs(5),
                    last_received: now,
                    last_ping: now,
                    codecs: None,
                    rejection: None,
                    notified: false,
                },
            );
            return;
        }
        let result = self.process_peer(address, bytes, callback).await;
        if let Err(error) = result {
            self.remove(address, Some(error), callback).await;
        }
    }
    async fn process_peer(
        &mut self,
        address: SocketAddr,
        bytes: &mut [u8],
        callback: &mut impl FnMut(ListenerEvent<V, A, S, U>),
    ) -> Result<()> {
        let peer = self.peers.get_mut(&address).unwrap();
        let state = &mut peer.shared;
        if !<[u8]>::is_empty(bytes) {
            state.transport.ingest(bytes).await?;
        }
        while let Some(wire) = state.transport.pop_direct() {
            peer.last_received = Instant::now();
            let transition = match (peer.phase, wire) {
                (Phase::Authenticate, WireMessage::Authenticate) => {
                    peer.phase = Phase::Selection;
                    peer.deadline = Instant::now() + Duration::from_secs(5);
                    state
                        .transport
                        .send_control(transport::encode_capabilities(
                            &self.capabilities,
                            peer.permissions,
                        )?)
                        .await?;
                    Some(Phase::Selection)
                }
                (Phase::Selection, WireMessage::Selection(selection)) => {
                    let prepared = (|| {
                        if selection.encryption != state.transport.mode {
                            return Err(Error::Authentication);
                        }
                        if self.reserved >= self.limits.sessions {
                            return Err(Error::Unsupported(
                                "concurrent session limit reached".into(),
                            ));
                        }
                        if selection.permissions.intersect(peer.permissions)
                            != selection.permissions
                        {
                            return Err(Error::Unsupported(
                                "requested token permission unavailable".into(),
                            ));
                        }
                        let selected = self.capabilities.select(&selection)?;
                        state.transport.apply_negotiated(
                            selected.transport,
                            Role::Host,
                            selected.video.bitrate_kbps,
                        )?;
                        let codecs = SessionCodecs::from_factories(
                            &self.video,
                            &self.audio,
                            Role::Host,
                            &selected,
                        )?;
                        Ok((selected, codecs))
                    })();
                    match prepared {
                        Ok((selected, codecs)) => {
                            state.negotiated = Some(selected);
                            peer.codecs = Some(codecs);
                            self.reserved += 1;
                            peer.phase = Phase::Ready;
                            peer.deadline = Instant::now() + Duration::from_secs(5);
                            state
                                .transport
                                .send_control(transport::encode(&WireMessage::Ready)?)
                                .await?;
                            Some(Phase::Ready)
                        }
                        Err(error) => {
                            peer.phase = Phase::Rejecting;
                            peer.deadline = Instant::now() + Duration::from_secs(5);
                            peer.rejection = Some(error);
                            state
                                .transport
                                .send_control(transport::encode(&WireMessage::Rejected)?)
                                .await?;
                            Some(Phase::Rejecting)
                        }
                    }
                }
                (Phase::Ready, WireMessage::Ready) => {
                    state.status.ready.set(true);
                    let session = CallbackSession {
                        id: peer.id,
                        token_id: state.transport.token_id,
                        peer: peer.socket.clone(),
                        negotiated: Rc::new(state.negotiated.clone().unwrap()),
                        alive: self.alive.clone(),
                        send: state.send.clone(),
                        status: state.status.clone(),
                    };
                    callback(ListenerEvent::Connected {
                        session,
                        codecs: peer.codecs.take().unwrap(),
                    });
                    Some(Phase::Established)
                }
                (Phase::Established, WireMessage::Data(message)) => {
                    validate_message(
                        state.negotiated.as_ref().unwrap().permissions,
                        Role::Controller,
                        &message,
                    )?;
                    if let Message::Ping(id) = &message {
                        state
                            .transport
                            .send_control(transport::encode(&WireMessage::Data(Message::Pong(
                                *id,
                            )))?)
                            .await?;
                    }
                    if matches!(message, Message::Close { .. }) {
                        state.status.closed.set(true);
                        // Keep crypto/replay state briefly to ACK retransmitted Close,
                        // while releasing the active slot and notifying exactly once.
                        self.reserved -= 1;
                        peer.phase = Phase::Closing;
                        peer.deadline = Instant::now() + Duration::from_secs(5);
                    }
                    callback(ListenerEvent::Message {
                        session: peer.id,
                        message,
                    });
                    if peer.phase == Phase::Closing {
                        peer.notified = true;
                        callback(ListenerEvent::Disconnected {
                            session: peer.id,
                            error: None,
                        });
                    }
                    None
                }
                (Phase::Closing, _) => None,
                (_, WireMessage::Rejected) => {
                    return Err(Error::Unsupported("controller rejected handshake".into()));
                }
                _ => {
                    return Err(Error::Protocol(
                        "unexpected message in listener phase".into(),
                    ));
                }
            };
            if let Some(phase) = transition {
                peer.phase = phase;
                peer.deadline = Instant::now() + Duration::from_secs(5);
            }
        }
        state.status.receive_stats.set(state.transport.stats());
        Ok(())
    }
    async fn maintain(&mut self, callback: &mut impl FnMut(ListenerEvent<V, A, S, U>)) {
        // A cancelled ACK send may leave an authenticated event already retained by
        // Transport. Deliver it even if no further datagram arrives for that peer.
        self.addresses.clear();
        self.addresses.extend(self.peers.keys().copied());
        for index in 0..self.addresses.len() {
            let address = self.addresses[index];
            if let Err(error) = self.process_peer(address, &mut [], callback).await {
                self.remove(address, Some(error), callback).await;
            }
        }
        self.removals.clear();
        for (address, peer) in &mut self.peers {
            let state = &mut peer.shared;
            let error = if let Err(error) = state.transport.tick().await {
                Some(error)
            } else if (peer.phase != Phase::Established && Instant::now() >= peer.deadline)
                || (peer.phase == Phase::Established
                    && peer.last_received.elapsed() >= Duration::from_secs(10))
            {
                Some(Error::Io(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "listener peer timed out",
                )))
            } else {
                None
            };
            if error.is_some()
                || (peer.phase != Phase::Closing
                    && state.status.closed.get()
                    && state.transport.idle())
                || (peer.phase == Phase::Rejecting && state.transport.idle())
            {
                self.removals
                    .push((*address, error.or_else(|| peer.rejection.take())));
                continue;
            }
            if peer.phase == Phase::Established
                && !state.status.closed.get()
                && peer.last_ping.elapsed() >= Duration::from_secs(1)
            {
                match state
                    .transport
                    .send_control(transport::encode(&WireMessage::Data(Message::Ping(0))).unwrap())
                    .await
                {
                    Ok(()) => peer.last_ping = Instant::now(),
                    Err(error) => self.removals.push((*address, Some(error))),
                }
            }
        }
        while let Some((address, error)) = self.removals.pop() {
            self.remove(address, error, callback).await;
        }
    }
    async fn remove(
        &mut self,
        address: SocketAddr,
        error: Option<Error>,
        callback: &mut impl FnMut(ListenerEvent<V, A, S, U>),
    ) {
        if let Some(mut peer) = self.peers.remove(&address) {
            if matches!(peer.phase, Phase::Ready | Phase::Established) {
                self.reserved -= 1;
            }
            let state = &mut peer.shared;
            state.status.closed.set(true);
            state.status.ready.set(false);
            if !peer.notified {
                callback(ListenerEvent::Disconnected {
                    session: peer.id,
                    error,
                });
            }
        }
    }
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> Drop
    for CallbackListener<V, A, S, U>
{
    fn drop(&mut self) {
        self.alive.set(false);
        for peer in self.peers.values() {
            peer.shared.status.closed.set(true);
            peer.shared.status.ready.set(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_reuses_future_and_buffer_after_cancellation() {
        futures_lite::future::block_on(async {
            let socket = Rc::new(
                rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                    .await
                    .unwrap(),
            );
            let sender = rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
            let mut receive = Receive::new(socket.clone());
            let buffer_pointer = receive.buffer.borrow().as_ptr();
            let task_pointer =
                receive.task.as_ref().get_ref() as *const dyn Future<Output = ()> as *const ();
            for value in 0..4u8 {
                assert!(
                    futures_lite::future::poll_once(receive.next())
                        .await
                        .is_none()
                );
                sender
                    .0
                    .send_to(&[value], socket.local_addr().unwrap())
                    .await
                    .unwrap();
                let BufResult(result, bytes) = receive.next().await;
                let (size, address) = result.unwrap();
                assert_eq!(size, 1);
                assert_eq!(address, sender.local_addr().unwrap());
                assert_eq!(bytes[0], value);
                assert_eq!(bytes.as_ptr(), buffer_pointer);
                assert_eq!(
                    receive.task.as_ref().get_ref() as *const dyn Future<Output = ()> as *const (),
                    task_pointer
                );
                drop(ReceiveBuffer {
                    bytes,
                    pool: receive.buffer.clone(),
                });
            }
        });
    }
}
