//! Per-task pipeline state machine: tests, implementation, gates, review, arbitration, and merge.

use crate::config::{Config, Provider};
use crate::gates;
use crate::git::{self, Merge};
use crate::plan::{self, Difficulty, Kind, Plan, Status, Task};
use crate::prompts;
use crate::provider::Effort;
use crate::quota::{self, QuotaView};
use crate::router::{self, Request, Role};
use crate::state::{self, Paths};
use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    WriteTests,
    Implement,
    RunGates,
    Review,
    Arbitrate,
    AwaitApproval,
    Merge,
    Done,
    Block(String),
}

impl Step {
    /// Returns the snake_case step name used by `relay next`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Step::WriteTests => "write_tests",
            Step::Implement => "implement",
            Step::RunGates => "run_gates",
            Step::Review => "review",
            Step::Arbitrate => "arbitrate",
            Step::AwaitApproval => "await_approval",
            Step::Merge => "merge",
            Step::Done => "done",
            Step::Block(_) => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskResult {
    Merged,
    Blocked,
    NeedsApproval,
    Waiting,
}

pub struct Ctx {
    pub cfg: Config,
    pub paths: Paths,
    pub host_pool: String,
    pub plan: Mutex<Plan>,
    pub merge_lock: Mutex<()>,
}

/// Pure transition function: decides the next step for `t` from its runtime state.
pub fn next_step(t: &Task, cfg: &Config) -> Step {
    match t.rt.status {
        Status::Merged | Status::Skipped => return Step::Done,
        Status::Blocked => {
            return Step::Block(
                t.rt.feedback
                    .clone()
                    .unwrap_or_else(|| "blocked".to_string()),
            );
        }
        Status::NeedsApproval => {
            return if t.rt.approved {
                Step::Merge
            } else {
                Step::AwaitApproval
            };
        }
        Status::Todo | Status::Tests | Status::Impl | Status::Gates | Status::Review => {}
    }

    let max_attempts = if t.rt.arbiter_used {
        cfg.max_attempts.saturating_add(2)
    } else {
        cfg.max_attempts
    };
    if t.rt.attempts >= max_attempts {
        if t.rt.arbiter_used {
            return Step::Block(format!("max attempts ({max_attempts}) reached"));
        }
        return Step::Arbitrate;
    }
    if t.rt.disputes >= 2 {
        if t.rt.arbiter_used {
            return Step::Block("repeated test dispute after arbiter".to_string());
        }
        return Step::Arbitrate;
    }
    if t.rt.status == Status::Review && t.rt.review_rounds >= 2 {
        if t.rt.arbiter_used {
            return Step::Block("review changes requested after arbiter".to_string());
        }
        return Step::Arbitrate;
    }

    match t.rt.status {
        Status::Todo if t.kind == Kind::Code && t.difficulty == Difficulty::Hard => Step::WriteTests,
        Status::Todo => Step::Implement,
        Status::Tests => Step::WriteTests,
        Status::Impl => Step::Implement,
        Status::Gates => Step::RunGates,
        Status::Review => Step::Review,
        Status::Merged | Status::Skipped | Status::Blocked | Status::NeedsApproval => {
            unreachable!()
        }
    }
}

fn effort_for(role: Role, task: &Task) -> Effort {
    match (task.kind, role) {
        (Kind::Mechanical, Role::TestAuthor | Role::Implementer) => Effort::Medium,
        _ => Effort::High,
    }
}

fn compile_globs<'a>(
    patterns: impl IntoIterator<Item = &'a str>,
    match_basename: bool,
) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        let trimmed = pat.trim_end_matches('/');
        if pat.ends_with('/') && !trimmed.is_empty() {
            builder.add(
                GlobBuilder::new(&format!("{trimmed}/**"))
                    .literal_separator(true)
                    .build()
                    .with_context(|| format!("invalid glob {pat:?}"))?,
            );
            builder.add(
                GlobBuilder::new(trimmed)
                    .literal_separator(true)
                    .build()
                    .with_context(|| format!("invalid glob {pat:?}"))?,
            );
        } else {
            builder.add(
                GlobBuilder::new(pat)
                    .literal_separator(true)
                    .build()
                    .with_context(|| format!("invalid glob {pat:?}"))?,
            );
            if let Some(prefix) = trimmed.strip_suffix("/**")
                && !prefix.is_empty()
            {
                builder.add(
                    GlobBuilder::new(prefix)
                        .literal_separator(true)
                        .build()
                        .with_context(|| format!("invalid glob {pat:?}"))?,
                );
            }
            if match_basename && !pat.contains('/') {
                builder.add(
                    GlobBuilder::new(&format!("**/{pat}"))
                        .literal_separator(true)
                        .build()
                        .with_context(|| format!("invalid glob {pat:?}"))?,
                );
            }
        }
    }
    builder.build().context("failed to build globset")
}

fn snapshot_task(ctx: &Ctx, task_id: &str) -> Result<(String, Task)> {
    let plan = ctx.plan.lock().unwrap();
    let task = plan
        .tasks
        .iter()
        .find(|t| t.id == task_id)
        .with_context(|| format!("unknown task {task_id}"))?
        .clone();
    Ok((plan.slug.clone(), task))
}

fn update_task(
    ctx: &Ctx,
    task_id: &str,
    stage: &str,
    result: &str,
    edit: impl FnOnce(&mut Task),
) -> Result<()> {
    {
        let mut plan = ctx.plan.lock().unwrap();
        let task = plan
            .tasks
            .iter_mut()
            .find(|t| t.id == task_id)
            .with_context(|| format!("unknown task {task_id}"))?;
        let old = task.rt.last_call.clone();
        edit(task);
        if matches!(task.rt.status, Status::Merged | Status::Blocked | Status::Skipped) {
            task.rt.last_call = None;
        }
        if old != task.rt.last_call
            && let Some((_, sid)) = old
        {
            crate::worker::forget_session(&ctx.cfg, &sid);
        }
        plan::save(&ctx.paths, &plan)?;
    }
    state::journal(&ctx.paths, task_id, stage, result)?;
    Ok(())
}

fn pause_until_for(q: &QuotaView, pool: &str, now: i64, hit_count: u32) -> i64 {
    if let Some(pq) = q.get(pool) {
        let low_reset = pq
            .windows
            .iter()
            .filter(|w| w.left.is_some_and(|l| l <= 0.01))
            .filter_map(|w| w.resets_at.filter(|&r| r > now))
            .min();
        if let Some(ts) = low_reset {
            return ts;
        }
        let any_reset = pq
            .windows
            .iter()
            .filter_map(|w| w.resets_at.filter(|&r| r > now))
            .min();
        if let Some(ts) = any_reset {
            return ts;
        }
    }
    now + 900 * (1_i64 << hit_count.min(6))
}

struct CallResult {
    model_idx: usize,
    outcome: crate::worker::Outcome,
}

/// Routes a worker call with live quota and immediately pauses + reroutes on `limit_hit`.
fn call_with_reroute(
    ctx: &Ctx,
    wt: &Path,
    task: &Task,
    role: Role,
    extra: Option<&str>,
    limit_hits: &mut HashMap<String, u32>,
) -> Result<Option<CallResult>> {
    let tier = router::tier_for(role, task);
    let effort = effort_for(role, task);
    let avoid_family = match role {
        Role::TestAuthor | Role::Reviewer => task.rt.impl_family.as_deref(),
        Role::Implementer => task.rt.test_family.as_deref(),
        Role::Arbiter => None,
    };

    loop {
        let now = state::now();
        let q = quota::read_all(&ctx.cfg, &ctx.paths);
        let req = Request {
            tier,
            avoid_family,
            host_pool: &ctx.host_pool,
            now,
        };
        let Some(pick) = router::pick(&ctx.cfg, &q, &req) else {
            return Ok(None);
        };
        let model_cfg = &ctx.cfg.models[pick.model];
        let resume = task.rt.last_call.as_ref().filter(|(m, _)| {
            role == Role::Implementer && extra.is_some() && model_cfg.provider == Provider::Agy && *m == model_cfg.id
        });
        let prompt = match resume {
            Some(_) => prompts::followup(extra),
            None => {
                let known = if role == Role::Implementer {
                    prompts::known_block(&crate::notes::known(&ctx.paths, wt, &task.files))
                } else {
                    String::new()
                };
                prompts::prompt(role, task, extra) + &known
            }
        };
        let outcome = crate::worker::call(
            &ctx.cfg,
            &ctx.paths,
            wt,
            task,
            role,
            pick.model,
            effort,
            &prompt,
            resume.map(|(_, sid)| sid.as_str()),
            pick.degraded,
        );
        if outcome.limit_hit {
            let count = limit_hits.entry(model_cfg.pool.clone()).or_insert(0);
            let until = pause_until_for(&q, &model_cfg.pool, state::now(), *count);
            *count += 1;
            quota::pause(&ctx.paths, &model_cfg.pool, until)?;
            continue;
        }
        return Ok(Some(CallResult {
            model_idx: pick.model,
            outcome,
        }));
    }
}

fn write_escalation(
    paths: &Paths,
    task: &Task,
    reason: &str,
    changed: &[String],
    summary: Option<&str>,
) -> Result<()> {
    let esc_dir = paths.dir.join("escalations");
    std::fs::create_dir_all(&esc_dir)
        .with_context(|| format!("cannot create {}", esc_dir.display()))?;
    let mut body = format!("# Task {}: {}\n\nReason: {reason}\n", task.id, task.title);
    if let Some(s) = summary
        && !s.trim().is_empty()
    {
        body.push_str(&format!("\nSummary:\n{s}\n"));
    }
    body.push_str("\nChanged paths:\n");
    if changed.is_empty() {
        body.push_str("- (none)\n");
    } else {
        for p in changed {
            body.push_str(&format!("- {p}\n"));
        }
    }
    let path = esc_dir.join(format!("{}.md", task.id));
    std::fs::write(&path, body).with_context(|| format!("cannot write {}", path.display()))
}

fn tests_exist(wt: &Path, task: &Task, changed: &[String]) -> Vec<String> {
    let mut missing = Vec::new();
    for pat in &task.tests {
        if wt.join(pat).exists() {
            continue;
        }
        if let Ok(matcher) = compile_globs([pat.as_str()], false)
            && changed.iter().any(|c| matcher.is_match(c) && wt.join(c).exists())
        {
            continue;
        }
        missing.push(pat.clone());
    }
    missing
}

fn fail_tests(ctx: &Ctx, task_id: &str, reason: String) -> Result<()> {
    let j = format!("fail: {reason}");
    update_task(ctx, task_id, "tests", &j, |t| {
        t.rt.status = Status::Tests;
        t.rt.attempts += 1;
        t.rt.feedback = Some(reason);
    })
}

fn revert_protected(ctx: &Ctx, wt: &Path, base: &str) -> Result<Vec<String>> {
    let protected = compile_globs(
        ctx.cfg.protected_globs.iter().map(String::as_str),
        false,
    )?;
    let reverted: Vec<String> = git::changed(wt, base)?
        .into_iter()
        .filter(|p| protected.is_match(p))
        .collect();
    if !reverted.is_empty() {
        git::revert(wt, base, &reverted)?;
    }
    Ok(reverted)
}

fn revert_since(wt: &Path, base: &str) -> Result<()> {
    let changed = git::changed(wt, base)?;
    if !changed.is_empty() {
        git::revert(wt, base, &changed)?;
    }
    Ok(())
}

fn step_write_tests(
    ctx: &Ctx,
    wt: &Path,
    base_sha: &str,
    task: &Task,
    limit_hits: &mut HashMap<String, u32>,
) -> Result<bool> {
    let call_base = git::head(wt)?;
    let Some(call_res) = call_with_reroute(
        ctx,
        wt,
        task,
        Role::TestAuthor,
        task.rt.feedback.as_deref(),
        limit_hits,
    )?
    else {
        return Ok(false);
    };

    let family = ctx.cfg.models[call_res.model_idx].family.clone();
    let test_globs = compile_globs(
        ctx.cfg
            .test_globs
            .iter()
            .chain(task.tests.iter())
            .map(String::as_str),
        false,
    )?;
    let protected_globs = compile_globs(
        ctx.cfg.protected_globs.iter().map(String::as_str),
        false,
    )?;
    let outside: Vec<String> = git::changed(wt, &call_base)?
        .into_iter()
        .filter(|p| protected_globs.is_match(p) || !test_globs.is_match(p))
        .collect();
    if !outside.is_empty() {
        git::revert(wt, &call_base, &outside)?;
    }

    if let Some(reason) = call_res.outcome.failed {
        revert_since(wt, &call_base)?;
        fail_tests(ctx, &task.id, reason)?;
        return Ok(true);
    }

    let output = call_res.outcome.output.unwrap_or(serde_json::Value::Null);
    if output.get("status").and_then(|v| v.as_str()) == Some("blocked") {
        let summary = output
            .get("summary")
            .and_then(|v| v.as_str())
            .unwrap_or("blocked")
            .to_string();
        revert_since(wt, &call_base)?;
        fail_tests(ctx, &task.id, summary)?;
        return Ok(true);
    }

    let changed_after = git::changed(wt, &call_base)?;
    let missing = tests_exist(wt, task, &changed_after);
    if !missing.is_empty() {
        revert_since(wt, &call_base)?;
        fail_tests(ctx, &task.id, format!("missing test paths: {}", missing.join(", ")))?;
        return Ok(true);
    }

    let non_test_since_base: Vec<String> = git::changed(wt, base_sha)?
        .into_iter()
        .filter(|p| protected_globs.is_match(p) || !test_globs.is_match(p))
        .collect();
    if !non_test_since_base.is_empty() {
        git::revert(wt, base_sha, &non_test_since_base)?;
    }

    let red = gates::run(wt, &task.verify, ctx.cfg.gate_timeout_s);
    revert_protected(ctx, wt, base_sha)?;
    if red.ok {
        revert_since(wt, &call_base)?;
        fail_tests(ctx, &task.id, "tests pass before implementation".to_string())?;
        return Ok(true);
    }

    git::commit_all(wt, &format!("{}: tests", task.id))?;
    let notes = output.get("summary").and_then(|v| v.as_str()).map(str::to_string);
    update_task(ctx, &task.id, "tests", "ok", |t| {
        t.rt.notes = notes;
        t.rt.status = Status::Impl;
        t.rt.test_family = Some(family);
        t.rt.feedback = None;
    })?;
    Ok(true)
}

fn step_implement(
    ctx: &Ctx,
    wt: &Path,
    task: &Task,
    limit_hits: &mut HashMap<String, u32>,
) -> Result<bool> {
    let call_base = git::head(wt)?;
    let Some(call_res) = call_with_reroute(
        ctx,
        wt,
        task,
        Role::Implementer,
        task.rt.feedback.as_deref(),
        limit_hits,
    )?
    else {
        return Ok(false);
    };

    let model_cfg = &ctx.cfg.models[call_res.model_idx];
    let model_id = model_cfg.id.clone();
    let family = model_cfg.family.clone();
    let session = call_res.outcome.session.filter(|_| call_res.outcome.failed.is_none());
    let owns_tests = task.rt.test_family.is_none();

    let record_call = |t: &mut Task| {
        t.rt.impl_family = Some(family);
        t.rt.last_call = session.map(|sid| (model_id, sid));
    };

    let fixed_tests = if owns_tests { None } else { Some(task.tests.iter().chain(&ctx.cfg.test_globs)) };
    let protected = compile_globs(
        ctx.cfg.protected_globs.iter().chain(fixed_tests.into_iter().flatten()).map(String::as_str),
        false,
    )?;
    let reverted: Vec<String> = git::changed(wt, &call_base)?
        .into_iter()
        .filter(|p| protected.is_match(p))
        .collect();
    if !reverted.is_empty() {
        git::revert(wt, &call_base, &reverted)?;
        let reason = format!("edited protected paths: {}", reverted.join(", "));
        update_task(ctx, &task.id, "impl", &format!("fail: {reason}"), |t| {
            record_call(t);
            t.rt.status = Status::Impl;
            t.rt.attempts += 1;
            t.rt.feedback = Some(reason);
        })?;
        return Ok(true);
    }

    if let Some(reason) = call_res.outcome.failed {
        update_task(ctx, &task.id, "impl", &format!("fail: {reason}"), |t| {
            record_call(t);
            t.rt.status = Status::Impl;
            t.rt.attempts += 1;
            t.rt.feedback = Some(reason);
        })?;
        return Ok(true);
    }

    let output = call_res.outcome.output.unwrap_or(serde_json::Value::Null);
    let status_str = output.get("status").and_then(|v| v.as_str()).unwrap_or("");
    let summary = output
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    match status_str {
        "test_disputed" if !owns_tests => {
            let new_disputes = task.rt.disputes + 1;
            update_task(ctx, &task.id, "impl", "test_disputed", |t| {
                record_call(t);
                t.rt.disputes = new_disputes;
                t.rt.feedback = Some(summary);
                t.rt.status = if new_disputes == 1 {
                    Status::Tests
                } else {
                    Status::Impl
                };
            })?;
        }
        "blocked" | "test_disputed" => {
            update_task(ctx, &task.id, "impl", &format!("fail: {summary}"), |t| {
                record_call(t);
                t.rt.status = Status::Impl;
                t.rt.attempts += 1;
                t.rt.feedback = Some(summary);
            })?;
        }
        _ => {
            let missing = match (owns_tests, task.kind) {
                (true, Kind::Code) => tests_exist(wt, task, &git::changed(wt, &call_base)?),
                _ => Vec::new(),
            };
            if !missing.is_empty() {
                let reason = format!("missing test paths: {}", missing.join(", "));
                return update_task(ctx, &task.id, "impl", &format!("fail: {reason}"), |t| {
                    record_call(t);
                    t.rt.status = Status::Impl;
                    t.rt.attempts += 1;
                    t.rt.feedback = Some(reason);
                })
                .map(|()| true);
            }
            let learned: Vec<(String, String)> = output
                .get("notes")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|n| Some((n.get("path")?.as_str()?.to_string(), n.get("note")?.as_str()?.to_string())))
                .collect();
            git::commit_all(wt, &format!("{}: impl", task.id))?;
            update_task(ctx, &task.id, "impl", "ok", |t| {
                record_call(t);
                t.rt.learned = learned;
                t.rt.status = Status::Gates;
                t.rt.feedback = None;
            })?;
        }
    }
    Ok(true)
}

/// True when the tests the worker wrote still pass with the code reverted to before the task.
fn tests_prove_nothing(ctx: &Ctx, wt: &Path, base_sha: &str, task: &Task) -> Result<bool> {
    let tests = compile_globs(task.tests.iter().chain(&ctx.cfg.test_globs).map(String::as_str), false)?;
    let code: Vec<String> = git::changed(wt, base_sha)?.into_iter().filter(|p| !tests.is_match(p)).collect();
    if code.is_empty() {
        return Ok(false);
    }
    git::revert(wt, base_sha, &code)?;
    let res = gates::run(wt, &task.verify, ctx.cfg.gate_timeout_s);
    git::restore(wt)?;
    Ok(res.ok)
}

fn step_run_gates(ctx: &Ctx, wt: &Path, base_sha: &str, task: &Task) -> Result<()> {
    let gate_base = git::head(wt)?;
    let mut cmds = task.verify.clone();
    cmds.extend(ctx.cfg.gates.iter().filter(|g| !task.verify.contains(g)).cloned());
    let res = gates::run(wt, &cmds, ctx.cfg.gate_timeout_s);
    revert_protected(ctx, wt, &gate_base)?;
    if !res.ok {
        return update_task(ctx, &task.id, "gates", "fail", |t| {
            t.rt.status = Status::Impl;
            t.rt.attempts += 1;
            t.rt.feedback = Some(res.excerpt);
        });
    }
    let checkable = task.rt.test_family.is_none()
        && !task.rt.proof_checked
        && task.kind == Kind::Code
        && !task.tests.is_empty()
        && !task.verify.is_empty();
    if checkable && tests_prove_nothing(ctx, wt, base_sha, task)? {
        let reason = "your tests also pass on the code from before your change, so they prove nothing about it: \
            write tests that fail on that code and pass on yours";
        return update_task(ctx, &task.id, "gates", "fail: tests prove nothing", |t| {
            t.rt.status = Status::Impl;
            t.rt.attempts += 1;
            t.rt.proof_checked = true;
            t.rt.feedback = Some(reason.to_string());
        });
    }
    update_task(ctx, &task.id, "gates", "ok", |t| {
        t.rt.status = Status::Review;
        t.rt.proof_checked = true;
        t.rt.feedback = None;
    })
}

fn step_review(
    ctx: &Ctx,
    wt: &Path,
    base_sha: &str,
    task: &Task,
    limit_hits: &mut HashMap<String, u32>,
) -> Result<Option<TaskResult>> {
    if task.difficulty != Difficulty::Hard {
        return settle_review(ctx, wt, base_sha, task, None);
    }
    let call_base = git::head(wt)?;
    let runs_dir = ctx.paths.dir.join("runs").join(&task.id);
    std::fs::create_dir_all(&runs_dir)
        .with_context(|| format!("cannot create {}", runs_dir.display()))?;
    let round = task.rt.review_rounds + 1;
    let diff_path = runs_dir.join(format!("review-{round}.diff"));
    let diff_text = git::diff(wt, base_sha)?;
    std::fs::write(&diff_path, &diff_text)
        .with_context(|| format!("cannot write {}", diff_path.display()))?;
    // Expose only an isolated temp path to the reviewer so `.relay/` stays opaque.
    struct TempDirGuard(std::path::PathBuf);
    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let diff_dir = std::env::temp_dir().join(format!(
        "diff-{}-{nanos}-r{round}",
        std::process::id()
    ));
    std::fs::create_dir_all(&diff_dir)
        .with_context(|| format!("cannot create {}", diff_dir.display()))?;
    let _diff_guard = TempDirGuard(diff_dir.clone());
    let worker_diff_path = diff_dir.join(format!("review-{round}.diff"));
    std::fs::write(&worker_diff_path, &diff_text)
        .with_context(|| format!("cannot write {}", worker_diff_path.display()))?;
    let diff_arg = worker_diff_path.to_string_lossy().into_owned();

    let Some(call_res) = call_with_reroute(
        ctx,
        wt,
        task,
        Role::Reviewer,
        Some(&diff_arg),
        limit_hits,
    )?
    else {
        return Ok(Some(TaskResult::Waiting));
    };
    revert_protected(ctx, wt, &call_base)?;

    if let Some(reason) = call_res.outcome.failed {
        update_task(ctx, &task.id, "review", &format!("fail: {reason}"), |t| {
            t.rt.attempts += 1;
            t.rt.feedback = Some(reason);
        })?;
        return Ok(None);
    }

    let output = call_res.outcome.output.unwrap_or(serde_json::Value::Null);
    let verdict = output.get("verdict").and_then(|v| v.as_str()).unwrap_or("");
    let summary = output
        .get("summary")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let high_issues: Vec<String> = output
        .get("issues")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter(|i| i.get("severity").and_then(|v| v.as_str()) == Some("high"))
        .map(|i| {
            let file = i.get("file").and_then(|v| v.as_str()).unwrap_or("?");
            let note = i.get("note").and_then(|v| v.as_str()).unwrap_or("");
            format!("- {file}: {note}")
        })
        .collect();

    if verdict == "changes" && !high_issues.is_empty() {
        let feedback = high_issues.join("\n");
        if task.rt.review_rounds == 0 {
            update_task(ctx, &task.id, "review", "changes", |t| {
                t.rt.status = Status::Impl;
                t.rt.review_rounds = 1;
                t.rt.feedback = Some(feedback);
            })?;
        } else {
            update_task(ctx, &task.id, "review", "changes -> arbitrate", |t| {
                t.rt.review_rounds = 2;
                t.rt.feedback = Some(feedback);
            })?;
        }
        return Ok(None);
    }
    settle_review(ctx, wt, base_sha, task, Some(&summary))
}

/// Approves the task for merge, unless it changed protected or dependency files: those wait for approval.
fn settle_review(ctx: &Ctx, wt: &Path, base_sha: &str, task: &Task, review: Option<&str>) -> Result<Option<TaskResult>> {
    let changed = git::changed(wt, base_sha)?;
    let protected_globs = compile_globs(
        ctx.cfg.protected_globs.iter().map(String::as_str),
        false,
    )?;
    let dep_globs = compile_globs(
        ctx.cfg.dependency_files.iter().map(String::as_str),
        true,
    )?;
    let prot_matches: Vec<String> = changed
        .iter()
        .filter(|p| protected_globs.is_match(p))
        .cloned()
        .collect();
    let dep_matches: Vec<String> = changed
        .iter()
        .filter(|p| dep_globs.is_match(p))
        .cloned()
        .collect();
    let reason = if !prot_matches.is_empty() {
        Some(format!("protected paths changed: {}", prot_matches.join(", ")))
    } else if !dep_matches.is_empty() {
        Some(format!("dependency files changed: {}", dep_matches.join(", ")))
    } else {
        None
    };
    if let Some(reason) = reason {
        write_escalation(&ctx.paths, task, &reason, &changed, review)?;
        update_task(ctx, &task.id, "review", "needs_approval", |t| {
            t.rt.status = Status::NeedsApproval;
            t.rt.approved = false;
            t.rt.feedback = Some(reason);
        })?;
        return Ok(Some(TaskResult::NeedsApproval));
    }

    update_task(ctx, &task.id, "review", if review.is_some() { "ok" } else { "not required" }, |t| {
        t.rt.status = Status::NeedsApproval;
        t.rt.approved = true;
        t.rt.feedback = None;
    })?;
    Ok(None)
}

fn step_arbitrate(
    ctx: &Ctx,
    wt: &Path,
    base_sha: &str,
    task: &Task,
    limit_hits: &mut HashMap<String, u32>,
) -> Result<Option<TaskResult>> {
    let call_base = git::head(wt)?;
    let Some(call_res) = call_with_reroute(
        ctx,
        wt,
        task,
        Role::Arbiter,
        task.rt.feedback.as_deref(),
        limit_hits,
    )?
    else {
        return Ok(Some(TaskResult::Waiting));
    };
    revert_protected(ctx, wt, &call_base)?;

    if let Some(reason) = call_res.outcome.failed {
        let changed = git::changed(wt, base_sha)?;
        write_escalation(&ctx.paths, task, &reason, &changed, None)?;
        update_task(ctx, &task.id, "arbitrate", &format!("fail: {reason}"), |t| {
            t.rt.arbiter_used = true;
            t.rt.status = Status::Blocked;
            t.rt.feedback = Some(reason);
        })?;
        return Ok(Some(TaskResult::Blocked));
    }

    let output = call_res.outcome.output.unwrap_or(serde_json::Value::Null);
    let action = output
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or("block");
    let guidance = output
        .get("guidance")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if matches!(action, "retry" | "tests") {
        let next_status = if action == "retry" && task.rt.status != Status::Tests {
            Status::Impl
        } else {
            Status::Tests
        };
        update_task(ctx, &task.id, "arbitrate", action, |t| {
            t.rt.arbiter_used = true;
            t.rt.disputes = 0;
            if t.rt.review_rounds >= 2 {
                t.rt.review_rounds = 1;
            }
            t.rt.status = next_status;
            t.rt.feedback = Some(guidance);
        })?;
        return Ok(None);
    }

    let changed = git::changed(wt, base_sha)?;
    write_escalation(&ctx.paths, task, &guidance, &changed, None)?;
    update_task(ctx, &task.id, "arbitrate", "block", |t| {
        t.rt.arbiter_used = true;
        t.rt.disputes = 0;
        t.rt.status = Status::Blocked;
        t.rt.feedback = Some(guidance);
    })?;
    Ok(Some(TaskResult::Blocked))
}

fn step_merge(
    ctx: &Ctx,
    integration: &Path,
    wt: &Path,
    base_sha: &mut String,
    slug: &str,
    task: &Task,
) -> Result<Option<TaskResult>> {
    anyhow::ensure!(task.rt.approved, "cannot merge unapproved task");
    revert_protected(ctx, wt, &git::head(wt)?)?;
    let branch = git::task_branch(slug, &task.id);
    let merge_msg = format!("{}: {}", task.id, task.title);
    let int_branch = git::integration_branch(slug);

    let conflicts = {
        let _guard = ctx.merge_lock.lock().unwrap();
        match git::merge(integration, &branch, &merge_msg)? {
            Merge::Done => {
                crate::notes::record(&ctx.paths, integration, &task.rt.learned)?;
                git::remove_worktree(&ctx.paths, &task.id)?;
                None
            }
            // Keep the task's work: bring the other work in and let the worker resolve what overlaps.
            Merge::Conflict => Some((git::merge_keeping_conflicts(wt, &int_branch)?, git::head(integration)?)),
        }
    };
    let Some((paths, new_base)) = conflicts else {
        update_task(ctx, &task.id, "merge", "ok", |t| {
            t.rt.status = Status::Merged;
            t.rt.feedback = None;
        })?;
        return Ok(Some(TaskResult::Merged));
    };
    *base_sha = new_base;
    let reason = format!(
        "Other finished work changed the same files. Conflict markers are in: {}. Resolve them so both changes hold.",
        paths.join(", ")
    );
    update_task(ctx, &task.id, "merge", "conflict", |t| {
        t.rt.status = Status::Impl;
        t.rt.attempts += 1;
        t.rt.approved = false;
        t.rt.test_family = None;
        t.rt.feedback = Some(reason);
    })?;
    Ok(None)
}

/// Runs one task through the state machine until it merges, blocks, needs approval, or waits on quota.
/// Installs JS dependencies from the lockfile into a fresh worktree, so gates run and no worker needs the network.
fn install_deps(ctx: &Ctx, wt: &Path) -> std::result::Result<(), String> {
    if !wt.join("package.json").is_file() || wt.join("node_modules").exists() {
        return Ok(());
    }
    let cmd = if wt.join("pnpm-lock.yaml").is_file() {
        "pnpm install --frozen-lockfile"
    } else if wt.join("yarn.lock").is_file() {
        "yarn install --frozen-lockfile"
    } else if wt.join("package-lock.json").is_file() {
        "npm ci"
    } else {
        "npm install"
    };
    let res = gates::run(wt, &[cmd.to_string()], ctx.cfg.gate_timeout_s);
    if res.ok { Ok(()) } else { Err(format!("dependency install failed:\n{}", res.excerpt)) }
}

pub fn run_task(ctx: &Ctx, task_id: &str) -> Result<TaskResult> {
    let (slug, initial) = snapshot_task(ctx, task_id)?;
    match initial.rt.status {
        Status::Merged | Status::Skipped => return Ok(TaskResult::Merged),
        Status::Blocked => return Ok(TaskResult::Blocked),
        Status::NeedsApproval if !initial.rt.approved => return Ok(TaskResult::NeedsApproval),
        _ => {}
    }

    let (integration, wt, mut base_sha) = {
        let _guard = ctx.merge_lock.lock().unwrap();
        let integ = git::ensure_integration(&ctx.paths, &slug)?;
        let (wt, base) = git::task_worktree(&ctx.paths, &slug, task_id)?;
        (integ, wt, base)
    };

    if let Err(reason) = install_deps(ctx, &wt) {
        update_task(ctx, task_id, "setup", "fail", |t| {
            t.rt.status = Status::Blocked;
            t.rt.feedback = Some(reason.clone());
        })?;
        write_escalation(&ctx.paths, &snapshot_task(ctx, task_id)?.1, &reason, &[], None)?;
        return Ok(TaskResult::Blocked);
    }

    let mut limit_hits: HashMap<String, u32> = HashMap::new();

    loop {
        let (_, task) = snapshot_task(ctx, task_id)?;
        match next_step(&task, &ctx.cfg) {
            Step::Done => return Ok(TaskResult::Merged),
            Step::AwaitApproval => return Ok(TaskResult::NeedsApproval),
            Step::Block(reason) => {
                let changed = git::changed(&wt, &base_sha)?;
                write_escalation(&ctx.paths, &task, &reason, &changed, None)?;
                update_task(ctx, task_id, "block", &reason, |t| {
                    t.rt.status = Status::Blocked;
                    if t.rt.feedback.is_none() {
                        t.rt.feedback = Some(reason.clone());
                    }
                })?;
                return Ok(TaskResult::Blocked);
            }
            Step::WriteTests => {
                if !step_write_tests(ctx, &wt, &base_sha, &task, &mut limit_hits)? {
                    return Ok(TaskResult::Waiting);
                }
            }
            Step::Implement => {
                if !step_implement(ctx, &wt, &task, &mut limit_hits)? {
                    return Ok(TaskResult::Waiting);
                }
            }
            Step::RunGates => step_run_gates(ctx, &wt, &base_sha, &task)?,
            Step::Review => {
                if let Some(res) = step_review(ctx, &wt, &base_sha, &task, &mut limit_hits)? {
                    return Ok(res);
                }
            }
            Step::Arbitrate => {
                if let Some(res) = step_arbitrate(ctx, &wt, &base_sha, &task, &mut limit_hits)? {
                    return Ok(res);
                }
            }
            Step::Merge => {
                if let Some(res) =
                    step_merge(ctx, &integration, &wt, &mut base_sha, &slug, &task)?
                {
                    return Ok(res);
                }
            }
        }
    }
}
