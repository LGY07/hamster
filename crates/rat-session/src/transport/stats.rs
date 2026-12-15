//! Transport counters and peer feedback snapshots.
use super::TimingStats;
use crate::congestion::CdgStats;

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub reliable_in_flight_bytes: u64,
    pub acknowledged_reliable_datagrams: u64,
    pub lost_reliable_datagrams: u64,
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
    pub fec_recovered_fragments: u64,
    pub received_fec_datagrams: u64,
    pub sent_fec_datagrams: u64,
    pub video_discontinuities: u64,
    pub late_media_fragments: u64,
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
