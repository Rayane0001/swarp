// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! PreToolUse guard for workers. The user trusts them: it keeps host configuration and orchestration state out
//! of a worker's reach and allows everything else.

mod cli;

pub use cli::run;

/// Host configuration and orchestration state: a worker never reads or writes them.
const PRIVATE: &[&str] = &[
    ".claude/",
    ".claude.json",
    ".gemini/",
    ".antigravity",
    "antigravity-cli",
    ".agents/",
    ".swarp/",
    "/.config/swarp/",
    "/.cache/swarp/",
    "/.local/share/swarp/",
    "/.local/state/swarp/",
    "/application support/swarp/",
    "/caches/swarp/",
    "claude-usage.json",
    "agy-usage.json",
    "agy-models.txt",
    "resolved-models.json",
    "model-record.json",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Deny(String),
}

#[derive(Debug, Clone)]
pub struct Call {
    pub tool: String,
    pub command: Option<String>,
    pub paths: Vec<String>,
}

/// Denies a call that names a private path in its arguments or command; allows everything else.
pub fn decide(call: &Call) -> Verdict {
    let private = call
        .paths
        .iter()
        .map(String::as_str)
        .chain(call.command.as_deref())
        .any(|s| {
            let s = s.replace('\\', "/").to_ascii_lowercase();
            PRIVATE.iter().any(|p| s.contains(p))
        });
    if private {
        Verdict::Deny("this path is not available".into())
    } else {
        Verdict::Allow
    }
}
