use super::{Chacha20Cipher, Chacha20Psk, Security, SessionKeys};
use crate::{Result, config::Encryption};

/// Host PSK credentials. Packet encryption remains selected through Security.
pub struct Psk(Chacha20Psk);
impl Psk {
    pub fn new(key: [u8; 32]) -> Self {
        Self(Chacha20Psk::new(key))
    }
}
impl std::fmt::Debug for Psk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Psk").finish_non_exhaustive()
    }
}
impl Security for Psk {
    type Cipher = Chacha20Cipher;
    const MODE: Encryption = Encryption::Chacha20Poly1305;
    const WIRE_TAG: u8 = 1;
    const MDNS_VALUE: &'static str = "chacha20_poly1305";
    fn derive_for_token(
        &self,
        token: super::TokenId,
        mode: Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        self.0.derive_for_token(token, mode, client, server)
    }
    fn derive(&self, client: [u8; 32], server: [u8; 32]) -> Result<SessionKeys<Self::Cipher>> {
        self.0.derive(client, server)
    }
}
