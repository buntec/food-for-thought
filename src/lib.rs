//! Shared configuration, storage, diagnostics and HTTP server for fft.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer};
use thiserror::Error;
use tracing::level_filters::LevelFilter;

/// Read-only. Its files change only through the Nix configuration that puts them there.
pub const NIX_STORE: &str = "/nix/store";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("listener {address}: {reason}")]
    Listener {
        address: std::net::SocketAddr,
        reason: &'static str,
    },
    #[error("tailscale: each login in allow must be a single nonempty ASCII HTTP header value")]
    Allow,
    #[error("cannot locate the {0} directory, specify --{0}-dir")]
    MissingDirectory(&'static str),
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("invalid configuration in {}: {source}", path.display())]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

#[derive(Debug)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    /// Overrides replace the entire application directory. No directories are created.
    pub fn resolve(config: Option<PathBuf>, data: Option<PathBuf>) -> Result<Self, ConfigError> {
        Ok(Self {
            config_dir: config
                .or_else(|| dirs::config_dir().map(|base| base.join("fft")))
                .filter(|path| !path.as_os_str().is_empty())
                .ok_or(ConfigError::MissingDirectory("config"))?,
            data_dir: data
                .or_else(|| dirs::data_local_dir().map(|base| base.join("fft")))
                .filter(|path| !path.as_os_str().is_empty())
                .ok_or(ConfigError::MissingDirectory("data"))?,
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
}

/// Next to the author's other apps, which use 8001, 8004 and 8005.
pub const DEFAULT_PORT: u16 = 8003;

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub port: u16,
    pub listeners: Vec<server::Listener>,
    #[serde(deserialize_with = "parse_level")]
    pub log_level: LevelFilter,
    pub tailscale: tailscale::TailscaleConfig,
    pub network: network::NetworkConfig,
}

fn parse_level<'de, D: Deserializer<'de>>(deserializer: D) -> Result<LevelFilter, D::Error> {
    match String::deserialize(deserializer)?.as_str() {
        "off" => Ok(LevelFilter::OFF),
        "error" => Ok(LevelFilter::ERROR),
        "warn" => Ok(LevelFilter::WARN),
        "info" => Ok(LevelFilter::INFO),
        "debug" => Ok(LevelFilter::DEBUG),
        "trace" => Ok(LevelFilter::TRACE),
        value => Err(serde::de::Error::unknown_variant(
            value,
            &["off", "error", "warn", "info", "debug", "trace"],
        )),
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            listeners: Vec::new(),
            log_level: LevelFilter::INFO,
            tailscale: Default::default(),
            network: Default::default(),
        }
    }
}

impl Config {
    /// Missing files use defaults. Surface all other I/O and parsing errors.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(text) => {
                let config: Self = toml::from_str(&text).map_err(|source| ConfigError::Parse {
                    path: path.to_owned(),
                    source,
                })?;
                for listener in &config.listeners {
                    listener.validate()?;
                }
                if !config
                    .tailscale
                    .allow
                    .iter()
                    .all(|s| server::valid_identity(s))
                {
                    return Err(ConfigError::Allow);
                }
                Ok(config)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(ConfigError::Read {
                path: path.to_owned(),
                source,
            }),
        }
    }
}

/// Call once at server startup. Commands keep stderr for human-readable errors.
pub fn init_server_logging(
    config: &Config,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    use tracing_subscriber::{filter::Targets, layer::SubscriberExt, util::SubscriberInitExt};
    // Detailed logs of libraries contain addresses, headers and pages.
    let filter = Targets::new()
        .with_default(config.log_level.min(LevelFilter::INFO))
        .with_target("fft", config.log_level);
    let output = tracing_subscriber::fmt::layer()
        .json()
        .with_writer(io::stderr);
    tracing_subscriber::registry()
        .with(filter)
        .with(output)
        .try_init()?;
    Ok(())
}

pub mod article;
pub mod feeds;
mod fragment;
pub mod http;
mod icons;
pub mod network;
pub mod plugins;
mod qr;
pub mod retention;
mod scrape;
pub mod search;
pub mod server;
pub mod storage;
pub mod tags;
pub mod tailscale;
