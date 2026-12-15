//! Bounded Postcard encoding and authenticated datagram layouts.
//! Enum order and field order are part of the wire contract.
use crate::{Error, Result, protocol::MAX_FRAME};
use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};

// Bound serialization while writing, before a large value can allocate past the frame budget.
pub(super) struct FrameBuffer(pub(super) BytesMut);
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
        capabilities.transport,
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
/// Separate ordered message spaces; both use the same packet budget and pacer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ReliableChannel {
    Control,
    Usb,
}
impl ReliableChannel {
    pub(super) fn index(self) -> usize {
        match self {
            Self::Control => 0,
            Self::Usb => 1,
        }
    }
    pub(super) fn for_class(class: usize) -> Self {
        if class == 2 { Self::Usb } else { Self::Control }
    }
}
#[derive(Serialize, Deserialize)]
pub(crate) enum Datagram<'a> {
    Reliable {
        channel: ReliableChannel,
        id: u64,
        #[serde(borrow)]
        data: &'a [u8],
    },
    Ack {
        channel: ReliableChannel,
        id: u64,
    },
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
        #[serde(deserialize_with = "crate::flight::deserialize_ranges")]
        ranges: crate::flight::AckRanges,
        delay_us: u64,
        #[serde(deserialize_with = "crate::flight::deserialize_arrivals")]
        arrivals: crate::flight::Arrivals,
    },
    ProtectedMedia {
        track: crate::protocol::Track,
        frame: u64,
        index: u32,
        total: u32,
        group: u8,
        parity: bool,
        parity_shards: u8,
        #[serde(borrow)]
        data: &'a [u8],
    },
    MediaNack {
        track: crate::protocol::Track,
        frame: u64,
        missing: Vec<u32>,
        remaining_ms: u64,
    },
    CongestionProbe {
        #[serde(borrow)]
        data: &'a [u8],
    },
}
