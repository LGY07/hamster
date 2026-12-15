//! System address resolution shared by session clients.
use crate::{Error, Result, io::Timer};
use std::{
    net::{SocketAddr, ToSocketAddrs},
    time::Duration,
};

fn usable(peer: &SocketAddr) -> bool {
    peer.port() != 0 && !peer.ip().is_unspecified() && !peer.ip().is_multicast()
}

/// Resolve an IP literal or DNS name with an explicit numeric port.
/// IPv6 literals must be bracketed. Preserves system order and removes duplicates.
/// Blocking OS resolution uses the shared blocking pool. The caller stops waiting
/// after five seconds; an already running OS lookup may finish in the background.
pub async fn resolve<T: Timer>(endpoint: &str) -> Result<Vec<SocketAddr>> {
    let endpoint = endpoint.trim();
    if let Ok(peer) = endpoint.parse::<SocketAddr>() {
        return if usable(&peer) {
            Ok(vec![peer])
        } else {
            Err(Error::Config("invalid host address or port".into()))
        };
    }
    let (host, port) = endpoint
        .rsplit_once(':')
        .ok_or_else(|| Error::Config("expected hostname:port or [IPv6]:port".into()))?;
    if host.is_empty()
        || host.contains([':', '/', '[', ']'])
        || host.chars().any(char::is_whitespace)
        || port.is_empty()
        || !port.bytes().all(|b| b.is_ascii_digit())
        || port.parse::<u16>().ok().is_none_or(|port| port == 0)
    {
        return Err(Error::Config(
            "expected hostname:port or [IPv6]:port with a nonzero numeric port".into(),
        ));
    }
    let endpoint = endpoint.to_owned();
    let peers = T::timeout(
        Duration::from_secs(5),
        blocking::unblock(move || {
            endpoint
                .to_socket_addrs()
                .map(|peers| peers.collect::<Vec<_>>())
        }),
    )
    .await??;
    let mut result = Vec::new();
    for peer in peers.into_iter().filter(usable) {
        if !result.contains(&peer) {
            result.push(peer);
        }
    }
    if result.is_empty() {
        return Err(Error::Config(
            "hostname resolved to no usable addresses".into(),
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_backend::io::AsyncNetTimer;
    #[test]
    fn literals_and_local_dns() {
        futures_lite::future::block_on(async {
            for endpoint in ["127.0.0.1:24800", "[::1]:24800", " localhost:24800 "] {
                let peers = resolve::<AsyncNetTimer>(endpoint).await.unwrap();
                assert!(!peers.is_empty());
                assert!(
                    peers
                        .iter()
                        .all(|p| p.ip().is_loopback() && p.port() == 24800)
                );
            }
            for endpoint in [
                "bad",
                "localhost:0",
                "localhost:65536",
                "localhost:http",
                "http://localhost:80",
                "::1:80",
                "0.0.0.0:1",
                "224.0.0.1:1",
                "[::]:1",
                "[ff02::1]:1",
            ] {
                assert!(
                    resolve::<AsyncNetTimer>(endpoint).await.is_err(),
                    "{endpoint}"
                );
            }
        });
    }
}
