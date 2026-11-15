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
    pub agy_daily_cap: u64,
    pub wake_jitter_s: u64,
    pub worker_timeout_s: u64,
    pub gate_timeout_s: u64,
    pub gates: Vec<String>,
    pub test_globs: Vec<String>,
    pub protected_globs: Vec<String>,
    pub dependency_files: Vec<String>,
    pub env_allow: Vec<String>,
    pub agy_allowed_requests: Vec<String>,
    pub agy_passthrough_hosts: Vec<String>,
    #[serde(default)]
    pub fake_command: Option<String>,
    #[serde(default)]
    pub agy_state_dir: Option<PathBuf>,
}

impl Config {
    /// Returns the Antigravity state directory (`agy_state_dir`, defaulting to `~/.gemini/antigravity-cli`).
    pub fn agy_state_dir(&self) -> Option<PathBuf> {
        match &self.agy_state_dir {
            Some(p) if !p.as_os_str().is_empty() => {
                if let Some(s) = p.to_str()
                    && let Some(rest) = s.strip_prefix("~/")
                {
                    return dirs::home_dir().map(|h| h.join(rest));
                }
                if p == Path::new("~") {
                    return dirs::home_dir();
                }
                Some(p.clone())
            }
            _ => dirs::home_dir().map(|h| h.join(".gemini").join("antigravity-cli")),
        }
    }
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

/// Keys a repository's own `relay.toml` may not set: they decide what workers can reach.
const USER_ONLY: [&str; 5] = ["fake_command", "env_allow", "agy_state_dir", "agy_allowed_requests", "agy_passthrough_hosts"];

/// defaults ← user config ← `<repo>/relay.toml`. The project layer cannot set [`USER_ONLY`] keys and
/// can only add to `protected_globs`.
pub fn load(repo: &Path) -> Result<Config> {
    let mut table: toml::Table = DEFAULTS.parse().context("embedded defaults")?;
    if let Some(path) = user_file()
        && let Some(layer) = read_table(&path)?
    {
        table.extend(layer);
    }
    if let Some(mut layer) = read_table(&repo.join("relay.toml"))? {
        for k in USER_ONLY {
            layer.remove(k);
        }
        if let Some(toml::Value::Array(extra)) = layer.remove("protected_globs")
            && let Some(toml::Value::Array(base)) = table.get_mut("protected_globs")
        {
            base.extend(extra.into_iter().filter(|g| !base.contains(g)).collect::<Vec<_>>());
        }
        table.extend(layer);
    }
    let cfg: Config = toml::Value::Table(table).try_into().context("invalid relay configuration")?;
    anyhow::ensure!(!cfg.models.is_empty(), "configuration has no models");
    Ok(cfg)
}
