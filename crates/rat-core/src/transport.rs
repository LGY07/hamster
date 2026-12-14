//! Session transport policy; controller selects each direction, host validates limits.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
/// Validated sender tuning selected for this session.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CdgParameters {
    pub initial_rtt_ms: u64,
    pub initial_window_packets: u32,
    pub delay_gradient_ms: u32,
    pub delay_backoff_interval_ms: u64,
    pub delay_probability_factor: f64,
    pub delay_backoff_multiplier: f64,
    pub loss_backoff_multiplier: f64,
    pub rtt_smoothing_ms: u64,
    pub bandwidth_probe: bool,
    pub probe_queue_budget_ms: u32,
    pub probe_interval_ms: u64,
}
impl Default for CdgParameters {
    fn default() -> Self {
        Self {
            initial_rtt_ms: 20,
            initial_window_packets: 10,
            delay_gradient_ms: 2,
            delay_backoff_interval_ms: 500,
            delay_probability_factor: 18.0,
            delay_backoff_multiplier: core::f64::consts::FRAC_1_SQRT_2,
            loss_backoff_multiplier: 0.5,
            rtt_smoothing_ms: 100,
            bandwidth_probe: true,
            probe_queue_budget_ms: 5,
            probe_interval_ms: 1000,
        }
    }
}
impl CdgParameters {
    pub fn validate(&self) -> Result<()> {
        if !(1..=5000).contains(&self.initial_rtt_ms)
            || !(2..=8192).contains(&self.initial_window_packets)
            || !(1..=1000).contains(&self.delay_gradient_ms)
            || !(1..=60000).contains(&self.delay_backoff_interval_ms)
            || !self.delay_probability_factor.is_finite()
            || !(0.001..=1000.0).contains(&self.delay_probability_factor)
            || !self.delay_backoff_multiplier.is_finite()
            || !(0.01..1.0).contains(&self.delay_backoff_multiplier)
            || !self.loss_backoff_multiplier.is_finite()
            || !(0.01..1.0).contains(&self.loss_backoff_multiplier)
            || !(1..=60000).contains(&self.rtt_smoothing_ms)
            || !(1..=20).contains(&self.probe_queue_budget_ms)
            || !(200..=60000).contains(&self.probe_interval_ms)
        {
            return Err(Error::Config("invalid CDG parameters".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CongestionAlgorithm {
    Off,
    #[default]
    Cdg,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FecConfig {
    #[default]
    Off,
    Rs {
        data_shards: u8,
        parity_shards: u8,
    },
}
impl FecConfig {
    pub fn validate(self) -> Result<()> {
        match self {
            Self::Off => Ok(()),
            Self::Rs {
                data_shards: 4..=32,
                parity_shards: 1..=8,
            } => Ok(()),
            _ => Err(Error::Config(
                "RS requires 4..32 data and 1..8 parity shards".into(),
            )),
        }
    }
    pub fn shards(self) -> (u8, u8) {
        match self {
            Self::Off => (0, 0),
            Self::Rs {
                data_shards,
                parity_shards,
            } => (data_shards, parity_shards),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DirectionConfig {
    /// Receiver's local assembly deadline for this direction.
    pub reassembly_timeout_ms: u64,
    pub congestion: CongestionAlgorithm,
    pub fec: FecConfig,
    pub cdg: CdgParameters,
}
impl Default for DirectionConfig {
    fn default() -> Self {
        Self {
            reassembly_timeout_ms: 150,
            congestion: CongestionAlgorithm::Cdg,
            fec: FecConfig::Off,
            cdg: CdgParameters::default(),
        }
    }
}
impl DirectionConfig {
    pub fn validate(&self) -> Result<()> {
        if !(1..=10000).contains(&self.reassembly_timeout_ms) {
            return Err(Error::Config(
                "reassembly timeout must be 1..10000 ms".into(),
            ));
        }
        self.fec.validate()?;
        self.cdg.validate()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransportConfig {
    pub downlink: DirectionConfig,
    pub uplink: DirectionConfig,
}
impl Default for TransportConfig {
    fn default() -> Self {
        Self {
            downlink: DirectionConfig::default(),
            uplink: DirectionConfig {
                congestion: CongestionAlgorithm::Off,
                ..DirectionConfig::default()
            },
        }
    }
}
impl TransportConfig {
    pub fn validate(&self) -> Result<()> {
        self.downlink.validate()?;
        self.uplink.validate()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransportCapabilities {
    pub cdg: bool,
    pub rs: bool,
    pub max_data_shards: u8,
    pub max_parity_shards: u8,
}
impl Default for TransportCapabilities {
    fn default() -> Self {
        Self {
            cdg: true,
            rs: true,
            max_data_shards: 32,
            max_parity_shards: 8,
        }
    }
}
impl TransportCapabilities {
    pub fn validate(&self) -> Result<()> {
        if self.rs
            && (!(4..=32).contains(&self.max_data_shards)
                || !(1..=8).contains(&self.max_parity_shards))
        {
            return Err(Error::Config("invalid RS capability limits".into()));
        }
        Ok(())
    }
    pub fn select(&self, config: &TransportConfig) -> Result<()> {
        self.validate()?;
        config.validate()?;
        for d in [config.downlink, config.uplink] {
            if d.congestion == CongestionAlgorithm::Cdg && !self.cdg {
                return Err(Error::Unsupported("CDG unavailable".into()));
            }
            if let FecConfig::Rs {
                data_shards,
                parity_shards,
            } = d.fec
                && (!self.rs
                    || data_shards > self.max_data_shards
                    || parity_shards > self.max_parity_shards)
            {
                return Err(Error::Unsupported("RS parameters unavailable".into()));
            }
        }
        Ok(())
    }
}
