//! Parallel task scheduler (`relay run`) and plan control commands (`next`, `approve`, `skip`, `land`, `wait`).

use crate::config::{Config, Provider};
use crate::git;
use crate::pipeline::{self, Ctx, TaskResult};
use crate::plan::{self, Plan, Status};
use crate::quota;
use crate::state::{self, Paths};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    Claude,
    Agy,
}

fn host_pool(cfg: &Config, host: Host) -> String {
    match host {
        Host::Claude => "claude".to_string(),
        Host::Agy => cfg
            .models
            .iter()
            .find(|m| m.provider == Provider::Agy && m.tier == 1)
            .or_else(|| cfg.models.iter().find(|m| m.provider == Provider::Agy))
            .map(|m| m.pool.clone())
            .unwrap_or_else(|| "agy".to_string()),
    }
}

fn merged_count(plan: &Plan) -> usize {
    plan.tasks
        .iter()
        .filter(|t| t.rt.status == Status::Merged)
        .count()
}

fn all_terminal(plan: &Plan) -> bool {
    plan.tasks
        .iter()
        .all(|t| matches!(t.rt.status, Status::Merged | Status::Skipped))
}

fn append_run_event(
    cfg: &Config,
    paths: &Paths,
    event: &str,
    host: &str,
    merged: usize,
) -> Result<()> {
    let q = quota::read_all(cfg, paths);
    let windows: Vec<Value> = q
        .get(host)
        .map(|pq| {
            pq.windows
                .iter()
                .map(|w| {
                    json!({
                        "name": w.name,
                        "left": w.left,
                        "resets_at": w.resets_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let entry = json!({
        "ts": state::now(),
        "event": event,
        "host": host,
        "merged": merged,
        "windows": windows,
    });
    let line = serde_json::to_string(&entry)?;
    std::fs::create_dir_all(&paths.dir)
        .with_context(|| format!("cannot create {}", paths.dir.display()))?;
    let path = paths.dir.join("runs.jsonl");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    writeln!(file, "{line}").with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn wait_seconds(cfg: &Config, paths: &Paths) -> u64 {
    let now = state::now();
    let q = quota::read_all(cfg, paths);
    let earliest = q
        .values()
        .flat_map(|pq| {
            pq.paused_until
                .into_iter()
                .chain(pq.windows.iter().filter_map(|w| w.resets_at))
        })
        .filter(|&ts| ts > now)
        .min();
    match earliest {
        Some(ts) => ((ts - now) as u64).clamp(1, 3600) + wake_jitter(cfg.wake_jitter_s),
        None => 60,
    }
}

fn wake_jitter(max_s: u64) -> u64 {
    if max_s == 0 {
        return 0;
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64);
    (nanos.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20) % (max_s + 1)
}

/// Runs ready tasks in parallel up to `parallel` threads, sleeping on quota exhaustion.
/// Returns exit code `0` when all tasks are merged/skipped, or `3` when remaining tasks are blocked/unapproved.
pub fn run(start: &Path, parallel: usize, host: Host) -> Result<i32> {
    if parallel == 0 {
        bail!("parallel must be at least 1");
    }
    let paths = state::paths(start)?;
    let cfg = crate::config::load(&paths.repo)?;
    let plan = plan::load(&paths)?;
    let _lock = state::lock(&paths)?;
    let _integration = git::ensure_integration(&paths, &plan.slug)?;

    let pool = host_pool(&cfg, host);
    append_run_event(&cfg, &paths, "start", &pool, merged_count(&plan))?;

    let ctx = Arc::new(Ctx {
        cfg,
        paths,
        host_pool: pool,
        plan: Mutex::new(plan),
        merge_lock: Mutex::new(()),
    });

    let mut in_flight: HashSet<String> = HashSet::new();
    let mut waiting: HashSet<String> = HashSet::new();
    let mut first_err: Option<anyhow::Error> = None;

    let exit_code = std::thread::scope(|scope| -> i32 {
        let (tx, rx) = mpsc::channel::<(String, Result<TaskResult>)>();
        loop {
            let (done, ready_ids) = {
                let guard = ctx.plan.lock().unwrap();
                let done = all_terminal(&guard);
                let ready: Vec<String> = plan::ready(&guard)
                    .into_iter()
                    .map(|t| t.id.clone())
                    .filter(|id| !in_flight.contains(id) && !waiting.contains(id))
                    .collect();
                (done, ready)
            };

            if first_err.is_none() {
                for id in ready_ids {
                    if in_flight.len() >= parallel {
                        break;
                    }
                    in_flight.insert(id.clone());
                    let ctx_c = Arc::clone(&ctx);
                    let tx_c = tx.clone();
                    scope.spawn(move || {
                        let res = pipeline::run_task(&ctx_c, &id);
                        let _ = tx_c.send((id, res));
                    });
                }
            }

            if !in_flight.is_empty() {
                let (tid, res) = rx.recv().expect("worker sender alive");
                in_flight.remove(&tid);
                match res {
                    Ok(TaskResult::Waiting) => {
                        waiting.insert(tid);
                    }
                    Ok(TaskResult::Merged) => {
                        waiting.clear();
                    }
                    Ok(TaskResult::Blocked | TaskResult::NeedsApproval) => {}
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
                continue;
            }

            if first_err.is_some() {
                return 2;
            }
            if done {
                return 0;
            }
            if !waiting.is_empty() {
                let secs = wait_seconds(&ctx.cfg, &ctx.paths);
                std::thread::sleep(Duration::from_secs(secs));
                waiting.clear();
                continue;
            }
            return 3;
        }
    });

    let merged = {
        let guard = ctx.plan.lock().unwrap();
        merged_count(&guard)
    };
    append_run_event(&ctx.cfg, &ctx.paths, "end", &ctx.host_pool, merged)?;

    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(exit_code)
}

/// Returns the next step as JSON: `{"task","step"}` or `{"step":"done"|"blocked"|"waiting"}`.
pub fn next(start: &Path) -> Result<Value> {
    let paths = state::paths(start)?;
    let cfg = crate::config::load(&paths.repo)?;
    let plan = plan::load(&paths)?;
    let ready = plan::ready(&plan);
    if let Some(task) = ready.first() {
        let step = pipeline::next_step(task, &cfg);
        return Ok(json!({
            "task": task.id,
            "step": step.as_str(),
        }));
    }
    if all_terminal(&plan) {
        return Ok(json!({ "step": "done" }));
    }
    if plan
        .tasks
        .iter()
        .any(|t| t.rt.status == Status::NeedsApproval && !t.rt.approved)
    {
        return Ok(json!({ "step": "waiting" }));
    }
    Ok(json!({ "step": "blocked" }))
}

/// Unblocks a `Blocked` task (resetting attempts and arbiter state) or approves a `NeedsApproval` task.
pub fn approve(start: &Path, task_id: &str) -> Result<()> {
    let paths = state::paths(start)?;
    let _lock = state::lock(&paths)?;
    let mut plan = plan::load(&paths)?;
    let task = plan
        .tasks
        .iter_mut()
        .find(|t| t.id == task_id)
        .with_context(|| format!("unknown task {task_id}"))?;

    match task.rt.status {
        Status::Blocked => {
            task.rt.status = Status::Todo;
            task.rt.attempts = 0;
            task.rt.disputes = 0;
            task.rt.review_rounds = 0;
            task.rt.arbiter_used = false;
            task.rt.feedback = None;
        }
        Status::NeedsApproval => {
            task.rt.approved = true;
        }
        other => {
            bail!("task {task_id} is {other:?}, cannot approve");
        }
    }

    plan::save(&paths, &plan)?;
    state::journal(&paths, task_id, "approve", "ok")?;
    Ok(())
}

/// Marks `task_id` as `Skipped`.
pub fn skip(start: &Path, task_id: &str) -> Result<()> {
    let paths = state::paths(start)?;
    let _lock = state::lock(&paths)?;
    let mut plan = plan::load(&paths)?;
    let task = plan
        .tasks
        .iter_mut()
        .find(|t| t.id == task_id)
        .with_context(|| format!("unknown task {task_id}"))?;
    task.rt.status = Status::Skipped;
    plan::save(&paths, &plan)?;
    state::journal(&paths, task_id, "skip", "ok")?;
    Ok(())
}

/// Lands a finished plan: merges its integration branch into the main checkout's branch, removes its
/// worktrees and branches, and archives the plan and its escalations under `.relay/plans/`.
pub fn land(start: &Path) -> Result<String> {
    let paths = state::paths(start)?;
    let _lock = state::lock(&paths)?;
    let plan = plan::load(&paths).context("no plan imported")?;
    let open: Vec<&str> = plan
        .tasks
        .iter()
        .filter(|t| !matches!(t.rt.status, Status::Merged | Status::Skipped))
        .map(|t| t.id.as_str())
        .collect();
    if !open.is_empty() {
        bail!("plan {} is not finished: {} must be merged or skipped", plan.slug, open.join(", "));
    }
    let ids: Vec<String> = plan.tasks.iter().map(|t| t.id.clone()).collect();
    let target = git::land(&paths, &plan.slug, &ids)?;

    let archive = paths.dir.join("plans");
    std::fs::create_dir_all(&archive).with_context(|| format!("cannot create {}", archive.display()))?;
    let stem = format!("{}-{}", plan.slug, state::now());
    std::fs::rename(paths.dir.join("plan.json"), archive.join(format!("{stem}.json")))
        .context("cannot archive plan.json")?;
    let esc = paths.dir.join("escalations");
    if esc.exists() {
        std::fs::rename(&esc, archive.join(format!("{stem}-escalations")))
            .context("cannot archive escalations")?;
    }
    state::journal(&paths, &plan.slug, "land", &target)?;
    let merged = plan.tasks.iter().filter(|t| t.rt.status == Status::Merged).count();
    Ok(format!("landed {} into {target}: {merged}/{} tasks merged", plan.slug, plan.tasks.len()))
}

/// Blocks until no run holds the lock or `max_secs` elapse. Returns true when no run is active.
pub fn wait(start: &Path, max_secs: u64) -> Result<bool> {
    let paths = state::paths(start)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(max_secs);
    loop {
        match state::lock(&paths) {
            Ok(_lock) => return Ok(true),
            Err(e) if format!("{e:#}").contains("another relay run is active") => {}
            Err(e) => return Err(e),
        }
        if std::time::Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
