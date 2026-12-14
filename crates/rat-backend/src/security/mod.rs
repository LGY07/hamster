//! Compile-time security providers. Configuration selects a provider at the application boundary.
mod chacha20;
mod psk;
pub use psk::Psk;

pub use chacha20::{Chacha20Cipher, Chacha20Psk};

use crate::{Error, Result};
use hkdf::Hkdf;
pub use rat_core::security::*;
use sha2::Sha256;
use zeroize::Zeroizing;

fn derive_material(
    psk: &[u8; 32],
    client: [u8; 32],
    server: [u8; 32],
    mode: u8,
    token: TokenId,
) -> Result<Zeroizing<[u8; 80]>> {
    let mut salt = [0; 64];
    salt[..32].copy_from_slice(&client);
    salt[32..].copy_from_slice(&server);
    let mut material = Zeroizing::new([0; 80]);
    Hkdf::<Sha256>::new(Some(&salt), psk)
        .expand_multi_info(
            &[
                b"rat-stream/udp/v1/session-and-direction-keys",
                &[mode],
                &token,
            ],
            &mut *material,
        )
        .map_err(|_| Error::Authentication)?;
    Ok(material)
}
