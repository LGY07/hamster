//! Product identity for the discovery implementation owned by rat-session.
use crate::{Error, Result};
use rat_core::security::Security;
use rat_session::discovery::Publication;
use std::{net::SocketAddr, time::Duration};

pub(crate) fn publish<S: Security>(name: &str, address: SocketAddr) -> Result<Publication> {
    let mut identity = [0_u8; 8];
    getrandom::fill(&mut identity).map_err(|error| Error::Discovery(error.to_string()))?;
    let hostname = format!("hamster-wheel-{:016x}.local.", u64::from_be_bytes(identity));
    rat_session::discovery::publish::<S>(name, &hostname, address, Duration::from_secs(5))
}
