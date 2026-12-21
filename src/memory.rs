// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Shared memory of writes (`swarp memory`, a PostToolUse hook): records the lines each agent of a Claude Code
//! session changes with a file tool, and tells every other agent of that session after its next step.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Seek, Write};
use std::path::Path;

/// Lines shown of one write; the rest is counted.
const SHOWN: usize = 40;

#[derive(Default, Serialize, Deserialize)]
struct Session {
    /// Each write with the agent that made it, oldest first.
    writes: Vec<(String, String)>,
    /// How many of `writes` each agent has been told of or made itself.
    seen: BTreeMap<String, usize>,
}

/// The lines a file tool changed: `path:line` of each hunk, then the lines it removed and added.
// shortcut: a write made by a shell command is not seen; snapshot the tree per step if agents write that way.
fn change(input: &Value) -> Option<String> {
    let (file, response) = (
        input["tool_input"]["file_path"].as_str()?,
        &input["tool_response"],
    );
    let hunks = response["structuredPatch"].as_array()?;
    if hunks.is_empty() {
        return Some(format!(
            "{file}: new file of {} lines\n",
            response["content"].as_str()?.lines().count()
        ));
    }
    let mut lines = Vec::new();
    for h in hunks {
        let hunk: Vec<&str> = h["lines"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let context = hunk.iter().take_while(|l| l.starts_with(' ')).count();
        lines.push(format!(
            "{file}:{}",
            h["newStart"].as_u64()? + context as u64
        ));
        lines.extend(
            hunk.iter()
                .filter(|l| !l.starts_with(' '))
                .map(|l| l.to_string()),
        );
    }
    let more = lines.len().saturating_sub(SHOWN);
    lines.truncate(SHOWN);
    if more > 0 {
        lines.push(format!("… {more} more lines"));
    }
    Some(lines.join("\n") + "\n")
}

/// Handles one PostToolUse `input`: records in `dir` the write it reports, if any, and returns the hook output
/// that tells this agent what the other agents of its session wrote since its last step.
pub fn hook(dir: &Path, input: &str) -> Result<Option<String>> {
    let input: Value = serde_json::from_str(input).context("the hook input is not JSON")?;
    let id = input["session_id"]
        .as_str()
        .filter(|s| crate::worker::is_uuid(s))
        .context("the hook input names no session")?;
    let agent = input["agent_id"].as_str().unwrap_or("main");
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!("{id}.json")))?;
    // Tool calls an agent makes in one turn end at once, and so do the steps of two agents.
    file.lock()?;
    let mut raw = String::new();
    file.read_to_string(&mut raw)?;
    let mut session: Session = if raw.is_empty() {
        Session::default()
    } else {
        serde_json::from_str(&raw)?
    };
    // An agent's first step starts its memory: the files it reads already hold what was written before.
    let seen = session
        .seen
        .get(agent)
        .copied()
        .unwrap_or(session.writes.len());
    let news: String = session.writes[seen..]
        .iter()
        .filter(|(by, _)| by != agent)
        .map(|(_, text)| text.as_str())
        .collect();
    if let Some(text) = change(&input) {
        let who = input["agent_type"]
            .as_str()
            .map_or("The main agent".into(), |kind| {
                format!("Agent {kind} {agent:.8}")
            });
        session
            .writes
            .push((agent.into(), format!("{who} changed:\n{text}")));
    }
    session.seen.insert(agent.into(), session.writes.len());
    file.set_len(0)?;
    file.rewind()?;
    file.write_all(serde_json::to_string(&session)?.as_bytes())?;
    if news.is_empty() {
        return Ok(None);
    }
    let here = format!("{}/", input["cwd"].as_str().unwrap_or_default());
    let context = format!(
        "Lines other agents changed since your last step:\n{}",
        news.replace(&here, "")
    );
    Ok(Some(json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": context}}).to_string()))
}
