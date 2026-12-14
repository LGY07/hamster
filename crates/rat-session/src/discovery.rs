//! mDNS advertises only endpoint metadata, never keys. Discovery is not authentication.
use crate::{Error, Result, security::Security};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
mod publication;

pub use publication::{Publication, publish};

pub const SERVICE_TYPE: &str = "_ratstream._udp.local.";

pub struct Discovery {
    daemon: ServiceDaemon,
}
pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}
impl Discovery {
    pub fn new() -> Result<Self> {
        Ok(Self {
            daemon: ServiceDaemon::new().map_err(discovery_error)?,
        })
    }
    /// Keep the returned guard alive while listening. port must be the bound UDP listener port.
    pub fn advertise<S: Security>(
        &self,
        name: &str,
        hostname: &str,
        address: IpAddr,
        port: u16,
        _security: &S,
    ) -> Result<Advertisement> {
        if name.is_empty()
            || name.len() > 63
            || name.chars().any(char::is_control)
            || !hostname.ends_with(".local.")
            || port == 0
            || address.is_unspecified()
            || address.is_multicast()
        {
            return Err(Error::Config(
                "invalid mDNS identity, concrete address or port".into(),
            ));
        }
        let info = publication::service_info::<S>(name, hostname, SocketAddr::new(address, port))?;
        let fullname = info.get_fullname().to_owned();
        self.daemon.register(info).map_err(discovery_error)?;
        #[cfg(feature = "tracing")]
        tracing::debug!(%fullname, %address, port, "mDNS advertisement registered");
        Ok(Advertisement {
            daemon: self.daemon.clone(),
            fullname,
        })
    }
    /// Callback receives resolved/removed/service events until it returns false, or timeout.
    pub fn browse(
        &self,
        timeout: Duration,
        mut callback: impl FnMut(ServiceEvent) -> bool,
    ) -> Result<()> {
        #[cfg(feature = "tracing")]
        tracing::debug!(service_type = SERVICE_TYPE, "starting mDNS browse");
        let receiver = self.daemon.browse(SERVICE_TYPE).map_err(discovery_error)?;
        let deadline = std::time::Instant::now() + timeout;
        while let Ok(event) =
            receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
        {
            if !callback(event) || std::time::Instant::now() >= deadline {
                break;
            }
        }
        self.daemon
            .stop_browse(SERVICE_TYPE)
            .map_err(discovery_error)
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}
impl Advertisement {
    pub fn fullname(&self) -> &str {
        &self.fullname
    }
    /// Explicitly await unregistration; guard Drop otherwise initiates best-effort removal.
    pub fn unregister(self) -> Result<()> {
        self.daemon
            .unregister(&self.fullname)
            .map_err(discovery_error)?
            .recv_timeout(Duration::from_secs(2))
            .map_err(discovery_error)?;
        Ok(())
    }
}
impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
    }
}
fn discovery_error(error: impl std::fmt::Display) -> Error {
    #[cfg(feature = "tracing")]
    tracing::warn!(%error, "mDNS operation failed");
    Error::Discovery(error.to_string())
}
