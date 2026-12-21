// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! What Claude Code sessions in a repository spent, read from their transcripts: the coordinator and each worker
//! it started, with model, effort, tokens and cost at list prices. Transcripts hold each agent's own requests only:
//! what a session spent beside them (web tools, permission checks) shows only in the cost Claude Code counted.

use crate::config::Config;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

/// Sessions listed when none is named.
const RECENT: usize = 10;

#[derive(Default)]
struct Agent {
    name: String,
    model: String,
    effort: String,
    turns: usize,
    /// Input, 5-minute cache writes, 1-hour cache writes, cache reads, output.
    tokens: [u64; 5],
    started: i64,
    ended: i64,
}

/// `counted` holds the messages of the agents read before: a fork's transcript opens with a copy of the message that
/// started it.
fn read_agent(path: &Path, name: String, counted: &mut HashSet<String>) -> Agent {
    let mut a = Agent {
        name,
        started: i64::MAX,
        ..Default::default()
    };
    let Ok(file) = std::fs::File::open(path) else {
        return a;
    };
    // A message is logged once per content block: the last record of an id holds its usage.
    let mut messages: HashMap<String, [u64; 5]> = HashMap::new();
    let lines = BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter(|l| l.contains(r#""type":"assistant""#));
    for r in lines
        .filter_map(|l| serde_json::from_str::<Value>(&l).ok())
        .filter(|r| r["type"] == "assistant")
    {
        let (m, u) = (&r["message"], &r["message"]["usage"]);
        let Some(id) = m["id"].as_str().filter(|id| !counted.contains(*id)) else {
            continue;
        };
        let n = |v: &Value| v.as_u64().unwrap_or(0);
        let writes = match &u["cache_creation"] {
            Value::Object(c) => [
                n(&c["ephemeral_5m_input_tokens"]),
                n(&c["ephemeral_1h_input_tokens"]),
            ],
            _ => [n(&u["cache_creation_input_tokens"]), 0],
        };
        messages.insert(
            id.into(),
            [
                n(&u["input_tokens"]),
                writes[0],
                writes[1],
                n(&u["cache_read_input_tokens"]),
                n(&u["output_tokens"]),
            ],
        );
        if let Some(model) = m["model"].as_str().filter(|s| !s.starts_with('<')) {
            a.model = model.into();
        }
        if let Some(effort) = r["effort"].as_str() {
            a.effort = effort.into();
        }
        if let Some(t) = r["timestamp"]
            .as_str()
            .and_then(crate::state::parse_rfc3339)
        {
            (a.started, a.ended) = (a.started.min(t), a.ended.max(t));
        }
    }
    a.turns = messages.len();
    for (id, m) in messages {
        for (total, t) in a.tokens.iter_mut().zip(m) {
            *total += t;
        }
        counted.insert(id);
    }
    a
}

/// The coordinator first, then its workers in the order they started.
fn read_session(file: &Path) -> Vec<Agent> {
    let mut counted = HashSet::new();
    let mut agents = vec![read_agent(file, "coordinator".into(), &mut counted)];
    let mut workers: Vec<Agent> = std::fs::read_dir(file.with_extension("").join("subagents"))
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .map(|p| {
            let meta = std::fs::read_to_string(p.with_extension("meta.json")).unwrap_or_default();
            let meta: Value = serde_json::from_str(&meta).unwrap_or_default();
            let field = |k: &str| meta[k].as_str().unwrap_or("?").to_string();
            read_agent(
                &p,
                format!("{} [{}]", field("description"), field("agentType")),
                &mut counted,
            )
        })
        .collect();
    workers.sort_by_key(|a| a.started);
    agents.extend(workers);
    agents
}

/// Transcripts of the sessions run in `repo`, oldest first.
fn session_files(projects: &Path, repo: &Path) -> Vec<PathBuf> {
    let slug: String = repo
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut files: Vec<_> = std::fs::read_dir(projects.join(slug))
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|p| Some((p.metadata().ok()?.modified().ok()?, p)))
        .collect();
    files.sort();
    files.into_iter().map(|(_, p)| p).collect()
}

/// The user's messages in a session, oldest first; `None` when `projects` holds no transcript of it.
pub fn request(projects: &Path, session: &str) -> Option<String> {
    let name = format!("{session}.jsonl");
    let file = std::fs::read_dir(projects)
        .ok()?
        .filter_map(|e| Some(e.ok()?.path().join(&name)))
        .find(|p| p.exists())?;
    let said = |r: Value| {
        let sent = &r["attachment"];
        let content = if r["type"] == "user" && r["isMeta"] != true {
            &r["message"]["content"]
        } else if sent["type"] == "queued_command" && sent["commandMode"] == "prompt" {
            &sent["prompt"]
        } else {
            return None;
        };
        let text = match content {
            Value::String(s) => s.clone(),
            blocks => blocks
                .as_array()?
                .iter()
                .filter_map(|b| b["text"].as_str())
                .collect(),
        };
        // A slash command keeps what the user typed after it; anything else the host itself sent.
        if let Some((_, args)) = text.split_once("<command-args>") {
            return Some(args.split("</command-args>").next()?.to_string());
        }
        let typed = sent.is_object() || r["promptSource"].as_str().is_some_and(|s| s != "system");
        (typed && !text.starts_with('<')).then_some(text)
    };
    let messages: Vec<String> = BufReader::new(std::fs::File::open(file).ok()?)
        .lines()
        .map_while(Result::ok)
        .filter_map(|l| said(serde_json::from_str(&l).ok()?))
        .filter(|m| !m.trim().is_empty())
        .collect();
    (!messages.is_empty()).then(|| messages.join("\n\n"))
}

/// Dollars at the list prices of `claude_prices`; a model of no listed family counts as 0.
fn cost(cfg: &Config, a: &Agent) -> f64 {
    let Some([input, read, output]) = cfg
        .claude_prices
        .iter()
        .find(|(family, _)| a.model.contains(family.as_str()))
        .map(|(_, p)| *p)
    else {
        return 0.0;
    };
    let [i, w5, w1, r, o] = a.tokens.map(|t| t as f64 / 1e6);
    (i + 1.25 * w5 + 2.0 * w1) * input + r * read + o * output
}

fn id(file: &Path) -> String {
    file.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn share(part: f64, total: f64) -> f64 {
    if total > 0.0 {
        100.0 * part / total
    } else {
        0.0
    }
}

/// A session's total, then one line per agent and what the session moved of the Claude windows.
fn detail(cfg: &Config, file: &Path, quota: Option<&Path>) -> (String, String) {
    let agents = read_session(file);
    let total: f64 = agents.iter().map(|a| cost(cfg, a)).sum();
    let mut out: String = agents
        .iter()
        .map(|a| {
            let [i, w5, w1, r, o] = a.tokens;
            let c = cost(cfg, a);
            format!(
                "{}  {} {}  {} turns  {i} in  {} written  {r} cached  {o} out  ${c:.2}  {:.0}%  {} s\n",
                a.name, a.model, a.effort, a.turns, w5 + w1, share(c, total), (a.ended - a.started).max(0)
            )
        })
        .collect();
    if let Some(moved) = quota.and_then(|d| crate::quota::session_moved(d, &id(file))) {
        out += &format!("{moved}\n");
    }
    let sum = |f: &dyn Fn(&Agent) -> u64| agents.iter().map(f).sum::<u64>();
    let span = agents.iter().map(|a| a.ended).max().unwrap_or(0)
        - agents.iter().map(|a| a.started).min().unwrap_or(0);
    let all = format!(
        "{} agents  {} turns  {} in  {} written  {} cached  {} out  ${total:.2}  {} s",
        agents.len(),
        sum(&|a| a.turns as u64),
        sum(&|a| a.tokens[0]),
        sum(&|a| a.tokens[1] + a.tokens[2]),
        sum(&|a| a.tokens[3]),
        sum(&|a| a.tokens[4]),
        span.max(0)
    );
    (all, out)
}

/// A session's cost, then its line: its start and length, its coordinator, its workers, its cost and the
/// coordinator's share.
fn summary(cfg: &Config, file: &Path, quota: Option<&Path>) -> (f64, String) {
    let agents = read_session(file);
    let total: f64 = agents.iter().map(|a| cost(cfg, a)).sum();
    let c = &agents[0];
    let moved = quota
        .and_then(|d| crate::quota::session_moved(d, &id(file)))
        .unwrap_or_default();
    let line = format!(
        "{:.8}  {}  {} s  {} {}  {} workers  ${total:.2}  coordinator {:.0}%  {moved}\n",
        id(file),
        crate::state::rfc3339(c.started.min(c.ended)),
        (c.ended - c.started).max(0),
        c.model,
        c.effort,
        agents.len() - 1,
        share(cost(cfg, c), total)
    );
    (total, line)
}

/// The last sessions run in `repo`, one line each, or every agent of the session whose id starts with `session`:
/// their total, then their lines. `projects` is Claude Code's transcript directory; `quota` holds what the statusline tap recorded per session.
pub fn report(
    cfg: &Config,
    projects: &Path,
    repo: &Path,
    quota: Option<&Path>,
    session: Option<&str>,
) -> Result<(String, String)> {
    let files = session_files(projects, repo);
    match session {
        Some(prefix) => {
            let file = files
                .iter()
                .rev()
                .find(|f| id(f).starts_with(prefix))
                .with_context(|| format!("no session {prefix} in this repository"))?;
            Ok(detail(cfg, file, quota))
        }
        None => {
            let (costs, lines): (Vec<f64>, Vec<String>) = files
                [files.len().saturating_sub(RECENT)..]
                .iter()
                .map(|f| summary(cfg, f, quota))
                .unzip();
            // Folded from 0.0: the sum of no cost is -0.0.
            Ok((
                format!(
                    "{} sessions  ${:.2}",
                    lines.len(),
                    costs.iter().fold(0.0, |a, c| a + c)
                ),
                lines.concat(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, model: &str, usage: &str, second: u8) -> String {
        format!(
            r#"{{"type":"assistant","effort":"high","timestamp":"2026-11-23T20:00:{second:02}.500Z","message":{{"id":"{id}","model":"{model}","usage":{usage}}}}}"#
        ) + "\n"
    }

    #[test]
    fn a_request_is_what_the_user_typed_and_nothing_the_host_sent() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("-repo")).unwrap();
        let lines = [
            r#"{"type":"user","promptSource":"typed","message":{"content":"Add a page"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"Base directory for this skill"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"user","promptSource":"system","message":{"content":"<task-notification>done"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/swarp</command-name><command-args>and test it</command-args>"}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","prompt":[{"type":"text","text":"in blue"}]}}"#,
        ];
        std::fs::write(tmp.path().join("-repo/s1.jsonl"), lines.join("\n")).unwrap();
        assert_eq!(
            request(tmp.path(), "s1").unwrap(),
            "Add a page\n\nand test it\n\nin blue"
        );
        assert_eq!(request(tmp.path(), "s2"), None);
    }

    #[test]
    fn a_session_reports_its_coordinator_and_workers_with_cost_shares() {
        let cfg: Config = toml::from_str(crate::config::DEFAULTS).unwrap();
        let home = tempfile::tempdir().unwrap();
        let project = home.path().join("-work-my-repo");
        let subagents = project.join("abcd1234-0000/subagents");
        std::fs::create_dir_all(&subagents).unwrap();
        let cached = r#"{"input_tokens":0,"cache_read_input_tokens":1000000,"output_tokens":0,"cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":1000000}}"#;
        let partial = r#"{"input_tokens":5,"output_tokens":1}"#;
        let coordinator = record("m1", "claude-opus-5-5", partial, 0)
            + &record("m1", "claude-opus-5-5", cached, 1)
            + &record("m2", "<synthetic>", r#"{"input_tokens":0}"#, 9)
            + "{\"type\":\"user\"}\nnot json\n";
        std::fs::write(project.join("abcd1234-0000.jsonl"), coordinator).unwrap();
        // The worker is a fork: its transcript opens with the coordinator's message, which must count once.
        let worker = record("m1", "claude-opus-5-5", cached, 1)
            + &record(
                "w1",
                "claude-sonnet-5-5",
                r#"{"input_tokens":1000000,"cache_creation_input_tokens":1000000,"output_tokens":1000000}"#,
                3,
            );
        std::fs::write(subagents.join("agent-a1.jsonl"), worker).unwrap();
        std::fs::write(
            subagents.join("agent-a1.meta.json"),
            r#"{"description":"Add the parser","agentType":"swarp-worker"}"#,
        )
        .unwrap();

        let report = |session| report(&cfg, home.path(), Path::new("/work/my.repo"), None, session);
        // Opus: 1 M written for an hour (2 × $4) and 1 M cached ($0.20). Sonnet: $2 in, $2.50 written, $10 out.
        let (total, agents) = report(Some("abcd")).unwrap();
        assert_eq!(
            total,
            "2 agents  3 turns  1000000 in  2000000 written  1000000 cached  1000000 out  $22.70  9 s"
        );
        assert_eq!(
            agents,
            "coordinator  claude-opus-5-5 high  2 turns  0 in  1000000 written  1000000 cached  0 out  $8.20  36%  9 s\n\
             Add the parser [swarp-worker]  claude-sonnet-5-5 high  1 turns  1000000 in  1000000 written  0 cached  1000000 out  $14.50  64%  0 s\n"
        );
        let listed = ("1 sessions  $22.70".to_string(), "abcd1234  2026-11-23T20:00:00Z  9 s  claude-opus-5-5 high  1 workers  $22.70  coordinator 36%  \n".to_string());
        assert_eq!(report(None).unwrap(), listed);
        assert!(report(Some("ffff")).is_err());
    }
}
