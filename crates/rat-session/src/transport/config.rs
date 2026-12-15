//! Local compatibility configuration; negotiated direction policies take precedence.
use super::{SendAccess, Transport};
use crate::{Error, Result, io::UdpSocket, security::Security};

/// Local sender and receiver policy. Omitted fields preserve LAN defaults.
#[derive(Debug, Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamConfig {
    pub reassembly_timeout_ms: u64,
    /// Legacy local sender group; zero disables FEC. Prefer transport_config.
    pub fec_group_size: u8,
    pub fec_parity_shards: u8,
    pub transport: crate::protocol::TransportConfig,
    pub transport_capabilities: crate::protocol::TransportCapabilities,
    pub cdg: crate::congestion::CdgParameters,
}
impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            reassembly_timeout_ms: 150,
            fec_group_size: 0,
            fec_parity_shards: 2,
            transport: Default::default(),
            transport_capabilities: Default::default(),
            cdg: Default::default(),
        }
    }
}
impl StreamConfig {
    pub fn validate(&self) -> Result<()> {
        if !(1..=10000).contains(&self.reassembly_timeout_ms) {
            return Err(Error::Config(
                "reassembly timeout must be 1..10000 ms".into(),
            ));
        }
        if self.fec_group_size != 0 && !(4..=32).contains(&self.fec_group_size) {
            return Err(Error::Config("FEC group size must be 0 or 4..32".into()));
        }
        if !(1..=8).contains(&self.fec_parity_shards) {
            return Err(Error::Config("RS parity must be 1..8".into()));
        }
        self.transport_capabilities.validate()?;
        self.transport.validate()?;
        self.cdg.validate()
    }
    pub(crate) fn apply<S: Security, U: UdpSocket, T: SendAccess<S::Cipher>>(
        &self,
        transport: &mut Transport<S, U, T>,
    ) {
        transport.stream = *self;
        transport.send.state().cdg_parameters = self.cdg;
        transport.send.state().fec_group_size = self.fec_group_size;
        transport.send.state().fec_parity_shards = self.fec_parity_shards;
    }
}
