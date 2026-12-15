pub mod address;
mod callback;
mod host;
mod token;
use crate::{
    Error, Result,
    codec::{
        AudioCodecBackend, DecodedVideoFrame, RawVideoFrame, SessionCodecs, VideoCodecBackend,
    },
    config::Config,
    io::UdpSocket,
    protocol::*,
    security::Security,
    transport::{self, Event, Listener, Stats, Transport},
};
pub use callback::{CallbackListener, CallbackSession, ListenerEvent, ListenerLimits, SessionId};
use host::capabilities;
pub use host::{HostBuilder, PreparedHost};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    time::{Duration, Instant},
};
use token::scoped_capabilities;
pub use token::{Credential, Token, Tokens};

/// A required backend that has not yet been supplied. No connection methods exist in this state.
#[derive(Debug)]
pub struct MissingBackend;

/// Type-state builder: all three backend choices are required, in any order.
/// build validates runtime config before opening sockets or constructing codecs.
///
/// ```
/// use rat_session::{Result, config::Config, codec::{VideoCodecBackend, AudioCodecBackend},
///     session::{SessionBuilder, PreparedSession}};
/// use rat_backend::security::Chacha20Psk;
/// fn prepare<V: VideoCodecBackend, A: AudioCodecBackend>(
///     config: Config, video: V, audio: A, key: [u8; 32],
/// ) -> Result<()> {
///     let _: PreparedSession<V, A, Chacha20Psk> =
///         SessionBuilder::new(config)
///             .video(video)
///             .audio(audio)
///             .security(Chacha20Psk::new(key))
///             .build()?;
///     Ok(())
/// }
/// ```
///
/// Missing audio is a compile error, rather than a runtime failure:
/// ```compile_fail
/// use rat_session::{config::Config, codec::VideoCodecBackend,
///     session::SessionBuilder};
/// use rat_backend::security::Chacha20Psk;
/// fn missing_audio<V: VideoCodecBackend>(config: Config, video: V) {
///     SessionBuilder::new(config)
///         .video(video)
///         .security(Chacha20Psk::new([9; 32]))
///         .build();
/// }
/// ```
pub struct SessionBuilder<V = MissingBackend, A = MissingBackend, S = MissingBackend> {
    config: Config,
    stream: transport::StreamConfig,
    video: V,
    audio: A,
    security: S,
}
impl SessionBuilder {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            stream: Default::default(),
            video: MissingBackend,
            audio: MissingBackend,
            security: MissingBackend,
        }
    }
}
impl<V, A, S> SessionBuilder<V, A, S> {
    /// Select both directions for this session; validated by the host.
    pub fn transport_config(mut self, config: TransportConfig) -> Self {
        self.stream.transport = config;
        self
    }
    /// Legacy local settings. Prefer transport_config for session policy.
    pub fn stream_config(mut self, stream: transport::StreamConfig) -> Self {
        self.stream = stream;
        self
    }
}
impl<A, S> SessionBuilder<MissingBackend, A, S> {
    pub fn video<V: VideoCodecBackend>(self, video: V) -> SessionBuilder<V, A, S> {
        SessionBuilder {
            config: self.config,
            stream: self.stream,
            video,
            audio: self.audio,
            security: self.security,
        }
    }
}
impl<V, S> SessionBuilder<V, MissingBackend, S> {
    pub fn audio<A: AudioCodecBackend>(self, audio: A) -> SessionBuilder<V, A, S> {
        SessionBuilder {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio,
            security: self.security,
        }
    }
}
impl<V, A> SessionBuilder<V, A, MissingBackend> {
    pub fn security<S: Security>(self, security: S) -> SessionBuilder<V, A, S> {
        SessionBuilder {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio: self.audio,
            security,
        }
    }
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security> SessionBuilder<V, A, S> {
    /// Pure configuration validation: no socket, device, process or codec is created here.
    pub fn build(self) -> Result<PreparedSession<V, A, S>> {
        use crate::codec::{AudioDecoder, AudioEncoder, VideoDecoder, VideoEncoder};
        self.config.validate()?;
        self.stream.validate()?;
        if !V::supports(self.config.video.codec) {
            return Err(Error::Config(
                "video codec does not match selected backend".into(),
            ));
        }
        if !A::supports(self.config.audio.codec) {
            return Err(Error::Config(
                "audio codec does not match selected backend".into(),
            ));
        }
        if !S::supports(self.config.encryption) {
            return Err(Error::Config(
                "encryption does not match selected security backend".into(),
            ));
        }
        if !<V::Encoder as VideoEncoder>::supports(self.config.video.codec)
            || !<V::Decoder as VideoDecoder>::supports(self.config.video.codec)
            || !<A::Encoder as AudioEncoder>::supports(self.config.audio.codec)
            || !<A::Decoder as AudioDecoder>::supports(self.config.audio.codec)
        {
            return Err(Error::Config(
                "backend declares inconsistent associated codec types".into(),
            ));
        }
        Ok(PreparedSession {
            config: self.config,
            stream: self.stream,
            video: self.video,
            audio: self.audio,
            security: self.security,
        })
    }
    /// Convenience equivalent to `build()?.connect::<U>(peer).await`.
    pub async fn connect<U: UdpSocket>(self, peer: SocketAddr) -> Result<Session<V, A, S, U>> {
        self.build()?.connect::<U>(peer).await
    }
    /// Resolve a host:port using the system resolver, then connect.
    /// The selected address must match the configured bind address family.
    pub async fn connect_host<U: UdpSocket>(self, endpoint: &str) -> Result<Session<V, A, S, U>> {
        self.build()?.connect_host::<U>(endpoint).await
    }
    /// Convenience equivalent to `build()?.bind::<U>().await`.
    pub async fn bind<U: UdpSocket>(self) -> Result<SessionListener<V, A, S, U>> {
        self.build()?.bind::<U>().await
    }
}

/// Validated configuration plus concrete backend choices. Fields cannot be changed after validation.
pub struct PreparedSession<V: VideoCodecBackend, A: AudioCodecBackend, S: Security> {
    config: Config,
    stream: transport::StreamConfig,
    video: V,
    audio: A,
    security: S,
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security> PreparedSession<V, A, S> {
    /// Resolve IP literals or DNS host:port with a five-second deadline.
    /// Uses the first usable result matching config.bind; no handshake fallback is attempted.
    /// For custom selection/preparation, use address::resolve then connect_prepared.
    pub async fn connect_host<U: UdpSocket>(self, endpoint: &str) -> Result<Session<V, A, S, U>> {
        let peers = address::resolve::<U::Timer>(endpoint).await?;
        let peer = peers
            .into_iter()
            .find(|peer| peer.is_ipv4() == self.config.bind.is_ipv4())
            .ok_or_else(|| {
                Error::Config("no resolved address matches the bind address family".into())
            })?;
        self.connect::<U>(peer).await
    }
    pub fn config(&self) -> &Config {
        &self.config
    }
    pub async fn connect<U: UdpSocket>(self, peer: SocketAddr) -> Result<Session<V, A, S, U>> {
        let mut offer = self.config.offer(vec![self.config.video.codec])?;
        offer.transport = self.stream.transport;
        let session = Session::connect(
            self.config.bind,
            peer,
            self.video,
            self.audio,
            &self.security,
            offer,
        )
        .await?;
        Ok(session)
    }
    /// Select once from authenticated host capabilities before constructing codecs or sending Ready.
    /// The selector may reduce requested permissions but cannot change encryption or add permissions.
    pub async fn connect_with_selection<U: UdpSocket>(
        self,
        peer: SocketAddr,
        select: impl FnOnce(&Capabilities, Offer) -> Result<Offer>,
    ) -> Result<Session<V, A, S, U>> {
        self.connect_prepared::<U>(peer, select, |_| Ok(())).await
    }
    /// Prepare controller-owned media resources after selection and before sending Ready.
    /// Preparation failure rejects the handshake. Resource cleanup remains with the caller.
    pub async fn connect_prepared<U: UdpSocket>(
        self,
        peer: SocketAddr,
        select: impl FnOnce(&Capabilities, Offer) -> Result<Offer>,
        prepare: impl FnOnce(&Negotiated) -> Result<()>,
    ) -> Result<Session<V, A, S, U>> {
        let local = capabilities::<V, A, S>(self.config.permissions)?;
        let mut offer = self.config.offer(local.video_codecs.clone())?;
        offer.transport = self.stream.transport;
        let (io, codecs) = SessionIo::connect_with_selection(
            self.config.bind,
            peer,
            &self.security,
            offer,
            |host, offer| {
                let selected = select(host, offer)?;
                local.select(&selected)?;
                Ok(selected)
            },
            |selected| {
                let codecs =
                    SessionCodecs::new(self.video, self.audio, Role::Controller, selected)?;
                prepare(selected)?;
                Ok(codecs)
            },
        )
        .await?;
        Ok(Session { io, codecs })
    }
    /// Bind first to obtain the actual UDP port for mDNS, then accept a peer.
    pub async fn bind<U: UdpSocket>(self) -> Result<SessionListener<V, A, S, U>> {
        let capabilities = capabilities::<V, A, S>(self.config.permissions)?;
        let listener = Listener::<U>::bind(self.config.bind).await?;
        Ok(SessionListener {
            listener,
            video: self.video,
            audio: self.audio,
            security: self.security,
            capabilities,
            policies: Vec::new(),
            stream: self.stream,
        })
    }
}
/// A bound endpoint retaining the same video, audio and security types as its future session.
pub struct SessionListener<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> {
    listener: Listener<U>,
    stream: transport::StreamConfig,
    video: V,
    audio: A,
    security: S,
    capabilities: Capabilities,
    policies: Vec<(crate::security::TokenId, Permissions)>,
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket>
    SessionListener<V, A, S, U>
{
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.listener.local_addr()
    }
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    pub fn security(&self) -> &S {
        &self.security
    }
    pub async fn accept(self, timeout: Duration) -> Result<Session<V, A, S, U>> {
        let mut session = Session::accept(
            self.listener,
            self.video,
            self.audio,
            &self.security,
            self.capabilities,
            &self.policies,
            timeout,
        )
        .await?;
        self.stream.apply(&mut session.io.transport);
        session.io.transport.apply_negotiated(
            session.io.negotiated.transport,
            Role::Host,
            session.io.negotiated.video.bitrate_kbps,
        )?;
        Ok(session)
    }
    /// Prepare application resources for the selected format before sending Ready.
    /// Failure rejects the selection; dropping this future drops prepared resources.
    pub async fn accept_prepared<M, F: core::future::Future<Output = Result<M>>>(
        self,
        timeout: Duration,
        initialize: impl FnOnce(Negotiated) -> F,
    ) -> Result<(Session<V, A, S, U>, M)> {
        let (mut io, (codecs, resources)) = SessionIo::accept_with_tokens(
            self.listener,
            &self.security,
            self.capabilities,
            &self.policies,
            timeout,
            |selected| {
                let codecs = SessionCodecs::new(self.video, self.audio, Role::Host, selected);
                let selected = selected.clone();
                async move {
                    let codecs = codecs?;
                    Ok((codecs, initialize(selected).await?))
                }
            },
        )
        .await?;
        self.stream.apply(&mut io.transport);
        io.transport.apply_negotiated(
            io.negotiated.transport,
            Role::Host,
            io.negotiated.video.bitrate_kbps,
        )?;
        Ok((Session { io, codecs }, resources))
    }
}
/// A session binds concrete video, audio and security backend types for its entire lifetime.
/// Backends are constructed from negotiated formats before the final Ready handshake.
pub struct Session<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> {
    io: SessionIo<S, U>,
    codecs: SessionCodecs<V, A>,
}
impl<V: VideoCodecBackend, A: AudioCodecBackend, S: Security, U: UdpSocket> Session<V, A, S, U> {
    async fn connect(
        bind: SocketAddr,
        peer: SocketAddr,
        video: V,
        audio: A,
        security: &S,
        offer: Offer,
    ) -> Result<Self> {
        let (io, codecs) = SessionIo::connect(bind, peer, security, offer, |selected| {
            SessionCodecs::new(video, audio, Role::Controller, selected)
        })
        .await?;
        Ok(Self { io, codecs })
    }
    async fn accept(
        listener: Listener<U>,
        video: V,
        audio: A,
        security: &S,
        capabilities: Capabilities,
        policies: &[(crate::security::TokenId, Permissions)],
        timeout: Duration,
    ) -> Result<Self> {
        let (io, codecs) = SessionIo::accept_with_tokens(
            listener,
            security,
            capabilities,
            policies,
            timeout,
            |selected| core::future::ready(SessionCodecs::new(video, audio, Role::Host, selected)),
        )
        .await?;
        Ok(Self { io, codecs })
    }
    pub fn token_id(&self) -> crate::security::TokenId {
        self.io.token_id()
    }
    pub fn negotiated(&self) -> &Negotiated {
        self.io.negotiated()
    }
    pub fn role(&self) -> Role {
        self.io.role()
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.io.local_addr()
    }
    pub fn peer_addr(&self) -> Result<SocketAddr> {
        self.io.peer_addr()
    }
    pub fn stats(&self) -> Stats {
        self.io.stats()
    }
    /// Enable the GCC UDP pacing adaptation. Continue polling while media is sent.
    pub fn stream_config(&self) -> transport::StreamConfig {
        self.io.stream_config()
    }
    pub fn enable_gcc(&mut self, config: crate::congestion::GccConfig) -> Result<()> {
        self.io.enable_gcc(config)
    }
    /// Local origin for capture timestamps carried in MediaPacket::timestamp_us.
    pub fn clock_origin(&self) -> Instant {
        self.io.clock_origin()
    }
    /// Estimated age and clock uncertainty of a timestamp in the peer transport clock.
    pub fn peer_timestamp_age(&self, timestamp_us: u64) -> Option<(u64, u64)> {
        self.io.peer_timestamp_age(timestamp_us)
    }
    /// Input messages awaiting reliable acceptance, separate from USB backlog.
    pub fn pending_inputs(&self) -> usize {
        self.io.pending_inputs()
    }
    /// Total messages across both reliable channels waiting for ACKs. Keep polling.
    pub fn pending_controls(&self) -> usize {
        self.io.pending_controls()
    }
    /// Advanced API for already encoded packets and control messages.
    pub async fn send(&mut self, message: Message) -> Result<()> {
        self.io.send(message).await
    }
    pub async fn poll(&mut self, timeout: Duration) -> Result<Option<Message>> {
        self.io.poll(timeout).await
    }
    pub async fn flush(&mut self, timeout: Duration) -> Result<()> {
        self.io.flush(timeout).await
    }
    pub async fn close(&mut self, reason: impl Into<String>) -> Result<()> {
        self.io.close(reason).await
    }
    pub fn codecs(&mut self) -> &mut SessionCodecs<V, A> {
        &mut self.codecs
    }
    /// Borrow independent I/O and media state to encode on a scoped worker while driving UDP.
    pub fn parts_mut(&mut self) -> (&mut SessionIo<S, U>, &mut SessionCodecs<V, A>) {
        (&mut self.io, &mut self.codecs)
    }
    /// Move media state to a worker while retaining I/O on the runtime thread.
    pub fn into_parts(self) -> (SessionIo<S, U>, SessionCodecs<V, A>) {
        (self.io, self.codecs)
    }
    /// Encoding remains synchronous; offload slow codecs using into_parts before awaiting send.
    pub async fn send_video(&mut self, frame: RawVideoFrame<'_>) -> Result<()> {
        if self.io.closed {
            return Err(Error::Protocol("session closed".into()));
        }
        let packets = self.codecs.encode_video(frame)?;
        for packet in packets {
            self.io.send(Message::Media(packet)).await?;
        }
        Ok(())
    }
    pub async fn send_audio(&mut self, timestamp_us: u64, samples: &[u8]) -> Result<()> {
        if self.io.closed {
            return Err(Error::Protocol("session closed".into()));
        }
        let packets = self.codecs.encode_audio(timestamp_us, samples)?;
        for packet in packets {
            self.io.send(Message::Media(packet)).await?;
        }
        Ok(())
    }
    pub fn decode_video(&mut self, packet: &MediaPacket) -> Result<Vec<DecodedVideoFrame>> {
        self.codecs.decode_video(packet)
    }
    pub fn decode_audio(&mut self, packet: &MediaPacket) -> Result<Vec<i16>> {
        self.codecs.decode_audio(packet)
    }
}
/// Asynchronous single-peer session. Continuously await poll, including when only sending.
/// Socket and timer operations use the selected runtime. Send queues are bounded.
pub struct SessionIo<S: Security, U: UdpSocket> {
    transport: Transport<S, U>,
    role: Role,
    negotiated: Negotiated,
    inbox: VecDeque<Message>,
    inbox_bytes: usize,
    closed: bool,
    last_received: Instant,
    last_ping: Instant,
}
impl<S: Security, U: UdpSocket> SessionIo<S, U> {
    async fn connect<M>(
        bind: SocketAddr,
        peer: SocketAddr,
        security: &S,
        offer: Offer,
        initialize: impl FnOnce(&Negotiated) -> Result<M>,
    ) -> Result<(Self, M)> {
        Self::connect_with_selection(
            bind,
            peer,
            security,
            offer,
            |_, offer| Ok(offer),
            initialize,
        )
        .await
    }
    async fn connect_with_selection<M>(
        bind: SocketAddr,
        peer: SocketAddr,
        security: &S,
        offer: Offer,
        select: impl FnOnce(&Capabilities, Offer) -> Result<Offer>,
        initialize: impl FnOnce(&Negotiated) -> Result<M>,
    ) -> Result<(Self, M)> {
        offer.validate()?;
        let requested_permissions = offer.permissions;
        let encryption = offer.encryption;
        let mut transport =
            Transport::<S, U>::connect(bind, peer, security, offer.encryption).await?;
        transport
            .send_control(transport::encode(&WireMessage::Authenticate)?)
            .await?;
        let capabilities = match wait_control(&mut transport).await? {
            WireMessage::Capabilities(capabilities) => capabilities,
            _ => {
                return Err(Error::Protocol(
                    "expected authenticated host capabilities".into(),
                ));
            }
        };
        let selection = select(&capabilities, offer).and_then(|offer| {
            offer.validate()?;
            if offer.encryption != encryption {
                return Err(Error::Authentication);
            }
            if offer.permissions.intersect(requested_permissions) != offer.permissions {
                return Err(Error::Config(
                    "selector expanded requested permissions".into(),
                ));
            }
            capabilities.select(&offer)?;
            Ok(offer)
        });
        let offer = match selection {
            Ok(offer) => offer,
            Err(error) => {
                reject(&mut transport).await?;
                return Err(error);
            }
        };
        transport
            .send_control(transport::encode(&WireMessage::Selection(offer.clone()))?)
            .await?;
        let selected = Negotiated::from(&offer);
        transport.apply_negotiated(
            selected.transport,
            Role::Controller,
            selected.video.bitrate_kbps,
        )?;
        let codecs = match initialize(&selected) {
            Ok(codecs) => codecs,
            Err(error) => {
                reject(&mut transport).await?;
                return Err(error);
            }
        };
        transport
            .send_control(transport::encode(&WireMessage::Ready)?)
            .await?;
        match wait_control(&mut transport).await? {
            WireMessage::Ready => (),
            WireMessage::Rejected => {
                return Err(Error::Unsupported("peer rejected requested stream".into()));
            }
            _ => return Err(Error::Protocol("expected host ready".into())),
        }
        Ok((Self::new(transport, Role::Controller, selected), codecs))
    }
    #[cfg(test)]
    async fn accept<M>(
        listener: Listener<U>,
        security: &S,
        capabilities: Capabilities,
        timeout: Duration,
        initialize: impl FnOnce(&Negotiated) -> Result<M>,
    ) -> Result<(Self, M)> {
        Self::accept_with_tokens(listener, security, capabilities, &[], timeout, |selected| {
            core::future::ready(initialize(selected))
        })
        .await
    }
    async fn accept_with_tokens<M, F: core::future::Future<Output = Result<M>>>(
        listener: Listener<U>,
        security: &S,
        capabilities: Capabilities,
        policies: &[(crate::security::TokenId, Permissions)],
        timeout: Duration,
        initialize: impl FnOnce(&Negotiated) -> F,
    ) -> Result<(Self, M)> {
        capabilities.validate()?;
        let mut transport = listener.accept(security, timeout).await?;
        let capabilities = scoped_capabilities(capabilities, policies, transport.token_id)?;
        if !matches!(
            wait_control(&mut transport).await?,
            WireMessage::Authenticate
        ) {
            return Err(Error::Authentication);
        }
        transport
            .send_control(transport::encode_capabilities(
                &capabilities,
                capabilities.input,
            )?)
            .await?;
        let controller = match wait_control(&mut transport).await? {
            WireMessage::Selection(offer) => offer,
            WireMessage::Rejected => {
                return Err(Error::Unsupported(
                    "controller rejected capabilities".into(),
                ));
            }
            _ => return Err(Error::Protocol("expected controller selection".into())),
        };
        let prepared = async {
            if controller.encryption != transport.mode {
                return Err(Error::Authentication);
            }
            let selected = capabilities.select(&controller)?;
            transport.apply_negotiated(
                selected.transport,
                Role::Host,
                selected.video.bitrate_kbps,
            )?;
            let codecs = initialize(&selected).await?;
            Ok((selected, codecs))
        }
        .await;
        let (selected, codecs) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                reject(&mut transport).await?;
                return Err(error);
            }
        };
        transport
            .send_control(transport::encode(&WireMessage::Ready)?)
            .await?;
        match wait_control(&mut transport).await? {
            WireMessage::Ready => (),
            WireMessage::Rejected => {
                return Err(Error::Unsupported("peer rejected requested stream".into()));
            }
            _ => return Err(Error::Protocol("expected controller ready".into())),
        }
        Ok((Self::new(transport, Role::Host, selected), codecs))
    }
    fn new(transport: Transport<S, U>, role: Role, negotiated: Negotiated) -> Self {
        #[cfg(feature = "tracing")]
        tracing::info!(?role, encryption = ?negotiated.encryption, "session ready");
        Self {
            transport,
            role,
            negotiated,
            inbox: VecDeque::new(),
            inbox_bytes: 0,
            closed: false,
            last_received: Instant::now(),
            last_ping: Instant::now(),
        }
    }
    pub fn token_id(&self) -> crate::security::TokenId {
        self.transport.token_id
    }
    pub fn negotiated(&self) -> &Negotiated {
        &self.negotiated
    }
    pub fn role(&self) -> Role {
        self.role
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        self.transport.local_addr()
    }
    pub fn peer_addr(&self) -> Result<SocketAddr> {
        self.transport.peer_addr()
    }
    pub fn stats(&self) -> Stats {
        self.transport.stats()
    }
    pub fn stream_config(&self) -> transport::StreamConfig {
        self.transport.stream_config()
    }
    /// Explicitly opt in; the negotiated bitrate remains the application ceiling.
    pub fn enable_gcc(&mut self, config: crate::congestion::GccConfig) -> Result<()> {
        self.transport.enable_gcc(config)
    }
    pub fn clock_origin(&self) -> Instant {
        self.transport.clock_origin()
    }
    pub fn peer_timestamp_age(&self, timestamp_us: u64) -> Option<(u64, u64)> {
        self.transport.peer_timestamp_age(timestamp_us)
    }
    /// Input messages awaiting reliable acceptance, separate from USB backlog.
    pub fn pending_inputs(&self) -> usize {
        self.transport.pending_inputs()
    }
    /// Total messages across both reliable channels waiting for ACKs. Keep polling.
    pub fn pending_controls(&self) -> usize {
        self.transport.pending_controls()
    }
    /// Enqueues reliable controls or sends paced, unreliable media fragments. poll drives progress.
    pub async fn send(&mut self, message: Message) -> Result<()> {
        if self.closed {
            return Err(Error::Protocol("session closed".into()));
        }
        self.validate_message(self.role, &message)?;
        match message {
            Message::Media(packet) => {
                let bitrate = if packet.track == Track::Video {
                    self.negotiated.video.bitrate_kbps
                } else {
                    2000
                };
                self.transport.send_media(&packet, bitrate).await
            }
            message => {
                self.transport
                    .send_control(transport::encode(&WireMessage::Data(message))?)
                    .await
            }
        }
    }
    /// Send media while promptly delivering validated input and USB controls.
    /// The synchronous handler must return promptly. Other messages remain queued for poll.
    pub async fn send_media_with_controls(
        &mut self,
        packet: MediaPacket,
        control: impl FnMut(Message) -> Result<()>,
    ) -> Result<()> {
        self.send_media_scheduled(packet, control, || Ok(None))
            .await
    }
    /// Send video with bounded audio priority between fragments, sharing congestion control.
    /// Callbacks must return promptly. Priority packets are validated before transmission.
    pub async fn send_media_scheduled(
        &mut self,
        packet: MediaPacket,
        mut control: impl FnMut(Message) -> Result<()>,
        mut priority: impl FnMut() -> Result<Option<MediaPacket>>,
    ) -> Result<()> {
        if self.closed {
            return Err(Error::Protocol("session closed".into()));
        }
        self.validate_message(self.role, &Message::Media(packet.clone()))?;
        let permissions = self.negotiated.permissions;
        let sender = if self.role == Role::Host {
            Role::Controller
        } else {
            Role::Host
        };
        let bitrate = if packet.track == Track::Video {
            self.negotiated.video.bitrate_kbps
        } else {
            2000
        };
        let role = self.role;
        let last_received = &mut self.last_received;
        self.transport
            .send_media_scheduled(
                &packet,
                bitrate,
                |bytes| {
                    let WireMessage::Data(message) = transport::decode(bytes)? else {
                        return Ok(false);
                    };
                    if !matches!(message, Message::Input(_) | Message::Usb(_)) {
                        return Ok(false);
                    }
                    validate_message(permissions, sender, &message)?;
                    control(message)?;
                    *last_received = Instant::now();
                    Ok(true)
                },
                || {
                    let packet = priority()?;
                    if let Some(packet) = &packet {
                        validate_message(permissions, role, &Message::Media(packet.clone()))?;
                    }
                    Ok(packet)
                },
            )
            .await
    }
    pub async fn poll(&mut self, timeout: Duration) -> Result<Option<Message>> {
        if let Some(message) = self.inbox.pop_front() {
            self.inbox_bytes -= message_size(&message);
            return Ok(Some(message));
        }
        if !self.closed && self.last_ping.elapsed() >= Duration::from_secs(1) {
            self.send(Message::Ping(0)).await?;
            self.last_ping = Instant::now();
        }
        let result = self.receive(timeout.min(Duration::from_millis(20))).await?;
        if !self.closed && self.last_received.elapsed() >= Duration::from_secs(10) {
            self.closed = true;
            #[cfg(feature = "tracing")]
            tracing::warn!(role = ?self.role, "peer heartbeat expired");
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "peer heartbeat expired",
            )));
        }
        Ok(result)
    }
    async fn receive(&mut self, timeout: Duration) -> Result<Option<Message>> {
        let Some(event) = self.transport.poll(timeout).await? else {
            return Ok(None);
        };
        let message = match event {
            Event::Control(bytes) => match transport::decode::<WireMessage>(&bytes)? {
                WireMessage::Data(message) if !matches!(message, Message::Media(_)) => message,
                _ => return Err(Error::Protocol("unexpected reliable message".into())),
            },
            Event::Media(bytes) => Message::Media(transport::decode_media(bytes)?),
        };
        let sender = if self.role == Role::Host {
            Role::Controller
        } else {
            Role::Host
        };
        self.validate_message(sender, &message)?;
        self.last_received = Instant::now();
        match &message {
            Message::Ping(id) => {
                self.transport
                    .send_control(transport::encode(&WireMessage::Data(Message::Pong(*id)))?)
                    .await?;
            }
            Message::Close { .. } => {
                self.closed = true;
                #[cfg(feature = "tracing")]
                tracing::info!(role = ?self.role, "peer closed session");
            }
            _ => (),
        }
        Ok(Some(message))
    }
    /// Wait for reliable ACKs, preserving up to 64 incoming messages for later poll calls.
    pub async fn flush(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        while !self.transport.idle() {
            if Instant::now() >= deadline {
                return Err(Error::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "flush timed out",
                )));
            }
            if self.inbox.len() >= 64 {
                return Err(Error::Protocol(
                    "receive queue full; drain poll before flush".into(),
                ));
            }
            if let Some(message) = self
                .receive(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(20)),
                )
                .await?
            {
                let size = message_size(&message);
                if self.inbox_bytes + size > 32 * 1024 * 1024 {
                    return Err(Error::Protocol(
                        "flush receive budget exceeded; drain poll before flush".into(),
                    ));
                }
                self.inbox_bytes += size;
                self.inbox.push_back(message);
            }
        }
        Ok(())
    }
    pub async fn close(&mut self, reason: impl Into<String>) -> Result<()> {
        self.send(Message::Close {
            reason: reason.into(),
        })
        .await?;
        let result = self.flush(Duration::from_secs(5)).await;
        self.closed = true;
        #[cfg(feature = "tracing")]
        tracing::info!(role = ?self.role, flushed = result.is_ok(), "local session closed");
        result
    }
    fn validate_message(&self, sender: Role, message: &Message) -> Result<()> {
        validate_message(self.negotiated.permissions, sender, message)
    }
}
fn validate_message(p: Permissions, sender: Role, message: &Message) -> Result<()> {
    let allowed = match message {
        Message::Media(packet) => {
            !packet.data.is_empty()
                && packet.data.len() <= MAX_FRAME - 1024
                && match packet.track {
                    Track::Video | Track::SystemAudio => sender == Role::Host,
                    Track::Microphone => sender == Role::Controller && p.microphone,
                }
        }
        Message::Input(event) => {
            sender == Role::Controller && event.allowed(p) && event.validate().is_ok()
        }
        Message::Usb(message) => message.allowed(sender, p) && message.validate().is_ok(),
        Message::SetPrivacy(_) => sender == Role::Controller && p.privacy,
        Message::PrivacyApplied(_) => sender == Role::Host && p.privacy,
        Message::RequestKeyframe => sender == Role::Controller,
        Message::Close { reason } => reason.len() <= 256,
        Message::Ping(_) | Message::Pong(_) => true,
    };
    if allowed {
        Ok(())
    } else {
        Err(Error::Protocol(
            "message direction, permission or size invalid".into(),
        ))
    }
}

async fn wait_control<S: Security, U: UdpSocket>(
    transport: &mut Transport<S, U>,
) -> Result<WireMessage> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(Event::Control(bytes)) = transport.poll(Duration::from_millis(20)).await? {
            return transport::decode(&bytes);
        }
    }
    Err(Error::Authentication)
}

fn message_size(message: &Message) -> usize {
    match message {
        Message::Media(packet) => packet.data.len() + 64,
        Message::Usb(message) => message.buffered_size(),
        Message::Input(_) => 1024,
        _ => 512,
    }
}

async fn reject<S: Security, U: UdpSocket>(transport: &mut Transport<S, U>) -> Result<()> {
    transport
        .send_control(transport::encode(&WireMessage::Rejected)?)
        .await?;
    let deadline = Instant::now() + Duration::from_millis(250);
    while !transport.idle() && Instant::now() < deadline {
        let _ = transport.poll(Duration::from_millis(10)).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
