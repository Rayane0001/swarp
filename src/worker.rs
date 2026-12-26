// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! One worker call in the repository: isolated environment, guard hook, egress filter for
//! agy, usage ledger, and deletion of the worker's saved conversation.

use crate::config::{Config, Provider};
use crate::process;
use crate::provider::{self, CallSpec, Effort, Parsed};
use crate::proxy;
use crate::state::{self, Paths};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

pub struct Outcome {
    pub parsed: Parsed,
    pub failed: Option<String>,
    /// Session kept for a later `--resume`; `None` once deleted.
    pub kept: Option<String>,
    pub seconds: f64,
}

/// Runs one worker on `prompt` in the repository, resuming `resume` when given. The worker's conversation is
/// deleted afterwards unless `keep` asks to resume it later.
#[allow(clippy::too_many_arguments)]
pub fn call(
    cfg: &Config,
    p: &Paths,
    model: usize,
    effort: Effort,
    prompt: &str,
    resume: Option<&str>,
    keep: bool,
    timeout_s: u64,
) -> Outcome {
    call_with_scope(cfg, p, model, effort, prompt, resume, keep, timeout_s, None)
}

/// Like [`call`], optionally restricting file-modifying tools via `swarp guard` to `allowed_files`.
#[allow(clippy::too_many_arguments)]
pub fn call_with_scope(
    cfg: &Config,
    p: &Paths,
    model: usize,
    effort: Effort,
    prompt: &str,
    resume: Option<&str>,
    keep: bool,
    timeout_s: u64,
    allowed_files: Option<&[String]>,
) -> Outcome {
    let m = &cfg.models[model];
    // Taken before the clock starts: waiting for a slot is not the worker's time.
    let slot = (m.provider == Provider::Agy)
        .then(|| agy_slot(p))
        .transpose();
    let t0 = Instant::now();
    let ran = if m.provider == Provider::Codex && keep {
        Err("codex workers keep no conversation: --keep and --resume need another model".into())
    } else {
        slot.map_err(|e| format!("worker setup failed: {e}"))
            .and_then(|_slot| {
                launch(
                    cfg,
                    p,
                    model,
                    effort,
                    prompt,
                    resume,
                    timeout_s,
                    allowed_files,
                )
            })
    };
    let (parsed, failed) = match ran {
        Ok(out) => {
            let mut parsed = provider::parse(m.provider, &String::from_utf8_lossy(&out.stdout));
            let stderr = String::from_utf8_lossy(&out.stderr);
            parsed.limit_hit |=
                parsed.error.is_some() && provider::is_limit(&stderr.to_ascii_lowercase());
            let last = stderr.lines().rev().map(str::trim).find(|l| !l.is_empty());
            let failed = parsed
                .error
                .clone()
                .map(|e| last.map_or(e.clone(), |l| format!("{e} ({l})")));
            (parsed, failed)
        }
        Err(e) => (Parsed::default(), Some(e)),
    };
    let session = parsed
        .session
        .clone()
        .filter(|_| m.provider == Provider::Agy);
    let kept = session.clone().filter(|_| keep && failed.is_none());
    match (&session, &kept) {
        (Some(id), Some(_)) => remember(p, id),
        (Some(id), None) => forget(cfg, p, id),
        _ => {}
    }
    let seconds = t0.elapsed().as_secs_f64();
    if m.provider != Provider::Fake
        && let Some(dir) = crate::quota::cache_dir()
    {
        if let Some(resolved) = parsed.resolved_model.as_deref() {
            crate::quota::record_resolved_model(&dir, m.provider, &m.model, resolved);
        }
        let key = parsed.resolved_model.as_deref().unwrap_or(&m.id);
        crate::quota::record_run(&dir, key, failed.is_none(), seconds);
    }
    append_ledger(
        p,
        m.provider,
        &m.id,
        effort,
        &parsed,
        resume.is_some(),
        seconds,
        failed.as_deref(),
    );
    Outcome {
        parsed,
        failed,
        kept,
        seconds,
    }
}

#[allow(clippy::too_many_arguments)]
fn launch(
    cfg: &Config,
    p: &Paths,
    model: usize,
    effort: Effort,
    prompt: &str,
    resume: Option<&str>,
    timeout_s: u64,
    allowed_files: Option<&[String]>,
) -> Result<std::process::Output, String> {
    let m = &cfg.models[model];
    let iso = private_tempdir().map_err(|e| format!("worker setup failed: {e}"))?;
    for sub in ["config", "cache", "data", "tmp"] {
        std::fs::create_dir_all(iso.path().join(sub))
            .map_err(|e| format!("worker setup failed: {e}"))?;
    }
    let mut cmd = if m.provider == Provider::Fake {
        let mut c = Command::new("sh");
        c.args([
            "-c",
            cfg.fake_command.as_deref().ok_or("missing fake_command")?,
        ]);
        c
    } else {
        let guard_bin = std::env::current_exe().map_err(|e| format!("worker setup failed: {e}"))?;
        if m.provider == Provider::Agy {
            setup_agy(&p.repo, &guard_bin).map_err(|e| format!("worker setup failed: {e:#}"))?;
        }
        let argv = provider::argv(&CallSpec {
            model: m,
            effort,
            prompt,
            resume,
            guard_bin: &guard_bin,
            timeout_s,
        });
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        c
    };
    cmd.current_dir(&p.repo)
        .env_clear()
        .envs(provider::env_for(cfg, m.provider));
    if m.provider == Provider::Fake {
        cmd.env("SWARP_MODEL", m.model.replace("{effort}", effort.as_str()));
    }
    if m.provider == Provider::Agy {
        let vars = proxy::env(
            &cfg.agy_allowed_requests,
            &cfg.agy_vendor_domains,
            iso.path(),
        )
        .map_err(|e| format!("egress filter: {e}"))?;
        cmd.envs(vars);
    }
    cmd.env("XDG_CONFIG_HOME", iso.path().join("config"))
        .env("XDG_CACHE_HOME", iso.path().join("cache"))
        .env("XDG_DATA_HOME", iso.path().join("data"))
        .env("TMPDIR", iso.path().join("tmp"));
    if let Some(files) = allowed_files.filter(|f| !f.is_empty()) {
        cmd.env("SWARP_REPO_ROOT", &p.repo)
            .env("SWARP_ALLOWED_FILES", files.join("\n"));
    }
    let stdin = (m.provider == Provider::Fake).then_some(prompt.as_bytes());
    // For agy a backstop only: its own --print-timeout normally ends it first, with its usage.
    let grace = if m.provider == Provider::Agy { 120 } else { 0 };
    let ran = process::run_timeout(cmd, stdin, timeout_s + grace);
    match ran {
        Ok(Some(out)) => Ok(out),
        Ok(None) => Err(format!("timeout after {timeout_s} s")),
        Err(e) => Err(format!("cannot start the worker: {e}")),
    }
}

/// Agy workers that may run at once in one repository.
pub const AGY_SLOTS: usize = 2;

/// Holds one of the repository's agy worker slots until dropped, waiting for one to free up.
fn agy_slot(p: &Paths) -> std::io::Result<std::fs::File> {
    std::fs::create_dir_all(&p.dir)?;
    let mut told = false;
    loop {
        for n in 0..AGY_SLOTS {
            let f = std::fs::File::create(p.dir.join(format!("agy-slot-{n}.lock")))?;
            match f.try_lock() {
                Ok(()) => return Ok(f),
                Err(std::fs::TryLockError::WouldBlock) => {}
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
        if !std::mem::replace(&mut told, true) {
            eprintln!(
                "{AGY_SLOTS} agy workers already run in this repository: waiting for one to end"
            );
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}

fn write_if_changed(path: &Path, content: &str) -> std::io::Result<()> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if std::fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(());
    }
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

/// Writes agy's worker agent and guard hook under `.agents/` in `repo`, kept out of git.
pub fn setup_agy(repo: &Path, guard_bin: &Path) -> Result<()> {
    static SETUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _g = SETUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let agents = repo.join(".agents").join("agents");
    std::fs::create_dir_all(&agents)
        .with_context(|| format!("cannot create {}", agents.display()))?;
    write_if_changed(
        &agents.join("worker.md"),
        "---\nname: worker\ndescription: Worker agent\ntools: [read_file, edit_file, write_file, run_command, finish]\n---\n",
    )?;
    let guard = format!(
        "{} guard --format agy",
        provider::shell_quote(&guard_bin.to_string_lossy())
    );
    let hooks = json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": guard}]}]}});
    write_if_changed(
        &repo.join(".agents").join("hooks.json"),
        &format!("{}\n", serde_json::to_string_pretty(&hooks)?),
    )?;
    state::exclude(repo, ".agents/")
}

fn sessions_file(p: &Paths) -> PathBuf {
    p.dir.join("sessions")
}

fn kept_sessions(p: &Paths) -> Vec<String> {
    std::fs::read_to_string(sessions_file(p))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn write_sessions(p: &Paths, ids: &[String]) {
    let _ = std::fs::create_dir_all(&p.dir);
    let _ = state::exclude(&p.repo, ".swarp/");
    let _ = std::fs::write(
        sessions_file(p),
        ids.iter().map(|i| format!("{i}\n")).collect::<String>(),
    );
}

fn remember(p: &Paths, id: &str) {
    let mut ids = kept_sessions(p);
    if !ids.iter().any(|i| i == id) {
        ids.push(id.to_string());
        write_sessions(p, &ids);
    }
}

/// Deletes a worker's saved conversation; `all` deletes every conversation kept for this repository.
pub fn forget(cfg: &Config, p: &Paths, id: &str) {
    let kept = kept_sessions(p);
    let targets = if id == "all" {
        kept.clone()
    } else {
        vec![id.to_string()]
    };
    for sid in &targets {
        delete_agy_conversation(cfg, sid);
    }
    write_sessions(
        p,
        &kept
            .into_iter()
            .filter(|s| !targets.contains(s))
            .collect::<Vec<_>>(),
    );
}

pub(crate) fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

fn delete_agy_conversation(cfg: &Config, id: &str) {
    let (true, Some(dir)) = (is_uuid(id), cfg.agy_state_dir()) else {
        return;
    };
    let _ = std::fs::remove_dir_all(dir.join("brain").join(id));
    let _ = std::fs::remove_file(dir.join("conversations").join(format!("{id}.db")));
    let _ = std::fs::remove_file(dir.join("presence").join(format!("{id}.lock")));
}

pub fn ledger_rows(p: &Paths) -> Vec<Value> {
    std::fs::read_to_string(p.dir.join("ledger.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn append_ledger(
    p: &Paths,
    provider: Provider,
    model: &str,
    effort: Effort,
    parsed: &Parsed,
    resumed: bool,
    seconds: f64,
    failed: Option<&str>,
) {
    // A resumed conversation reports running totals: record only what this call added.
    let rows = if resumed { ledger_rows(p) } else { Vec::new() };
    let earlier = |key: &str| -> u64 {
        rows.iter()
            .filter(|v| v["session"] == parsed.session.as_deref().unwrap_or("-"))
            .filter_map(|v| v[key].as_u64())
            .sum()
    };
    let added = |key: &str, total: u64| total.saturating_sub(earlier(key));
    let entry = json!({
        "ts": state::rfc3339(state::now()),
        "provider": provider,
        "model_id": model,
        "resolved_model": parsed.resolved_model,
        "effort": effort.as_str(),
        "session": parsed.session,
        "input_tokens": added("input_tokens", parsed.input_tokens),
        "output_tokens": added("output_tokens", parsed.output_tokens),
        "cache_read_tokens": added("cache_read_tokens", parsed.cache_read_tokens),
        "cost_usd": parsed.cost_usd,
        "seconds": seconds,
        "limit_hit": parsed.limit_hit,
        "failed": failed,
    });
    let _ = std::fs::create_dir_all(&p.dir);
    let _ = state::exclude(&p.repo, ".swarp/");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p.dir.join("ledger.jsonl"))
    {
        let _ = writeln!(f, "{entry}");
    }
}

pub(crate) struct TempDirGuard(PathBuf);

impl TempDirGuard {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A private temporary directory, deleted when dropped.
pub(crate) fn private_tempdir() -> std::io::Result<TempDirGuard> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let base = if Path::new("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    loop {
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = base.join(format!("swarp-{}-{nanos:x}-{seq}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
                }
                return Ok(TempDirGuard(dir));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}
