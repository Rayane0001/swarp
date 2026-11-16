//! Status summary, efficiency report, and baseline recording.

use crate::plan::{self, Plan, Status};
use crate::quota::QuotaView;
use crate::state::{self, Paths};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;

fn read_jsonl(path: &std::path::Path) -> Vec<Value> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect()
}

fn latest_host(runs: &[Value]) -> Option<String> {
    runs.iter()
        .rev()
        .find_map(|v| v.get("host").and_then(Value::as_str).map(str::to_string))
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Todo => "todo",
        Status::Tests => "tests",
        Status::Impl => "impl",
        Status::Gates => "gates",
        Status::Review => "review",
        Status::NeedsApproval => "needs_approval",
        Status::Merged => "merged",
        Status::Blocked => "blocked",
        Status::Skipped => "skipped",
    }
}

fn first_line(s: Option<&str>) -> &str {
    s.and_then(|txt| txt.lines().find(|l| !l.trim().is_empty()))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or("needs attention")
}

/// Returns non-terminal tasks whose direct or transitive dependencies include a `Skipped` task,
/// paired with the skipped dependency ids causing them to be unreachable.
fn unreachable_tasks(plan: &Plan) -> Vec<(&str, Vec<String>)> {
    let by_id: HashMap<&str, &crate::plan::Task> =
        plan.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let skipped: HashSet<&str> = plan
        .tasks
        .iter()
        .filter(|t| t.rt.status == Status::Skipped)
        .map(|t| t.id.as_str())
        .collect();

    let mut out = Vec::new();
    for task in &plan.tasks {
        if matches!(task.rt.status, Status::Merged | Status::Skipped) {
            continue;
        }
        let mut seen = HashSet::new();
        let mut stack: Vec<&str> = task.depends_on.iter().map(String::as_str).collect();
        let mut causes = Vec::new();
        while let Some(dep) = stack.pop() {
            if !seen.insert(dep) {
                continue;
            }
            if skipped.contains(dep) {
                causes.push(dep.to_string());
            } else if let Some(dt) = by_id.get(dep) {
                for next in &dt.depends_on {
                    stack.push(next.as_str());
                }
            }
        }
        if !causes.is_empty() {
            causes.sort();
            out.push((task.id.as_str(), causes));
        }
    }
    out
}

fn format_quota_line(q: &QuotaView, host: Option<&str>) -> String {
    let mut pools: Vec<(&str, &crate::quota::PoolQuota)> =
        q.iter().map(|(k, v)| (k.as_str(), v)).collect();
    pools.sort_by_key(|(name, _)| *name);

    let mut parts = Vec::with_capacity(pools.len());
    for (name, pq) in pools {
        let min_left = pq.windows.iter().filter_map(|w| w.left).reduce(f64::min);
        match min_left {
            Some(l) => parts.push(format!("{name} {}%", (l * 100.0).round() as i64)),
            None => parts.push(format!("{name} ?")),
        }
    }
    let body = if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join("  ")
    };
    match host {
        Some(h) => format!("quota  {body} (host {h})"),
        None => format!("quota  {body}"),
    }
}

/// Formats a compact status overview (<= 6 base lines plus one line per blocked/approval/unreachable task).
pub fn status(p: &Paths, q: &QuotaView) -> String {
    let runs = read_jsonl(&p.dir.join("runs.jsonl"));
    let host = latest_host(&runs);
    let ledger = read_jsonl(&p.dir.join("ledger.jsonl"));
    let degraded_calls = ledger
        .iter()
        .filter(|v| v.get("degraded").and_then(Value::as_bool).unwrap_or(false))
        .count();

    let mut lines = Vec::new();
    match plan::load(p) {
        Ok(plan) => {
            let total = plan.tasks.len();
            let merged = plan
                .tasks
                .iter()
                .filter(|t| t.rt.status == Status::Merged)
                .count();
            let running = plan
                .tasks
                .iter()
                .filter(|t| {
                    matches!(
                        t.rt.status,
                        Status::Tests | Status::Impl | Status::Gates | Status::Review
                    )
                })
                .count();
            let blocked = plan
                .tasks
                .iter()
                .filter(|t| t.rt.status == Status::Blocked)
                .count();
            lines.push(format!(
                "{}  {}  {merged}/{total} merged  {running} running  {blocked} blocked",
                plan.slug,
                crate::git::integration_branch(&plan.slug),
            ));

            for task in &plan.tasks {
                if matches!(task.rt.status, Status::Tests | Status::Impl | Status::Gates | Status::Review) {
                    let rows = ledger.iter().filter(|v| v["task"] == task.id.as_str());
                    let (calls, tin, tout) = rows.fold((0, 0, 0), |(c, i, o), v| {
                        (c + 1, i + v["input_tokens"].as_u64().unwrap_or(0), o + v["output_tokens"].as_u64().unwrap_or(0))
                    });
                    let last = task.rt.feedback.as_deref().map(|f| format!("  last: {}", first_line(Some(f)))).unwrap_or_default();
                    lines.push(format!(
                        "{} {}: {calls} calls, {} retries, {tin} in / {tout} out{last}",
                        task.id,
                        status_label(task.rt.status),
                        task.rt.attempts
                    ));
                }
                if matches!(task.rt.status, Status::Blocked | Status::NeedsApproval) {
                    let reason = first_line(task.rt.feedback.as_deref());
                    lines.push(format!(
                        "{} {}: {reason} → .relay/escalations/{}.md",
                        task.id,
                        status_label(task.rt.status),
                        task.id
                    ));
                }
            }

            for (id, causes) in unreachable_tasks(&plan) {
                lines.push(format!("{id} unreachable: skipped {}", causes.join(", ")));
            }
        }
        Err(_) => {
            lines.push("no plan imported".to_string());
        }
    }

    lines.push(format_quota_line(q, host.as_deref()));
    lines.push(format!("degraded independence: {degraded_calls} calls"));
    format!("{}\n", lines.join("\n"))
}

#[derive(Default)]
struct ModelStats {
    calls: u64,
    first_try_total: u64,
    first_try_ok: u64,
    input_tokens: u64,
    output_tokens: u64,
}

struct WindowSample {
    left: f64,
    resets_at: Option<i64>,
}

fn find_7d_window(windows: &[Value]) -> Option<WindowSample> {
    let win = windows
        .iter()
        .find(|w| w.get("name").and_then(Value::as_str) == Some("7d"))
        .or_else(|| {
            windows
                .iter()
                .find(|w| w.get("name").and_then(Value::as_str) == Some("weekly"))
        })?;
    let left = win.get("left").and_then(Value::as_f64)?;
    let resets_at = win.get("resets_at").and_then(Value::as_i64);
    Some(WindowSample { left, resets_at })
}

fn spanned_reset(
    start_ts: i64,
    start: &WindowSample,
    end_ts: i64,
    end: &WindowSample,
) -> bool {
    if end.left > start.left + 1e-9 {
        return true;
    }
    if let (Some(a), Some(b)) = (start.resets_at, end.resets_at)
        && a != b
    {
        return true;
    }
    start
        .resets_at
        .is_some_and(|r| r > start_ts && end_ts >= r)
}

struct RunPair {
    used: f64,
    tasks: u64,
    excluded: u64,
}

fn aggregate_runs(runs: &[Value]) -> (RunPair, Option<String>) {
    let mut pending: HashMap<String, &Value> = HashMap::new();
    let mut host_out = None;
    let mut used = 0.0;
    let mut tasks = 0_u64;
    let mut excluded = 0_u64;

    for row in runs {
        let Some(event) = row.get("event").and_then(Value::as_str) else {
            continue;
        };
        let host = row
            .get("host")
            .and_then(Value::as_str)
            .unwrap_or("claude")
            .to_string();
        host_out = Some(host.clone());

        match event {
            "start" => {
                pending.insert(host, row);
            }
            "end" => {
                let Some(start) = pending.remove(&host) else {
                    continue;
                };
                let start_ts = start.get("ts").and_then(Value::as_i64).unwrap_or(0);
                let end_ts = row.get("ts").and_then(Value::as_i64).unwrap_or(0);
                let start_merged = start.get("merged").and_then(Value::as_u64).unwrap_or(0);
                let end_merged = row.get("merged").and_then(Value::as_u64).unwrap_or(0);
                let Some(sw) = start
                    .get("windows")
                    .and_then(Value::as_array)
                    .and_then(|w| find_7d_window(w))
                else {
                    continue;
                };
                let Some(ew) = row
                    .get("windows")
                    .and_then(Value::as_array)
                    .and_then(|w| find_7d_window(w))
                else {
                    continue;
                };
                if spanned_reset(start_ts, &sw, end_ts, &ew) {
                    excluded += 1;
                } else {
                    used += (sw.left - ew.left).max(0.0);
                    tasks += end_merged.saturating_sub(start_merged);
                }
            }
            _ => {}
        }
    }

    (
        RunPair {
            used,
            tasks,
            excluded,
        },
        host_out,
    )
}

fn aggregate_baselines(baselines: &[Value], preferred_host: Option<&str>) -> RunPair {
    let mut pending: HashMap<String, &Value> = HashMap::new();
    let mut used = 0.0;
    let mut tasks = 0_u64;
    let mut excluded = 0_u64;

    for row in baselines {
        let Some(label) = row.get("label").and_then(Value::as_str) else {
            continue;
        };
        let Some(edge) = row.get("edge").and_then(Value::as_str) else {
            continue;
        };
        match edge {
            "begin" => {
                pending.insert(label.to_string(), row);
            }
            "end" => {
                let Some(begin) = pending.remove(label) else {
                    continue;
                };
                let start_ts = begin.get("ts").and_then(Value::as_i64).unwrap_or(0);
                let end_ts = row.get("ts").and_then(Value::as_i64).unwrap_or(0);
                let n_tasks = row.get("tasks").and_then(Value::as_u64).unwrap_or(0);
                let Some(bp) = begin.get("pools").and_then(Value::as_object) else {
                    continue;
                };
                let Some(ep) = row.get("pools").and_then(Value::as_object) else {
                    continue;
                };
                let pool_key = preferred_host
                    .filter(|h| bp.contains_key(*h) && ep.contains_key(*h))
                    .map(str::to_string)
                    .or_else(|| {
                        let mut keys: Vec<&String> =
                            bp.keys().filter(|k| ep.contains_key(*k)).collect();
                        keys.sort();
                        keys.first().map(|k| (*k).clone())
                    });
                let Some(pk) = pool_key else {
                    continue;
                };
                let Some(sw) = bp
                    .get(&pk)
                    .and_then(Value::as_array)
                    .and_then(|w| find_7d_window(w))
                else {
                    continue;
                };
                let Some(ew) = ep
                    .get(&pk)
                    .and_then(Value::as_array)
                    .and_then(|w| find_7d_window(w))
                else {
                    continue;
                };
                if spanned_reset(start_ts, &sw, end_ts, &ew) {
                    excluded += 1;
                } else if n_tasks > 0 {
                    used += (sw.left - ew.left).max(0.0);
                    tasks += n_tasks;
                }
            }
            _ => {}
        }
    }

    RunPair {
        used,
        tasks,
        excluded,
    }
}

/// Aggregates ledger, runs, and baselines into an efficiency report.
pub fn report(p: &Paths) -> String {
    let ledger = read_jsonl(&p.dir.join("ledger.jsonl"));
    let runs = read_jsonl(&p.dir.join("runs.jsonl"));
    let baselines = read_jsonl(&p.dir.join("baselines.jsonl"));

    let mut models: BTreeMap<String, ModelStats> = BTreeMap::new();
    let mut roles: BTreeMap<String, u64> = BTreeMap::new();
    let mut total_tokens = 0_u64;

    for row in &ledger {
        let model_id = row
            .get("model_id")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let role = row
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let attempt = row.get("attempt").and_then(Value::as_u64).unwrap_or(0);
        let in_tok = row.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
        let out_tok = row.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
        let limit_hit = row
            .get("limit_hit")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let failed = row.get("failed").is_some_and(|v| !v.is_null());

        let m = models.entry(model_id.to_string()).or_default();
        m.calls += 1;
        if attempt == 0 {
            m.first_try_total += 1;
            if !failed && !limit_hit {
                m.first_try_ok += 1;
            }
        }
        m.input_tokens += in_tok;
        m.output_tokens += out_tok;

        let tok = in_tok + out_tok;
        *roles.entry(role.to_string()).or_insert(0) += tok;
        total_tokens += tok;
    }

    let mut out = Vec::new();
    for (id, st) in &models {
        let pct = if st.first_try_total > 0 {
            ((st.first_try_ok as f64 / st.first_try_total as f64) * 100.0).round() as u64
        } else {
            0
        };
        out.push(format!(
            "model {id}  calls {}  first-try ok {pct}%  in {}  out {}",
            st.calls, st.input_tokens, st.output_tokens
        ));
    }

    for (role, tok) in &roles {
        let pct = if total_tokens > 0 {
            ((*tok as f64 / total_tokens as f64) * 100.0).round() as u64
        } else {
            0
        };
        out.push(format!("role {role}  {pct}%  tokens {tok}"));
    }

    let (run_pair, host) = aggregate_runs(&runs);
    let base_pair = aggregate_baselines(&baselines, host.as_deref());
    let excluded = run_pair.excluded + base_pair.excluded;

    let run_rate = (run_pair.tasks > 0).then(|| run_pair.used / run_pair.tasks as f64);
    let base_rate = (base_pair.tasks > 0).then(|| base_pair.used / base_pair.tasks as f64);
    let ratio = match (run_rate, base_rate) {
        (Some(r), Some(b)) if b > 0.0 => Some(r / b),
        _ => None,
    };

    let run_str = run_rate.map_or_else(|| "n/a".into(), |r| format!("{:.1}%", r * 100.0));
    let base_str = base_rate.map_or_else(|| "n/a".into(), |b| format!("{:.1}%", b * 100.0));
    let ratio_str = ratio.map_or_else(|| "n/a".into(), |x| format!("{x:.2}"));
    let host_label = host.as_deref().unwrap_or("host");
    out.push(format!(
        "host {host_label}  run {run_str}  baseline {base_str}  ratio {ratio_str}  excluded {excluded}"
    ));

    format!("{}\n", out.join("\n"))
}

/// Records a baseline `begin` or `end` snapshot in `.relay/baselines.jsonl`.
pub fn baseline(
    p: &Paths,
    label: &str,
    begin: bool,
    tasks: Option<u32>,
    q: &QuotaView,
) -> Result<()> {
    if label.trim().is_empty() {
        bail!("baseline label must not be empty");
    }
    let path = p.dir.join("baselines.jsonl");

    if !begin {
        let n = tasks.context("--tasks is required with baseline end")?;
        if n == 0 {
            bail!("--tasks must be at least 1");
        }
        let rows = read_jsonl(&path);
        let mut open = false;
        for row in &rows {
            if row.get("label").and_then(Value::as_str) == Some(label) {
                match row.get("edge").and_then(Value::as_str) {
                    Some("begin") => open = true,
                    Some("end") => open = false,
                    _ => {}
                }
            }
        }
        if !open {
            bail!("no open begin recorded for baseline {label}");
        }
    }

    let sorted_pools: BTreeMap<&str, &crate::quota::PoolQuota> =
        q.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let mut pools = Map::new();
    for (name, pq) in sorted_pools {
        let windows: Vec<Value> = pq
            .windows
            .iter()
            .map(|w| {
                json!({
                    "name": w.name,
                    "left": w.left,
                    "resets_at": w.resets_at,
                })
            })
            .collect();
        pools.insert(name.to_string(), Value::Array(windows));
    }

    let mut entry = Map::new();
    entry.insert("ts".into(), json!(state::now()));
    entry.insert("label".into(), json!(label));
    entry.insert("edge".into(), json!(if begin { "begin" } else { "end" }));
    if let Some(t) = tasks {
        entry.insert("tasks".into(), json!(t));
    }
    entry.insert("pools".into(), Value::Object(pools));

    std::fs::create_dir_all(&p.dir)
        .with_context(|| format!("cannot create {}", p.dir.display()))?;
    let line = serde_json::to_string(&Value::Object(entry))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    writeln!(file, "{line}").with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}
