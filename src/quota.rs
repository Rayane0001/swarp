// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Quota readers (agy `/usage`, Claude statusline cache) and formatting.

use crate::config::{Config, ModelCfg, Provider};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const AGY_TTL_S: i64 = 300;
const MODELS_TTL_S: i64 = 3600;
const CLAUDE_TTL_S: i64 = 6 * 3600;
const MAX_RECORD_RUNS: usize = 20;
/// Context size past which the statusline advises `/clear`: every request re-reads the whole context, and past this
/// size most of it is history of earlier tasks.
const CLEAR_AFTER_COMPACTIONS: usize = 2;

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub name: String,
    pub left: Option<f64>,
    pub resets_at: Option<i64>,
}

/// Windows per pool; a pool without windows has unknown quota.
pub type QuotaView = HashMap<String, Vec<Window>>;

/// Returns `$XDG_CACHE_HOME/swarp` (falling back to the platform cache dir).
pub fn cache_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("swarp"));
    }
    dirs::cache_dir().map(|d| d.join("swarp"))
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
    let Some(groups) = val
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    else {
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
            if bucket
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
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

/// The `"5h"` and `"7d"` windows of a Claude `rate_limits` object.
fn claude_windows(limits: &Value) -> Vec<Window> {
    [("five_hour", "5h"), ("seven_day", "7d")]
        .into_iter()
        .filter_map(|(key, name)| {
            let entry = limits.get(key)?.as_object()?;
            let used = entry
                .get("used_percentage")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite());
            Some(Window {
                name: name.to_string(),
                left: used.map(|u| (1.0 - u / 100.0).clamp(0.0, 1.0)),
                resets_at: entry.get("resets_at").and_then(parse_resets_at),
            })
        })
        .collect()
}

/// Parses Claude statusline JSON (raw or cached) into `"5h"` / `"7d"` windows.
pub fn parse_claude_cache(json: &str) -> Vec<Window> {
    serde_json::from_str::<Value>(json)
        .map_or_else(|_| Vec::new(), |v| claude_windows(&v["rate_limits"]))
}

/// What the statuslines of session `id` recorded in `dir`: how far each Claude window moved between the first and
/// the latest, and the cost Claude Code counted. The windows are shared: sessions running at the same time move
/// them together.
pub fn session_moved(dir: &Path, id: &str) -> Option<String> {
    let raw = std::fs::read_to_string(dir.join("sessions").join(format!("{id}.json"))).ok()?;
    let seen: Value = serde_json::from_str(&raw).ok()?;
    let used = |w: &Window| {
        w.left
            .map_or("?".into(), |l| format!("{:.0}%", (1.0 - l) * 100.0))
    };
    let last = claude_windows(&seen["last"]);
    let moved = claude_windows(&seen["first"]).into_iter().filter_map(|a| {
        let b = last.iter().find(|b| b.name == a.name)?;
        let reset = if a.resets_at == b.resets_at {
            ""
        } else {
            " after a reset"
        };
        Some(format!("{} {} → {}{reset}", a.name, used(&a), used(b)))
    });
    let cost = seen["cost"]
        .as_f64()
        .map(|c| format!("${c:.2} counted by Claude Code"));
    Some(moved.chain(cost).collect::<Vec<_>>().join("  "))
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
    // A window whose reset has passed starts again empty: its old reading would block every wait on quota until a
    // statusline or a bench run reads it anew.
    parse_claude_cache(&raw)
        .into_iter()
        .map(|w| {
            if w.resets_at.is_some_and(|r| r <= now) {
                Window {
                    left: Some(1.0),
                    resets_at: None,
                    ..w
                }
            } else {
                w
            }
        })
        .collect()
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

/// Caches `rate_limits` and `at` from Claude statusline stdin, any concrete model version Claude reported, and per
/// session its first and latest limits and its cost; ignores all errors.
pub fn record_claude_statusline(raw: &[u8]) {
    let Ok(val) = serde_json::from_slice::<Value>(raw) else {
        return;
    };
    let Some(dir) = cache_dir() else {
        return;
    };
    if let Some(id) = val.pointer("/model/id").and_then(Value::as_str)
        && let Some(alias) = claude_alias_from_id(id)
    {
        record_resolved_model(&dir, Provider::Claude, alias, id);
    }
    let Some(rate_limits) = val.get("rate_limits") else {
        return;
    };
    if rate_limits.is_null() {
        return;
    }
    let now = crate::state::now();
    let cached = std::fs::read_to_string(dir.join("claude-usage.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|c| {
            c["at"]
                .as_i64()
                .is_some_and(|at| now.saturating_sub(at) <= CLAUDE_TTL_S)
        });
    let rate_limits = &no_older(
        cached.as_ref().map_or(&Value::Null, |c| &c["rate_limits"]),
        rate_limits,
    );
    let payload = serde_json::json!({
        "at": now,
        "rate_limits": rate_limits,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        let _ = write_atomic(&dir.join("claude-usage.json"), &bytes);
    }
    if let Some(id) = val["session_id"]
        .as_str()
        .filter(|s| crate::worker::is_uuid(s))
    {
        let path = dir.join("sessions").join(format!("{id}.json"));
        let known = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
        let seen: Value = known.unwrap_or_else(|| serde_json::json!({"first": rate_limits}));
        let now = serde_json::json!({"first": seen["first"], "last": rate_limits, "cost": val["cost"]["total_cost_usd"]});
        if seen != now {
            let _ = write_atomic(&path, now.to_string().as_bytes());
        }
    }
}

/// A red statusline line advising `/clear` once the session has compacted [`CLEAR_AFTER_COMPACTIONS`] times: past
/// that, it works from summaries of summaries and still re-reads them every turn.
pub fn clear_advice(raw: &[u8]) -> Option<String> {
    let val: Value = serde_json::from_slice(raw).ok()?;
    let transcript = std::fs::read_to_string(val["transcript_path"].as_str()?).ok()?;
    // Unescaped quotes match only compaction records, never the same text quoted inside a message.
    let compactions = transcript
        .matches(r#""subtype":"compact_boundary""#)
        .count();
    (compactions >= CLEAR_AFTER_COMPACTIONS)
        .then(|| format!("\x1b[1;31m{compactions} compactions: /clear before the next task\x1b[0m"))
}

/// `new` limits, except windows that `cached` shows further used before the same reset: a newly started session
/// reports the limits it last saw, which can be hours old.
fn no_older(cached: &Value, new: &Value) -> Value {
    let mut out = new.clone();
    for key in ["five_hour", "seven_day"] {
        let (c, n) = (&cached[key], &new[key]);
        if c["resets_at"] == n["resets_at"]
            && c["used_percentage"].as_f64() > n["used_percentage"].as_f64()
        {
            out[key] = c.clone();
        }
    }
    out
}

/// Runs `agy <args>` through the egress filter and returns its stdout, or `None` on any failure.
fn run_agy(cfg: &Config, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("agy");
    cmd.args(args)
        .stdin(Stdio::null())
        .env_clear()
        .envs(crate::provider::env_for(cfg, Provider::Agy));
    let ctl = crate::worker::private_tempdir().ok()?;
    cmd.envs(
        crate::proxy::env(
            &cfg.agy_allowed_requests,
            &cfg.agy_vendor_domains,
            ctl.path(),
        )
        .ok()?,
    );
    let out = crate::process::output_timeout(cmd, 60).ok()??;
    out.status
        .success()
        .then_some(out.stdout)
        .and_then(|o| String::from_utf8(o).ok())
}

/// Modification time of executable `bin` found on `PATH` (following symlinks).
fn bin_mtime(bin: &str) -> Option<i64> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
        {
            return meta.modified().ok().map(system_time_to_unix);
        }
    }
    None
}

/// `agy <args>` output cached in `dir/<file>` for `ttl` seconds while `ok` accepts it and the cache is at least as
/// new as `min_mtime`; a failed refresh falls back to the stale cache.
fn agy_cached(
    cfg: &Config,
    dir: Option<&Path>,
    args: &[&str],
    file: &str,
    ttl: i64,
    min_mtime: Option<i64>,
    ok: impl Fn(&str) -> bool,
) -> Option<String> {
    let path = dir.map(|d| d.join(file));
    let cached = path.as_ref().and_then(|p| {
        let mtime = system_time_to_unix(std::fs::metadata(p).ok()?.modified().ok()?);
        let age = crate::state::now().saturating_sub(mtime);
        Some((mtime, age, std::fs::read_to_string(p).ok()?))
    });
    if let Some((mtime, age, raw)) = &cached
        && *age < ttl
        && !min_mtime.is_some_and(|min| *mtime < min)
        && ok(raw)
    {
        return Some(raw.clone());
    }
    match run_agy(cfg, args) {
        Some(raw) if ok(&raw) => {
            if let Some(p) = &path {
                let _ = write_atomic(p, raw.as_bytes());
            }
            Some(raw)
        }
        _ => cached.map(|(_, _, raw)| raw),
    }
}

/// Raw `agy /usage` JSON; refreshed early when a cached window that was nearly spent has since reset.
fn agy_usage(cfg: &Config, dir: Option<&Path>, now: i64) -> Option<String> {
    let ok = |raw: &str| {
        let parsed = parse_agy_usage(raw);
        !parsed.is_empty()
            && !parsed
                .values()
                .flatten()
                .any(|w| w.left.is_some_and(|l| l < 0.5) && w.resets_at.is_some_and(|r| r <= now))
    };
    agy_cached(
        cfg,
        dir,
        &["-p", "/usage", "--output-format", "json"],
        "agy-usage.json",
        AGY_TTL_S,
        None,
        ok,
    )
}

fn read_agy(cfg: &Config, dir: Option<&Path>, now: i64) -> HashMap<String, Vec<Window>> {
    agy_usage(cfg, dir, now).map_or_else(HashMap::new, |raw| parse_agy_usage(&raw))
}

/// Puts every agy model family offered now ahead of the configured models, so agy updates need no config change.
pub fn add_agy_models(cfg: &mut Config) {
    if !cfg.agy_discover {
        return;
    }
    let dir = cache_dir();
    let list = agy_cached(
        cfg,
        dir.as_deref(),
        &["models"],
        "agy-models.txt",
        MODELS_TTL_S,
        bin_mtime("agy"),
        |raw| raw.contains('\t'),
    );
    let (Some(list), Some(usage)) = (list, agy_usage(cfg, dir.as_deref(), crate::state::now()))
    else {
        return;
    };
    let found = crate::config::agy_families(&list, &usage, &cfg.agy_exclude);
    cfg.models.retain(|m| !found.iter().any(|f| f.id == m.id));
    cfg.models.splice(0..0, found);
}

/// One uncached `agy /usage` and `agy models` through the egress filter: checks auth, the allowlist and the output
/// format, refreshes the local catalog cache, and reports every usable model with its resolved version.
/// Returns a report and whether everything passed.
pub fn doctor(cfg: &Config) -> (String, bool) {
    let version = |bin: &str| {
        Command::new(bin)
            .arg("--version")
            .output()
            .ok()
            .map_or("missing".into(), |o| {
                String::from_utf8_lossy(&o.stdout).trim().to_string()
            })
    };
    let log = dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .map(|d| d.join("swarp/egress-denied.log"));
    let read_log = || {
        log.as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .unwrap_or_default()
    };
    let before = read_log().len();
    let dir = cache_dir();
    let usage_raw = agy_usage(cfg, None, crate::state::now());
    let pools = usage_raw
        .as_deref()
        .map_or(0, |raw| parse_agy_usage(raw).len());
    let models_raw = run_agy(cfg, &["models"]).filter(|raw| raw.contains('\t'));
    if let (Some(d), Some(raw)) = (&dir, &models_raw) {
        let _ = write_atomic(&d.join("agy-models.txt"), raw.as_bytes());
    }
    let mut live_cfg = cfg.clone();
    let families = match (&models_raw, &usage_raw) {
        (Some(list), Some(usage)) if cfg.agy_discover => {
            let found = crate::config::agy_families(list, usage, &cfg.agy_exclude);
            let n = found.len();
            live_cfg
                .models
                .retain(|m| !found.iter().any(|f| f.id == m.id));
            live_cfg.models.splice(0..0, found);
            n
        }
        _ => 0,
    };
    let after = read_log();
    let denied = String::from_utf8_lossy(after.get(before..).unwrap_or_default())
        .trim()
        .to_string();
    let ok = pools > 0 && (!cfg.agy_discover || families > 0);
    let mut report = format!(
        "claude {}\nagy {}\nagy usage: {pools} pools\nagy models: {families} families\n{}",
        version("claude"),
        version("agy"),
        format_models(&live_cfg, dir.as_deref(), dirs::home_dir().as_deref()),
    );
    if !denied.is_empty() {
        report +=
            &format!("blocked requests (add to agy_allowed_requests if usage fails):\n{denied}\n");
    }
    (report, ok)
}

fn provider_tag(p: Provider) -> &'static str {
    match p {
        Provider::Claude => "claude",
        Provider::Agy => "agy",
        Provider::Codex => "codex",
        Provider::Fake => "fake",
    }
}

fn provider_key(p: Provider, alias: &str) -> String {
    format!("{}:{alias}", provider_tag(p))
}

/// Extracts a family alias from a versioned Claude model ID (e.g. `claude-foo-5-6` → `foo`).
pub fn claude_alias_from_id(id: &str) -> Option<&str> {
    let rest = id.strip_prefix("claude-")?;
    let (family, tail) = rest.split_once('-')?;
    let has_version = tail
        .split('-')
        .any(|part| part.bytes().next().is_some_and(|b| b.is_ascii_digit()));
    (has_version && !family.is_empty() && family.bytes().all(|b| b.is_ascii_alphabetic()))
        .then_some(family)
}

fn with_cache_lock(dir: &Path, f: impl FnOnce()) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if let Ok(lock) = std::fs::File::create(dir.join("cache.lock"))
        && lock.lock().is_ok()
    {
        f();
    }
}

/// Records the concrete model version observed for `(provider, alias)` in `dir/resolved-models.json`.
pub fn record_resolved_model(dir: &Path, provider: Provider, alias: &str, resolved: &str) {
    if resolved.is_empty() || resolved.starts_with('<') {
        return;
    }
    with_cache_lock(dir, || {
        let path = dir.join("resolved-models.json");
        let mut map: HashMap<String, String> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let key = provider_key(provider, alias);
        if map.get(&key).map(String::as_str) == Some(resolved) {
            return;
        }
        map.insert(key, resolved.to_string());
        if let Ok(bytes) = serde_json::to_vec(&map) {
            let _ = write_atomic(&path, &bytes);
        }
    });
}

/// Records one worker run's outcome and wall time under `key` (typically the resolved model ID) in
/// `dir/model-record.json`, keeping the latest [`MAX_RECORD_RUNS`] runs.
pub fn record_run(dir: &Path, key: &str, ok: bool, seconds: f64) {
    if key.is_empty() {
        return;
    }
    with_cache_lock(dir, || {
        let path = dir.join("model-record.json");
        let mut map: HashMap<String, Vec<(bool, u64)>> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let runs = map.entry(key.to_string()).or_default();
        runs.push((ok, seconds.max(0.0).round() as u64));
        if runs.len() > MAX_RECORD_RUNS {
            let drop = runs.len() - MAX_RECORD_RUNS;
            runs.drain(..drop);
        }
        if let Ok(bytes) = serde_json::to_vec(&map) {
            let _ = write_atomic(&path, &bytes);
        }
    });
}

/// Observed `(total_runs, ok_runs, median_seconds)` per model key from `dir/model-record.json`.
pub fn load_record_stats(dir: &Path) -> HashMap<String, (usize, usize, u64)> {
    let Ok(raw) = std::fs::read_to_string(dir.join("model-record.json")) else {
        return HashMap::new();
    };
    let Ok(map) = serde_json::from_str::<HashMap<String, Vec<(bool, u64)>>>(&raw) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter_map(|(k, runs)| {
            if runs.is_empty() {
                return None;
            }
            let n = runs.len();
            let ok = runs.iter().filter(|(o, _)| *o).count();
            let mut secs: Vec<u64> = runs.iter().map(|(_, s)| *s).collect();
            secs.sort_unstable();
            Some((k, (n, ok, secs[n / 2])))
        })
        .collect()
}

/// Summary of recent runs recorded for `key` in `dir/model-record.json`, e.g. `3 runs (100% ok), median 98 s`.
pub fn format_record(dir: &Path, key: &str) -> Option<String> {
    let map: HashMap<String, Vec<(bool, u64)>> =
        serde_json::from_str(&std::fs::read_to_string(dir.join("model-record.json")).ok()?).ok()?;
    let runs = map.get(key).filter(|r| !r.is_empty())?;
    let n = runs.len();
    let ok = runs.iter().filter(|(o, _)| *o).count();
    let pct = (ok * 100 + n / 2) / n;
    let mut secs: Vec<u64> = runs.iter().map(|(_, s)| *s).collect();
    secs.sort_unstable();
    let med = secs[n / 2];
    if n == 1 {
        Some(format!("1 run ({pct}% ok), {med} s"))
    } else {
        Some(format!("{n} runs ({pct}% ok), median {med} s"))
    }
}

fn claude_settings_default(home: &Path, alias: &str) -> Option<String> {
    if alias.is_empty() {
        return None;
    }
    let raw = std::fs::read_to_string(home.join(".claude").join("settings.json")).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let var = format!("ANTHROPIC_DEFAULT_{}_MODEL", alias.to_ascii_uppercase());
    val.pointer(&format!("/env/{var}"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Concrete model ID for `m`, from live observations (`seen`) and Claude settings fallback when `m.model` is an alias.
pub fn resolved_model_for(
    m: &ModelCfg,
    seen: &HashMap<String, String>,
    home: Option<&Path>,
) -> Option<String> {
    match m.provider {
        Provider::Agy => Some(m.id.clone()),
        Provider::Claude => seen
            .get(&provider_key(Provider::Claude, &m.model))
            .cloned()
            .or_else(|| home.and_then(|h| claude_settings_default(h, &m.model))),
        Provider::Codex => (!m.model.is_empty())
            .then(|| m.model.clone())
            .or_else(|| seen.get(&provider_key(Provider::Codex, "")).cloned()),
        Provider::Fake => Some(m.model.clone()),
    }
}

/// Splits a versioned model ID into `(family_prefix, version_numbers)` when it ends with numeric version segments
/// (e.g. `foo-bar-5-6` → `("foo-bar", [5, 6])`, `foo-6.3` → `("foo", [6, 3])`).
pub fn parse_family_version(id: &str) -> Option<(String, Vec<u32>)> {
    let parts: Vec<&str> = id.split('-').collect();
    let mut nums_rev: Vec<Vec<u32>> = Vec::new();
    let mut split = parts.len();
    while split > 1 {
        let seg = parts[split - 1];
        let parsed: Option<Vec<u32>> = seg
            .split('.')
            .map(|p| (!p.is_empty()).then(|| p.parse::<u32>().ok()).flatten())
            .collect();
        let Some(vs) = parsed else {
            break;
        };
        nums_rev.push(vs);
        split -= 1;
    }
    if nums_rev.is_empty() {
        return None;
    }
    let version: Vec<u32> = nums_rev.into_iter().rev().flatten().collect();
    Some((parts[..split].join("-"), version))
}

/// If any entry in `all` shares `resolved`'s family with a strictly higher version, returns the newest such
/// `(cfg_id, resolved_id)`.
pub fn older_than<'a>(
    resolved: &str,
    all: &'a [(String, Option<String>)],
) -> Option<(&'a str, &'a str)> {
    let (fam, ver) = parse_family_version(resolved)?;
    all.iter()
        .filter_map(|(id, res)| {
            let r = res.as_deref()?;
            let (f, v) = parse_family_version(r)?;
            (f == fam && v > ver).then_some((v, id.as_str(), r))
        })
        .max_by(|(v1, _, _), (v2, _, _)| v1.cmp(v2))
        .map(|(_, id, r)| (id, r))
}

/// Formats one line per available model: id, pool, resolved version, version-lag warning, observed record and note.
pub fn format_models(cfg: &Config, dir: Option<&Path>, home: Option<&Path>) -> String {
    format_models_with(cfg, dir, home, crate::router::provider_available)
}

pub fn format_models_with(
    cfg: &Config,
    dir: Option<&Path>,
    home: Option<&Path>,
    available: impl Fn(Provider) -> bool,
) -> String {
    let seen: HashMap<String, String> = dir
        .and_then(|d| std::fs::read_to_string(d.join("resolved-models.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let usable: Vec<&ModelCfg> = cfg
        .models
        .iter()
        .filter(|m| available(m.provider))
        .collect();
    let resolved: Vec<(String, Option<String>)> = usable
        .iter()
        .map(|m| (m.id.clone(), resolved_model_for(m, &seen, home)))
        .collect();
    let mut out = String::new();
    for (m, (_, res)) in usable.iter().zip(&resolved) {
        let mut parts: Vec<String> = Vec::new();
        match res {
            Some(r) if r != &m.id => parts.push(format!("→ {r}")),
            None if m.provider == Provider::Codex && m.model.is_empty() => {
                parts.push("(default)".into())
            }
            _ => {}
        }
        if let Some(r) = res
            && let Some((other_id, other_r)) = older_than(r, &resolved)
        {
            parts.push(format!("older than {other_id} ({other_r})"));
        }
        let key = res.as_deref().unwrap_or(&m.id);
        if let Some(rec) = dir.and_then(|d| format_record(d, key)) {
            parts.push(rec);
        }
        if let Some(note) = res
            .as_deref()
            .and_then(|r| cfg.model_notes.get(r))
            .or_else(|| cfg.model_notes.get(&m.id))
            .filter(|n| !n.is_empty())
        {
            parts.push(note.clone());
        }
        if parts.is_empty() {
            out += &format!("model {}  [{}]\n", m.id, m.pool);
        } else {
            out += &format!("model {}  [{}]  {}\n", m.id, m.pool, parts.join("; "));
        }
    }
    out
}

/// Reads quota for every distinct pool in `cfg.models`. Never errors.
pub fn read_all(cfg: &Config) -> QuotaView {
    let now = crate::state::now();
    let dir = cache_dir();
    let uses = |p| cfg.models.iter().any(|m| m.provider == p);
    let claude = if uses(Provider::Claude) {
        dir.as_deref()
            .map(|d| read_claude(d, now))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let agy = if uses(Provider::Agy) {
        read_agy(cfg, dir.as_deref(), now)
    } else {
        HashMap::new()
    };
    cfg.models
        .iter()
        .map(|m| {
            let windows = match m.provider {
                Provider::Claude => claude.clone(),
                Provider::Agy => agy.get(&m.pool).cloned().unwrap_or_default(),
                // Codex reports no quota to a headless run: its pool counts as unknown.
                Provider::Codex | Provider::Fake => Vec::new(),
            };
            (m.pool.clone(), windows)
        })
        .collect()
}

/// `ts` as `HH:MM` on this machine's clock.
fn local_hhmm(ts: i64) -> String {
    // SAFETY: `tm` is integers and a pointer that libc fills, and both references outlive the call.
    let tm = unsafe {
        let mut tm = std::mem::zeroed::<libc::tm>();
        assert!(
            !libc::localtime_r(&(ts as libc::time_t), &mut tm).is_null(),
            "no local time for {ts}"
        );
        tm
    };
    format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
}

fn format_window(w: &Window) -> String {
    let pct = match w.left {
        Some(l) => format!("{}% left", (l * 100.0).round() as i64),
        None => "? left".to_string(),
    };
    match w.resets_at {
        Some(ts) => format!("{} {pct} (resets {})", w.name, local_hhmm(ts)),
        None => format!("{} {pct}", w.name),
    }
}

/// Formats `q` as one line per pool sorted by pool name, with local `HH:MM` times and source tag last.
pub fn format_view(q: &QuotaView) -> String {
    let mut pools: Vec<_> = q.iter().collect();
    pools.sort_by_key(|(pool, _)| *pool);
    pools
        .into_iter()
        .map(|(pool, ws)| {
            let mut parts: Vec<String> = ws.iter().map(format_window).collect();
            parts.push(
                (if ws.is_empty() {
                    "[unknown]"
                } else {
                    "[vendor]"
                })
                .into(),
            );
            format!("{pool}  {}\n", parts.join("  "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_view_sorts_pools() {
        let mut q = QuotaView::new();
        let w = Window {
            name: "5h".into(),
            left: Some(0.5),
            resets_at: None,
        };
        q.insert("z-pool".into(), vec![w]);
        q.insert("a-pool".into(), vec![]);
        assert_eq!(
            format_view(&q),
            "a-pool  [unknown]\nz-pool  5h 50% left  [vendor]\n"
        );
    }

    #[test]
    fn clear_is_advised_only_after_enough_compactions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let line = || serde_json::json!({"transcript_path": path}).to_string();
        let boundary = r#"{"type":"system","subtype":"compact_boundary"}"#;
        let quoted = serde_json::json!({"type": "user", "content": boundary}).to_string();
        std::fs::write(&path, format!("{boundary}\n{quoted}\n")).unwrap();
        assert_eq!(clear_advice(line().as_bytes()), None);
        std::fs::write(&path, format!("{boundary}\n{quoted}\n{boundary}\n")).unwrap();
        assert_eq!(
            clear_advice(line().as_bytes()).as_deref(),
            Some("\x1b[1;31m2 compactions: /clear before the next task\x1b[0m")
        );
        assert_eq!(clear_advice(b"{}"), None);
    }

    #[test]
    fn a_stale_window_never_replaces_a_more_used_one_before_the_same_reset() {
        let w = |used: f64, reset: i64| serde_json::json!({"used_percentage": used, "resets_at": reset});
        let cached = serde_json::json!({"five_hour": w(56.0, 100), "seven_day": w(8.0, 900)});
        let new = serde_json::json!({"five_hour": w(4.0, 100), "seven_day": w(1.0, 1600)});
        assert_eq!(
            no_older(&cached, &new),
            serde_json::json!({"five_hour": w(56.0, 100), "seven_day": w(1.0, 1600)})
        );
        assert_eq!(no_older(&Value::Null, &new), new);
    }

    #[test]
    fn resets_at_accepts_rfc3339_and_unix_seconds() {
        let j = r#"{"rate_limits":{"five_hour":{"used_percentage":25,"resets_at":"2026-11-14T17:54:16Z"},"seven_day":{"used_percentage":50,"resets_at":1795201200}}}"#;
        let ws = parse_claude_cache(j);
        assert_eq!(ws.len(), 2);
        assert_eq!(
            ws[0].resets_at,
            crate::state::parse_rfc3339("2026-11-14T17:54:16Z")
        );
        assert_eq!(ws[1].resets_at, Some(1795201200));
    }
}
