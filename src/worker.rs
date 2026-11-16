//! End-to-end worker invocation, schema verification, agy workspace setup, and ledger logging.

use crate::config::{Config, Provider};
use crate::gates;
use crate::plan::Task;
use crate::prompts;
use crate::proxy;
use crate::provider::{self, CallSpec, Effort, Parsed};
use crate::router::Role;
use crate::state::{self, Paths};
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

#[derive(Debug, Clone)]
pub struct Outcome {
    pub output: Option<Value>,
    pub session: Option<String>,
    pub limit_hit: bool,
    pub failed: Option<String>,
}

fn role_str(role: Role) -> &'static str {
    match role {
        Role::TestAuthor => "test_author",
        Role::Implementer => "implementer",
        Role::Reviewer => "reviewer",
        Role::Arbiter => "arbiter",
    }
}

fn provider_str(p: Provider) -> &'static str {
    match p {
        Provider::Claude => "claude",
        Provider::Agy => "agy",
        Provider::Fake => "fake",
    }
}

/// Writes `.agents/{agents/{worker,reader}.md,hooks.json}` in `wt` and excludes `.agents/`.
pub fn setup_agy(wt: &Path, self_bin: &Path) -> Result<()> {
    let agents_dir = wt.join(".agents").join("agents");
    std::fs::create_dir_all(&agents_dir)
        .with_context(|| format!("cannot create {}", agents_dir.display()))?;

    let worker_md = "\
---
name: worker
description: Worker agent
tools: [read_file, edit_file, write_file, run_command, finish]
---
";
    let reader_md = "\
---
name: reader
description: Read-only agent
tools: [read_file, finish]
---
";
    std::fs::write(agents_dir.join("worker.md"), worker_md)
        .context("cannot write worker.md")?;
    std::fs::write(agents_dir.join("reader.md"), reader_md)
        .context("cannot write reader.md")?;
    let _ = std::fs::remove_file(agents_dir.join("relay-worker.md"));
    let _ = std::fs::remove_file(agents_dir.join("relay-reader.md"));

    let guard_cmd = format!(
        "{} guard --format agy",
        provider::shell_quote(&self_bin.to_string_lossy())
    );
    let hooks = json!({
        "hooks": {
            "PreToolUse": [{
                "matcher": "*",
                "hooks": [{
                    "type": "command",
                    "command": guard_cmd,
                }]
            }]
        }
    });
    let hooks_path = wt.join(".agents").join("hooks.json");
    std::fs::write(&hooks_path, format!("{}\n", serde_json::to_string_pretty(&hooks)?))
        .with_context(|| format!("cannot write {}", hooks_path.display()))?;

    state::exclude(wt, ".agents/")?;
    Ok(())
}

fn next_run_index(runs_dir: &Path) -> u32 {
    let Ok(entries) = std::fs::read_dir(runs_dir) else {
        return 1;
    };
    let mut max_n = 0_u32;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some((prefix, _)) = name.split_once('-')
            && let Ok(n) = prefix.parse::<u32>()
        {
            max_n = max_n.max(n);
        }
    }
    max_n + 1
}

fn validate_schema(schema: &Value, val: &Value) -> bool {
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.iter().any(|item| item == val)
    {
        return false;
    }

    if let Some(ty) = schema.get("type").and_then(Value::as_str) {
        let ok = match ty {
            "object" => val.is_object(),
            "array" => val.is_array(),
            "string" => val.is_string(),
            "boolean" => val.is_boolean(),
            "integer" => val.as_i64().is_some() || val.as_u64().is_some(),
            "number" => val.is_number(),
            "null" => val.is_null(),
            _ => false,
        };
        if !ok {
            return false;
        }
    }

    if let Some(obj) = val.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            for key in required {
                let Some(key_str) = key.as_str() else {
                    return false;
                };
                if !obj.contains_key(key_str) {
                    return false;
                }
            }
        }
        let props = schema.get("properties").and_then(Value::as_object);
        let no_extra = schema.get("additionalProperties").and_then(Value::as_bool) == Some(false);
        for (k, v) in obj {
            if let Some(prop_schema) = props.and_then(|p| p.get(k)) {
                if !validate_schema(prop_schema, v) {
                    return false;
                }
            } else if no_extra {
                return false;
            }
        }
    }

    if let Some(arr) = val.as_array()
        && let Some(item_schema) = schema.get("items")
    {
        for item in arr {
            if !validate_schema(item_schema, item) {
                return false;
            }
        }
    }

    true
}

fn build_protected(cfg: &Config, task: &Task, role: Role) -> String {
    let mut globs = cfg.protected_globs.clone();
    if role == Role::Implementer && task.rt.test_family.is_some() {
        globs.extend(task.tests.iter().cloned());
        globs.extend(cfg.test_globs.iter().cloned());
    }
    globs.join("\n")
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn remove_path_if_exists(path: &Path, allow_dir: bool) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        let _ = std::fs::remove_file(path);
    } else if allow_dir {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// Deletes a saved agy conversation.
pub fn forget_session(cfg: &Config, id: &str) {
    if !is_uuid(id) {
        return;
    }
    let Some(state_dir) = cfg.agy_state_dir() else {
        return;
    };
    remove_path_if_exists(&state_dir.join("brain").join(id), true);
    remove_path_if_exists(&state_dir.join("conversations").join(format!("{id}.db")), false);
    remove_path_if_exists(&state_dir.join("presence").join(format!("{id}.lock")), false);
}

#[allow(clippy::too_many_arguments)]
fn append_ledger(
    p: &Paths,
    task: &Task,
    role: Role,
    model_cfg: &crate::config::ModelCfg,
    effort: Effort,
    parsed: &Parsed,
    duration_s: f64,
    limit_hit: bool,
    failed: Option<&str>,
    degraded: bool,
    resumed: bool,
) {
    // A resumed conversation reports its running totals: record only what this call added.
    let before = |key: &str| -> u64 {
        let Some(sid) = parsed.session.as_deref().filter(|_| resumed) else { return 0 };
        std::fs::read_to_string(p.dir.join("ledger.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["session"] == sid)
            .filter_map(|v| v[key].as_u64())
            .sum()
    };
    let added = |key: &str, total: u64| total.saturating_sub(before(key));
    let entry = json!({
        "ts": state::rfc3339(state::now()),
        "task": task.id,
        "role": role_str(role),
        "model_id": model_cfg.id,
        "provider": provider_str(model_cfg.provider),
        "effort": effort.as_str(),
        "tier": model_cfg.tier,
        "attempt": task.rt.attempts,
        "session": parsed.session,
        "input_tokens": added("input_tokens", parsed.input_tokens),
        "output_tokens": added("output_tokens", parsed.output_tokens),
        "cache_read_tokens": added("cache_read_tokens", parsed.cache_read_tokens),
        "cost_usd": parsed.cost_usd,
        "duration_s": duration_s,
        "limit_hit": limit_hit,
        "failed": failed,
        "degraded": degraded,
    });
    if let Ok(line) = serde_json::to_string(&entry)
        && let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(p.dir.join("ledger.jsonl"))
    {
        let _ = f.write_all(format!("{line}\n").as_bytes());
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

pub(crate) fn neutral_tempdir() -> std::io::Result<TempDirGuard> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let base = if Path::new("/tmp").is_dir() {
        PathBuf::from("/tmp")
    } else {
        std::env::temp_dir()
    };
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    for _ in 0..16 {
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = base.join(format!("iso-{pid}-{nanos:x}-{seq}"));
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
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to create neutral tempdir",
    ))
}

fn is_git_tracked(wt: &Path, rel: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(wt)
        .args(["ls-files", "--error-unmatch", "--", rel])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn cleanup_agy_worktree_files(wt: &Path) {
    for rel in [
        ".agents/agents/worker.md",
        ".agents/agents/reader.md",
        ".agents/hooks.json",
    ] {
        let full = wt.join(rel);
        if full.exists() && !is_git_tracked(wt, rel) {
            let _ = std::fs::remove_file(&full);
        }
    }
    for rel_dir in [".agents/agents", ".agents"] {
        let dir = wt.join(rel_dir);
        if let Ok(mut it) = std::fs::read_dir(&dir)
            && it.next().is_none()
        {
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

/// Executes one worker call end to end, saving run artifacts and appending to `.relay/ledger.jsonl`.
#[allow(clippy::too_many_arguments)]
pub fn call(
    cfg: &Config,
    p: &Paths,
    wt: &Path,
    task: &Task,
    role: Role,
    model: usize,
    effort: Effort,
    prompt: &str,
    resume: Option<&str>,
    degraded: bool,
) -> Outcome {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("relay"));
    let _hook_dir = neutral_tempdir().ok();
    let guard_bin = _hook_dir
        .as_ref()
        .and_then(|d| {
            let link = d.path().join("hook");
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&exe, &link).ok().map(|()| link)
            }
            #[cfg(not(unix))]
            {
                None::<PathBuf>
            }
        })
        .unwrap_or(exe);
    call_with_guard(cfg, p, wt, task, role, model, effort, prompt, resume, degraded, &guard_bin)
}

/// Like [`call`], using `guard_bin` as the executable path in PreToolUse guard hooks.
#[allow(clippy::too_many_arguments)]
pub fn call_with_guard(
    cfg: &Config,
    p: &Paths,
    wt: &Path,
    task: &Task,
    role: Role,
    model: usize,
    effort: Effort,
    prompt: &str,
    resume: Option<&str>,
    degraded: bool,
    guard_bin: &Path,
) -> Outcome {
    let t0 = Instant::now();
    let model_cfg = &cfg.models[model];
    let r_str = role_str(role);
    let read_only = matches!(role, Role::Reviewer | Role::Arbiter);
    let protected = build_protected(cfg, task, role);

    let runs_dir = p.dir.join("runs").join(&task.id);
    let _ = std::fs::create_dir_all(&runs_dir);
    let n = next_run_index(&runs_dir);
    let stem = format!("{n}-{r_str}");
    let _ = std::fs::write(runs_dir.join(format!("{stem}.prompt")), prompt);
    let out_path = runs_dir.join(format!("{stem}.out"));

    struct GuardCtxFile(Option<PathBuf>);
    impl Drop for GuardCtxFile {
        fn drop(&mut self) {
            if let Some(path) = &self.0 {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    let mut prep_err: Option<String> = None;
    let mut prep_detail: Option<String> = None;
    let mut cmd_and_stdin: Option<(Command, Option<&[u8]>)> = None;
    let mut _guard_ctx_file = GuardCtxFile(None);
    let mut _isolated_env_dir: Option<TempDirGuard> = None;

    match model_cfg.provider {
        Provider::Fake => match cfg.fake_command.as_deref() {
            Some(fake_cmd) => {
                let mut cmd = Command::new("sh");
                cmd.args(["-c", fake_cmd]);
                cmd.current_dir(wt);
                cmd.env_clear();
                for (k, v) in provider::env_for(cfg, Provider::Fake) {
                    cmd.env(k, v);
                }
                cmd.env("RELAY_WORKTREE", wt);
                cmd.env("RELAY_PROTECTED", &protected);
                cmd.env("RELAY_ROLE", r_str);
                cmd.env(
                    "RELAY_MODEL",
                    model_cfg.model.replace("{effort}", effort.as_str()),
                );
                cmd_and_stdin = Some((cmd, Some(prompt.as_bytes())));
            }
            None => prep_err = Some("missing fake_command".to_string()),
        },
        Provider::Claude | Provider::Agy => {
            if model_cfg.provider == Provider::Claude {
                cleanup_agy_worktree_files(wt);
            }
            if model_cfg.provider == Provider::Agy
                && let Err(e) = setup_agy(wt, guard_bin)
            {
                prep_err = Some("worker setup failed".to_string());
                prep_detail = Some(format!("setup_agy: {e:#}"));
            }
            let iso_dir = if prep_err.is_none() {
                match neutral_tempdir() {
                    Ok(d) => {
                        let ok = ["config", "cache", "data", "tmp"]
                            .into_iter()
                            .try_for_each(|sub| std::fs::create_dir_all(d.path().join(sub)));
                        if let Err(e) = ok {
                            prep_err = Some("worker setup failed".to_string());
                            prep_detail = Some(format!("isolated env dir: {e}"));
                            None
                        } else {
                            Some(d)
                        }
                    }
                    Err(e) => {
                        prep_err = Some("worker setup failed".to_string());
                        prep_detail = Some(format!("isolated env tempdir: {e}"));
                        None
                    }
                }
            } else {
                None
            };
            if prep_err.is_none()
                && let Some(iso) = iso_dir
            {
                let guards_dir = p.dir.join("guards");
                if let Err(e) = std::fs::create_dir_all(&guards_dir) {
                    prep_err = Some("worker setup failed".to_string());
                    prep_detail = Some(format!("cannot create {}: {e}", guards_dir.display()));
                } else {
                    let canonical_wt = std::fs::canonicalize(wt).unwrap_or_else(|_| wt.to_path_buf());
                    let ctx_path = guards_dir.join(format!("{}.json", state::guard_key(wt)));
                    let protected_list: Vec<&str> =
                        protected.lines().filter(|l| !l.trim().is_empty()).collect();
                    let ctx_json = json!({
                        "worktree": canonical_wt.to_string_lossy(),
                        "protected": protected_list,
                    });
                    if let Err(e) = std::fs::write(&ctx_path, ctx_json.to_string()) {
                        prep_err = Some("worker setup failed".to_string());
                        prep_detail = Some(format!("cannot write {}: {e}", ctx_path.display()));
                    } else {
                        _guard_ctx_file = GuardCtxFile(Some(ctx_path));
                        let spec = CallSpec {
                            model: model_cfg,
                            effort,
                            prompt,
                            schema: prompts::schema(role),
                            resume,
                            read_only,
                            guard_bin,
                        };
                        let argv = provider::argv(&spec);
                        let mut cmd = Command::new(&argv[0]);
                        cmd.args(&argv[1..]);
                        cmd.current_dir(wt);
                        cmd.env_clear();
                        for (k, v) in provider::env_for(cfg, model_cfg.provider) {
                            cmd.env(k, v);
                        }
                        if model_cfg.provider == Provider::Agy {
                            match proxy::env(&cfg.agy_allowed_requests, &cfg.agy_passthrough_hosts, iso.path()) {
                                Ok(vars) => {
                                    for (k, v) in vars {
                                        cmd.env(k, v);
                                    }
                                }
                                Err(e) => {
                                    prep_err = Some("worker setup failed".to_string());
                                    prep_detail = Some(format!("egress filter: {e}"));
                                }
                            }
                        }
                        if role == Role::Implementer {
                            let mut cmds = task.verify.clone();
                            cmds.extend(cfg.gates.iter().filter(|g| !task.verify.contains(g)).cloned());
                            let src = std::env::current_exe().unwrap_or_default();
                            if let Ok(bin) = crate::check::install(&src, &iso.path().join("bin"), &cmds, cfg.gate_timeout_s) {
                                let path = cmd
                                    .get_envs()
                                    .find(|(k, _)| *k == "PATH")
                                    .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
                                    .unwrap_or_default();
                                cmd.env("PATH", format!("{}:{path}", bin.display()));
                            }
                        }
                        cmd.env("XDG_CONFIG_HOME", iso.path().join("config"));
                        cmd.env("XDG_CACHE_HOME", iso.path().join("cache"));
                        cmd.env("XDG_DATA_HOME", iso.path().join("data"));
                        cmd.env("TMPDIR", iso.path().join("tmp"));
                        _isolated_env_dir = Some(iso);
                        cmd_and_stdin = Some((cmd, None));
                    }
                }
            }
        }
    }

    let mut parsed = Parsed::default();
    let mut output: Option<Value> = None;
    let mut limit_hit = false;
    let failed: Option<String>;

    if let Some(reason) = prep_err {
        let log_line = prep_detail.as_deref().unwrap_or(&reason);
        let _ = std::fs::write(&out_path, format!("{log_line}\n"));
        failed = Some(reason);
    } else if let Some((cmd, stdin_bytes)) = cmd_and_stdin {
        let ran = match &_isolated_env_dir {
            #[cfg(unix)]
            Some(iso) if model_cfg.provider == Provider::Agy => {
                gates::run_detached(cmd, stdin_bytes, cfg.worker_timeout_s, iso.path())
            }
            _ => gates::run_timeout(cmd, stdin_bytes, cfg.worker_timeout_s),
        };
        match ran {
            Ok(Some(out)) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                let raw = if stderr.is_empty() {
                    stdout.into_owned()
                } else if stdout.is_empty() {
                    stderr.into_owned()
                } else {
                    format!("{stdout}\n[stderr]\n{stderr}")
                };
                let _ = std::fs::write(&out_path, &raw);

                parsed = provider::parse(
                    model_cfg.provider,
                    &String::from_utf8_lossy(&out.stdout),
                );
                let stderr_lower = String::from_utf8_lossy(&out.stderr).to_ascii_lowercase();
                let stderr_unavail = (!out.status.success() || parsed.error.is_some())
                    && (provider::is_auth_error(&stderr_lower)
                        || stderr_lower.contains("usage limit")
                        || stderr_lower.contains("rate limit")
                        || stderr_lower.contains("resource_exhausted"));
                limit_hit = parsed.limit_hit || stderr_unavail;

                if limit_hit {
                    failed = parsed.error.clone().or_else(|| Some("limit hit".into()));
                } else {
                    let schema_val: Value = serde_json::from_str(prompts::schema(role))
                        .expect("role schema is valid JSON");
                    match parsed.structured.clone() {
                        Some(val) if validate_schema(&schema_val, &val) => {
                            output = Some(val);
                            failed = None;
                        }
                        _ => {
                            failed = Some("no structured output".to_string());
                        }
                    }
                }
            }
            Ok(None) => {
                let _ = std::fs::write(&out_path, "timeout\n");
                failed = Some("timeout".to_string());
            }
            Err(e) => {
                let msg = format!("spawn: {e}");
                let _ = std::fs::write(&out_path, format!("{msg}\n"));
                limit_hit = true;
                failed = Some(msg);
            }
        }
    } else {
        failed = Some("internal error".to_string());
    }

    // An implementer's conversation is kept for its retries; the pipeline deletes it when the task ends.
    if model_cfg.provider == Provider::Agy
        && (role != Role::Implementer || failed.is_some())
        && let Some(id) = parsed.session.as_deref()
    {
        forget_session(cfg, id);
    }

    append_ledger(
        p,
        task,
        role,
        model_cfg,
        effort,
        &parsed,
        t0.elapsed().as_secs_f64(),
        limit_hit,
        failed.as_deref(),
        degraded,
        resume.is_some(),
    );

    Outcome {
        output,
        session: parsed.session,
        limit_hit,
        failed,
    }
}
