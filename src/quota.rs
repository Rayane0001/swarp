//! Quota readers (agy `/usage`, Claude statusline cache), pool pauses, and formatting.

use crate::config::{Config, Provider};
use crate::state::Paths;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const AGY_TTL_S: i64 = 300;
const CLAUDE_TTL_S: i64 = 6 * 3600;

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub name: String,
    pub left: Option<f64>,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Vendor,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PoolQuota {
    pub windows: Vec<Window>,
    pub source: Source,
    pub paused_until: Option<i64>,
}

pub type QuotaView = HashMap<String, PoolQuota>;

/// Returns `$XDG_CACHE_HOME/relay` (falling back to the platform cache dir).
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("relay"));
    }
    dirs::cache_dir().map(|d| d.join("relay"))
}

fn parse_resets_at(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
    {
        return Some(f as i64);
    }
    if let Some(s) = v.as_str() {
        return crate::state::parse_rfc3339(s).or_else(|| s.trim().parse::<i64>().ok());
    }
    None
}

/// Parses `agy -p /usage --output-format json` output into windows keyed by pool (group) name.
pub fn parse_agy_usage(json: &str) -> HashMap<String, Vec<Window>> {
    let mut out = HashMap::new();
    let Ok(val) = serde_json::from_str::<Value>(json) else {
        return out;
    };
    let Some(groups) = val.pointer("/command/data/groups").and_then(Value::as_array) else {
        return out;
    };
    for group in groups {
        let Some(name) = group.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        let mut windows = Vec::new();
        for bucket in buckets {
            if bucket.get("disabled").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(win_name) = bucket.get("window").and_then(Value::as_str) else {
                continue;
            };
            let left = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite())
                .map(|f| f.clamp(0.0, 1.0));
            let resets_at = bucket.get("reset_time").and_then(parse_resets_at);
            windows.push(Window {
                name: win_name.to_string(),
                left,
                resets_at,
            });
        }
        if !windows.is_empty() {
            out.insert(name.to_string(), windows);
        }
    }
    out
}

/// Parses Claude statusline JSON (raw or cached) into `"5h"` / `"7d"` windows.
pub fn parse_claude_cache(json: &str) -> Vec<Window> {
    let Ok(val) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let Some(limits) = val.get("rate_limits").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (key, name) in [("five_hour", "5h"), ("seven_day", "7d")] {
        let Some(entry) = limits.get(key).and_then(Value::as_object) else {
            continue;
        };
        let left = entry
            .get("used_percentage")
            .and_then(Value::as_f64)
            .filter(|f| f.is_finite())
            .map(|used| (1.0 - used / 100.0).clamp(0.0, 1.0));
        let resets_at = entry.get("resets_at").and_then(parse_resets_at);
        out.push(Window {
            name: name.to_string(),
            left,
            resets_at,
        });
    }
    out
}

/// Reads the Claude statusline cache in `dir`; returns empty if missing, invalid, or older than 6 h.
pub fn read_claude(dir: &Path, now: i64) -> Vec<Window> {
    let Ok(raw) = std::fs::read_to_string(dir.join("claude-usage.json")) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(at) = val.get("at").and_then(Value::as_i64) else {
        return Vec::new();
    };
    if now.saturating_sub(at) > CLAUDE_TTL_S {
        return Vec::new();
    }
    parse_claude_cache(&raw)
}

fn system_time_to_unix(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// Caches `rate_limits` and `at` from Claude statusline stdin; ignores all errors.
pub fn record_claude_statusline(raw: &[u8]) {
    let Ok(val) = serde_json::from_slice::<Value>(raw) else {
        return;
    };
    let Some(rate_limits) = val.get("rate_limits") else {
        return;
    };
    if rate_limits.is_null() {
        return;
    }
    let Some(dir) = cache_dir() else {
        return;
    };
    let payload = serde_json::json!({
        "at": crate::state::now(),
        "rate_limits": rate_limits,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = write_atomic(&dir.join("claude-usage.json"), &bytes);
    }
}

fn read_agy(cfg: &Config, dir: Option<&Path>, now: i64) -> HashMap<String, Vec<Window>> {
    if let Some(d) = dir {
        let path = d.join("agy-usage.json");
        if let Ok(meta) = std::fs::metadata(&path)
            && let Ok(mtime) = meta.modified()
            && now.saturating_sub(system_time_to_unix(mtime)) < AGY_TTL_S
            && let Ok(raw) = std::fs::read_to_string(&path)
        {
            let cached = parse_agy_usage(&raw);
            let expired_exhausted = cached.values().flatten().any(|w| {
                w.left.is_some_and(|l| l < 0.5) && w.resets_at.is_some_and(|r| r <= now)
            });
            if !expired_exhausted {
                return cached;
            }
        }
    }

    let mut cmd = Command::new("agy");
    cmd.args(["-p", "/usage", "--output-format", "json"])
        .stdin(Stdio::null())
        .env_clear();
    for (k, v) in crate::provider::env_for(cfg, Provider::Agy) {
        cmd.env(k, v);
    }
    let Ok(ctl) = crate::worker::neutral_tempdir() else {
        return HashMap::new();
    };
    let Ok(vars) = crate::proxy::env(&cfg.agy_allowed_requests, &cfg.agy_passthrough_hosts, ctl.path()) else {
        return HashMap::new();
    };
    for (k, v) in vars {
        cmd.env(k, v);
    }
    let Ok(Some(out)) = crate::gates::run_detached(cmd, None, 60, ctl.path()) else {
        return HashMap::new();
    };
    if !out.status.success() {
        return HashMap::new();
    }
    let Ok(raw) = String::from_utf8(out.stdout) else {
        return HashMap::new();
    };
    let parsed = parse_agy_usage(&raw);
    if !parsed.is_empty()
        && let Some(d) = dir
    {
        let _ = write_atomic(&d.join("agy-usage.json"), raw.as_bytes());
    }
    parsed
}

/// One uncached `agy /usage` through the egress filter: checks auth, the allowlist and the output format.
/// Returns a report and whether everything passed.
pub fn doctor(cfg: &Config) -> (String, bool) {
    let version = |bin: &str| {
        Command::new(bin).arg("--version").output().ok().map_or("missing".into(), |o| {
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        })
    };
    let log = dirs::state_dir().or_else(dirs::data_local_dir).map(|d| d.join("relay/egress-denied.log"));
    let read_log = || log.as_ref().and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
    let before = read_log().len();
    let pools = read_agy(cfg, None, crate::state::now()).len();
    let after = read_log();
    let denied = String::from_utf8_lossy(after.get(before..).unwrap_or_default()).trim().to_string();
    let ok = pools > 0;
    let mut report = format!("claude {}\nagy {}\nagy usage: {pools} pools\n", version("claude"), version("agy"));
    if !denied.is_empty() {
        report += &format!("blocked requests (add to agy_allowed_requests if usage fails):\n{denied}\n");
    }
    (report, ok)
}

/// Records a pause timestamp (unix seconds) for `pool` in `.relay/pauses.json`.
pub fn pause(p: &Paths, pool: &str, until: i64) -> Result<()> {
    let path = p.dir.join("pauses.json");
    let mut map: BTreeMap<String, i64> = match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    map.insert(pool.to_string(), until);
    let json = serde_json::to_string_pretty(&map)?;
    write_atomic(&path, json.as_bytes())
        .with_context(|| format!("cannot write {}", path.display()))
}

fn read_pauses(p: &Paths, now: i64) -> HashMap<String, i64> {
    let Ok(raw) = std::fs::read_to_string(p.dir.join("pauses.json")) else {
        return HashMap::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, i64>>(&raw) else {
        return HashMap::new();
    };
    map.into_iter().filter(|(_, until)| *until > now).collect()
}

/// Reads quota and active pauses for every distinct pool in `cfg.models`. Never errors.
pub fn read_all(cfg: &Config, p: &Paths) -> QuotaView {
    let now = crate::state::now();
    let dir = cache_dir();
    let has_claude = cfg.models.iter().any(|m| m.provider == Provider::Claude);
    let has_agy = cfg.models.iter().any(|m| m.provider == Provider::Agy);

    let claude_windows = if has_claude {
        dir.as_deref().map(|d| read_claude(d, now)).unwrap_or_default()
    } else {
        Vec::new()
    };
    let agy_map = if has_agy {
        read_agy(cfg, dir.as_deref(), now)
    } else {
        HashMap::new()
    };
    let pauses = read_pauses(p, now);

    let mut view = QuotaView::new();
    for m in &cfg.models {
        if view.contains_key(&m.pool) {
            continue;
        }
        let windows = match m.provider {
            Provider::Claude => claude_windows.clone(),
            Provider::Agy => agy_map.get(&m.pool).cloned().unwrap_or_default(),
            Provider::Fake => Vec::new(),
        };
        let source = if windows.is_empty() { Source::Unknown } else { Source::Vendor };
        let paused_until = pauses.get(&m.pool).copied();
        view.insert(
            m.pool.clone(),
            PoolQuota {
                windows,
                source,
                paused_until,
            },
        );
    }
    view
}

fn utc_hhmm(ts: i64) -> String {
    let secs = ts.rem_euclid(86_400);
    format!("{:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

fn format_window(w: &Window) -> String {
    let pct = match w.left {
        Some(l) => format!("{}% left", (l * 100.0).round() as i64),
        None => "? left".to_string(),
    };
    match w.resets_at {
        Some(ts) => format!("{} {pct} (resets {})", w.name, utc_hhmm(ts)),
        None => format!("{} {pct}", w.name),
    }
}

/// Formats `q` as one line per pool sorted by pool name, with UTC `HH:MM` times and source tag last.
pub fn format_view(q: &QuotaView) -> String {
    let mut pools: Vec<(&String, &PoolQuota)> = q.iter().collect();
    pools.sort_by(|a, b| a.0.cmp(b.0));

    let mut out = String::new();
    for (pool, pq) in pools {
        let mut parts: Vec<String> = pq.windows.iter().map(format_window).collect();
        if let Some(until) = pq.paused_until {
            parts.push(format!("paused until {}", utc_hhmm(until)));
        }
        let tag = match pq.source {
            Source::Vendor => "[vendor]",
            Source::Unknown => "[unknown]",
        };
        parts.push(tag.to_string());
        out.push_str(pool);
        out.push_str("  ");
        out.push_str(&parts.join("  "));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_hhmm_formats_and_wraps() {
        assert_eq!(utc_hhmm(0), "00:00");
        assert_eq!(utc_hhmm(13 * 3600 + 5 * 60 + 42), "13:05");
        assert_eq!(utc_hhmm(-3600), "23:00");
    }

    #[test]
    fn format_view_sorts_and_shows_paused() {
        let mut q = QuotaView::new();
        q.insert(
            "z-pool".into(),
            PoolQuota {
                windows: vec![Window {
                    name: "5h".into(),
                    left: Some(0.5),
                    resets_at: Some(3600),
                }],
                source: Source::Vendor,
                paused_until: Some(7200),
            },
        );
        q.insert(
            "a-pool".into(),
            PoolQuota {
                windows: vec![],
                source: Source::Unknown,
                paused_until: None,
            },
        );
        let text = format_view(&q);
        assert_eq!(
            text,
            "a-pool  [unknown]\nz-pool  5h 50% left (resets 01:00)  paused until 02:00  [vendor]\n"
        );
    }

    #[test]
    fn resets_at_accepts_rfc3339_and_unix_seconds() {
        let j = r#"{"rate_limits":{"five_hour":{"used_percentage":25,"resets_at":"2026-11-14T17:54:16Z"},"seven_day":{"used_percentage":50,"resets_at":1795201200}}}"#;
        let ws = parse_claude_cache(j);
        assert_eq!(ws.len(), 2);
        assert_eq!(ws[0].resets_at, crate::state::parse_rfc3339("2026-11-14T17:54:16Z"));
        assert_eq!(ws[1].resets_at, Some(1795201200));
    }

    #[test]
    fn read_all_fake_pool_is_unknown_with_future_pause() {
        let mut cfg: Config = toml::from_str(crate::config::DEFAULTS).unwrap();
        cfg.models = vec![crate::config::ModelCfg {
            id: "f1".into(),
            provider: Provider::Fake,
            model: "m".into(),
            tier: 1,
            family: "f".into(),
            pool: "fake-pool".into(),
        }];
        let tmp = tempfile::tempdir().unwrap();
        let p = Paths {
            repo: tmp.path().to_path_buf(),
            dir: tmp.path().join(".relay"),
            wt_root: tmp.path().join(".relay-wt"),
        };
        let until = crate::state::now() + 600;
        pause(&p, "fake-pool", until).unwrap();
        let q = read_all(&cfg, &p);
        assert_eq!(q.len(), 1);
        assert_eq!(q["fake-pool"].source, Source::Unknown);
        assert!(q["fake-pool"].windows.is_empty());
        assert_eq!(q["fake-pool"].paused_until, Some(until));
    }
}
