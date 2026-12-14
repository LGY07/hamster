//! ChaCha20-Poly1305 packet protection with a pre-shared key.
use super::{PacketCipher, Security, SessionKeys, derive_material};
use crate::{Error, Result, config::Encryption};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit, Nonce, Tag, aead::AeadInOut};
use std::fmt;
use zeroize::Zeroize;

/// Random 256-bit shared secret, not a password. Not Clone/Serialize; Debug redacts the key.
pub struct Chacha20Psk {
    key: [u8; 32],
}
impl Chacha20Psk {
    pub fn new(key: [u8; 32]) -> Self {
        Self { key }
    }
}
impl fmt::Debug for Chacha20Psk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chacha20Psk").finish_non_exhaustive()
    }
}
impl Drop for Chacha20Psk {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}
pub struct Chacha20Cipher(ChaCha20Poly1305);
impl PacketCipher for Chacha20Cipher {
    const TAG_LEN: usize = 16;
    fn seal(&self, sequence: u64, packet: &mut [u8], header_len: usize) -> Result<()> {
        let length = packet
            .len()
            .checked_sub(Self::TAG_LEN)
            .filter(|n| *n >= header_len)
            .ok_or(Error::Authentication)?;
        let (message, output_tag) = packet.split_at_mut(length);
        let (header, payload) = message.split_at_mut(header_len);
        let tag = self
            .0
            .encrypt_inout_detached(&Nonce::from(nonce(sequence)), header, payload.into())
            .map_err(|_| Error::Authentication)?;
        output_tag.copy_from_slice(&tag);
        Ok(())
    }
    fn open(&self, sequence: u64, packet: &mut [u8], header_len: usize) -> Result<usize> {
        let length = packet
            .len()
            .checked_sub(16)
            .filter(|n| *n >= header_len)
            .ok_or(Error::Authentication)?;
        let (message, tag) = packet.split_at_mut(length);
        let tag = Tag::try_from(&*tag).map_err(|_| Error::Authentication)?;
        let (header, payload) = message.split_at_mut(header_len);
        self.0
            .decrypt_inout_detached(&Nonce::from(nonce(sequence)), header, payload.into(), &tag)
            .map_err(|_| Error::Authentication)?;
        Ok(length)
    }
}
impl Security for Chacha20Psk {
    type Cipher = Chacha20Cipher;
    const MODE: Encryption = Encryption::Chacha20Poly1305;
    const WIRE_TAG: u8 = 1;
    const MDNS_VALUE: &'static str = "chacha20_poly1305";
    fn derive(&self, client: [u8; 32], server: [u8; 32]) -> Result<SessionKeys<Self::Cipher>> {
        self.derive_for_token([0; 16], Self::MODE, client, server)
    }
    fn derive_for_token(
        &self,
        token: super::TokenId,
        mode: Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        if !Self::supports(mode) {
            return Err(Error::Authentication);
        }
        let material = derive_material(&self.key, client, server, mode.wire_tag(), token)?;
        let mut session_id = [0; 16];
        session_id.copy_from_slice(&material[..16]);
        Ok(SessionKeys {
            session_id,
            client_to_server: Chacha20Cipher(
                ChaCha20Poly1305::new_from_slice(&material[16..48]).expect("32-byte key"),
            ),
            server_to_client: Chacha20Cipher(
                ChaCha20Poly1305::new_from_slice(&material[48..80]).expect("32-byte key"),
            ),
        })
    }
}

fn nonce(sequence: u64) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[4..].copy_from_slice(&sequence.to_be_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_identity_is_bound_to_keys_and_session_id() {
        let psk = Chacha20Psk::new([7; 32]);
        let a = psk
            .derive_for_token([1; 16], Encryption::Chacha20Poly1305, [1; 32], [2; 32])
            .unwrap();
        let b = psk
            .derive_for_token([2; 16], Encryption::Chacha20Poly1305, [1; 32], [2; 32])
            .unwrap();
        assert_ne!(a.session_id, b.session_id);
        let mut packet = [0; 20];
        a.client_to_server.seal(0, &mut packet, 0).unwrap();
        assert!(b.client_to_server.open(0, &mut packet, 0).is_err());
    }
    #[test]
    fn cipher_uses_fixed_caller_storage_and_validates_tag_space() {
        let keys = Chacha20Psk::new([7; 32]).derive([1; 32], [2; 32]).unwrap();
        let cipher = keys.client_to_server;
        let mut packet = [0u8; 3 + 4 + Chacha20Cipher::TAG_LEN];
        packet[..7].copy_from_slice(b"hdrdata");
        let pointer = packet.as_ptr();
        cipher.seal(42, &mut packet, 3).unwrap();
        assert_eq!(&packet[..3], b"hdr");
        assert_ne!(&packet[3..7], b"data");
        assert_eq!(cipher.open(42, &mut packet, 3).unwrap(), 7);
        assert_eq!(&packet[..7], b"hdrdata");
        assert_eq!(packet.as_ptr(), pointer);
        assert!(matches!(
            cipher.seal(43, &mut [0; 15], 0),
            Err(Error::Authentication)
        ));
        assert!(matches!(
            cipher.seal(43, &mut [0; 16], 1),
            Err(Error::Authentication)
        ));
    }
}
