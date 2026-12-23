// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Configuration: embedded defaults ← user file ← project `swarp.toml`, merged key by key.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const DEFAULTS: &str = include_str!("../defaults/config.toml");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Claude,
    Agy,
    Codex,
    Fake,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelCfg {
    pub id: String,
    pub provider: Provider,
    /// May contain `{effort}`, replaced by `medium` or `high`.
    pub model: String,
    pub pool: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub models: Vec<ModelCfg>,
    pub min_left: f64,
    pub host_reserve: f64,
    pub worker_timeout_s: u64,
    /// Tokens a kept conversation may have re-read (cache reads, summed from the ledger) before `work --resume`
    /// refuses it.
    pub resume_max_reread: u64,
    pub env_allow: Vec<String>,
    pub agy_allowed_requests: Vec<String>,
    pub agy_vendor_domains: Vec<String>,
    /// Add the agy models offered now (`agy models`) to the configured ones.
    pub agy_discover: bool,
    /// agy model families never used: any whose id contains one of these.
    #[serde(default)]
    pub agy_exclude: Vec<String>,
    /// Dollars per million tokens (input, cache read, output) per Claude model family: prices `swarp usage` applies.
    pub claude_prices: std::collections::BTreeMap<String, [f64; 3]>,
    /// What `swarp quota` says of a model beside its id, for the coordinator that chooses.
    #[serde(default)]
    pub model_notes: std::collections::BTreeMap<String, String>,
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

/// agy model families in `models` (`agy models`: `id<TAB>Name (Effort)` lines) that offer medium and high, are not
/// excluded, and belong to a quota group of `usage` (`agy /usage` JSON) named after the family or listing it.
pub fn agy_families(models: &str, usage: &str, exclude: &[String]) -> Vec<ModelCfg> {
    let usage: serde_json::Value = serde_json::from_str(usage).unwrap_or_default();
    let groups = usage
        .pointer("/command/data/groups")
        .and_then(|g| g.as_array())
        .cloned()
        .unwrap_or_default();
    let lines: Vec<(&str, &str)> = models
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(i, n)| (i.trim(), n.trim()))
        .collect();
    let mut out = Vec::new();
    for (id, name) in &lines {
        let Some(family) = id.strip_suffix("-high") else {
            continue;
        };
        let medium = format!("{family}-medium");
        if !lines.iter().any(|(i, _)| *i == medium)
            || exclude.iter().any(|x| family.contains(x.as_str()))
        {
            continue;
        }
        let display = name.rsplit_once(" (").map_or(*name, |(d, _)| d);
        let pool = groups.iter().find(|g| {
            g["name"].as_str() == Some(display)
                || g["description"]
                    .as_str()
                    .is_some_and(|d| d.contains(display))
        });
        if let Some(pool) = pool.and_then(|g| g["name"].as_str()) {
            out.push(ModelCfg {
                id: family.into(),
                provider: Provider::Agy,
                model: format!("{family}-{{effort}}"),
                pool: pool.into(),
            });
        }
    }
    out
}

/// `$XDG_CONFIG_HOME/swarp/config.toml` (or the platform equivalent).
pub fn user_file() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("swarp").join("config.toml"))
}

fn read_table(path: &Path) -> Result<Option<toml::Table>> {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            Ok(Some(s.parse().with_context(|| {
                format!("invalid TOML in {}", path.display())
            })?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Keys a repository's own `swarp.toml` may not set: they decide what workers can reach.
const USER_ONLY: [&str; 5] = [
    "fake_command",
    "env_allow",
    "agy_state_dir",
    "agy_allowed_requests",
    "agy_vendor_domains",
];

/// defaults ← user config ← `<repo>/swarp.toml`. The project layer cannot set [`USER_ONLY`] keys.
pub fn load(repo: &Path) -> Result<Config> {
    let mut table: toml::Table = DEFAULTS.parse().context("embedded defaults")?;
    if let Some(path) = user_file()
        && let Some(layer) = read_table(&path)?
    {
        table.extend(layer);
    }
    if let Some(mut layer) = read_table(&repo.join("swarp.toml"))? {
        for k in USER_ONLY {
            layer.remove(k);
        }
        table.extend(layer);
    }
    let cfg: Config = toml::Value::Table(table)
        .try_into()
        .context("invalid swarp configuration")?;
    anyhow::ensure!(!cfg.models.is_empty(), "configuration has no models");
    Ok(cfg)
}
