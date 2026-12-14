use super::SERVICE_TYPE;
use crate::{Error, Result};
use crate::{protocol::VERSION, security::Security};
use mdns_sd::{DaemonEvent, IfKind, ServiceDaemon, ServiceInfo};
use std::{
    net::SocketAddr,
    time::{Duration, Instant},
};

/// Own the daemon until the listening endpoint and its session are dropped.
pub struct Publication(ServiceDaemon);

impl Drop for Publication {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

pub(super) fn service_info<S: Security>(
    name: &str,
    hostname: &str,
    address: SocketAddr,
) -> Result<ServiceInfo> {
    if name.is_empty()
        || name.len() > 63
        || name.chars().any(char::is_control)
        || !hostname.ends_with(".local.")
        || address.port() == 0
        || address.ip().is_multicast()
    {
        return Err(Error::Config(
            "invalid mDNS identity, address or port".into(),
        ));
    }
    let properties = [
        ("version", VERSION.to_string()),
        ("authentication", "psk".to_owned()),
        ("encryption", S::MDNS_VALUE.to_owned()),
    ];
    let addresses = if address.ip().is_unspecified() {
        String::new()
    } else {
        address.ip().to_string()
    };
    let mut info = ServiceInfo::new(
        SERVICE_TYPE,
        name,
        hostname,
        addresses.as_str(),
        address.port(),
        &properties[..],
    )
    .map_err(|error| Error::Discovery(error.to_string()))?;
    if address.ip().is_unspecified() {
        info = info.enable_addr_auto();
        info.set_interfaces(vec![if address.is_ipv4() {
            IfKind::IPv4
        } else {
            IfKind::IPv6
        }]);
    } else {
        info.set_interfaces(vec![IfKind::Addr(address.ip())]);
    }
    Ok(info)
}

/// Publish a bound endpoint and wait for a local announcement, on a blocking worker.
/// Unspecified addresses select local interfaces of the same IP family. The returned
/// guard owns the daemon and withdraws the service on drop. Confirmation does not
/// prove that a remote peer received the announcement. No credentials are published.
pub fn publish<S: Security>(
    name: &str,
    hostname: &str,
    address: SocketAddr,
    timeout: Duration,
) -> Result<Publication> {
    let info = service_info::<S>(name, hostname, address)?;
    let daemon = ServiceDaemon::new().map_err(|error| Error::Discovery(error.to_string()))?;
    let publication = Publication(daemon);
    let events = publication
        .0
        .monitor()
        .map_err(|error| Error::Discovery(error.to_string()))?;
    publication
        .0
        .register(info)
        .map_err(|error| Error::Discovery(error.to_string()))?;
    let deadline = Instant::now() + timeout;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|error| {
                Error::Discovery(format!("mDNS announcement not confirmed: {error}"))
            })?;
        match event {
            DaemonEvent::Announce(service, interface) => {
                #[cfg(feature = "tracing")]
                tracing::info!(%service, %interface, port = address.port(), "mDNS service published");
                let _ = (service, interface);
                return Ok(publication);
            }
            DaemonEvent::Error(error) => return Err(Error::Discovery(error.to_string())),
            DaemonEvent::NameChange(change) => {
                #[cfg(feature = "tracing")]
                tracing::info!(original = %change.original, name = %change.new_name, "mDNS name conflict resolved");
                let _ = change;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_backend::security::Psk;

    #[test]
    fn publishes_bound_port_and_public_metadata() {
        let info = service_info::<Psk>("wheel", "test.local.", "192.0.2.1:24800".parse().unwrap())
            .unwrap();
        assert_eq!(info.get_port(), 24800);
        assert_eq!(info.get_property_val_str("authentication"), Some("psk"));
        assert_eq!(
            info.get_property_val_str("encryption"),
            Some(Psk::MDNS_VALUE)
        );
        assert!(
            info.get_addresses_v4()
                .iter()
                .any(|ip| ip.to_string() == "192.0.2.1")
        );
    }
}
