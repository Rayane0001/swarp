//! Configuration: embedded defaults ← user file ← project `relay.toml`, merged key by key.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULTS: &str = include_str!("../defaults/config.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Agy,
    Fake,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCfg {
    pub id: String,
    pub provider: Provider,
    /// May contain `{effort}`, replaced by `medium` or `high`.
    pub model: String,
    pub tier: u8,
    pub family: String,
    pub pool: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub models: Vec<ModelCfg>,
    pub min_left: f64,
    pub host_reserve: f64,
    pub max_attempts: u32,
    pub parallel: usize,
    pub worker_timeout_s: u64,
    pub gate_timeout_s: u64,
    pub gates: Vec<String>,
    pub test_globs: Vec<String>,
    pub protected_globs: Vec<String>,
    pub dependency_files: Vec<String>,
    pub env_allow: Vec<String>,
    #[serde(default)]
    pub fake_command: Option<String>,
}

/// `$XDG_CONFIG_HOME/relay/config.toml` (or the platform equivalent).
pub fn user_file() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("relay").join("config.toml"))
}

fn read_table(path: &Path) -> Result<Option<toml::Table>> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok(Some(s.parse().with_context(|| format!("invalid TOML in {}", path.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// defaults ← user config ← `<repo>/relay.toml`.
pub fn load(repo: &Path) -> Result<Config> {
    let mut table: toml::Table = DEFAULTS.parse().context("embedded defaults")?;
    let layers = [user_file(), Some(repo.join("relay.toml"))];
    for path in layers.iter().flatten() {
        if let Some(layer) = read_table(path)? {
            table.extend(layer);
        }
    }
    let cfg: Config = toml::Value::Table(table).try_into().context("invalid relay configuration")?;
    anyhow::ensure!(!cfg.models.is_empty(), "configuration has no models");
    Ok(cfg)
}
