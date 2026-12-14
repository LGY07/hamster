//! Single-peer UDP transport. poll() drives ACKs, retransmission and expiry.
pub use crate::timing::TimingStats;
use crate::{
    Error, Result,
    config::Encryption,
    io::{BufResult, Timer, UdpSocket},
    protocol::MAX_FRAME,
    security::{PacketCipher, Security},
};
use crate::{
    congestion::{Cdg, CdgConfig, CdgStats},
    flight::{AckRange, Flight, Received},
    timing::Timing,
};
use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    ops::{Deref, DerefMut},
    rc::Rc,
    time::{Duration, Instant},
};

const MAGIC: &[u8; 4] = b"RSU1";
const HEADER: usize = 28;
const MTU: usize = 1200;
const CHUNK: usize = 1000;
const MAX_QUEUE: usize = 64;
const MAX_ASSEMBLIES: usize = 8;
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
const RETRY: Duration = Duration::from_millis(80);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);
const FRAME_TTL: Duration = Duration::from_millis(150);
const FEEDBACK_INTERVAL: Duration = Duration::from_millis(100);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

// Bound serialization while writing, before a large value can allocate past the frame budget.
struct FrameBuffer(BytesMut);
impl postcard::ser_flavors::Flavor for FrameBuffer {
    type Output = BytesMut;
    fn try_push(&mut self, byte: u8) -> postcard::Result<()> {
        if self.0.len() == MAX_FRAME {
            return Err(postcard::Error::SerializeBufferFull);
        }
        self.0.extend_from_slice(&[byte]);
        Ok(())
    }
    fn try_extend(&mut self, bytes: &[u8]) -> postcard::Result<()> {
        if bytes.len() > MAX_FRAME - self.0.len() {
            return Err(postcard::Error::SerializeBufferFull);
        }
        self.0.extend_from_slice(bytes);
        Ok(())
    }
    fn finalize(self) -> postcard::Result<Self::Output> {
        Ok(self.0)
    }
}

pub(crate) fn encode<T: Serialize>(value: &T) -> Result<Bytes> {
    postcard::serialize_with_flavor(value, FrameBuffer(BytesMut::new()))
        .map(BytesMut::freeze)
        .map_err(|e| Error::Protocol(e.to_string()))
}
// Borrow capability lists while overriding only the current credential's permissions.
// This tuple has the same Postcard layout as WireMessage::Capabilities.
pub(crate) fn encode_capabilities(
    capabilities: &crate::protocol::Capabilities,
    input: crate::protocol::Permissions,
) -> Result<Bytes> {
    encode(&(
        1u32,
        capabilities.version,
        &capabilities.video_codecs,
        &capabilities.audio_codecs,
        &capabilities.encryption_modes,
        input,
    ))
}
pub(crate) fn decode<'de, T: Deserialize<'de>>(bytes: &'de [u8]) -> Result<T> {
    if bytes.len() > MAX_FRAME {
        return Err(Error::Protocol(
            "encoded message exceeds frame limit".into(),
        ));
    }
    let (value, remaining) =
        postcard::take_from_bytes(bytes).map_err(|e| Error::Protocol(e.to_string()))?;
    if !remaining.is_empty() {
        return Err(Error::Protocol("trailing bytes after message".into()));
    }
    Ok(value)
}
// Borrow the payload during Postcard decoding, then share the completed frame storage.
pub(crate) fn decode_media(bytes: Bytes) -> Result<crate::protocol::MediaPacket> {
    #[derive(Deserialize)]
    struct BorrowedPacket<'a> {
        track: crate::protocol::Track,
        timestamp_us: u64,
        keyframe: bool,
        #[serde(borrow)]
        data: &'a [u8],
    }
    let packet: BorrowedPacket<'_> = decode(&bytes)?;
    Ok(crate::protocol::MediaPacket {
        track: packet.track,
        timestamp_us: packet.timestamp_us,
        keyframe: packet.keyframe,
        data: bytes.slice_ref(packet.data),
    })
}
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub media_in_flight_bytes: u64,
    pub acknowledged_media_datagrams: u64,
    pub lost_media_datagrams: u64,
    pub sent_media_ack_datagrams: u64,
    pub sent_media_ack_udp_bytes: u64,
    pub timing: TimingStats,
    /// Present only when this sender explicitly enables CDG.
    pub cdg: Option<CdgStats>,
    /// Successfully transmitted datagrams.
    pub sent_datagrams: u64,
    /// Encoded media payload bytes successfully transmitted.
    pub sent_media_bytes: u64,
    /// Media fragments successfully transmitted.
    pub sent_media_fragments: u64,
    /// Authenticated, syntactically valid datagrams received by this endpoint.
    pub received_datagrams: u64,
    pub retransmissions: u64,
    pub rejected_datagrams: u64,
    pub expired_frames: u64,
    pub received_media_frames: u64,
    pub received_media_bytes: u64,
    /// Unique valid media fragments received, including fragments for incomplete frames.
    pub received_media_fragments: u64,
    /// Unique encoded media bytes received, including bytes from incomplete frames.
    pub received_media_fragment_bytes: u64,
    /// Media bytes currently held by incomplete assemblies or completed media awaiting consumption.
    pub media_backlog_bytes: u64,
    /// Complete media frames received from the peer, as reported by that peer.
    pub peer_received_frames: u64,
    /// Encoded media bytes received from the peer, as reported by that peer.
    pub peer_received_bytes: u64,
    /// Media fragments received by the peer, from its latest feedback snapshot.
    pub peer_received_media_fragments: u64,
    /// Unique encoded media bytes received by the peer, including incomplete frames.
    pub peer_received_media_fragment_bytes: u64,
    /// Media bytes buffered at the peer, including incomplete assemblies and queued completed media.
    pub peer_media_backlog_bytes: u64,
    /// Incomplete frames expired at the peer, as reported by that peer.
    pub peer_expired_frames: u64,
    /// Authenticated datagrams received by the peer, from its latest feedback snapshot.
    pub peer_received_datagrams: u64,
    /// Highest authenticated packet sequence received by the peer in that snapshot.
    pub peer_highest_received_sequence: Option<u64>,
    /// Sequence numbers missing below the peer's reported high-water mark.
    /// This can decrease when reordered datagrams arrive and is not a finalized loss count.
    pub peer_missing_datagrams: u64,
    /// Age of the latest received feedback snapshot, measured locally.
    pub peer_feedback_age_ms: Option<u64>,
    /// Encoded media receive rate from the peer's monotonic feedback sample interval.
    pub peer_media_receive_rate_bps: Option<u64>,
    /// Send-to-feedback delay for the highest reported received packet, including feedback batching.
    pub peer_feedback_round_trip_ms: Option<u64>,
    /// Newly missing sequence numbers estimated between feedback snapshots.
    pub peer_window_lost_datagrams: u64,
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Datagram<'a> {
    Reliable {
        id: u64,
        #[serde(borrow)]
        data: &'a [u8],
    },
    Ack(u64),
    Media {
        id: u64,
        index: u32,
        count: u32,
        total: u32,
        #[serde(borrow)]
        data: &'a [u8],
    },
    Feedback {
        received_frames: u64,
        received_bytes: u64,
        received_media_fragments: u64,
        received_media_fragment_bytes: u64,
        media_backlog_bytes: u64,
        feedback_time_ms: u64,
        expired_frames: u64,
        received_datagrams: u64,
        highest_received_sequence: Option<u64>,
    },
    TimingProbe {
        sent_us: u64,
    },
    TimingReply {
        sent_us: u64,
        received_us: u64,
        replied_us: u64,
    },
    MediaAck {
        ranges: Vec<AckRange>,
        delay_us: u64,
    },
}
struct Pending {
    id: u64,
    data: Bytes,
    started: Instant,
    last_sent: Option<Instant>,
}
// Most frames fit 256 fragments; avoid a separate bitmap allocation for them.
enum FragmentMap {
    Inline([u64; 4]),
    Heap(Vec<u64>),
}
impl FragmentMap {
    fn new(count: usize) -> Self {
        if count <= 256 {
            Self::Inline([0; 4])
        } else {
            Self::Heap(vec![0; count.div_ceil(64)])
        }
    }
    fn words(&mut self) -> &mut [u64] {
        match self {
            Self::Inline(words) => words,
            Self::Heap(words) => words,
        }
    }
}
struct Assembly {
    created: Instant,
    total: usize,
    data: BytesMut,
    present: FragmentMap,
    received: usize,
}
pub(crate) enum Event {
    Control(Bytes),
    Media(Bytes),
}

/// Consumed by accept: v1 uses one bound UDP socket for one session. Create another listener
/// on another port for another peer. Never attach OS privileges until SessionListener::accept succeeds.
pub struct Listener<U: UdpSocket> {
    socket: U,
}
impl<U: UdpSocket> Listener<U> {
    pub async fn bind(address: SocketAddr) -> Result<Self> {
        Ok(Self {
            socket: U::bind(address).await?,
        })
    }
    pub fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.local_addr()?)
    }
    pub(crate) async fn accept<S: Security>(
        self,
        security: &S,
        timeout: Duration,
    ) -> Result<Transport<S, U>> {
        let deadline = Instant::now() + timeout;
        let mut bytes = [0u8; MTU + 1];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(timeout_error());
            }
            let received = U::Timer::timeout(
                remaining.min(Duration::from_millis(100)),
                self.socket.recv_from(bytes),
            )
            .await;
            let (n, peer) = match received {
                Ok(BufResult(result, buffer)) => {
                    bytes = buffer;
                    result?
                }
                Err(e) if would_wait(&e) => {
                    bytes = [0; MTU + 1];
                    continue;
                }
                Err(e) => return Err(e.into()),
            };
            if n != 53 || &bytes[..4] != b"RSH1" {
                continue;
            }
            let Ok(mode) = Encryption::from_wire_tag(bytes[4]) else {
                continue;
            };
            if !S::supports(mode) {
                continue;
            }
            let mut client_nonce = [0; 32];
            client_nonce.copy_from_slice(&bytes[5..37]);
            let token_id: crate::security::TokenId =
                bytes[37..53].try_into().expect("fixed token id");
            // Reject unknown credentials before connecting the consuming socket.
            if !security.accepts_token(token_id) {
                #[cfg(feature = "tracing")]
                tracing::warn!(%peer, "handshake rejected: credential not configured; check the shared key");
                // A failed reply must not stop listening for other clients.
                let _ = self
                    .socket
                    .send_to(credential_rejection(mode, client_nonce, token_id), peer)
                    .await;
                continue;
            }
            #[cfg(feature = "tracing")]
            tracing::debug!(%peer, "accepted credential selector");
            let server_nonce = random_nonce()?;
            let hello = bytes[..n].try_into().expect("fixed hello");
            let reply = hello_reply(mode, client_nonce, server_nonce, token_id);
            self.socket.connect(peer).await?;
            self.socket.send(reply).await.0?;
            let mut transport = Transport::new_with_mode(
                self.socket,
                security,
                client_nonce,
                server_nonce,
                false,
                mode,
                token_id,
            )?;
            #[cfg(feature = "tracing")]
            tracing::debug!(%peer, encryption = ?mode, "UDP handshake reply sent");
            transport.hello_reply = Some((hello, reply));
            return Ok(transport);
        }
    }
}

// Transmit state can be owned (legacy sessions) or shared locally (callback sessions).
// Access guards are always dropped before socket I/O is awaited.
pub(crate) struct SendState<C: PacketCipher> {
    sent_media_ack_datagrams: u64,
    sent_media_ack_udp_bytes: u64,
    flight: Flight,
    received_media: Received,
    timing: Timing,
    cdg: Option<Cdg>,
    pacer_at: Instant,
    last_probe_reply: Option<Instant>,
    cipher: C,
    sid: [u8; 16],
    counter: u64,
    next_reliable: u64,
    next_media: u64,
    pending: VecDeque<Pending>,
    buffer: BytesMut,
    spare: [BytesMut; 2],
    failed: bool,
    sent: u64,
    retransmissions: u64,
    peer_received_frames: u64,
    peer_received_bytes: u64,
    peer_received_media_fragments: u64,
    peer_received_media_fragment_bytes: u64,
    peer_media_backlog_bytes: u64,
    peer_expired_frames: u64,
    peer_received_datagrams: u64,
    peer_highest_received_sequence: Option<u64>,
    peer_missing_datagrams: u64,
    peer_feedback_received_at: Option<Instant>,
    peer_feedback_time_ms: Option<u64>,
    peer_media_receive_rate_bps: Option<u64>,
    peer_feedback_round_trip_ms: Option<u64>,
    peer_window_lost_datagrams: u64,
    sent_media_bytes: u64,
    sent_media_fragments: u64,
    sent_at_by_sequence: VecDeque<(u64, Instant)>,
}
pub(crate) trait SendAccess<C: PacketCipher> {
    fn state(&mut self) -> impl DerefMut<Target = SendState<C>>;
    fn view(&self) -> impl Deref<Target = SendState<C>>;
}
impl<C: PacketCipher> SendAccess<C> for SendState<C> {
    fn state(&mut self) -> impl DerefMut<Target = Self> {
        self
    }
    fn view(&self) -> impl Deref<Target = Self> {
        self
    }
}
pub(crate) struct SharedSend<C: PacketCipher>(Rc<RefCell<SendState<C>>>);
impl<C: PacketCipher> Clone for SharedSend<C> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<C: PacketCipher> SharedSend<C> {
    pub(crate) fn stats(&self, receive: Stats) -> Stats {
        let tx = self.0.borrow();
        Stats {
            media_in_flight_bytes: tx.flight.bytes,
            acknowledged_media_datagrams: tx.flight.acked_packets,
            lost_media_datagrams: tx.flight.lost_packets,
            sent_media_ack_datagrams: tx.sent_media_ack_datagrams,
            sent_media_ack_udp_bytes: tx.sent_media_ack_udp_bytes,
            timing: tx.timing.stats(),
            cdg: tx.cdg.as_ref().map(Cdg::stats),
            sent_datagrams: tx.sent,
            sent_media_bytes: tx.sent_media_bytes,
            sent_media_fragments: tx.sent_media_fragments,
            retransmissions: tx.retransmissions,
            peer_received_frames: tx.peer_received_frames,
            peer_received_bytes: tx.peer_received_bytes,
            peer_received_media_fragments: tx.peer_received_media_fragments,
            peer_received_media_fragment_bytes: tx.peer_received_media_fragment_bytes,
            peer_media_backlog_bytes: tx.peer_media_backlog_bytes,
            peer_expired_frames: tx.peer_expired_frames,
            peer_received_datagrams: tx.peer_received_datagrams,
            peer_highest_received_sequence: tx.peer_highest_received_sequence,
            peer_missing_datagrams: tx.peer_missing_datagrams,
            peer_feedback_age_ms: tx
                .peer_feedback_received_at
                .map(|at| at.elapsed().as_millis().min(u64::MAX as u128) as u64),
            peer_media_receive_rate_bps: tx.peer_media_receive_rate_bps,
            peer_feedback_round_trip_ms: tx.peer_feedback_round_trip_ms,
            peer_window_lost_datagrams: tx.peer_window_lost_datagrams,
            ..receive
        }
    }
}
impl<C: PacketCipher> SendAccess<C> for SharedSend<C> {
    fn state(&mut self) -> impl DerefMut<Target = SendState<C>> {
        self.0.borrow_mut()
    }
    fn view(&self) -> impl Deref<Target = SendState<C>> {
        self.0.borrow()
    }
}
impl<C: PacketCipher> SendState<C> {
    pub(crate) fn enable_cdg(&mut self, config: CdgConfig) -> Result<()> {
        let config = config.validate()?;
        let seed = u64::from_le_bytes(self.sid[..8].try_into().expect("session id"));
        self.cdg = Some(Cdg::new(config, seed, self.timing.now()));
        self.pacer_at = Instant::now();
        Ok(())
    }
    pub(crate) fn pacing_deadline(&mut self) -> Option<Instant> {
        self.cdg.as_mut().map(|cdg| {
            if self.pacer_at > Instant::now() {
                cdg.pacing_blocked(
                    self.pacer_at
                        .saturating_duration_since(Instant::now())
                        .as_micros()
                        .min(u64::MAX as u128) as u64,
                );
            }
            self.pacer_at
        })
    }
    pub(crate) fn media_can_send(&mut self) -> bool {
        let now = self.timing.now();
        if let Some(cdg) = &mut self.cdg {
            if let Some(lost_sent) = self.flight.expire(now, cdg.stats().smoothed_rtt_us) {
                cdg.loss(now, lost_sent);
            }
            let allowed = self.flight.can_send(cdg.stats().window_bytes);
            if !allowed {
                cdg.window_blocked();
            }
            allowed
        } else {
            true
        }
    }
    fn check(&self) -> Result<()> {
        if self.failed {
            Err(Error::Protocol(
                "transport failed; create a new session".into(),
            ))
        } else {
            Ok(())
        }
    }
    pub(crate) fn enqueue(&mut self, data: Bytes) -> Result<()> {
        self.check()?;
        if data.len() > CHUNK || self.pending.len() >= MAX_QUEUE {
            return Err(Error::Protocol(
                "control payload or send queue limit exceeded".into(),
            ));
        }
        let id = self.next_reliable;
        self.next_reliable = id
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("control id exhausted".into()))?;
        self.pending.push_back(Pending {
            id,
            data,
            started: Instant::now(),
            last_sent: None,
        });
        Ok(())
    }
    pub(crate) fn reserve_media(&mut self, length: usize) -> Result<u64> {
        self.check()?;
        if length == 0 || length > MAX_FRAME {
            return Err(Error::Protocol("media frame size limit exceeded".into()));
        }
        let id = self.next_media;
        self.next_media = id
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("media id exhausted".into()))?;
        Ok(id)
    }
    pub(crate) fn prepare(&mut self, value: &Datagram<'_>) -> Result<BytesMut> {
        self.check()?;
        let sequence = self.counter;
        self.counter = sequence
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("packet counter exhausted".into()))?;
        let mut packet = self.take_buffer();
        packet.clear();
        packet.extend_from_slice(MAGIC);
        packet.extend_from_slice(&self.sid);
        packet.extend_from_slice(&sequence.to_be_bytes());
        let mut packet = postcard::serialize_with_flavor(value, FrameBuffer(packet))
            .map_err(|e| Error::Protocol(e.to_string()))?;
        packet.resize(packet.len() + C::TAG_LEN, 0);
        self.cipher.seal(sequence, &mut packet, HEADER)?;
        if packet.len() > MTU {
            self.buffer = packet;
            return Err(Error::Protocol("datagram exceeds MTU".into()));
        }
        Ok(packet)
    }
    fn take_buffer(&mut self) -> BytesMut {
        if self.buffer.capacity() != 0 {
            return std::mem::take(&mut self.buffer);
        }
        for spare in &mut self.spare {
            if spare.capacity() != 0 {
                return std::mem::take(spare);
            }
        }
        BytesMut::with_capacity(MTU + 16)
    }
    fn prepare_media(
        &mut self,
        media: &EncodedMedia<'_>,
        id: u64,
        index: usize,
    ) -> Result<BytesMut> {
        self.check()?;
        let sequence = self.counter;
        self.counter = sequence
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("packet counter exhausted".into()))?;
        let (first, second) = media.fragment(index);
        let mut header = [0; 48];
        let header = postcard::to_slice(
            &(
                2u32,
                id,
                index as u32,
                media.count() as u32,
                media.len() as u32,
                first.len() + second.len(),
            ),
            &mut header,
        )
        .map_err(|e| Error::Protocol(e.to_string()))?;
        let mut packet = self.take_buffer();
        packet.clear();
        packet.extend_from_slice(MAGIC);
        packet.extend_from_slice(&self.sid);
        packet.extend_from_slice(&sequence.to_be_bytes());
        packet.extend_from_slice(header);
        packet.extend_from_slice(first);
        packet.extend_from_slice(second);
        packet.resize(packet.len() + C::TAG_LEN, 0);
        if packet.len() > MTU {
            self.recycle(packet, false);
            return Err(Error::Protocol("datagram exceeds MTU".into()));
        }
        self.cipher.seal(sequence, &mut packet, HEADER)?;
        Ok(packet)
    }
    pub(crate) fn recycle(&mut self, mut packet: BytesMut, success: bool) {
        let wire_bytes = packet.len() as u64 + 48; // UDP + IPv6; conservative for IPv4.
        let sequence = (packet.len() >= HEADER)
            .then(|| u64::from_be_bytes(packet[20..28].try_into().expect("checked header")));
        packet.clear();
        if packet.capacity() > self.buffer.capacity() {
            std::mem::swap(&mut self.buffer, &mut packet);
        }
        if let Some(spare) = self.spare.iter_mut().min_by_key(|buffer| buffer.capacity())
            && packet.capacity() > spare.capacity()
        {
            *spare = packet;
        }
        if success {
            if let Some(cdg) = &mut self.cdg {
                self.pacer_at = self
                    .pacer_at
                    .max(Instant::now() - Duration::from_micros(100))
                    + Duration::from_secs_f64(wire_bytes as f64 * 8.0 / cdg.rate() as f64);
            }
            self.sent += 1;
            if let Some(sequence) = sequence {
                self.sent_at_by_sequence
                    .push_back((sequence, Instant::now()));
                if self.sent_at_by_sequence.len() > 512 {
                    self.sent_at_by_sequence.pop_front();
                }
            }
        }
    }
    fn record_media_sent(&mut self, bytes: usize) {
        let now = self.timing.now();
        if let Some(cdg) = &mut self.cdg {
            cdg.sent(bytes as u64 + 100, now);
        }
        self.sent_media_fragments = self.sent_media_fragments.saturating_add(1);
        self.sent_media_bytes = self.sent_media_bytes.saturating_add(bytes as u64);
    }
    fn retry(&mut self) -> Result<Option<(u64, Bytes)>> {
        self.check()?;
        let Some(front) = self.pending.front_mut() else {
            return Ok(None);
        };
        if front.started.elapsed() >= DELIVERY_TIMEOUT {
            self.failed = true;
            return Err(timeout_error());
        }
        if front.last_sent.is_none_or(|t| t.elapsed() >= RETRY) {
            if front.last_sent.is_some() {
                self.retransmissions += 1;
            }
            front.last_sent = Some(Instant::now());
            return Ok(Some((front.id, front.data.clone())));
        }
        Ok(None)
    }
}
pub(crate) async fn send_retry<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
) -> Result<()> {
    let retry = tx.state().retry()?;
    if let Some((id, data)) = retry {
        send_packet(socket, tx, &Datagram::Reliable { id, data: &data }).await?;
    }
    Ok(())
}
pub(crate) async fn send_packet<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
    value: &Datagram<'_>,
) -> Result<()> {
    let packet = tx.state().prepare(value)?;
    let ack_bytes = matches!(value, Datagram::MediaAck { .. }).then_some(packet.len());
    let timing_bytes = matches!(
        value,
        Datagram::TimingProbe { .. } | Datagram::TimingReply { .. }
    )
    .then_some(packet.len());
    let BufResult(result, packet) = socket.send(packet).await;
    if result.is_ok()
        && let Some(bytes) = ack_bytes
    {
        let mut state = tx.state();
        state.sent_media_ack_datagrams += 1;
        state.sent_media_ack_udp_bytes += bytes as u64;
    }
    if result.is_ok()
        && let Some(bytes) = timing_bytes
    {
        tx.state().timing.record_sent(bytes);
    }
    tx.state().recycle(packet, result.is_ok());
    result?;
    Ok(())
}

// Serialize only the small media header. Payload stays in its original allocation.
pub(crate) struct EncodedMedia<'a> {
    header: [u8; 32],
    header_len: usize,
    payload: &'a [u8],
}
impl<'a> EncodedMedia<'a> {
    pub(crate) fn new(packet: &'a crate::protocol::MediaPacket) -> Result<Self> {
        let mut header = [0; 32];
        let header_len = postcard::to_slice(
            &(
                packet.track,
                packet.timestamp_us,
                packet.keyframe,
                packet.data.len(),
            ),
            &mut header,
        )
        .map_err(|e| Error::Protocol(e.to_string()))?
        .len();
        let media = Self {
            header,
            header_len,
            payload: &packet.data,
        };
        if media.len() > MAX_FRAME {
            return Err(Error::Protocol(
                "encoded message exceeds frame limit".into(),
            ));
        }
        Ok(media)
    }
    pub(crate) fn len(&self) -> usize {
        self.header_len + self.payload.len()
    }
    pub(crate) fn count(&self) -> usize {
        self.len().div_ceil(CHUNK)
    }
    pub(crate) fn pacing_duration(&self, fragments: usize, bitrate_kbps: u32) -> Duration {
        // The final fragment is often short, especially for Opus. Charging a full CHUNK
        // here blocks the shared audio/video sender for bytes that were never sent.
        let bytes = (fragments * CHUNK).min(self.len());
        Duration::from_secs_f64(bytes as f64 * 8.0 / (f64::from(bitrate_kbps.max(1)) * 1000.0))
    }
    fn fragment(&self, index: usize) -> (&[u8], &[u8]) {
        let start = index * CHUNK;
        let end = (start + CHUNK).min(self.len());
        let header = &self.header[start.min(self.header_len)..end.min(self.header_len)];
        let payload = &self.payload
            [start.saturating_sub(self.header_len)..end.saturating_sub(self.header_len)];
        (header, payload)
    }
}
pub(crate) async fn send_media_fragment<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
    media: &EncodedMedia<'_>,
    id: u64,
    index: usize,
) -> Result<()> {
    let (first, second) = media.fragment(index);
    let packet = tx.state().prepare_media(media, id, index)?;
    let sequence = u64::from_be_bytes(packet[20..28].try_into().expect("packet header"));
    let wire_bytes = packet.len() as u64 + 48;
    // Capture before I/O: a shared listener can process the ACK before send completes.
    let sent_at = tx.view().timing.now();
    if tx.view().cdg.is_some() {
        tx.state().flight.sent(sequence, sent_at, wire_bytes);
    }
    let BufResult(result, packet) = socket.send(packet).await;
    tx.state().recycle(packet, result.is_ok());
    if result.is_err() {
        tx.state().flight.cancel(sequence);
    }
    result?;
    tx.state().record_media_sent(first.len() + second.len());
    Ok(())
}

// Fixed 1 KiB replay bitmap. Ring indexing avoids shifting the window per packet.
#[derive(Clone)]
struct ReplayWindow([u64; 128]);
impl Default for ReplayWindow {
    fn default() -> Self {
        Self([0; 128])
    }
}
impl ReplayWindow {
    fn contains(&self, sequence: u64) -> bool {
        self.0[(sequence as usize % 8192) / 64] & (1u64 << (sequence % 64)) != 0
    }
    fn record(&mut self, previous: Option<u64>, sequence: u64) {
        if let Some(max) = previous
            && sequence > max
        {
            if sequence - max >= 8192 {
                self.0.fill(0);
            } else {
                for next in max + 1..=sequence {
                    self.0[(next as usize % 8192) / 64] &= !(1u64 << (next % 64));
                }
            }
        }
        self.0[(sequence as usize % 8192) / 64] |= 1u64 << (sequence % 64);
    }
}
type SharedTransmitParts<S, U> = (
    Transport<S, U, SharedSend<<S as Security>::Cipher>>,
    SharedSend<<S as Security>::Cipher>,
);

pub(crate) struct Transport<
    S: Security,
    U: UdpSocket,
    T: SendAccess<S::Cipher> = SendState<<S as Security>::Cipher>,
> {
    socket: U,
    pub(crate) mode: Encryption,
    pub(crate) token_id: crate::security::TokenId,
    sid: [u8; 16],
    rx: S::Cipher,
    started_at: Instant,
    send: T,
    max_received: Option<u64>,
    replay_bits: ReplayWindow,
    expected_reliable: u64,
    assemblies: HashMap<u64, Assembly>,
    events: VecDeque<Event>,
    direct: Option<Option<crate::protocol::WireMessage>>,
    memory_used: usize,
    queued_bytes: usize,
    hello_reply: Option<([u8; 53], [u8; 85])>,
    pub stats: Stats,
    last_feedback_sent: Instant,
}
impl<S: Security, U: UdpSocket> Transport<S, U> {
    pub(crate) async fn connect(
        bind: SocketAddr,
        peer: SocketAddr,
        security: &S,
        mode: Encryption,
    ) -> Result<Self> {
        if !S::supports(mode) {
            return Err(Error::Unsupported("encryption backend unavailable".into()));
        }
        #[cfg(feature = "tracing")]
        tracing::debug!(%bind, %peer, encryption = ?mode, "starting UDP handshake");
        let socket = U::bind(bind).await?;
        socket.connect(peer).await?;
        let client_nonce = random_nonce()?;
        let mut hello = [0; 53];
        hello[..4].copy_from_slice(b"RSH1");
        hello[4] = mode.wire_tag();
        hello[5..37].copy_from_slice(&client_nonce);
        let token_id = security.token_id();
        hello[37..].copy_from_slice(&token_id);
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let mut bytes = [0u8; MTU + 1];
        while Instant::now() < deadline {
            socket.send(hello).await.0?;
            let received = U::Timer::timeout(Duration::from_millis(100), socket.recv(bytes)).await;
            let result = match received {
                Ok(BufResult(result, buffer)) => {
                    bytes = buffer;
                    result
                }
                Err(e) => {
                    bytes = [0; MTU + 1];
                    Err(e)
                }
            };
            match result {
                Ok(53) if bytes[..53] == credential_rejection(mode, client_nonce, token_id) => {
                    return Err(Error::CredentialRejected);
                }
                Ok(85)
                    if &bytes[..4] == b"RSA1"
                        && bytes[4] == mode.wire_tag()
                        && bytes[5..37] == client_nonce
                        && bytes[69..85] == token_id =>
                {
                    let mut server_nonce = [0; 32];
                    server_nonce.copy_from_slice(&bytes[37..69]);
                    #[cfg(feature = "tracing")]
                    tracing::debug!(%peer, "UDP handshake reply received");
                    return Self::new_with_mode(
                        socket,
                        security,
                        client_nonce,
                        server_nonce,
                        true,
                        mode,
                        token_id,
                    );
                }
                Ok(_) => (),
                Err(e) if would_wait(&e) => (),
                Err(e) => return Err(e.into()),
            }
        }
        #[cfg(feature = "tracing")]
        tracing::warn!(%peer, "UDP handshake timed out");
        Err(timeout_error())
    }
    #[cfg(test)]
    fn new(
        socket: U,
        security: &S,
        client: [u8; 32],
        server: [u8; 32],
        initiator: bool,
    ) -> Result<Self> {
        Self::new_with_mode(
            socket,
            security,
            client,
            server,
            initiator,
            S::MODE,
            security.token_id(),
        )
    }
    pub(crate) fn new_with_mode(
        socket: U,
        security: &S,
        client: [u8; 32],
        server: [u8; 32],
        initiator: bool,
        mode: Encryption,
        token_id: crate::security::TokenId,
    ) -> Result<Self> {
        let keys = security.derive_for_token(token_id, mode, client, server)?;
        let sid = keys.session_id;
        let (tx, rx) = if initiator {
            (keys.client_to_server, keys.server_to_client)
        } else {
            (keys.server_to_client, keys.client_to_server)
        };
        Ok(Self {
            socket,
            mode,
            token_id,
            sid,
            send: SendState {
                sent_media_ack_datagrams: 0,
                sent_media_ack_udp_bytes: 0,
                flight: Flight::default(),
                received_media: Received::default(),
                timing: Timing::new(Instant::now()),
                cdg: None,
                pacer_at: Instant::now(),
                last_probe_reply: None,
                cipher: tx,
                sid,
                counter: 0,
                next_reliable: 0,
                next_media: 0,
                pending: VecDeque::new(),
                buffer: BytesMut::with_capacity(MTU + 16),
                spare: Default::default(),
                failed: false,
                sent: 0,
                retransmissions: 0,
                peer_received_frames: 0,
                peer_received_bytes: 0,
                peer_received_media_fragments: 0,
                peer_received_media_fragment_bytes: 0,
                peer_media_backlog_bytes: 0,
                peer_expired_frames: 0,
                peer_received_datagrams: 0,
                peer_highest_received_sequence: None,
                peer_missing_datagrams: 0,
                peer_feedback_received_at: None,
                peer_feedback_time_ms: None,
                peer_media_receive_rate_bps: None,
                peer_feedback_round_trip_ms: None,
                peer_window_lost_datagrams: 0,
                sent_media_bytes: 0,
                sent_media_fragments: 0,
                sent_at_by_sequence: VecDeque::new(),
            },
            rx,
            started_at: Instant::now(),
            max_received: None,
            replay_bits: ReplayWindow::default(),
            expected_reliable: 0,
            assemblies: HashMap::new(),
            events: VecDeque::new(),
            direct: None,
            memory_used: 0,
            queued_bytes: 0,
            hello_reply: None,
            stats: Stats::default(),
            last_feedback_sent: Instant::now(),
        })
    }
    pub(crate) fn share_transmit(self) -> SharedTransmitParts<S, U> {
        let Self {
            socket,
            mode,
            token_id,
            sid,
            rx,
            started_at,
            send,
            max_received,
            replay_bits,
            expected_reliable,
            assemblies,
            events,
            direct: _,
            memory_used,
            queued_bytes,
            hello_reply,
            stats,
            last_feedback_sent,
        } = self;
        let send = SharedSend(Rc::new(RefCell::new(send)));
        let handle = send.clone();
        (
            Transport {
                socket,
                mode,
                token_id,
                sid,
                rx,
                started_at,
                send,
                max_received,
                replay_bits,
                expected_reliable,
                assemblies,
                events,
                direct: Some(None),
                memory_used,
                queued_bytes,
                hello_reply,
                stats,
                last_feedback_sent,
            },
            handle,
        )
    }
}
impl<S: Security, U: UdpSocket, T: SendAccess<S::Cipher>> Transport<S, U, T> {
    pub(crate) fn enable_cdg(&mut self, config: CdgConfig) -> Result<()> {
        self.send.state().enable_cdg(config)
    }
    pub(crate) fn clock_origin(&self) -> Instant {
        self.send.view().timing.origin
    }
    pub(crate) fn peer_timestamp_age(&self, timestamp: u64) -> Option<(u64, u64)> {
        self.send.view().timing.peer_age(timestamp)
    }
    pub(crate) fn set_hello_reply(&mut self, hello: [u8; 53], reply: [u8; 85]) {
        self.hello_reply = Some((hello, reply));
    }
    pub(crate) fn local_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.local_addr()?)
    }
    pub(crate) fn peer_addr(&self) -> Result<SocketAddr> {
        Ok(self.socket.peer_addr()?)
    }
    pub(crate) fn pending_controls(&self) -> usize {
        self.send.view().pending.len()
    }
    pub(crate) fn idle(&self) -> bool {
        self.send.view().pending.is_empty()
    }
    pub(crate) async fn send_control(&mut self, data: Bytes) -> Result<()> {
        self.send.state().enqueue(data)?;
        self.tick().await
    }
    pub(crate) async fn send_media(
        &mut self,
        packet: &crate::protocol::MediaPacket,
        bitrate_kbps: u32,
    ) -> Result<()> {
        self.send_media_with_controls(packet, bitrate_kbps, |_| Ok(false))
            .await
    }
    pub(crate) async fn send_media_with_controls(
        &mut self,
        packet: &crate::protocol::MediaPacket,
        bitrate_kbps: u32,
        control: impl FnMut(&[u8]) -> Result<bool>,
    ) -> Result<()> {
        self.send_media_scheduled(packet, bitrate_kbps, control, || Ok(None))
            .await
    }
    pub(crate) async fn send_media_scheduled(
        &mut self,
        packet: &crate::protocol::MediaPacket,
        bitrate_kbps: u32,
        mut control: impl FnMut(&[u8]) -> Result<bool>,
        mut priority: impl FnMut() -> Result<Option<crate::protocol::MediaPacket>>,
    ) -> Result<()> {
        self.ensure_alive()?;
        let media = EncodedMedia::new(packet)?;
        let id = self.send.state().reserve_media(media.len())?;
        let started = Instant::now();
        for index in 0..media.count() {
            // At most one bounded audio frame per video fragment. Both tracks use
            // the same flight window and pacer; priority never creates extra bandwidth.
            if packet.track == crate::protocol::Track::Video
                && let Some(audio) = priority()?
            {
                if audio.track == crate::protocol::Track::Video || audio.data.len() > 7680 {
                    return Err(Error::Config(
                        "priority media must be a bounded audio frame".into(),
                    ));
                }
                let encoded = EncodedMedia::new(&audio)?;
                let audio_id = self.send.state().reserve_media(encoded.len())?;
                let audio_start = Instant::now();
                for audio_index in 0..encoded.count() {
                    while !self.send.state().media_can_send() {
                        self.pump_until(Instant::now() + Duration::from_millis(2))
                            .await?;
                        self.dispatch_controls(&mut control)?;
                        self.tick().await?;
                    }
                    send_media_fragment(
                        &self.socket,
                        &mut self.send,
                        &encoded,
                        audio_id,
                        audio_index,
                    )
                    .await?;
                    let deadline = self.send.state().pacing_deadline().unwrap_or_else(|| {
                        audio_start + encoded.pacing_duration(audio_index + 1, 2000)
                    });
                    self.pump_until(deadline).await?;
                    self.dispatch_controls(&mut control)?;
                    self.tick().await?;
                }
            }
            while !self.send.state().media_can_send() {
                self.pump_until(Instant::now() + Duration::from_millis(2))
                    .await?;
                self.dispatch_controls(&mut control)?;
                self.tick().await?;
            }
            send_media_fragment(&self.socket, &mut self.send, &media, id, index).await?;
            let deadline = self
                .send
                .state()
                .pacing_deadline()
                .unwrap_or_else(|| started + media.pacing_duration(index + 1, bitrate_kbps));
            self.pump_until(deadline).await?;
            self.dispatch_controls(&mut control)?;
            self.tick().await?;
        }
        Ok(())
    }
    // Remove only controls accepted by the application; preserve other queued events.
    fn dispatch_controls(&mut self, control: &mut impl FnMut(&[u8]) -> Result<bool>) -> Result<()> {
        let mut index = 0;
        while index < self.events.len() {
            if let Event::Control(bytes) = &self.events[index]
                && control(bytes)?
            {
                let Event::Control(bytes) = self.events.remove(index).unwrap() else {
                    unreachable!()
                };
                self.queued_bytes -= bytes.len();
            } else {
                // An unhandled reliable control is an ordering barrier.
                if matches!(self.events[index], Event::Control(_)) {
                    break;
                }
                index += 1;
            }
        }
        Ok(())
    }
    // Drive ACKs/retries during pacing without blocking the runtime thread.
    async fn pump_until(&mut self, deadline: Instant) -> Result<()> {
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match U::Timer::timeout(
                remaining.min(Duration::from_millis(20)),
                // Inline storage survives in the I/O future; cancellation needs no heap replacement.
                self.socket.recv([0u8; MTU + 1]),
            )
            .await
            {
                Ok(BufResult(result, mut bytes)) => {
                    let processed = match result {
                        Ok(n) => self.ingest(&mut bytes[..n]).await,
                        Err(error) => Err(error.into()),
                    };
                    processed?;
                }
                Err(e) if would_wait(&e) => (),
                Err(e) => return Err(e.into()),
            }
            self.tick().await?;
        }
        Ok(())
    }
    pub(crate) fn pop_direct(&mut self) -> Option<crate::protocol::WireMessage> {
        let message = self.direct.as_mut().and_then(Option::take)?;
        if let crate::protocol::WireMessage::Data(crate::protocol::Message::Media(packet)) =
            &message
        {
            self.stats.media_backlog_bytes = self
                .stats
                .media_backlog_bytes
                .saturating_sub(packet.data.len() as u64);
        }
        Some(message)
    }
    pub(crate) fn pop_event(&mut self) -> Option<Event> {
        let event = self.events.pop_front()?;
        self.queued_bytes -= match &event {
            Event::Control(b) | Event::Media(b) => b.len(),
        };
        if let Event::Media(b) = &event {
            self.stats.media_backlog_bytes = self
                .stats
                .media_backlog_bytes
                .saturating_sub(b.len() as u64);
        }
        Some(event)
    }
    pub(crate) async fn ingest(&mut self, bytes: &mut [u8]) -> Result<()> {
        if let Some((hello, reply)) = &self.hello_reply
            && bytes == *hello
        {
            self.socket.send(*reply).await.0?;
            return Ok(());
        }
        if let Err(error) = self.receive(bytes).await {
            if matches!(error, Error::Io(_)) {
                return Err(error);
            }
            self.stats.rejected_datagrams += 1;
        }
        Ok(())
    }
    fn ensure_alive(&self) -> Result<()> {
        self.send.view().check()
    }
    pub(crate) fn stats(&self) -> Stats {
        let tx = self.send.view();
        Stats {
            media_in_flight_bytes: tx.flight.bytes,
            acknowledged_media_datagrams: tx.flight.acked_packets,
            lost_media_datagrams: tx.flight.lost_packets,
            sent_media_ack_datagrams: tx.sent_media_ack_datagrams,
            sent_media_ack_udp_bytes: tx.sent_media_ack_udp_bytes,
            timing: tx.timing.stats(),
            cdg: tx.cdg.as_ref().map(Cdg::stats),
            sent_datagrams: tx.sent,
            sent_media_bytes: tx.sent_media_bytes,
            sent_media_fragments: tx.sent_media_fragments,
            retransmissions: tx.retransmissions,
            peer_received_frames: tx.peer_received_frames,
            peer_received_bytes: tx.peer_received_bytes,
            peer_received_media_fragments: tx.peer_received_media_fragments,
            peer_received_media_fragment_bytes: tx.peer_received_media_fragment_bytes,
            peer_media_backlog_bytes: tx.peer_media_backlog_bytes,
            peer_expired_frames: tx.peer_expired_frames,
            peer_received_datagrams: tx.peer_received_datagrams,
            peer_highest_received_sequence: tx.peer_highest_received_sequence,
            peer_missing_datagrams: tx.peer_missing_datagrams,
            peer_feedback_age_ms: tx
                .peer_feedback_received_at
                .map(|at| at.elapsed().as_millis().min(u64::MAX as u128) as u64),
            peer_media_receive_rate_bps: tx.peer_media_receive_rate_bps,
            peer_feedback_round_trip_ms: tx.peer_feedback_round_trip_ms,
            peer_window_lost_datagrams: tx.peer_window_lost_datagrams,
            ..self.stats
        }
    }
    async fn send_datagram(&mut self, value: &Datagram<'_>) -> Result<()> {
        send_packet(&self.socket, &mut self.send, value).await
    }
    pub(crate) async fn tick(&mut self) -> Result<()> {
        self.ensure_alive()?;
        let ack = {
            let mut tx = self.send.state();
            let now = tx.timing.now();
            let received = &mut tx.received_media;
            if (received.dirty
                || (!received.ranges.is_empty()
                    && now.saturating_sub(received.largest_at) < 200_000
                    && now.saturating_sub(received.last_ack) >= 25_000))
                && now.saturating_sub(received.last_ack) >= 5000
            {
                received.dirty = false;
                received.last_ack = now;
                Some((
                    received.ranges.clone(),
                    now.saturating_sub(received.largest_at),
                ))
            } else {
                None
            }
        };
        if let Some((ranges, delay_us)) = ack {
            self.send_datagram(&Datagram::MediaAck {
                ranges,
                delay_us: delay_us.min(100_000),
            })
            .await?;
        }
        let probe = {
            let mut tx = self.send.state();
            let now = tx.timing.now();
            if let Some(cdg) = &mut tx.cdg {
                cdg.tick(now);
            }
            let active = tx.cdg.is_some();
            tx.timing.probe(active)
        };
        if let Some(sent_us) = probe {
            self.send_datagram(&Datagram::TimingProbe { sent_us })
                .await?;
        }
        self.assemblies.retain(|id, frame| {
            if frame.created.elapsed() < FRAME_TTL {
                return true;
            }
            self.memory_used -= frame.total;
            self.stats.media_backlog_bytes = self
                .stats
                .media_backlog_bytes
                .saturating_sub(frame.total as u64);
            self.stats.expired_frames += 1;
            #[cfg(feature = "tracing")]
            tracing::trace!(frame_id = id, "incomplete media frame expired");
            let _ = id;
            false
        });
        if self.last_feedback_sent.elapsed() >= FEEDBACK_INTERVAL {
            self.send_datagram(&Datagram::Feedback {
                received_frames: self.stats.received_media_frames,
                received_bytes: self.stats.received_media_bytes,
                received_media_fragments: self.stats.received_media_fragments,
                received_media_fragment_bytes: self.stats.received_media_fragment_bytes,
                media_backlog_bytes: self.stats.media_backlog_bytes,
                feedback_time_ms: self.started_at.elapsed().as_millis().min(u64::MAX as u128)
                    as u64,
                expired_frames: self.stats.expired_frames,
                received_datagrams: self.stats.received_datagrams,
                highest_received_sequence: self.max_received,
            })
            .await?;
            self.last_feedback_sent = Instant::now();
        }
        send_retry(&self.socket, &mut self.send).await
    }
    pub(crate) async fn poll(&mut self, timeout: Duration) -> Result<Option<Event>> {
        self.tick().await?;
        if let Some(event) = self.pop_event() {
            return Ok(Some(event));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match U::Timer::timeout(
                remaining.min(Duration::from_millis(20)),
                self.socket.recv([0u8; MTU + 1]),
            )
            .await
            {
                Ok(BufResult(result, mut buffer)) => {
                    let processed = match result {
                        Ok(n) => self.ingest(&mut buffer[..n]).await,
                        Err(error) => Err(error.into()),
                    };
                    processed?;
                }
                Err(e) if would_wait(&e) => (),
                Err(e) => return Err(e.into()),
            }
            self.tick().await?;
            if let Some(event) = self.pop_event() {
                return Ok(Some(event));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
        }
    }
    #[cfg(test)]
    async fn receive_test(&mut self, bytes: &[u8]) -> Result<()> {
        self.receive(&mut bytes.to_vec()).await
    }
    async fn receive(&mut self, bytes: &mut [u8]) -> Result<()> {
        let received_us = self.send.view().timing.now();
        if bytes.len() < HEADER
            || bytes.len() > MTU
            || &bytes[..4] != MAGIC
            || bytes[4..20] != self.sid
        {
            return Err(Error::Protocol("invalid packet header".into()));
        }
        let sequence = u64::from_be_bytes(bytes[20..28].try_into().expect("header checked"));
        if let Some(max) = self.max_received
            && sequence <= max
            && (max - sequence >= 8192 || self.replay_bits.contains(sequence))
        {
            return Err(Error::Protocol("replayed or stale packet".into()));
        }
        let length = self.rx.open(sequence, bytes, HEADER)?;
        if length < HEADER || length > bytes.len() {
            return Err(Error::Authentication);
        }
        let packet: Datagram = decode(&bytes[HEADER..length])?;
        self.stats.received_datagrams = self.stats.received_datagrams.saturating_add(1);
        // Commit replay state only after authentication and valid serialization.
        self.replay_bits.record(self.max_received, sequence);
        self.max_received = Some(self.max_received.map_or(sequence, |max| max.max(sequence)));
        match packet {
            Datagram::TimingProbe { sent_us } => {
                let reply = {
                    let mut tx = self.send.state();
                    if tx
                        .last_probe_reply
                        .is_some_and(|at| at.elapsed() < Duration::from_millis(10))
                    {
                        false
                    } else {
                        tx.last_probe_reply = Some(Instant::now());
                        true
                    }
                };
                if reply {
                    let replied_us = self.send.view().timing.now();
                    self.send_datagram(&Datagram::TimingReply {
                        sent_us,
                        received_us,
                        replied_us,
                    })
                    .await?;
                }
            }
            Datagram::TimingReply {
                sent_us,
                received_us: peer_received_us,
                replied_us,
            } => {
                let mut tx = self.send.state();
                let _ = tx
                    .timing
                    .reply(sent_us, peer_received_us, replied_us, received_us); // Media ACKs drive CDG; probes only synchronize clocks.
            }
            Datagram::Ack(id) => {
                let mut tx = self.send.state();
                if tx.pending.front().is_some_and(|p| p.id == id) {
                    tx.pending.pop_front();
                    if let Some(next) = tx.pending.front_mut() {
                        next.started = Instant::now();
                    }
                }
            }
            Datagram::Reliable { id, data } => {
                if data.len() > CHUNK {
                    return Err(Error::Protocol("control payload too large".into()));
                }
                if id <= self.expected_reliable {
                    if id == self.expected_reliable {
                        if self.direct.as_ref().is_some_and(Option::is_some)
                            || self.events.len() >= MAX_QUEUE
                            || self.memory_used + self.queued_bytes + data.len() > MEMORY_LIMIT
                        {
                            return Ok(()); // No ACK: retry when the application drains its queue.
                        }
                        if let Some(slot) = &mut self.direct {
                            *slot = Some(decode(data)?);
                        } else {
                            self.queued_bytes += data.len();
                            self.events
                                .push_back(Event::Control(Bytes::copy_from_slice(data)));
                        }
                        self.expected_reliable = id
                            .checked_add(1)
                            .ok_or_else(|| Error::Protocol("control id exhausted".into()))?;
                    }
                    self.send_datagram(&Datagram::Ack(id)).await?;
                }
            }
            Datagram::MediaAck { ranges, delay_us } => {
                let mut tx = self.send.state();
                if ranges.last().is_some_and(|range| range.last >= tx.counter) {
                    return Err(Error::Protocol("acknowledges unsent media".into()));
                }
                let now = tx.timing.now();
                let rtt = tx
                    .cdg
                    .as_ref()
                    .map_or(20_000, |c| c.stats().smoothed_rtt_us);
                if let Some(delivery) = tx.flight.ack(&ranges, delay_us, now, rtt) {
                    if let Some(cdg) = &mut tx.cdg {
                        if delivery.lost {
                            cdg.loss(now, delivery.newest_lost_sent);
                        }
                        cdg.media_ack(delivery.bytes, delivery.rtt, delivery.newest_sent, now);
                    }
                } else {
                    return Err(Error::Protocol("invalid media ACK ranges".into()));
                }
            }
            Datagram::Media {
                id,
                index,
                count,
                total,
                data,
            } => {
                self.receive_media(id, index, count, total, data)?;
                self.send
                    .state()
                    .received_media
                    .record(sequence, received_us);
            }
            Datagram::Feedback {
                received_frames,
                received_bytes,
                received_media_fragments,
                received_media_fragment_bytes,
                media_backlog_bytes,
                feedback_time_ms,
                expired_frames,
                received_datagrams,
                highest_received_sequence,
            } => {
                if highest_received_sequence
                    .is_none_or(|sequence| received_datagrams > sequence.saturating_add(1))
                {
                    return Err(Error::Protocol("invalid feedback packet counters".into()));
                }
                let mut tx = self.send.state();
                let is_fresh = tx
                    .peer_feedback_time_ms
                    .is_none_or(|last| feedback_time_ms > last);
                if is_fresh {
                    if let (Some(previous_time), Some(previous_sequence), Some(sequence)) = (
                        tx.peer_feedback_time_ms,
                        tx.peer_highest_received_sequence,
                        highest_received_sequence,
                    ) {
                        let elapsed_ms = feedback_time_ms.saturating_sub(previous_time);
                        if elapsed_ms > 0 {
                            let received_bytes = received_media_fragment_bytes
                                .saturating_sub(tx.peer_received_media_fragment_bytes);
                            tx.peer_media_receive_rate_bps = Some(
                                ((received_bytes as u128 * 8_000) / elapsed_ms as u128)
                                    .min(u64::MAX as u128) as u64,
                            );
                        }
                        let sent_window = sequence.saturating_sub(previous_sequence);
                        let received_window =
                            received_datagrams.saturating_sub(tx.peer_received_datagrams);
                        tx.peer_window_lost_datagrams = sent_window.saturating_sub(received_window);
                    }
                    if let Some(sequence) = highest_received_sequence
                        && let Some((_, sent_at)) = tx
                            .sent_at_by_sequence
                            .iter()
                            .find(|(sent_sequence, _)| *sent_sequence == sequence)
                    {
                        tx.peer_feedback_round_trip_ms =
                            Some(sent_at.elapsed().as_millis().min(u64::MAX as u128) as u64);
                    }
                    tx.peer_received_frames = received_frames;
                    tx.peer_received_bytes = received_bytes;
                    tx.peer_received_media_fragments = received_media_fragments;
                    tx.peer_received_media_fragment_bytes = received_media_fragment_bytes;
                    tx.peer_media_backlog_bytes = media_backlog_bytes;
                    tx.peer_expired_frames = expired_frames;
                    tx.peer_received_datagrams = received_datagrams;
                    tx.peer_highest_received_sequence = highest_received_sequence;
                    tx.peer_feedback_time_ms = Some(feedback_time_ms);
                    tx.peer_missing_datagrams = highest_received_sequence
                        .map(|sequence| {
                            sequence
                                .saturating_add(1)
                                .saturating_sub(received_datagrams)
                        })
                        .unwrap_or(0);
                    tx.peer_feedback_received_at = Some(Instant::now());
                }
            }
        }
        Ok(())
    }
    fn receive_media(
        &mut self,
        id: u64,
        index: u32,
        count: u32,
        total: u32,
        data: &[u8],
    ) -> Result<()> {
        let total = total as usize;
        if total == 0
            || total > MAX_FRAME
            || count as usize != total.div_ceil(CHUNK)
            || index >= count
            || data.len()
                != if index + 1 == count {
                    total - index as usize * CHUNK
                } else {
                    CHUNK
                }
        {
            return Err(Error::Protocol("invalid media fragment".into()));
        }
        if !self.assemblies.contains_key(&id) {
            if self.assemblies.len() >= MAX_ASSEMBLIES
                || self.memory_used + self.queued_bytes + total > MEMORY_LIMIT
            {
                return Ok(());
            }
            self.memory_used += total;
            self.assemblies.insert(
                id,
                Assembly {
                    created: Instant::now(),
                    total,
                    data: BytesMut::zeroed(total),
                    present: FragmentMap::new(count as usize),
                    received: 0,
                },
            );
            self.stats.media_backlog_bytes =
                self.stats.media_backlog_bytes.saturating_add(total as u64);
        }
        let frame = self.assemblies.get_mut(&id).expect("assembly inserted");
        if frame.total != total {
            return Err(Error::Protocol("inconsistent media fragment".into()));
        }
        let word = index as usize / 64;
        let bit = 1u64 << (index % 64);
        if frame.present.words()[word] & bit == 0 {
            let offset = index as usize * CHUNK;
            frame.data[offset..offset + data.len()].copy_from_slice(data);
            frame.present.words()[word] |= bit;
            frame.received += 1;
            self.stats.received_media_fragments =
                self.stats.received_media_fragments.saturating_add(1);
            self.stats.received_media_fragment_bytes = self
                .stats
                .received_media_fragment_bytes
                .saturating_add(data.len() as u64);
        }
        if frame.received == count as usize {
            let frame = self.assemblies.remove(&id).expect("assembly complete");
            self.memory_used -= frame.total;
            self.stats.media_backlog_bytes = self
                .stats
                .media_backlog_bytes
                .saturating_sub(frame.total as u64);
            self.stats.received_media_frames = self.stats.received_media_frames.saturating_add(1);
            self.stats.received_media_bytes = self
                .stats
                .received_media_bytes
                .saturating_add(frame.total as u64);
            if let Some(slot) = &mut self.direct {
                if slot.is_none() {
                    self.stats.media_backlog_bytes = self
                        .stats
                        .media_backlog_bytes
                        .saturating_add(frame.total as u64);
                    *slot = Some(crate::protocol::WireMessage::Data(
                        crate::protocol::Message::Media(decode_media(frame.data.freeze())?),
                    ));
                }
            } else if self.events.len() < MAX_QUEUE {
                self.queued_bytes += frame.total;
                self.stats.media_backlog_bytes = self
                    .stats
                    .media_backlog_bytes
                    .saturating_add(frame.total as u64);
                self.events.push_back(Event::Media(frame.data.freeze()));
            }
        }
        Ok(())
    }
}
// This unauthenticated response only rejects a matching HELLO; it grants no authority.
// Keep its size equal to HELLO so unknown selectors cannot amplify UDP traffic.
pub(crate) fn credential_rejection(
    mode: Encryption,
    client: [u8; 32],
    token: crate::security::TokenId,
) -> [u8; 53] {
    let mut reply = [0; 53];
    reply[..4].copy_from_slice(b"RSJ1");
    reply[4] = mode.wire_tag();
    reply[5..37].copy_from_slice(&client);
    reply[37..].copy_from_slice(&token);
    reply
}

pub(crate) fn hello_reply(
    mode: Encryption,
    client: [u8; 32],
    server: [u8; 32],
    token: crate::security::TokenId,
) -> [u8; 85] {
    let mut reply = [0; 85];
    reply[..4].copy_from_slice(b"RSA1");
    reply[4] = mode.wire_tag();
    reply[5..37].copy_from_slice(&client);
    reply[37..69].copy_from_slice(&server);
    reply[69..].copy_from_slice(&token);
    reply
}
pub(crate) fn random_nonce() -> Result<[u8; 32]> {
    let mut nonce = [0; 32];
    getrandom::fill(&mut nonce).map_err(|e| Error::Backend(e.to_string()))?;
    Ok(nonce)
}
fn would_wait(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}
fn timeout_error() -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        "UDP handshake or reliable delivery timed out",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_backend::security::Chacha20Psk;
    #[test]
    fn replay_window_preserves_reordering_and_clears_wrapped_slots() {
        let mut window = ReplayWindow::default();
        window.record(None, 1);
        window.record(Some(1), 4096);
        assert!(window.contains(1));
        assert!(!window.contains(2000));
        window.record(Some(4096), 2000);
        assert!(window.contains(2000));
        window.record(Some(4096), 8193);
        assert!(!window.contains(8192));
        assert!(window.contains(8193));
        window.record(Some(8193), 20000);
        assert!(!window.contains(2000));
        assert!(window.contains(20000));
    }
    #[test]
    fn media_pacing_charges_actual_bytes_in_short_and_final_fragments() {
        use crate::protocol::{MediaPacket, Track};
        for payload_bytes in [40, 320, CHUNK - 1, CHUNK, CHUNK + 1, CHUNK * 3 + 17] {
            let packet = MediaPacket {
                track: Track::SystemAudio,
                timestamp_us: 1,
                keyframe: false,
                data: vec![0; payload_bytes].into(),
            };
            let media = EncodedMedia::new(&packet).unwrap();
            // At 2 Mbps each real encoded byte consumes exactly four microseconds.
            let final_budget = media.pacing_duration(media.count(), 2000);
            assert_eq!(final_budget, Duration::from_micros(media.len() as u64 * 4));
            for index in 1..media.count() {
                assert_eq!(
                    media.pacing_duration(index, 2000),
                    Duration::from_micros((index * CHUNK) as u64 * 4)
                );
            }
        }
    }
    #[test]
    fn media_reservation_accepts_keyframes_larger_than_one_hundred_ms_of_bitrate() {
        futures_lite::future::block_on(async {
            let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
            // At 20 Mbps the former 100 ms gate rejected anything over 250 KB.
            // Real keyframes may exceed that while remaining below the protocol frame cap.
            let id = sender.send.state().reserve_media(500_000).unwrap();
            assert_eq!(id, 0);
        });
    }

    #[test]
    fn media_reservation_enforces_only_the_protocol_frame_size_limit() {
        futures_lite::future::block_on(async {
            let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
            assert!(sender.send.state().reserve_media(0).is_err());
            assert!(sender.send.state().reserve_media(MAX_FRAME + 1).is_err());
        });
    }

    #[test]
    fn feedback_datagram_updates_remote_media_counters() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            sender
                .send_datagram(&Datagram::Feedback {
                    received_frames: 17,
                    received_bytes: 512_000,
                    received_media_fragments: 42,
                    received_media_fragment_bytes: 500_000,
                    media_backlog_bytes: 123_456,
                    feedback_time_ms: 100,
                    expired_frames: 2,
                    received_datagrams: 10,
                    highest_received_sequence: Some(11),
                })
                .await
                .unwrap();
            let mut packet = read_packet(&receiver).await;
            receiver.ingest(&mut packet).await.unwrap();
            let stats = receiver.stats();
            assert_eq!(stats.peer_received_frames, 17);
            assert_eq!(stats.peer_received_bytes, 512_000);
            assert_eq!(stats.peer_received_media_fragments, 42);
            assert_eq!(stats.peer_received_media_fragment_bytes, 500_000);
            assert_eq!(stats.peer_media_backlog_bytes, 123_456);
            assert_eq!(stats.peer_expired_frames, 2);
            assert_eq!(stats.peer_received_datagrams, 10);
            assert_eq!(stats.peer_highest_received_sequence, Some(11));
            assert_eq!(stats.peer_missing_datagrams, 2);
            assert!(stats.peer_feedback_age_ms.is_some());

            sender
                .send_datagram(&Datagram::Feedback {
                    received_frames: 9,
                    received_bytes: 256_000,
                    received_media_fragments: 20,
                    received_media_fragment_bytes: 100,
                    media_backlog_bytes: 1,
                    feedback_time_ms: 50,
                    expired_frames: 1,
                    received_datagrams: 9,
                    highest_received_sequence: Some(10),
                })
                .await
                .unwrap();
            let mut stale = read_packet(&receiver).await;
            receiver.ingest(&mut stale).await.unwrap();
            let stats = receiver.stats();
            assert_eq!(stats.peer_received_frames, 17);
            assert_eq!(stats.peer_received_datagrams, 10);
            assert_eq!(stats.peer_missing_datagrams, 2);
        });
    }

    #[test]
    fn media_fragment_and_backlog_feedback_counters_track_buffer_lifecycle() {
        futures_lite::future::block_on(async {
            let (_, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            receiver
                .receive_media(7, 0, 2, 1001, &vec![1; CHUNK])
                .unwrap();
            assert_eq!(receiver.stats.media_backlog_bytes, 1001);
            assert_eq!(receiver.stats.received_media_fragments, 1);
            receiver.receive_media(7, 1, 2, 1001, &[2]).unwrap();
            assert_eq!(receiver.stats.media_backlog_bytes, 1001);
            assert_eq!(receiver.stats.received_media_fragments, 2);
            assert!(matches!(receiver.pop_event(), Some(Event::Media(_))));
            assert_eq!(receiver.stats.media_backlog_bytes, 0);
        });
    }

    #[test]
    fn feedback_is_periodic_without_media_progress() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            for _ in 0..2 {
                sender.last_feedback_sent = Instant::now() - FEEDBACK_INTERVAL;
                sender.tick().await.unwrap();
                let mut packet = read_packet(&receiver).await;
                receiver.ingest(&mut packet).await.unwrap();
            }
            assert_eq!(sender.stats.received_media_fragments, 0);
        });
    }

    #[test]
    fn feedback_reports_window_loss_and_receiver_rate() {
        futures_lite::future::block_on(async {
            let (mut reporter, mut sender) = pair(&Chacha20Psk::new([42; 32])).await;
            for (received_datagrams, highest, media_bytes, feedback_time_ms) in
                [(1, Some(0), 100_000, 100), (2, Some(2), 150_000, 200)]
            {
                reporter
                    .send_datagram(&Datagram::Feedback {
                        received_frames: 0,
                        received_bytes: 0,
                        received_media_fragments: media_bytes / CHUNK as u64,
                        received_media_fragment_bytes: media_bytes,
                        media_backlog_bytes: 0,
                        feedback_time_ms,
                        expired_frames: 0,
                        received_datagrams,
                        highest_received_sequence: highest,
                    })
                    .await
                    .unwrap();
                let mut packet = read_packet(&sender).await;
                sender.ingest(&mut packet).await.unwrap();
            }
            let stats = sender.stats();
            assert_eq!(stats.peer_media_receive_rate_bps, Some(4_000_000));
            assert_eq!(stats.peer_window_lost_datagrams, 1);
        });
    }

    #[test]
    fn feedback_sequence_echo_measures_send_to_feedback_delay() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            sender.send_datagram(&Datagram::Ack(0)).await.unwrap();
            let mut packet = read_packet(&receiver).await;
            receiver.ingest(&mut packet).await.unwrap();
            receiver
                .send_datagram(&Datagram::Feedback {
                    received_frames: 0,
                    received_bytes: 0,
                    received_media_fragments: 0,
                    received_media_fragment_bytes: 0,
                    media_backlog_bytes: 0,
                    feedback_time_ms: 100,
                    expired_frames: 0,
                    received_datagrams: 1,
                    highest_received_sequence: Some(0),
                })
                .await
                .unwrap();
            let mut feedback = read_packet(&sender).await;
            sender.ingest(&mut feedback).await.unwrap();
            assert!(sender.stats().peer_feedback_round_trip_ms.is_some());
        });
    }

    #[test]
    fn audio_completes_between_video_fragments_without_corrupting_either_track() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            let video = crate::protocol::MediaPacket {
                track: crate::protocol::Track::Video,
                timestamp_us: 100,
                keyframe: true,
                data: vec![7; 2500].into(),
            };
            let audio = crate::protocol::MediaPacket {
                track: crate::protocol::Track::SystemAudio,
                timestamp_us: 120,
                keyframe: false,
                data: vec![9; 3840].into(),
            };
            let mut calls = 0;
            sender
                .send_media_scheduled(
                    &video,
                    20000,
                    |_| Ok(false),
                    || {
                        calls += 1;
                        Ok((calls == 2).then(|| audio.clone()))
                    },
                )
                .await
                .unwrap();
            let Some(Event::Media(bytes)) = receiver.poll(Duration::from_secs(1)).await.unwrap()
            else {
                panic!("audio must complete before the video frame");
            };
            assert_eq!(decode_media(bytes).unwrap(), audio);
            let Some(Event::Media(bytes)) = receiver.poll(Duration::from_secs(1)).await.unwrap()
            else {
                panic!("video must still reassemble after interleaved audio");
            };
            assert_eq!(decode_media(bytes).unwrap(), video);
            assert_eq!(sender.stats().sent_media_fragments, 7);
        });
    }
    #[test]
    fn paced_media_dispatches_controls_before_frame_completion() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            receiver
                .send_control(Bytes::from_static(b"input"))
                .await
                .unwrap();
            let packet = crate::protocol::MediaPacket {
                track: crate::protocol::Track::Video,
                timestamp_us: 0,
                keyframe: true,
                data: vec![0; 2500].into(),
            };
            let mut deliveries = 0;
            sender
                .send_media_with_controls(&packet, 1000, |bytes| {
                    assert_eq!(bytes, b"input");
                    // At least one media fragment remains unsent at dispatch time.
                    deliveries += 1;
                    Ok(true)
                })
                .await
                .unwrap();
            assert_eq!(deliveries, 1);
            assert!(
                sender
                    .events
                    .iter()
                    .all(|event| !matches!(event, Event::Control(_)))
            );
            assert_eq!(sender.queued_bytes, 0);
        });
    }
    #[test]
    fn media_control_dispatch_preserves_reliable_barriers_and_byte_budget() {
        futures_lite::future::block_on(async {
            let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
            sender
                .events
                .push_back(Event::Control(Bytes::from_static(b"privacy")));
            sender
                .events
                .push_back(Event::Control(Bytes::from_static(b"input")));
            sender.queued_bytes = 12;
            sender
                .dispatch_controls(&mut |bytes| {
                    assert_eq!(bytes, b"privacy");
                    Ok(false)
                })
                .unwrap();
            assert_eq!(sender.events.len(), 2);
            assert_eq!(sender.queued_bytes, 12);
            sender.dispatch_controls(&mut |_| Ok(true)).unwrap();
            assert!(sender.events.is_empty());
            assert_eq!(sender.queued_bytes, 0);
        });
    }
    #[test]
    fn timing_exchange_recovers_offset_without_periodic_feedback_wait() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            sender.send.state().timing.origin = Instant::now() - Duration::from_millis(300);
            receiver.send.state().timing.origin = Instant::now() - Duration::from_secs(1);
            sender.tick().await.unwrap();
            let mut probe = read_packet(&receiver).await;
            assert!(probe.len() < 100);
            receiver.ingest(&mut probe).await.unwrap();
            let mut reply = read_packet(&sender).await;
            assert!(reply.len() < 100);
            sender.ingest(&mut reply).await.unwrap();
            let stats = sender.stats().timing;
            assert!(stats.rtt_us.is_some());
            assert!(stats.peer_clock_offset_us.unwrap() > 600_000);
            assert_eq!(stats.sent_datagrams, 1);
            assert_eq!(stats.sent_udp_bytes, probe.len() as u64);
            let captured = receiver.send.view().timing.now().saturating_sub(10_000);
            let (age, uncertainty) = sender.peer_timestamp_age(captured).unwrap();
            assert!(age.abs_diff(10_000) <= uncertainty + 1000);
        });
    }

    #[test]
    fn media_ack_releases_real_window_and_rtt_drives_controller() {
        futures_lite::future::block_on(async {
            let (mut sender, mut receiver) = pair(&Chacha20Psk::new([42; 32])).await;
            sender
                .enable_cdg(CdgConfig {
                    min_bitrate_bps: 64_000,
                    initial_bitrate_bps: 10_000_000,
                    max_bitrate_bps: 20_000_000,
                })
                .unwrap();
            let packet = crate::protocol::MediaPacket {
                track: crate::protocol::Track::Video,
                timestamp_us: 0,
                keyframe: true,
                data: Bytes::from(vec![1; 20_000]),
            };
            let media = EncodedMedia::new(&packet).unwrap();
            let mut fragments = 0;
            while sender.send.state().media_can_send() {
                assert!(sender.send.state().media_can_send());
                send_media_fragment(&sender.socket, &mut sender.send, &media, 0, fragments)
                    .await
                    .unwrap();
                let mut fragment = read_packet(&receiver).await;
                receiver.ingest(&mut fragment).await.unwrap();
                fragments += 1;
                assert!(fragments < media.count());
            }
            assert!(!sender.send.state().media_can_send());
            assert!(sender.stats().media_in_flight_bytes > 10_000);
            receiver.send.state().received_media.last_ack = 0;
            // Make the normal batching deadline due without sleeping in the test.
            receiver.send.state().timing.origin = Instant::now() - Duration::from_millis(10);
            receiver.send.state().received_media.largest_at = 10_000;
            receiver.tick().await.unwrap();
            let mut ack = read_packet(&sender).await;
            sender.ingest(&mut ack).await.unwrap();
            assert_eq!(sender.stats().media_in_flight_bytes, 0);
            assert_eq!(
                sender.stats().acknowledged_media_datagrams,
                fragments as u64
            );
            assert!(sender.send.state().media_can_send());
            assert_eq!(receiver.stats().sent_media_ack_datagrams, 1);
        });
    }

    #[test]
    fn media_fragments_match_postcard_without_copying_the_frame() {
        use crate::protocol::{MediaPacket, Track};
        futures_lite::future::block_on(async {
            let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
            let keys = Chacha20Psk::new([42; 32]).derive([1; 32], [2; 32]).unwrap();
            // Pair uses these same fixed nonces.
            for track in [Track::Video, Track::SystemAudio, Track::Microphone] {
                for size in [0, 1, 980, 999, 1000, 1001, 64000, 256001] {
                    let packet = MediaPacket {
                        track,
                        timestamp_us: u64::MAX,
                        keyframe: true,
                        data: vec![37; size].into(),
                    };
                    let encoded = encode(&packet).unwrap();
                    let media = EncodedMedia::new(&packet).unwrap();
                    assert_eq!(media.len(), encoded.len());
                    for (index, expected) in encoded.chunks(CHUNK).enumerate() {
                        let (header, payload) = media.fragment(index);
                        assert_eq!(header, &expected[..header.len()]);
                        assert_eq!(payload, &expected[header.len()..]);
                        if !payload.is_empty() {
                            assert_eq!(
                                payload.as_ptr(),
                                packet.data[index
                                    .saturating_mul(CHUNK)
                                    .saturating_sub(media.header_len)..]
                                    .as_ptr()
                            );
                        }
                        let mut datagram = sender.send.prepare_media(&media, 300, index).unwrap();
                        let sequence = u64::from_be_bytes(datagram[20..28].try_into().unwrap());
                        let length = keys
                            .client_to_server
                            .open(sequence, &mut datagram, HEADER)
                            .unwrap();
                        let expected = encode(&Datagram::Media {
                            id: 300,
                            index: index as u32,
                            count: media.count() as u32,
                            total: media.len() as u32,
                            data: expected,
                        })
                        .unwrap();
                        assert_eq!(&datagram[HEADER..length], expected.as_ref());
                        sender.send.recycle(datagram, true);
                    }
                }
            }
        });
    }

    #[test]
    fn overlapping_sends_reuse_all_retained_buffers() {
        futures_lite::future::block_on(async {
            let (mut sender, _) = pair(&Chacha20Psk::new([42; 32])).await;
            let mut pointers = Vec::new();
            for round in 0..4 {
                let a = sender.send.prepare(&Datagram::Ack(1)).unwrap();
                let b = sender.send.prepare(&Datagram::Ack(2)).unwrap();
                let c = sender.send.prepare(&Datagram::Ack(3)).unwrap();
                let mut current = vec![
                    a.as_ptr() as usize,
                    b.as_ptr() as usize,
                    c.as_ptr() as usize,
                ];
                current.sort_unstable();
                if round == 0 {
                    pointers = current;
                } else {
                    assert_eq!(current, pointers);
                }
                sender.send.recycle(b, true);
                sender.send.recycle(a, true);
                sender.send.recycle(c, true);
            }
        });
    }

    #[test]
    fn fragment_bitmap_handles_inline_and_heap_boundaries() {
        for count in [1usize, 64, 65, 256, 257, MAX_FRAME.div_ceil(CHUNK)] {
            let mut map = FragmentMap::new(count);
            for index in 0..count {
                let word = index / 64;
                let bit = 1u64 << (index % 64);
                assert_eq!(map.words()[word] & bit, 0);
                map.words()[word] |= bit;
            }
            for index in 0..count {
                assert_ne!(map.words()[index / 64] & (1u64 << (index % 64)), 0);
            }
        }
    }

    #[test]
    fn owned_transport_remains_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Transport<Chacha20Psk, rat_backend::io::AsyncNetUdpSocket>>();
    }

    #[test]
    fn postcard_wire_vectors_and_decode_validation() {
        use crate::protocol::InputEvent;
        // Postcard enum index followed by unsigned LEB128.
        assert_eq!(encode(&Datagram::Ack(300)).unwrap().as_ref(), [1, 0xac, 2]);
        assert!(matches!(
            decode::<Datagram>(&[1, 0xac, 2]).unwrap(),
            Datagram::Ack(300)
        ));
        // Signed integers use ZigZag before varint encoding.
        let wheel = InputEvent::MouseWheel {
            horizontal: -1,
            vertical: 1,
        };
        assert_eq!(encode(&wheel).unwrap().as_ref(), [4, 1, 2]);
        assert!(matches!(
            decode::<InputEvent>(&[4, 1, 2]).unwrap(),
            InputEvent::MouseWheel {
                horizontal: -1,
                vertical: 1
            }
        ));
        assert!(decode::<Datagram>(&[1, 0xac]).is_err());
        assert!(decode::<Datagram>(&[1, 0xac, 2, 0]).is_err());
        assert!(decode::<Datagram>(&[0xff; 16]).is_err());
        // A claimed collection length without its payload must fail.
        assert!(decode::<Vec<u8>>(&[0xff, 0xff, 0xff, 0xff, 0x0f]).is_err());
    }

    #[test]
    fn postcard_frame_budget_is_enforced() {
        let oversized = vec![0u8; MAX_FRAME + 1];
        assert!(encode(&oversized).is_err());
        assert!(decode::<Vec<u8>>(&oversized).is_err());
    }
    #[test]
    fn media_wire_format_and_shared_decode_storage() {
        use crate::protocol::{MediaPacket, Track};
        let packet = MediaPacket {
            track: Track::Video,
            timestamp_us: 7,
            keyframe: true,
            data: Bytes::from_static(&[1, 2, 3]),
        };
        let encoded = encode(&packet).unwrap();
        // Identical to the previous Vec<u8> Postcard representation.
        assert_eq!(encoded.as_ref(), [0, 7, 1, 3, 1, 2, 3]);
        let expected_pointer = encoded[4..].as_ptr();
        let decoded = decode_media(encoded).unwrap();
        assert_eq!(decoded.data.as_ptr(), expected_pointer);
        assert_eq!(decoded, packet);
        let encoded = encode(&Datagram::Media {
            id: 1,
            index: 0,
            count: 1,
            total: 3,
            data: &packet.data,
        })
        .unwrap();
        assert_eq!(encoded.as_ref(), [2, 1, 0, 1, 3, 3, 1, 2, 3]);
        let mut trailing = encoded.to_vec();
        trailing.push(0);
        assert!(decode::<Datagram>(&trailing).is_err());
    }

    #[test]
    fn successful_io_reuses_packet_buffers() {
        async fn check<S: Security>(security: &S) {
            let (mut a, mut b) = pair(security).await;
            let send_pointer = a.send.view().buffer.as_ptr();
            for _ in 0..2 {
                a.send_control(Bytes::from_static(b"reuse")).await.unwrap();
                assert_eq!(a.send.view().buffer.as_ptr(), send_pointer);
                assert!(matches!(b.poll(Duration::from_secs(1)).await.unwrap(),
                    Some(Event::Control(bytes)) if bytes.as_ref() == b"reuse"));
                let ack = read_packet(&a).await;
                a.receive_test(&ack).await.unwrap();
            }
        }
        futures_lite::future::block_on(async {
            check(&Chacha20Psk::new([42; 32])).await;
        });
    }

    #[test]
    fn shared_sender_recycles_buffers_and_direct_delivery_avoids_control_staging() {
        futures_lite::future::block_on(async {
            let (a, b) = pair(&Chacha20Psk::new([42; 32])).await;
            let (mut a, mut tx) = a.share_transmit();
            let (mut b, _) = b.share_transmit();
            let pointer = tx.view().buffer.as_ptr();
            let value = encode(&crate::protocol::WireMessage::Ready).unwrap();
            for _ in 0..4 {
                tx.state().enqueue(value.clone()).unwrap();
                send_retry(&a.socket, &mut tx).await.unwrap();
                assert_eq!(pointer, tx.view().buffer.as_ptr());
                let mut packet = read_packet(&b).await;
                b.ingest(&mut packet).await.unwrap();
                assert!(b.events.is_empty());
                assert_eq!(b.queued_bytes, 0);
                assert!(matches!(
                    b.pop_direct(),
                    Some(crate::protocol::WireMessage::Ready)
                ));
                let mut ack = read_packet(&a).await;
                a.ingest(&mut ack).await.unwrap();
                assert!(a.idle());
            }
            shared_media_reuse(a, b, tx, pointer).await;
        });
    }
    async fn shared_media_reuse<S: Security>(
        a: Transport<S, rat_backend::io::AsyncNetUdpSocket, SharedSend<S::Cipher>>,
        mut b: Transport<S, rat_backend::io::AsyncNetUdpSocket, SharedSend<S::Cipher>>,
        mut tx: SharedSend<S::Cipher>,
        pointer: *const u8,
    ) {
        let data = encode(&crate::protocol::MediaPacket {
            track: crate::protocol::Track::Video,
            timestamp_us: 0,
            keyframe: true,
            data: Bytes::from_static(b"frame"),
        })
        .unwrap();
        for id in 0..4 {
            send_packet(
                &a.socket,
                &mut tx,
                &Datagram::Media {
                    id,
                    index: 0,
                    count: 1,
                    total: data.len() as u32,
                    data: &data,
                },
            )
            .await
            .unwrap();
            assert_eq!(pointer, tx.view().buffer.as_ptr());
            let mut packet = read_packet(&b).await;
            b.ingest(&mut packet).await.unwrap();
            assert!(b.events.is_empty());
            assert!(matches!(
                b.pop_direct(),
                Some(crate::protocol::WireMessage::Data(
                    crate::protocol::Message::Media(_)
                ))
            ));
        }
    }

    async fn pair<S: Security>(
        security: &S,
    ) -> (
        Transport<S, rat_backend::io::AsyncNetUdpSocket>,
        Transport<S, rat_backend::io::AsyncNetUdpSocket>,
    ) {
        let a = rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        let b = rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
            .await
            .unwrap();
        a.connect(b.local_addr().unwrap()).await.unwrap();
        b.connect(a.local_addr().unwrap()).await.unwrap();
        (
            Transport::new(a, security, [1; 32], [2; 32], true).unwrap(),
            Transport::new(b, security, [1; 32], [2; 32], false).unwrap(),
        )
    }
    async fn read_packet<S: Security, T: SendAccess<S::Cipher>>(
        receiver: &Transport<S, rat_backend::io::AsyncNetUdpSocket, T>,
    ) -> Vec<u8> {
        let BufResult(result, mut bytes) = rat_backend::io::AsyncNetTimer::timeout(
            Duration::from_secs(1),
            UdpSocket::recv(&receiver.socket, vec![0; MTU + 1]),
        )
        .await
        .unwrap();
        bytes.truncate(result.unwrap());
        bytes
    }
    #[test]
    fn authentication_tamper_replay_and_direction_separation() {
        futures_lite::future::block_on(async {
            check(&Chacha20Psk::new([42; 32]), false).await;
        });
        async fn check<S: Security>(security: &S, visible: bool) {
            let (mut a, mut b) = pair(security).await;
            a.send_datagram(&Datagram::Reliable {
                id: 0,
                data: b"secret",
            })
            .await
            .unwrap();
            let valid = read_packet(&b).await;
            assert_eq!(valid.windows(6).any(|bytes| bytes == b"secret"), visible);
            let mut tampered = valid.clone();
            *tampered.last_mut().unwrap() ^= 1;
            assert!(matches!(
                b.receive_test(&tampered).await,
                Err(Error::Authentication)
            ));
            assert!(matches!(
                a.receive_test(&valid).await,
                Err(Error::Authentication)
            ));
            b.receive_test(&valid).await.unwrap();
            assert!(b.receive_test(&valid).await.is_err());
            assert!(
                matches!(b.events.pop_front(), Some(Event::Control(bytes)) if bytes.as_ref() == b"secret")
            );
            assert!(b.events.is_empty());
        }
    }
    #[test]
    fn reliable_recovers_lost_packet_and_lost_ack_without_duplicate_delivery() {
        futures_lite::future::block_on(async {
            let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
            a.send_control(Bytes::from_static(b"first")).await.unwrap();
            a.send_control(Bytes::from_static(b"second")).await.unwrap();
            let _dropped_packet = read_packet(&b).await;
            a.send.state().pending.front_mut().unwrap().last_sent = Some(Instant::now() - RETRY);
            a.tick().await.unwrap();
            let retry = read_packet(&b).await;
            b.receive_test(&retry).await.unwrap();
            let _dropped_ack = read_packet(&a).await;
            a.send.state().pending.front_mut().unwrap().last_sent = Some(Instant::now() - RETRY);
            a.tick().await.unwrap();
            let retry = read_packet(&b).await;
            b.receive_test(&retry).await.unwrap();
            let ack = read_packet(&a).await;
            a.receive_test(&ack).await.unwrap();
            a.tick().await.unwrap();
            let second = read_packet(&b).await;
            b.receive_test(&second).await.unwrap();
            let ack = read_packet(&a).await;
            a.receive_test(&ack).await.unwrap();
            assert!(a.idle());
            assert_eq!(a.stats().retransmissions, 2);
            assert!(
                matches!(b.events.pop_front(), Some(Event::Control(bytes)) if bytes.as_ref() == b"first")
            );
            assert!(
                matches!(b.events.pop_front(), Some(Event::Control(bytes)) if bytes.as_ref() == b"second")
            );
            assert!(b.events.is_empty());
        });
    }
    #[test]
    fn media_reorders_fragments_expires_loss_and_bounds_allocation() {
        futures_lite::future::block_on(async {
            let (mut a, mut b) = pair(&Chacha20Psk::new([42; 32])).await;
            let data = vec![23; 2501];
            let mut packets = Vec::new();
            for index in 0..3 {
                a.send_datagram(&Datagram::Media {
                    id: 1,
                    index,
                    count: 3,
                    total: data.len() as u32,
                    data: &data
                        [index as usize * CHUNK..((index as usize + 1) * CHUNK).min(data.len())],
                })
                .await
                .unwrap();
                packets.push(read_packet(&b).await);
            }
            b.receive_test(&packets[2]).await.unwrap();
            let pointer = b.assemblies[&1].data.as_ptr();
            assert!(b.receive_test(&packets[2]).await.is_err());
            b.receive_media(1, 2, 3, data.len() as u32, &data[2000..])
                .unwrap();
            assert_eq!(b.assemblies[&1].received, 1);
            for packet in packets[..2].iter().rev() {
                b.receive_test(packet).await.unwrap();
            }
            let Some(Event::Media(bytes)) = b.events.pop_front() else {
                panic!("missing media");
            };
            assert_eq!(bytes.as_ptr(), pointer); // freeze keeps the reassembly allocation.
            assert_eq!(bytes, data);
            assert_eq!(b.memory_used, 0);
            b.receive_media(2, 0, 2, 2000, &[0; CHUNK]).unwrap();
            b.assemblies.get_mut(&2).unwrap().created = Instant::now() - FRAME_TTL;
            b.tick().await.unwrap();
            assert_eq!(b.memory_used, 0);
            assert_eq!(b.stats.expired_frames, 1);
            assert!(b.receive_media(3, 0, u32::MAX, u32::MAX, &[]).is_err());
            assert!(b.assemblies.is_empty());
            for id in 10..30 {
                b.receive_media(id, 0, 2, 2000, &[0; CHUNK]).unwrap();
            }
            assert_eq!(b.assemblies.len(), MAX_ASSEMBLIES);
        });
    }
    #[test]
    fn wrong_psk_cannot_authenticate() {
        futures_lite::future::block_on(async {
            check(&Chacha20Psk::new([42; 32]), &Chacha20Psk::new([43; 32])).await;
        });
        async fn check<S: Security>(security: &S, other_security: &S) {
            let (mut a, mut b) = pair(security).await;
            let other = Transport::new(
                rat_backend::io::AsyncNetUdpSocket::bind("127.0.0.1:0".parse().unwrap())
                    .await
                    .unwrap(),
                other_security,
                [1; 32],
                [2; 32],
                false,
            )
            .unwrap();
            b.rx = other.rx;
            a.send_datagram(&Datagram::Ack(0)).await.unwrap();
            assert!(b.receive_test(&read_packet(&b).await).await.is_err());
            assert!(b.max_received.is_none());
        }
    }
}
