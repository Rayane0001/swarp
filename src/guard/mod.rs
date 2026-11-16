//! PreToolUse guard for workers. The owner trusts them: it prevents accidents, not attacks.
//! It keeps host configuration and orchestration state out of reach, and protected paths unwritten.

mod cli;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::{Component, Path, PathBuf};

pub use cli::run;

/// Host configuration and orchestration state: a worker never reads or writes them.
const PRIVATE: &[&str] = &[
    ".claude/", ".claude.json", ".gemini/", ".antigravity", "antigravity-cli", ".agents/", ".relay/", "/relay/",
    "claude-usage.json", "agy-usage.json",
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

/// Evaluates whether a tool call is permitted inside `worktree`.
pub fn decide(call: &Call, worktree: &Path, protected: &GlobSet) -> Verdict {
    let private = call.paths.iter().map(String::as_str).chain(call.command.as_deref()).any(|s| {
        let s = s.replace('\\', "/").to_ascii_lowercase();
        PRIVATE.iter().any(|p| s.contains(p))
    });
    if private {
        return Verdict::Deny("this path is not available".into());
    }
    if is_write_tool(&call.tool) {
        let wt = lexical_normalize(worktree);
        for p in &call.paths {
            if let Ok(rel) = resolve_against(Path::new(p), &wt).strip_prefix(&wt)
                && protected.is_match(rel)
            {
                return Verdict::Deny(format!("{p} is fixed for this task"));
            }
        }
    }
    Verdict::Allow
}

fn is_write_tool(tool: &str) -> bool {
    let lower = tool.to_ascii_lowercase();
    !matches!(lower.as_str(), "bash" | "run_command")
        && ["write", "edit", "replace", "delete", "move", "remove", "create", "rename", "patch"]
            .iter()
            .any(|kw| lower.contains(kw))
}

fn try_globs(patterns: &[String]) -> Result<GlobSet, globset::Error> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        let trimmed = pat.trim_end_matches('/');
        if pat.ends_with('/') && !trimmed.is_empty() {
            builder.add(
                GlobBuilder::new(&format!("{trimmed}/**"))
                    .literal_separator(true)
                    .build()?,
            );
            builder.add(GlobBuilder::new(trimmed).literal_separator(true).build()?);
        } else {
            builder.add(GlobBuilder::new(pat).literal_separator(true).build()?);
            if let Some(prefix) = trimmed.strip_suffix("/**")
                && !prefix.is_empty()
            {
                builder.add(GlobBuilder::new(prefix).literal_separator(true).build()?);
            }
        }
    }
    builder.build()
}

/// Compiles path-relative glob patterns with literal `/` separators.
pub fn globs(patterns: &[String]) -> GlobSet {
    try_globs(patterns).expect("valid glob patterns")
}

/// Compiles trimmed, non-empty protected path patterns into a `GlobSet`.
fn compile_protected<'a>(patterns: impl IntoIterator<Item = &'a str>) -> Result<GlobSet, String> {
    let list: Vec<String> = patterns.into_iter().map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
    try_globs(&list).map_err(|e| format!("invalid protected paths: {e}"))
}

/// Resolves `candidate` against `base` (when relative) and normalizes `.` and `..` without touching the filesystem.
fn resolve_against(candidate: &Path, base: &Path) -> PathBuf {
    lexical_normalize(&base.join(candidate))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    out
}
