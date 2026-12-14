//! Packet protection and key derivation contracts.
use crate::{Error, Result, config::Encryption};
/// Public credential selector; never a secret.
pub type TokenId = [u8; 16];

/// Per-direction packet protection, statically selected by Security::Cipher.
pub trait PacketCipher: Send {
    /// Bytes reserved at the end of each sealed packet for authentication.
    const TAG_LEN: usize;
    /// Protect the payload after header_len in place. The caller reserves TAG_LEN
    /// bytes at the end of packet; the cipher writes its tag into that suffix.
    /// The header remains plaintext and is authenticated as associated data.
    fn seal(&self, sequence: u64, packet: &mut [u8], header_len: usize) -> Result<()>;
    /// Authenticate and decrypt in place; return the packet length excluding its tag.
    /// On failure the caller must discard the packet contents.
    fn open(&self, sequence: u64, packet: &mut [u8], header_len: usize) -> Result<usize>;
}
pub struct SessionKeys<C: PacketCipher> {
    pub session_id: [u8; 16],
    pub client_to_server: C,
    pub server_to_client: C,
}
/// All modes require authenticated packets and fresh, direction-separated keys.
/// Bind both handshake nonces and the chosen mode into key derivation.
pub trait Security: Send + Sync {
    type Cipher: PacketCipher;
    const MODE: Encryption;
    const WIRE_TAG: u8;
    const MDNS_VALUE: &'static str;
    /// Credential selected by an initiating connection. Zero is the default credential.
    fn token_id(&self) -> TokenId {
        [0; 16]
    }
    /// Check the public selector before deriving keys or reserving peer state.
    fn accepts_token(&self, token: TokenId) -> bool {
        token == self.token_id()
    }
    /// Derive keys bound to the credential identifier. Non-default identifiers require support.
    fn derive_for_token(
        &self,
        token: TokenId,
        mode: Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        if token != [0; 16] {
            return Err(Error::Authentication);
        }
        self.derive_for(mode, client, server)
    }
    fn supports(mode: Encryption) -> bool {
        mode == Self::MODE
    }
    fn derive_for(
        &self,
        mode: Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        if !Self::supports(mode) {
            return Err(Error::Unsupported("encryption backend unavailable".into()));
        }
        self.derive(client, server)
    }
    fn derive(
        &self,
        client_nonce: [u8; 32],
        server_nonce: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>>;
}
