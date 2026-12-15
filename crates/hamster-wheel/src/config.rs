use crate::{Error, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{io, path::Path};
use zeroize::{Zeroize, Zeroizing};

/// Annotated TOML template embedded in the binary; no runtime template file is needed.
pub const EXAMPLE_CONFIG: &str = include_str!("../wheel.example.toml");

pub type DecodedToken = (
    rat_core::security::TokenId,
    Zeroizing<[u8; 32]>,
    rat_core::protocol::Permissions,
);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub token: Vec<TokenConfig>,
    #[serde(default)]
    pub daemon: Daemon,
}

// Deliberately no Debug: credentials and their contents must not appear in diagnostics.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenConfig {
    pub key: String,
    pub permissions: rat_core::protocol::Permissions,
}

impl Drop for TokenConfig {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}
impl TokenConfig {
    pub fn decode_key(&self) -> Result<Zeroizing<[u8; 32]>> {
        let text = self.key.as_str();
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Config(
                "token.key must contain exactly 64 hexadecimal digits".into(),
            ));
        }
        let mut key = Zeroizing::new([0; 32]);
        for (i, byte) in key.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                .map_err(|_| Error::Config("invalid token.key".into()))?;
        }
        Ok(key)
    }
}

/// Render the embedded template with a fresh OS-generated 256-bit key.
pub fn generate_example_config() -> Result<Zeroizing<String>> {
    let mut key = Zeroizing::new([0_u8; 32]);
    getrandom::fill(key.as_mut())
        .map_err(|_| Error::Backend("could not generate configuration key".into()))?;
    let mut hex = Zeroizing::new(String::with_capacity(64));
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in key.iter() {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 15) as usize] as char);
    }
    Ok(Zeroizing::new(
        EXAMPLE_CONFIG.replace("{{KEY}}", hex.as_str()).replace(
            "{{NAME}}",
            &toml::Value::String(generated_name(hostname::get().ok())).to_string(),
        ),
    ))
}

fn generated_name(host: Option<std::ffi::OsString>) -> String {
    host.and_then(|s| s.into_string().ok())
        .filter(|s| !s.is_empty() && s.len() <= 63 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "wheel".into())
}

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Daemon {
    pub name: String,
    pub bind: std::net::SocketAddr,
    pub accept_timeout_secs: u64,
    pub retry_delay_ms: u64,
}
impl Default for Daemon {
    fn default() -> Self {
        Self {
            name: "wheel".into(),
            bind: "0.0.0.0:24800".parse().expect("valid default bind address"),
            accept_timeout_secs: 30,
            retry_delay_ms: 1000,
        }
    }
}

impl Config {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let text =
            Zeroizing::new(std::fs::read_to_string(path).map_err(|error| load_error(path, error))?);
        let config = Self::parse(&text)?;
        config.validate()?;
        Ok(config)
    }

    pub fn parse(text: &str) -> Result<Self> {
        // TOML diagnostics may quote source lines; don't echo configuration contents.
        toml::from_str(text).map_err(|_| {
            Error::Config(
                "invalid wheel TOML: check field names, types and required sections".into(),
            )
        })
    }

    pub fn validate(&self) -> Result<()> {
        rat_core::config::HostConfig {
            name: self.daemon.name.clone(),
            bind: self.daemon.bind,
            permissions: rat_core::protocol::Permissions {
                keyboard: true,
                mouse: true,
                touchpad: true,
                touchscreen: true,
                usb: true,
                microphone: true,
                privacy: true,
            },
        }
        .validate()?;
        if self.token.is_empty() || self.token.len() > 1024 {
            return Err(Error::Config("token count must be 1..1024".into()));
        }
        for (index, token) in self.token.iter().enumerate() {
            let key = token.decode_key()?;
            if self.token[..index].iter().any(|previous| {
                previous
                    .decode_key()
                    .is_ok_and(|previous_key| previous_key == key)
            }) {
                return Err(Error::Config("duplicate token key".into()));
            }
        }
        if !(1..=3600).contains(&self.daemon.accept_timeout_secs)
            || !(10..=60_000).contains(&self.daemon.retry_delay_ms)
        {
            return Err(Error::Config(
                "invalid paths, output or daemon timeouts".into(),
            ));
        }
        Ok(())
    }

    pub fn decoded_tokens(&self) -> Result<Vec<DecodedToken>> {
        self.token
            .iter()
            .map(|token| {
                let key = token.decode_key()?;
                let digest = Sha256::digest(&key[..]);
                let mut id = [0; 16];
                id.copy_from_slice(&digest[..16]);
                Ok((id, key, token.permissions))
            })
            .collect()
    }
}

fn load_error(path: &Path, error: io::Error) -> Error {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let reason = match error.kind() {
        io::ErrorKind::NotFound =>
            "configuration file not found; generate one with `wheel config generate <PATH>`, or select an existing file with `--config <PATH>`".to_owned(),
        io::ErrorKind::PermissionDenied =>
            "permission denied while reading configuration; grant this user read access or select another file with `--config <PATH>`".to_owned(),
        io::ErrorKind::IsADirectory =>
            "configuration path is a directory; --config must name a TOML file".to_owned(),
        io::ErrorKind::InvalidData =>
            "configuration file must contain valid UTF-8 text".to_owned(),
        _ => format!("could not read configuration: {error}"),
    };
    Error::Config(format!("{}: {reason}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Config {
        Config::parse(&generate_example_config().unwrap()).unwrap()
    }
    #[test]
    fn example_is_valid_and_secure() {
        let c = example();
        c.validate().unwrap();
        assert_eq!(c.daemon.name, generated_name(hostname::get().ok()));
        assert_eq!(c.token.len(), 1);
        let permissions = c.token[0].permissions;
        assert!(permissions.keyboard && permissions.mouse && permissions.touchpad);
        assert!(permissions.touchscreen && permissions.usb && permissions.microphone);
        assert!(permissions.privacy);
    }
    #[test]
    fn hostname_falls_back_only_when_unusable() {
        assert_eq!(generated_name(Some("host-01".into())), "host-01");
        for name in ["", "bad\nname", &"x".repeat(64)] {
            assert_eq!(generated_name(Some(name.into())), "wheel");
        }
        assert_eq!(generated_name(None), "wheel");
    }
    #[test]
    fn rejects_host_stream_choices_and_invalid_timeouts() {
        let mut c = example();
        c.daemon.accept_timeout_secs = 0;
        assert!(c.validate().is_err());
        let text = generate_example_config().unwrap();
        for line in [
            "encryption = 'none'",
            "[stream]",
            "[stream]\nreassembly_timeout_ms = 500",
            "[stream.video]\ncodec = 'hevc'",
            "[stream.transport_capabilities]\ngcc = false\nrs = false\nmax_data_shards = 32\nmax_parity_shards = 8",
        ] {
            assert!(Config::parse(&format!("{}\n{}", text.as_str(), line)).is_err());
        }
    }
    #[test]
    fn rejects_typos_without_echoing_source() {
        let error = Config::parse("secret = 'do-not-echo-me'").err().unwrap();
        assert!(!error.to_string().contains("do-not-echo-me"));
        let text = include_str!("../wheel.example.toml")
            .replace("retry_delay_ms = 1000", "retry_delai_ms = 1000");
        assert!(Config::parse(&text).is_err());
    }

    #[test]
    fn tokens_have_independent_permission_policies() {
        let mut config = example();
        let mut second = config.token[0].clone();
        second.key = "11".repeat(32);
        second.permissions.mouse = false;
        config.token.push(second);
        config.validate().unwrap();
        assert!(config.token[0].permissions.mouse);
        assert!(!config.token[1].permissions.mouse);

        config.token[1].key = config.token[0].key.clone();
        assert!(config.validate().is_err());
    }
}

#[cfg(test)]
mod key_tests {
    use super::*;
    #[test]
    fn generated_keys_are_valid_and_independent() {
        let a = generate_example_config().unwrap();
        let b = generate_example_config().unwrap();
        let a = Config::parse(&a).unwrap();
        let b = Config::parse(&b).unwrap();
        a.validate().unwrap();
        b.validate().unwrap();
        assert_ne!(
            *a.token[0].decode_key().unwrap(),
            *b.token[0].decode_key().unwrap()
        );
        assert_ne!(
            a.decoded_tokens().unwrap()[0].0,
            b.decoded_tokens().unwrap()[0].0
        );
    }
    #[test]
    fn invalid_inline_keys_are_rejected_without_echoing_them() {
        let mut config = Config::parse(&generate_example_config().unwrap()).unwrap();
        for key in [
            "",
            "too-short",
            &"g".repeat(64),
            &"a".repeat(63),
            &"a".repeat(65),
        ] {
            config.token[0].key = key.into();
            let error = config.validate().unwrap_err().to_string();
            assert_eq!(
                error,
                "invalid configuration: token.key must contain exactly 64 hexadecimal digits"
            );
        }
    }
    #[test]
    fn missing_config_shows_absolute_path_and_recovery_commands() {
        let path = Path::new("missing-config-parent").join("wheel.toml");
        let error = load_error(&path, io::Error::from(io::ErrorKind::NotFound)).to_string();
        assert!(error.contains(&std::path::absolute(&path).unwrap().display().to_string()));
        assert!(error.contains("configuration file not found"));
        assert!(error.contains("wheel config generate <PATH>"));
        assert!(error.contains("--config <PATH>"));
    }
    #[test]
    fn permission_and_invalid_text_have_specific_diagnostics() {
        let path = Path::new("wheel.toml");
        let permission =
            load_error(path, io::Error::from(io::ErrorKind::PermissionDenied)).to_string();
        assert!(permission.contains("read access"));
        let invalid = load_error(path, io::Error::from(io::ErrorKind::InvalidData)).to_string();
        assert!(invalid.contains("UTF-8"));
        assert!(!invalid.contains("generate"));
    }
}
