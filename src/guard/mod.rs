// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! PreToolUse guard for workers. The user trusts them: it keeps host configuration and orchestration state out
//! of a worker's reach and allows everything else.

use std::path::{Component, Path, PathBuf};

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

/// Tool names that modify files on disk (matched case-insensitively).
const WRITE_TOOLS: &[&str] = &[
    "edit",
    "write",
    "multiedit",
    "notebookedit",
    "edit_file",
    "write_file",
    "write_to_file",
    "replace_file_content",
    "multi_replace_file_content",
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

/// Optional write-path allowlist for a board worker holding a single piece.
#[derive(Debug, Clone)]
pub struct Scope {
    pub repo_root: PathBuf,
    pub allowed_files: Vec<PathBuf>,
}

impl Scope {
    /// Reads `SWARP_REPO_ROOT` and `SWARP_ALLOWED_FILES` from the process environment when set.
    pub fn from_env() -> Option<Self> {
        let root = std::env::var_os("SWARP_REPO_ROOT").filter(|v| !v.is_empty())?;
        let raw = std::env::var("SWARP_ALLOWED_FILES").ok()?;
        let allowed_files: Vec<PathBuf> = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(clean_rel)
            .collect();
        if allowed_files.is_empty() {
            return None;
        }
        Some(Self {
            repo_root: PathBuf::from(root),
            allowed_files,
        })
    }
}

fn clean_rel(raw: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for c in Path::new(raw).components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Resolves `raw` against `base` lexically and canonicalizes its longest existing ancestor so symlinked
/// mount points (e.g. `/home` vs `/var/home`) compare equal even for files that do not exist yet.
fn resolve_path(raw: &Path, base: &Path) -> PathBuf {
    let full = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        base.join(raw)
    };
    let mut lex = PathBuf::new();
    for c in full.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                lex.pop();
            }
            other => lex.push(other),
        }
    }
    let mut anc = lex.as_path();
    let mut tail = Vec::new();
    while !anc.exists() {
        if let Some(name) = anc.file_name() {
            tail.push(name.to_os_string());
            if let Some(parent) = anc.parent() {
                anc = parent;
                continue;
            }
        }
        return lex;
    }
    if let Ok(mut real) = std::fs::canonicalize(anc) {
        for part in tail.into_iter().rev() {
            real.push(part);
        }
        return real;
    }
    lex
}

fn is_write_tool(tool: &str) -> bool {
    let t = tool.to_ascii_lowercase();
    WRITE_TOOLS.contains(&t.as_str())
}

/// Denies a call that names a private path in its arguments or command; allows everything else.
pub fn decide(call: &Call) -> Verdict {
    decide_with_scope(call, None)
}

/// Like [`decide`], and when `scope` is set, also restricts file-modifying tools to `scope.allowed_files`.
pub fn decide_with_scope(call: &Call, scope: Option<&Scope>) -> Verdict {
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
        return Verdict::Deny("this path is not available".into());
    }
    if let Some(scope) = scope
        && is_write_tool(&call.tool)
    {
        let root = resolve_path(&scope.repo_root, &scope.repo_root);
        for raw in &call.paths {
            let target = resolve_path(Path::new(raw), &root);
            let allowed = target
                .strip_prefix(&root)
                .ok()
                .is_some_and(|rel| scope.allowed_files.iter().any(|a| rel.starts_with(a)));
            if !allowed {
                let list: Vec<String> = scope
                    .allowed_files
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect();
                return Verdict::Deny(format!(
                    "outside your piece's files ({}): {raw}",
                    list.join(", ")
                ));
            }
        }
    }
    Verdict::Allow
}
