//! Credentials and authorization configured before binding a listener.
use super::*;
use crate::security::{SessionKeys, TokenId};

/// One public identifier, secret backend and permission ceiling.
pub struct Token<S> {
    pub id: TokenId,
    pub security: S,
    pub permissions: Permissions,
}
impl<S> Token<S> {
    pub fn new(id: TokenId, security: S, permissions: Permissions) -> Self {
        Self {
            id,
            security,
            permissions,
        }
    }
}
/// Controller credential. The secret is never serialized.
pub struct Credential<S> {
    id: TokenId,
    security: S,
}
impl<S> Credential<S> {
    pub fn new(id: TokenId, security: S) -> Self {
        Self { id, security }
    }
}
impl<S: Security> Security for Credential<S> {
    type Cipher = S::Cipher;
    const MODE: crate::config::Encryption = S::MODE;
    const WIRE_TAG: u8 = S::WIRE_TAG;
    const MDNS_VALUE: &'static str = S::MDNS_VALUE;
    fn supports(mode: crate::config::Encryption) -> bool {
        S::supports(mode)
    }
    fn token_id(&self) -> TokenId {
        self.id
    }
    fn derive(&self, client: [u8; 32], server: [u8; 32]) -> Result<SessionKeys<Self::Cipher>> {
        self.derive_for_token(self.id, S::MODE, client, server)
    }
    fn derive_for(
        &self,
        mode: crate::config::Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        self.derive_for_token(self.token_id(), mode, client, server)
    }
    fn derive_for_token(
        &self,
        token: TokenId,
        mode: crate::config::Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        if token != self.id {
            return Err(Error::Authentication);
        }
        self.security.derive_for_token(token, mode, client, server)
    }
}
/// Immutable listener credential registry. No per-packet lookup or locking.
pub struct Tokens<S> {
    entries: Vec<Token<S>>,
}
impl<S> Tokens<S> {
    pub(super) fn new(entries: Vec<Token<S>>) -> Result<Self> {
        if entries.is_empty() || entries.len() > 1024 {
            return Err(Error::Config("token count must be 1..1024".into()));
        }
        for (i, token) in entries.iter().enumerate() {
            if entries[..i].iter().any(|entry| entry.id == token.id) {
                return Err(Error::Config("duplicate token identifier".into()));
            }
        }
        Ok(Self { entries })
    }
    pub(super) fn policies(&self) -> Vec<(TokenId, Permissions)> {
        self.entries.iter().map(|t| (t.id, t.permissions)).collect()
    }
}
impl<S: Security> Security for Tokens<S> {
    type Cipher = S::Cipher;
    const MODE: crate::config::Encryption = S::MODE;
    const WIRE_TAG: u8 = S::WIRE_TAG;
    const MDNS_VALUE: &'static str = S::MDNS_VALUE;
    fn supports(mode: crate::config::Encryption) -> bool {
        S::supports(mode)
    }
    fn accepts_token(&self, token: TokenId) -> bool {
        self.entries.iter().any(|entry| entry.id == token)
    }
    fn derive(&self, client: [u8; 32], server: [u8; 32]) -> Result<SessionKeys<Self::Cipher>> {
        self.derive_for_token([0; 16], S::MODE, client, server)
    }
    fn derive_for_token(
        &self,
        token: TokenId,
        mode: crate::config::Encryption,
        client: [u8; 32],
        server: [u8; 32],
    ) -> Result<SessionKeys<Self::Cipher>> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == token)
            .ok_or(Error::Authentication)?;
        entry.security.derive_for_token(token, mode, client, server)
    }
}
pub(super) fn scoped_permissions(
    input: Permissions,
    policies: &[(TokenId, Permissions)],
    token: TokenId,
) -> Result<Permissions> {
    if policies.is_empty() {
        return Ok(input);
    }
    let (_, permissions) = policies
        .iter()
        .find(|(id, _)| *id == token)
        .ok_or(Error::Authentication)?;
    Ok(input.intersect(*permissions))
}
pub(super) fn scoped_capabilities(
    mut capabilities: Capabilities,
    policies: &[(TokenId, Permissions)],
    token: TokenId,
) -> Result<Capabilities> {
    capabilities.input = scoped_permissions(capabilities.input, policies, token)?;
    Ok(capabilities)
}
