//! PreToolUse guard for Claude Code and Antigravity workers (fail-closed).

mod cli;
mod command;
mod interp;
mod paths;
mod segments;
mod shell;
mod subshell;
mod tools;
mod wrappers;

use globset::GlobSet;
use std::path::Path;

use command::check_command;
use paths::{
    check_write_target, contains_credential, is_command_tool, is_restricted_path, is_write_tool,
};

pub use cli::run;
pub use paths::globs;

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
    for p in &call.paths {
        if contains_credential(p) {
            return Verdict::Deny("credential paths are denied".into());
        }
        if is_restricted_path(p, worktree) {
            return Verdict::Deny("access to restricted path is denied".into());
        }
    }

    if is_command_tool(&call.tool) {
        let Some(cmd) = call.command.as_deref() else {
            return Verdict::Deny("missing command".into());
        };
        return match check_command(cmd, worktree, protected) {
            Ok(()) => Verdict::Allow,
            Err(reason) => Verdict::Deny(reason),
        };
    }

    if let Some(cmd) = call.command.as_deref()
        && let Err(reason) = check_command(cmd, worktree, protected)
    {
        return Verdict::Deny(reason);
    }

    if is_write_tool(&call.tool) {
        if call.paths.is_empty() {
            return Verdict::Deny("write tool missing target path".into());
        }
        for p in &call.paths {
            if let Err(reason) = check_write_target(p, worktree, protected) {
                return Verdict::Deny(reason);
            }
        }
    }

    Verdict::Allow
}
