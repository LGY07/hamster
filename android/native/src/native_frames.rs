//! Owned native packets crossing Kotlin queues as opaque, single-use tokens.
use rat_core::{Error, Result, protocol::MediaPacket};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};
const PER_OWNER: usize = 8; // Three queued, one decoding, plus callback/transition headroom.
#[derive(Default)]
struct Packets {
    next: i64,
    packets: HashMap<i64, (i64, MediaPacket)>,
}
impl Packets {
    fn insert(&mut self, owner: i64, packet: MediaPacket) -> Result<i64> {
        if self.packets.values().filter(|(id, _)| *id == owner).count() >= PER_OWNER {
            return Err(Error::Backend("native video queue full".into()));
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| Error::Backend("native video token exhausted".into()))?;
        self.packets.insert(self.next, (owner, packet));
        Ok(self.next)
    }
    fn take(&mut self, token: i64) -> Option<MediaPacket> {
        self.packets.remove(&token).map(|(_, packet)| packet)
    }
}
fn packets() -> &'static Mutex<Packets> {
    static PACKETS: OnceLock<Mutex<Packets>> = OnceLock::new();
    PACKETS.get_or_init(Mutex::default)
}
pub(crate) fn retain(owner: i64, packet: &MediaPacket) -> Result<i64> {
    // MediaPacket::clone shares Bytes, without copying the encoded payload.
    packets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(owner, packet.clone())
}
pub(crate) fn take(token: i64) -> Result<MediaPacket> {
    packets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(token)
        .ok_or_else(|| Error::Backend("native video packet missing".into()))
}
pub(crate) fn release(token: i64) {
    let removed = packets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(token);
    drop(removed); // Free payload outside the registry lock.
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_releaseVideoPacket(
    _: jni::EnvUnowned,
    _: jni::objects::JClass,
    token: jni::sys::jlong,
) {
    release(token);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_core::protocol::Track;
    fn packet() -> MediaPacket {
        MediaPacket {
            track: Track::Video,
            timestamp_us: 7,
            keyframe: true,
            data: vec![42; 100].into(),
        }
    }
    #[test]
    fn tokens_share_payload_are_single_use_and_have_per_session_bounds() {
        let mut store = Packets::default();
        let source = packet();
        let token = store.insert(1, source.clone()).unwrap();
        let received = store.take(token).unwrap();
        assert_eq!(source.data.as_ptr(), received.data.as_ptr());
        assert!(store.take(token).is_none());
        let mut tokens = Vec::new();
        for _ in 0..PER_OWNER {
            tokens.push(store.insert(1, packet()).unwrap());
        }
        assert!(store.insert(1, packet()).is_err());
        let other = store.insert(2, packet()).unwrap();
        for token in tokens {
            assert!(store.take(token).is_some());
        }
        assert!(store.take(other).is_some());
        assert!(store.packets.is_empty());
        assert!(store.insert(1, packet()).is_ok());
    }
}
