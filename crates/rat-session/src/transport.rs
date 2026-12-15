//! Single-peer UDP transport. poll() drives ACKs, retransmission and expiry.
#[cfg(test)]
use crate::flight::AckRange;
pub use crate::timing::TimingStats;

mod config;
mod stats;
mod wire;
use crate::{
    Error, Result,
    config::Encryption,
    io::{BufResult, Timer, UdpSocket},
    protocol::MAX_FRAME,
    security::{PacketCipher, Security},
};
use crate::{
    congestion::{Gcc, GccConfig},
    flight::{Flight, Received},
    timing::Timing,
};
use bytes::{Bytes, BytesMut};
pub use config::StreamConfig;
pub use stats::Stats;
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, VecDeque},
    net::SocketAddr,
    ops::{Deref, DerefMut},
    rc::Rc,
    time::{Duration, Instant},
};
pub(crate) use wire::{Datagram, decode, decode_media, encode, encode_capabilities};
use wire::{FrameBuffer, ReliableChannel};

const MAGIC: &[u8; 4] = b"RSU1";
const HEADER: usize = 28;
const MTU: usize = 1200;
const CHUNK: usize = 1000;
const MAX_QUEUE: usize = 64;
// Match product USB producers while reserving admission for input/control.
const MAX_USB_PENDING: usize = 28;
const MAX_ASSEMBLIES: usize = 8;
const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
#[cfg(test)]
const RETRY: Duration = Duration::from_millis(80);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
const FRAME_TTL: Duration = Duration::from_millis(150);
const FEEDBACK_INTERVAL: Duration = Duration::from_millis(100);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

struct Pending {
    class: usize,
    channel: ReliableChannel,
    id: u64,
    data: Bytes,
    started: Instant,
    last_sent: Option<Instant>,
    attempts: u32,
}
struct CachedMedia {
    header: crate::recovery::Header,
    prefix: [u8; 32],
    prefix_len: usize,
    payload: Bytes,
    created: Instant,
}

use crate::fragment_map::FragmentMap;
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

/// Dedicated listener consumed by accept for one peer. For concurrent peers on one port,
/// use the session callback listener. Never attach OS privileges before session acceptance.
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
    gcc: Option<Gcc>,
    gcc_parameters: crate::congestion::GccParameters,
    pacer_at: Instant,
    last_probe_reply: Option<Instant>,
    cipher: C,
    sid: [u8; 16],
    counter: u64,
    next_reliable: [u64; 2],
    reliable_cursor: usize,
    prefer_reliable: bool,
    #[cfg(test)]
    next_media: u64,
    next_track: [u64; 3],
    fec_group_size: u8,
    fec_parity_shards: u8,
    sent_fec: u64,
    pending: VecDeque<Pending>,
    reliable_rtt: [Option<(f64, f64)>; 2],
    media_cache: VecDeque<CachedMedia>,
    media_queue: crate::scheduling::MediaQueue,
    fixed_bitrate_bps: Option<u64>,
    send_ttl: Duration,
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
        self.0.borrow().stats(receive)
    }
}
impl<C: PacketCipher> SendState<C> {
    pub(crate) fn stats(&self, receive: Stats) -> Stats {
        let tx = self;
        Stats {
            sent_fec_datagrams: tx.sent_fec,
            media_in_flight_bytes: tx.flight.bytes - tx.flight.reliable_bytes,
            reliable_in_flight_bytes: tx.flight.reliable_bytes,
            acknowledged_reliable_datagrams: tx.flight.acked_reliable,
            lost_reliable_datagrams: tx.flight.lost_reliable,
            acknowledged_media_datagrams: tx.flight.acked_packets,
            lost_media_datagrams: tx.flight.lost_packets,
            sent_media_ack_datagrams: tx.sent_media_ack_datagrams,
            sent_media_ack_udp_bytes: tx.sent_media_ack_udp_bytes,
            timing: tx.timing.stats(),
            gcc: tx.gcc.as_ref().map(Gcc::stats),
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
    pub(crate) fn enable_gcc(&mut self, config: GccConfig) -> Result<()> {
        let config = config.validate()?;
        self.gcc = Some(Gcc::with_parameters(
            config,
            self.gcc_parameters,
            self.timing.now(),
        ));
        self.pacer_at = Instant::now();
        Ok(())
    }
    pub(crate) fn send_wait(&mut self, limit: Duration) -> Duration {
        if !self.media_queue.has_work()
            && self.retry_index().is_none()
            && !self
                .gcc
                .as_ref()
                .is_some_and(|g| g.has_probe() || g.has_padding())
        {
            return limit;
        }
        limit.min(
            self.pacing_deadline()
                .map(|at| at.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::ZERO)
                .clamp(Duration::from_micros(100), Duration::from_millis(2)),
        )
    }
    pub(crate) fn pacing_deadline(&mut self) -> Option<Instant> {
        if self.gcc.is_none() {
            return self.fixed_bitrate_bps.map(|_| self.pacer_at);
        }
        self.gcc.as_mut().map(|gcc| {
            if self.pacer_at > Instant::now() {
                gcc.pacing_blocked(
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
        if let Some(gcc) = &mut self.gcc {
            self.flight.expire(now, gcc.stats().smoothed_rtt_us);
            let expired = self.flight.take_expired_feedback();
            gcc.expired(&expired, now, self.flight.bytes);
            let allowed = self.flight.can_send(gcc.stats().window_bytes);
            if !allowed {
                gcc.window_blocked();
            }
            allowed
        } else {
            let rtt = self.timing.stats().rtt_us.unwrap_or(20_000);
            self.flight.expire(now, rtt);
            drop(self.flight.take_expired_feedback());
            self.fixed_bitrate_bps.is_none_or(|rate| {
                let window =
                    (rate.saturating_mul(rtt + 5000) / 8_000_000).clamp(4992, 4 * 1024 * 1024);
                self.flight.can_send(window)
            })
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
        let class = crate::scheduling::reliable_class(&data);
        let channel = ReliableChannel::for_class(class);
        if data.len() > CHUNK
            || self.pending.len() >= MAX_QUEUE
            || (channel == ReliableChannel::Usb
                && self.pending.iter().filter(|p| p.channel == channel).count() >= MAX_USB_PENDING)
        {
            return Err(Error::Protocol(
                "control payload or send queue limit exceeded".into(),
            ));
        }
        let next = &mut self.next_reliable[channel.index()];
        let id = *next;
        *next = id
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("control id exhausted".into()))?;
        self.pending.push_back(Pending {
            class,
            channel,
            id,
            data,
            started: Instant::now(),
            last_sent: None,
            attempts: 0,
        });
        Ok(())
    }
    pub(crate) fn reserve_protected(&mut self, media: &mut EncodedMedia) -> Result<u64> {
        self.check()?;
        let next = &mut self.next_track[crate::recovery::track_index(media.track)];
        let id = *next;
        *next = id
            .checked_add(1)
            .ok_or_else(|| Error::Protocol("media sequence exhausted".into()))?;
        media.protected = true;
        let quality = self.gcc.as_ref().map(Gcc::stats);
        let repair_budget = crate::scheduling::policy(media.track, self.send_ttl)
            .timeout
            .as_micros() as u64;
        let prefer_arq = quality.is_some_and(|q| {
            q.acknowledged_bitrate_bps > 0
                && q.smoothed_rtt_us.saturating_add(10_000) < repair_budget
                && q.recovery_preference == crate::congestion::RecoveryPreference::Arq
                && q.loss_ratio <= 0.03
        });
        media.group = if media.data_count() > 1 && !prefer_arq {
            self.fec_group_size
        } else {
            0
        };
        media.parity_shards = if media.group == 0 {
            0
        } else {
            if quality.is_some_and(|q| {
                q.recovery_preference == crate::congestion::RecoveryPreference::Arq
                    && q.acknowledged_bitrate_bps > 0
                    && q.smoothed_rtt_us.saturating_add(10_000) < repair_budget
            }) {
                self.fec_parity_shards.min(1)
            } else {
                self.fec_parity_shards
            }
        };
        let now = Instant::now();
        self.media_cache.retain(|f| {
            now.duration_since(f.created)
                < crate::scheduling::policy(f.header.track, self.send_ttl).timeout
        });
        let quota = if media.track == crate::protocol::Track::Video {
            32
        } else {
            16
        };
        while self
            .media_cache
            .iter()
            .filter(|f| f.header.track == media.track)
            .count()
            >= quota
        {
            let index = self
                .media_cache
                .iter()
                .position(|f| f.header.track == media.track)
                .unwrap();
            self.media_cache.remove(index);
        }
        // Never evict another track's cache for a large frame. Repair is best effort.
        if self
            .media_cache
            .iter()
            .map(|f| f.prefix_len + f.payload.len())
            .sum::<usize>()
            + media.len()
            > MEMORY_LIMIT
        {
            return Ok(id);
        }
        self.media_cache.push_back(CachedMedia {
            header: crate::recovery::Header {
                track: media.track,
                frame: id,
                total: media.len() as u32,
                group: media.group,
                parity_shards: media.parity_shards,
            },
            prefix: media.header,
            prefix_len: media.header_len,
            payload: media.payload.clone(),
            created: now,
        });
        Ok(id)
    }
    pub(crate) fn enqueue_media(
        &mut self,
        packet: &crate::protocol::MediaPacket,
        bitrate_kbps: u32,
    ) -> Result<u64> {
        let mut media = EncodedMedia::new(packet)?;
        self.media_queue.can_push(&media)?;
        if self.gcc.is_none() && self.fixed_bitrate_bps.is_none() {
            self.fixed_bitrate_bps = Some(u64::from(bitrate_kbps.max(1)) * 1000);
        }
        let id = self.reserve_protected(&mut media)?;
        self.media_queue.push(crate::scheduling::MediaJob {
            id,
            media,
            index: 0,
        })?;
        Ok(id)
    }
    pub(crate) fn media_pending(&self, track: crate::protocol::Track, id: u64) -> bool {
        self.media_queue.contains(track, id)
    }
    #[cfg(test)]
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
    fn prepare_media(&mut self, media: &EncodedMedia, id: u64, index: usize) -> Result<BytesMut> {
        if media.protected {
            let mut repair = [0; CHUNK];
            let (data_index, parity, first, second) = media.shard(index, &mut repair);
            let mut joined = [0; CHUNK];
            joined[..first.len()].copy_from_slice(first);
            joined[first.len()..first.len() + second.len()].copy_from_slice(second);
            return self.prepare(&Datagram::ProtectedMedia {
                track: media.track,
                frame: id,
                index: data_index as u32,
                total: media.len() as u32,
                group: media.group,
                parity,
                parity_shards: media.parity_shards,
                data: &joined[..first.len() + second.len()],
            });
        }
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
            if let Some(rate) = self
                .gcc
                .as_ref()
                .map(Gcc::pacing_rate)
                .or(self.fixed_bitrate_bps)
            {
                self.pacer_at = self.pacer_at.max(
                    Instant::now() - crate::scheduling::pacing_slack(self.gcc.is_some(), rate),
                ) + Duration::from_secs_f64(wire_bytes as f64 * 8.0 / rate as f64);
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
        self.sent_media_fragments = self.sent_media_fragments.saturating_add(1);
        self.sent_media_bytes = self.sent_media_bytes.saturating_add(bytes as u64);
    }
    fn retry_index(&self) -> Option<usize> {
        self.pending.front()?;
        let mut bases = [None; 2];
        for pending in &self.pending {
            bases[pending.channel.index()].get_or_insert(pending.id);
        }
        for offset in 0..3 {
            let class = (self.reliable_cursor + offset) % 3;
            if let Some(index) = self.pending.iter().position(|p| {
                p.id.saturating_sub(bases[p.channel.index()].unwrap()) < 32
                    && p.class == class
                    && p.last_sent.is_none_or(|t| {
                        let rto = self.reliable_rtt[p.channel.index()].map_or(
                            Duration::from_millis(80),
                            |(rtt, var)| {
                                Duration::from_secs_f64((rtt + 4.0 * var).clamp(0.04, 2.0))
                            },
                        );
                        t.elapsed()
                            >= rto.saturating_mul(1u32 << p.attempts.saturating_sub(1).min(4))
                    })
            }) {
                return Some(index);
            }
        }
        None
    }
    fn retry(&mut self) -> Result<Option<(u64, Bytes, ReliableChannel)>> {
        self.check()?;
        if self
            .pending
            .iter()
            .any(|p| p.last_sent.is_some() && p.started.elapsed() >= DELIVERY_TIMEOUT)
        {
            self.failed = true;
            return Err(timeout_error());
        }
        if let Some(index) = self.retry_index() {
            let pending = &mut self.pending[index];
            self.reliable_cursor = (pending.class + 1) % 3;
            if pending.last_sent.is_some() {
                self.retransmissions += 1;
            } else {
                pending.started = Instant::now();
            }
            pending.last_sent = Some(Instant::now());
            pending.attempts += 1;
            return Ok(Some((pending.id, pending.data.clone(), pending.channel)));
        }
        Ok(None)
    }
}
pub(crate) async fn send_retry<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
) -> Result<()> {
    for _ in 0..4 {
        {
            let mut state = tx.state();
            if !state.media_can_send()
                || state.media_queue.busy
                || state
                    .pacing_deadline()
                    .is_some_and(|at| at > Instant::now())
                || (!state.prefer_reliable
                    && state.media_queue.has_work()
                    && state.media_can_send())
            {
                break;
            }
        }
        let retry = tx.state().retry()?;
        let Some((id, data, channel)) = retry else {
            break;
        };
        send_packet(
            socket,
            tx,
            &Datagram::Reliable {
                channel,
                id,
                data: &data,
            },
        )
        .await?;
        tx.state().prefer_reliable = false;
    }
    Ok(())
}

pub(crate) async fn send_packet<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
    value: &Datagram<'_>,
) -> Result<()> {
    let packet = tx.state().prepare(value)?;
    let kind = PacketKind::Control {
        reliable: matches!(value, Datagram::Reliable { .. }),
        ack: matches!(value, Datagram::MediaAck { .. }),
        timing: matches!(
            value,
            Datagram::TimingProbe { .. } | Datagram::TimingReply { .. }
        ),
    };
    if matches!(value, Datagram::Reliable { .. }) {
        let sequence = u64::from_be_bytes(packet[20..28].try_into().unwrap());
        tx.state().media_queue.busy = true;
        let mut reservation = SendReservation {
            tx,
            sequence,
            committed: false,
            marker: std::marker::PhantomData,
        };
        submit_packet(socket, reservation.tx, packet, kind).await?;
        reservation.committed = true;
        Ok(())
    } else {
        submit_packet(socket, tx, packet, kind).await
    }
}

// Serialize only the small media header. Payload stays in its original allocation.
pub(crate) struct EncodedMedia {
    header: [u8; 32],
    header_len: usize,
    payload: Bytes,
    track: crate::protocol::Track,
    protected: bool,
    group: u8,
    parity_shards: u8,
    repair_cache: RefCell<Option<(usize, Vec<Vec<u8>>)>>,
}
impl EncodedMedia {
    pub(crate) fn new(packet: &crate::protocol::MediaPacket) -> Result<Self> {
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
            payload: packet.data.clone(),
            track: packet.track,
            protected: false,
            group: 0,
            parity_shards: 0,
            repair_cache: RefCell::new(None),
        };
        if media.len() > MAX_FRAME {
            return Err(Error::Protocol(
                "encoded message exceeds frame limit".into(),
            ));
        }
        Ok(media)
    }
    pub(crate) fn track(&self) -> crate::protocol::Track {
        self.track
    }
    pub(crate) fn len(&self) -> usize {
        self.header_len + self.payload.len()
    }
    fn data_count(&self) -> usize {
        self.len().div_ceil(CHUNK)
    }
    pub(crate) fn count(&self) -> usize {
        self.data_count()
            + if self.group == 0 {
                0
            } else {
                self.data_count().div_ceil(self.group as usize) * self.parity_shards as usize
            }
    }
    fn fragment_info(&self, index: usize) -> (bool, usize) {
        if self.group == 0 {
            return (false, CHUNK.min(self.len() - index * CHUNK));
        }
        let group = self.group as usize;
        let stride = group + self.parity_shards as usize;
        let start = index / stride * group;
        let offset = index % stride;
        let parity = offset >= group.min(self.data_count() - start);
        (
            parity,
            if parity {
                0
            } else {
                CHUNK.min(self.len() - (start + offset) * CHUNK)
            },
        )
    }
    fn shard<'b>(
        &'b self,
        index: usize,
        repair: &'b mut [u8; CHUNK],
    ) -> (usize, bool, &'b [u8], &'b [u8]) {
        if self.group == 0 {
            let (a, b) = self.fragment(index);
            return (index, false, a, b);
        }
        let group = self.group as usize;
        let stride = group + self.parity_shards as usize;
        let start = index / stride * group;
        let offset = index % stride;
        let count = group.min(self.data_count() - start);
        if offset < count {
            let (a, b) = self.fragment(start + offset);
            return (start + offset, false, a, b);
        }
        let mut cache = self.repair_cache.borrow_mut();
        if cache.as_ref().is_none_or(|(cached, _)| *cached != start) {
            let parity =
                crate::fec::encode_group(count, self.parity_shards as usize, |i, shard| {
                    let (a, b) = self.fragment(start + i);
                    shard[..a.len()].copy_from_slice(a);
                    shard[a.len()..a.len() + b.len()].copy_from_slice(b);
                });
            *cache = Some((start, parity));
        }
        repair.copy_from_slice(&cache.as_ref().unwrap().1[offset - count]);
        // Parity index encodes group ordinal and repair ordinal.
        (
            start / group * self.parity_shards as usize + offset - count,
            true,
            repair,
            &[],
        )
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
#[cfg(test)]
pub(crate) async fn send_media_fragment<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
    media: &EncodedMedia,
    id: u64,
    index: usize,
) -> Result<()> {
    let (parity, data_len) = media.fragment_info(index);
    let packet = tx.state().prepare_media(media, id, index)?;
    submit_packet(
        socket,
        tx,
        packet,
        PacketKind::Media {
            data_len,
            parity,
            repair: false,
            audio: media.track != rat_core::protocol::Track::Video,
        },
    )
    .await
}
#[derive(Clone, Copy)]
enum PacketKind {
    Probe,
    Control {
        ack: bool,
        timing: bool,
        reliable: bool,
    },
    Media {
        data_len: usize,
        parity: bool,
        repair: bool,
        audio: bool,
    },
}
/// The only authenticated socket submission path: flight registration, failure
/// rollback, pacing debt, buffer recycling and wire accounting stay together.
async fn submit_packet<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
    packet: BytesMut,
    kind: PacketKind,
) -> Result<()> {
    let sequence = u64::from_be_bytes(packet[20..28].try_into().expect("packet header"));
    let bytes = packet.len();
    let wire_bytes = bytes as u64 + 48;
    let at = tx.view().timing.now();
    let reliable = matches!(kind, PacketKind::Control { reliable: true, .. });
    let tracked = matches!(kind, PacketKind::Media { .. } | PacketKind::Probe) || reliable;
    if tracked && (tx.view().gcc.is_some() || tx.view().fixed_bitrate_bps.is_some()) {
        if reliable {
            tx.state().flight.sent_reliable(sequence, at, wire_bytes);
        } else {
            tx.state().flight.sent(sequence, at, wire_bytes);
        }
        let probe = tx.view().gcc.as_ref().and_then(Gcc::probe_info);
        tx.state().flight.metadata(
            sequence,
            probe,
            matches!(kind, PacketKind::Media { audio: true, .. }),
        );
    }
    let BufResult(result, packet) = socket.send(packet).await;
    tx.state().recycle(packet, result.is_ok());
    if result.is_err() {
        tx.state().flight.cancel(sequence);
    }
    result?;
    let mut state = tx.state();
    let outstanding = state.flight.bytes;
    if tracked && let Some(gcc) = &mut state.gcc {
        gcc.sent(wire_bytes, at, outstanding);
    }
    match kind {
        PacketKind::Probe => {}
        PacketKind::Control { ack, timing, .. } => {
            if ack {
                state.sent_media_ack_datagrams += 1;
                state.sent_media_ack_udp_bytes += bytes as u64;
            }
            if timing {
                state.timing.record_sent(bytes);
            }
        }
        PacketKind::Media {
            data_len,
            parity,
            repair,
            ..
        } => {
            // Parity and reliable traffic also contribute to shared GCC supply.
            if parity {
                state.sent_fec += 1;
            } else {
                state.record_media_sent(data_len);
            }
            if repair {
                state.retransmissions += 1;
            }
        }
    }
    Ok(())
}

/// Cancellation releases a dispatcher reservation without consuming its queued job.
struct SendReservation<'a, C: PacketCipher, T: SendAccess<C>> {
    tx: &'a mut T,
    sequence: u64,
    committed: bool,
    marker: std::marker::PhantomData<C>,
}
impl<C: PacketCipher, T: SendAccess<C>> Drop for SendReservation<'_, C, T> {
    fn drop(&mut self) {
        let mut state = self.tx.state();
        state.media_queue.busy = false;
        if !self.committed {
            state.flight.cancel(self.sequence);
        }
    }
}
pub(crate) async fn send_queued_media<C: PacketCipher, U: UdpSocket, T: SendAccess<C>>(
    socket: &U,
    tx: &mut T,
) -> Result<bool> {
    use crate::scheduling::Work;
    let prepared = {
        let mut state = tx.state();
        if (state.prefer_reliable && state.retry_index().is_some())
            || state.media_queue.busy
            || !state.media_can_send()
            || state
                .pacing_deadline()
                .is_some_and(|at| at > Instant::now())
        {
            return Ok(false);
        }
        let quality = state.gcc.as_ref().map(Gcc::stats);
        let preference = quality.map_or(Default::default(), |q| q.recovery_preference);
        let repair_rtt =
            quality.map_or(Duration::ZERO, |q| Duration::from_micros(q.smoothed_rtt_us));
        let Some(work) = state
            .media_queue
            .next_with_policy(Instant::now(), preference, repair_rtt)
        else {
            return Ok(false);
        };
        let (packet, kind) = match work {
            Work::Original { lane, id, index } => {
                let job = state.media_queue.lanes[lane].pop_front().unwrap();
                let (parity, data_len) = job.media.fragment_info(index);
                let packet = state.prepare_media(&job.media, id, index);
                state.media_queue.lanes[lane].push_front(job);
                (
                    packet?,
                    PacketKind::Media {
                        data_len,
                        parity,
                        repair: false,
                        audio: lane != 0,
                    },
                )
            }
            Work::Repair(repair) => {
                let cached = state.media_cache.iter().find(|f| {
                    f.header == repair.header
                        && f.created.elapsed()
                            < crate::scheduling::policy(f.header.track, state.send_ttl).timeout
                });
                let Some(cached) = cached else {
                    state.media_queue.complete(work);
                    return Ok(false);
                };
                let start = repair.index as usize * CHUNK;
                let end = (start + CHUNK).min(cached.prefix_len + cached.payload.len());
                let mut shard = [0; CHUNK];
                let prefix =
                    &cached.prefix[start.min(cached.prefix_len)..end.min(cached.prefix_len)];
                let payload = &cached.payload[start.saturating_sub(cached.prefix_len)
                    ..end.saturating_sub(cached.prefix_len)];
                shard[..prefix.len()].copy_from_slice(prefix);
                shard[prefix.len()..end - start].copy_from_slice(payload);
                let data = &shard[..end - start];
                let h = repair.header;
                (
                    state.prepare(&Datagram::ProtectedMedia {
                        track: h.track,
                        frame: h.frame,
                        index: repair.index,
                        total: h.total,
                        group: h.group,
                        parity: false,
                        parity_shards: h.parity_shards,
                        data,
                    })?,
                    PacketKind::Media {
                        data_len: data.len(),
                        parity: false,
                        repair: true,
                        audio: h.track != rat_core::protocol::Track::Video,
                    },
                )
            }
        };
        state.media_queue.busy = true;
        (work, packet, kind)
    };
    let (work, packet, kind) = prepared;
    let sequence = u64::from_be_bytes(packet[20..28].try_into().unwrap());
    let mut reservation = SendReservation {
        tx,
        sequence,
        committed: false,
        marker: std::marker::PhantomData,
    };
    submit_packet(socket, reservation.tx, packet, kind).await?;
    reservation.tx.state().media_queue.complete(work);
    reservation.tx.state().prefer_reliable = true;
    reservation.committed = true;
    Ok(true)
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
    expected_reliable: [u64; 2],
    control_reorder: [BTreeMap<u64, Bytes>; 2],
    assemblies: HashMap<u64, Assembly>,
    stream: StreamConfig,
    recovery: crate::recovery::Receiver,
    receive_fec: Option<crate::protocol::FecConfig>,
    last_keyframe_request: Option<Instant>,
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
                gcc: None,
                gcc_parameters: Default::default(),
                pacer_at: Instant::now(),
                last_probe_reply: None,
                cipher: tx,
                sid,
                counter: 0,
                next_reliable: [0; 2],
                reliable_cursor: 0,
                prefer_reliable: true,
                #[cfg(test)]
                next_media: 0,
                next_track: [0; 3],
                fec_group_size: 0,
                fec_parity_shards: 2,
                sent_fec: 0,
                pending: VecDeque::new(),
                reliable_rtt: [None; 2],
                media_cache: VecDeque::new(),
                media_queue: Default::default(),
                fixed_bitrate_bps: None,
                send_ttl: Duration::from_millis(150),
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
            expected_reliable: [0; 2],
            control_reorder: Default::default(),
            assemblies: HashMap::new(),
            stream: Default::default(),
            recovery: Default::default(),
            receive_fec: None,
            last_keyframe_request: None,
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
            control_reorder,
            assemblies,
            stream,
            recovery,
            receive_fec,
            last_keyframe_request,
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
                control_reorder,
                assemblies,
                stream,
                recovery,
                receive_fec,
                last_keyframe_request,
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
    pub(crate) fn enable_gcc(&mut self, config: GccConfig) -> Result<()> {
        self.send.state().enable_gcc(config)
    }
    pub(crate) fn apply_negotiated(
        &mut self,
        config: crate::protocol::TransportConfig,
        role: crate::protocol::Role,
        bitrate_kbps: u32,
    ) -> Result<()> {
        use rat_core::transport::CongestionAlgorithm;
        config.validate()?;
        let (send, receive) = match role {
            crate::protocol::Role::Controller => (config.uplink, config.downlink),
            crate::protocol::Role::Host => (config.downlink, config.uplink),
        };
        let (group, parity) = send.fec.shards();
        self.receive_fec = Some(receive.fec);
        self.stream.reassembly_timeout_ms = receive.reassembly_timeout_ms;
        self.stream.fec_group_size = group;
        self.stream.fec_parity_shards = parity.max(1);
        self.stream.gcc = send.gcc;
        self.stream.transport = config;
        let mut tx = self.send.state();
        tx.send_ttl = Duration::from_millis(send.reassembly_timeout_ms);
        tx.fec_group_size = group;
        tx.fec_parity_shards = parity;
        tx.gcc_parameters = send.gcc;
        tx.gcc = None;
        tx.fixed_bitrate_bps = Some(if role == crate::protocol::Role::Host {
            u64::from(bitrate_kbps.max(1)) * 1000
        } else {
            2_000_000
        });
        if send.congestion == CongestionAlgorithm::Gcc {
            let max = if role == crate::protocol::Role::Host {
                u64::from(bitrate_kbps) * 1120 + 2_000_000
            } else {
                2_000_000
            };
            tx.enable_gcc(GccConfig {
                min_bitrate_bps: max.min(256_000),
                initial_bitrate_bps: max,
                max_bitrate_bps: max,
            })?;
        }
        Ok(())
    }
    pub(crate) fn stream_config(&self) -> StreamConfig {
        self.stream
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
    pub(crate) fn send_wait(&mut self, limit: Duration) -> Duration {
        self.send.state().send_wait(limit)
    }
    pub(crate) fn pending_inputs(&self) -> usize {
        self.send
            .view()
            .pending
            .iter()
            .filter(|p| p.class == 1)
            .count()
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
        let id = self.send.state().enqueue_media(packet, bitrate_kbps)?;
        while self.send.view().media_pending(packet.track, id) {
            if packet.track == crate::protocol::Track::Video
                && self.send.view().media_queue.lanes[1].len() < 3
                && let Some(audio) = priority()?
            {
                if audio.track != crate::protocol::Track::SystemAudio || audio.data.len() > 7680 {
                    return Err(Error::Config(
                        "priority media must be bounded system audio".into(),
                    ));
                }
                self.send.state().enqueue_media(&audio, 2000)?;
            }
            self.tick().await?;
            self.dispatch_controls(&mut control)?;
            if !self.send.view().media_pending(packet.track, id) {
                break;
            }
            let deadline = self
                .send
                .state()
                .pacing_deadline()
                .unwrap_or_else(Instant::now);
            self.pump_until(
                deadline
                    .max(Instant::now() + Duration::from_micros(100))
                    .min(Instant::now() + Duration::from_millis(2)),
            )
            .await?;
        }
        Ok(())
    }

    // Remove only controls accepted by the application; preserve other queued events.
    fn dispatch_controls(&mut self, control: &mut impl FnMut(&[u8]) -> Result<bool>) -> Result<()> {
        let mut blocked = [false; 2];
        let mut index = 0;
        while index < self.events.len() {
            let Event::Control(bytes) = &self.events[index] else {
                index += 1;
                continue;
            };
            let lane = ReliableChannel::for_class(crate::scheduling::reliable_class(bytes)).index();
            if !blocked[lane] && control(bytes)? {
                let Event::Control(bytes) = self.events.remove(index).unwrap() else {
                    unreachable!()
                };
                self.queued_bytes -= bytes.len();
            } else {
                // An unhandled message is a barrier only within its own channel.
                blocked[lane] = true;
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
        if self.direct.as_ref().is_some_and(Option::is_none)
            && let Some(bytes) = self.pop_recovered()
        {
            return Some(crate::protocol::WireMessage::Data(
                crate::protocol::Message::Media(decode_media(bytes).ok()?),
            ));
        }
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
    fn pop_recovered(&mut self) -> Option<Bytes> {
        match self.recovery.pop(
            Instant::now(),
            Duration::from_millis(self.stream.reassembly_timeout_ms),
        ) {
            Ok(Some(bytes)) => {
                self.stats.received_media_frames += 1;
                self.stats.received_media_bytes += bytes.len() as u64;
                Some(bytes)
            }
            _ => None,
        }
    }
    pub(crate) fn pop_event(&mut self) -> Option<Event> {
        if self.events.is_empty() {
            return self.pop_recovered().map(Event::Media);
        }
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
        self.send.view().stats(Stats {
            expired_frames: self.stats.expired_frames + self.recovery.expired,
            fec_recovered_fragments: self.recovery.recovered,
            received_fec_datagrams: self.recovery.parity_received,
            video_discontinuities: self.recovery.video_losses,
            late_media_fragments: self.recovery.late,
            media_backlog_bytes: self.stats.media_backlog_bytes + self.recovery.bytes as u64,
            ..self.stats
        })
    }
    async fn send_datagram(&mut self, value: &Datagram<'_>) -> Result<()> {
        send_packet(&self.socket, &mut self.send, value).await
    }
    fn drain_controls(&mut self) -> Result<()> {
        // Control/input always get the first delivery slot. A USB sequence hole
        // never prevents the other channel from progressing.
        for lane in 0..2 {
            loop {
                if self.direct.as_ref().is_some_and(Option::is_some)
                    || self.events.len() >= MAX_QUEUE
                {
                    break;
                }
                let Some(bytes) = self.control_reorder[lane].remove(&self.expected_reliable[lane])
                else {
                    break;
                };
                if let Some(slot) = &mut self.direct {
                    self.queued_bytes -= bytes.len();
                    *slot = Some(decode(&bytes)?);
                } else {
                    self.events.push_back(Event::Control(bytes));
                }
                self.expected_reliable[lane] = self.expected_reliable[lane]
                    .checked_add(1)
                    .ok_or_else(|| Error::Protocol("control id exhausted".into()))?;
            }
        }
        Ok(())
    }
    pub(crate) async fn tick(&mut self) -> Result<()> {
        self.drain_controls()?;
        let rtt = Duration::from_micros(self.send.view().timing.stats().rtt_us.unwrap_or(40_000));
        if let Some((header, missing, remaining_ms)) = self.recovery.nack(
            Instant::now(),
            Duration::from_millis(self.stream.reassembly_timeout_ms),
            rtt,
        ) {
            self.send_datagram(&Datagram::MediaNack {
                track: header.track,
                frame: header.frame,
                missing,
                remaining_ms,
            })
            .await?;
        }
        send_queued_media(&self.socket, &mut self.send).await?;
        let probe_packet = {
            let mut tx = self.send.state();
            if !tx.media_queue.has_work()
                && tx.pending.is_empty()
                && tx
                    .gcc
                    .as_ref()
                    .is_some_and(|g| g.padding_ready(tx.timing.now()))
                && tx.media_can_send()
                && tx.pacer_at <= Instant::now()
            {
                Some(tx.prepare(&Datagram::CongestionProbe { data: &[0; 900] })?)
            } else {
                None
            }
        };
        if let Some(packet) = probe_packet {
            submit_packet(&self.socket, &mut self.send, packet, PacketKind::Probe).await?;
        }
        if self.recovery.waiting_keyframe
            && self.last_keyframe_request.is_none_or(|at| {
                at.elapsed()
                    >= Duration::from_millis(100).max(Duration::from_micros(
                        self.send.view().timing.stats().rtt_us.unwrap_or(100_000) * 2,
                    ))
            })
            && self.send.view().pending.len() < 8
        {
            self.send
                .state()
                .enqueue(encode(&crate::protocol::WireMessage::Data(
                    crate::protocol::Message::RequestKeyframe,
                ))?)?;
            self.last_keyframe_request = Some(Instant::now());
        }
        self.ensure_alive()?;
        for batch in 0..16 {
            let ack = {
                let mut tx = self.send.state();
                let now = tx.timing.now();
                let received = &mut tx.received_media;
                received.arrivals.retain(|a| {
                    received
                        .ranges
                        .iter()
                        .any(|r| (r.first..=r.last).contains(&a.sequence))
                });
                let due = received.dirty
                    || !received.arrivals.is_empty()
                    || (!received.ranges.is_empty()
                        && now.saturating_sub(received.largest_at) < 200_000
                        && now.saturating_sub(received.last_ack) >= 25_000);
                if due && (batch > 0 || now.saturating_sub(received.last_ack) >= 5000) {
                    let mut arrivals: crate::flight::Arrivals =
                        received.arrivals.iter().take(16).copied().collect();
                    arrivals.sort_unstable_by_key(|a| a.sequence);
                    Some((
                        received.ranges.clone(),
                        now.saturating_sub(received.largest_at),
                        arrivals,
                    ))
                } else {
                    None
                }
            };
            let Some((ranges, delay_us, arrivals)) = ack else {
                break;
            };
            let count = arrivals.len();
            self.send_datagram(&Datagram::MediaAck {
                ranges,
                delay_us: delay_us.min(100_000),
                arrivals,
            })
            .await?;
            let mut tx = self.send.state();
            for _ in 0..count {
                tx.received_media.arrivals.pop_front();
            }
            tx.received_media.dirty = false;
            tx.received_media.last_ack = tx.timing.now();
            if tx.received_media.arrivals.is_empty() {
                break;
            }
        }
        let probe = {
            let mut tx = self.send.state();
            let now = tx.timing.now();
            if let Some(gcc) = &mut tx.gcc {
                gcc.tick(now);
            }
            let active = tx.gcc.is_some();
            tx.timing.probe(active)
        };
        if let Some(sent_us) = probe {
            self.send_datagram(&Datagram::TimingProbe { sent_us })
                .await?;
        }
        self.assemblies.retain(|id, frame| {
            if frame.created.elapsed() < Duration::from_millis(self.stream.reassembly_timeout_ms) {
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
                media_backlog_bytes: self.stats.media_backlog_bytes + self.recovery.bytes as u64,
                feedback_time_ms: self.started_at.elapsed().as_millis().min(u64::MAX as u128)
                    as u64,
                expired_frames: self.stats.expired_frames + self.recovery.expired,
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
            let wait = self.send_wait(remaining.min(Duration::from_millis(20)));
            match U::Timer::timeout(wait, self.socket.recv([0u8; MTU + 1])).await {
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
                    .reply(sent_us, peer_received_us, replied_us, received_us); // Media ACKs drive GCC; probes only synchronize clocks.
            }
            Datagram::Ack { channel, id } => {
                let mut tx = self.send.state();
                if let Some(index) = tx
                    .pending
                    .iter()
                    .position(|p| p.channel == channel && p.id == id && p.last_sent.is_some())
                {
                    let pending = tx.pending.remove(index).unwrap();
                    // Karn: ACKs for retransmitted messages do not provide RTT samples.
                    if pending.attempts == 1 {
                        let sample = pending.last_sent.unwrap().elapsed().as_secs_f64();
                        tx.reliable_rtt[channel.index()] =
                            Some(match tx.reliable_rtt[channel.index()] {
                                None => (sample, sample / 2.0),
                                Some((rtt, var)) => (
                                    rtt * 0.875 + sample * 0.125,
                                    var * 0.75 + (rtt - sample).abs() * 0.25,
                                ),
                            });
                    }
                }
            }
            Datagram::Reliable { channel, id, data } => {
                let lane = channel.index();
                if ReliableChannel::for_class(crate::scheduling::reliable_class(data)) != channel {
                    return Err(Error::Protocol("message on wrong reliable channel".into()));
                }
                if data.len() > CHUNK {
                    return Err(Error::Protocol("control payload too large".into()));
                }
                if id < self.expected_reliable[lane] {
                    self.send
                        .state()
                        .received_media
                        .record(sequence, received_us);
                    self.send_datagram(&Datagram::Ack { channel, id }).await?;
                } else if id - self.expected_reliable[lane] < 32 {
                    if !self.control_reorder[lane].contains_key(&id) {
                        let queued = self
                            .control_reorder
                            .iter()
                            .map(BTreeMap::len)
                            .sum::<usize>()
                            + self.events.len();
                        let usb_full = channel == ReliableChannel::Usb
                            && self.control_reorder[1].len()
                                + self
                                    .events
                                    .iter()
                                    .filter(|event| {
                                        matches!(event, Event::Control(bytes)
                                        if crate::scheduling::reliable_class(bytes) == 2)
                                    })
                                    .count()
                                >= MAX_USB_PENDING;
                        if queued >= MAX_QUEUE
                            || usb_full
                            || self.memory_used
                                + self.queued_bytes
                                + self.recovery.bytes
                                + data.len()
                                > MEMORY_LIMIT
                        {
                            return Ok(());
                        }
                        if self.direct.is_some() {
                            let _: crate::protocol::WireMessage = decode(data)?;
                        }
                        self.control_reorder[lane].insert(id, Bytes::copy_from_slice(data));
                        self.queued_bytes += data.len();
                    }
                    self.drain_controls()?;
                    self.send
                        .state()
                        .received_media
                        .record(sequence, received_us);
                    self.send_datagram(&Datagram::Ack { channel, id }).await?;
                }
            }
            Datagram::MediaNack {
                track,
                frame,
                missing,
                remaining_ms,
            } => {
                if missing.is_empty() || missing.len() > 64 || remaining_ms > 10_000 {
                    return Err(Error::Protocol("invalid media NACK".into()));
                }
                let mut tx = self.send.state();
                let rtt = Duration::from_micros(tx.timing.stats().rtt_us.unwrap_or(40_000));
                if Duration::from_millis(remaining_ms) > rtt + Duration::from_millis(5)
                    && let Some(cached) = tx.media_cache.iter().find(|f| {
                        f.header.track == track
                            && f.header.frame == frame
                            && f.created.elapsed()
                                < crate::scheduling::policy(f.header.track, tx.send_ttl).timeout
                    })
                {
                    let header = cached.header;
                    let count = (cached.prefix_len + cached.payload.len()).div_ceil(CHUNK);
                    if missing.iter().any(|&index| index as usize >= count) {
                        return Err(Error::Protocol("media NACK index out of bounds".into()));
                    }
                    for index in missing {
                        tx.media_queue.repair(crate::scheduling::Repair {
                            header,
                            index,
                            deadline: Instant::now()
                                + Duration::from_millis(remaining_ms).saturating_sub(rtt),
                        });
                    }
                }
            }
            Datagram::CongestionProbe { data } => {
                if data.len() > CHUNK {
                    return Err(Error::Protocol("oversized congestion probe".into()));
                }
                self.send
                    .state()
                    .received_media
                    .record(sequence, received_us);
            }
            Datagram::MediaAck {
                ranges,
                delay_us,
                arrivals,
            } => {
                let mut tx = self.send.state();
                if ranges.last().is_some_and(|range| range.last >= tx.counter) {
                    return Err(Error::Protocol("acknowledges unsent media".into()));
                }
                let now = tx.timing.now();
                let rtt = tx
                    .gcc
                    .as_ref()
                    .map_or(20_000, |c| c.stats().smoothed_rtt_us);
                if arrivals.windows(2).any(|w| w[0].sequence >= w[1].sequence)
                    || arrivals.iter().any(|a| {
                        a.received_us > i64::MAX as u64
                            || !ranges
                                .iter()
                                .any(|r| (r.first..=r.last).contains(&a.sequence))
                    })
                {
                    return Err(Error::Protocol("invalid GCC arrival feedback".into()));
                }
                if let Some(delivery) = tx
                    .flight
                    .ack_with_arrivals(&ranges, delay_us, now, rtt, &arrivals)
                {
                    let outstanding = tx.flight.bytes;
                    if let Some(gcc) = &mut tx.gcc {
                        gcc.feedback(&delivery, now, outstanding);
                    }
                } else {
                    return Err(Error::Protocol("invalid media ACK ranges".into()));
                }
            }
            Datagram::ProtectedMedia {
                track,
                frame,
                index,
                total,
                group,
                parity,
                parity_shards,
                data,
            } => {
                if let Some(expected) = self.receive_fec {
                    let selected = expected.shards();
                    if !((group == 0 && parity_shards == 0 && !parity)
                        || (selected.0 != 0
                            && group == selected.0
                            && (1..=selected.1).contains(&parity_shards)))
                    {
                        return Err(Error::Protocol(
                            "media FEC differs from negotiated policy".into(),
                        ));
                    }
                }
                self.recovery.receive(
                    crate::recovery::Header {
                        track,
                        frame,
                        total,
                        group,
                        parity_shards,
                    },
                    index,
                    parity,
                    data,
                    Instant::now(),
                    self.memory_used + self.queued_bytes,
                )?;
                if !parity {
                    self.stats.received_media_fragments += 1;
                    self.stats.received_media_fragment_bytes += data.len() as u64;
                }
                self.send
                    .state()
                    .received_media
                    .record(sequence, received_us);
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
                || self.memory_used + self.queued_bytes + self.recovery.bytes + total > MEMORY_LIMIT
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
        if !frame.present.contains(index as usize) {
            let offset = index as usize * CHUNK;
            frame.data[offset..offset + data.len()].copy_from_slice(data);
            frame.present.insert(index as usize);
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
mod tests;
