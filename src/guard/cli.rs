use globset::GlobSet;
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};

use super::paths::{compile_protected, resolve_against};
use super::{Call, Verdict, decide};

fn parse_claude(val: &Value) -> Result<Call, String> {
    let tool = val
        .get("tool_name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing tool_name".to_string())?
        .to_string();
    let ti = val
        .get("tool_input")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing tool_input".to_string())?;
    let command = ti.get("command").and_then(Value::as_str).map(String::from);
    let mut paths = Vec::new();
    for key in ["file_path", "path", "notebook_path", "glob"] {
        if let Some(s) = ti.get(key).and_then(Value::as_str) {
            paths.push(s.to_string());
        }
    }
    if tool.eq_ignore_ascii_case("glob")
        && let Some(s) = ti.get("pattern").and_then(Value::as_str)
    {
        paths.push(s.to_string());
    }
    Ok(Call { tool, command, paths })
}

fn parse_agy(val: &Value) -> Result<Call, String> {
    let tc = val
        .get("toolCall")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing toolCall".to_string())?;
    let tool = tc
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing toolCall.name".to_string())?
        .to_string();
    let args = tc
        .get("args")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing toolCall.args".to_string())?;
    let command = args
        .get("CommandLine")
        .or_else(|| args.get("command"))
        .and_then(Value::as_str)
        .map(String::from);
    let mut paths = Vec::new();
    for key in [
        "AbsolutePath",
        "TargetFile",
        "TargetDir",
        "TargetDirectory",
        "DirectoryPath",
        "SearchPath",
        "SearchDirectory",
        "File",
        "FilePath",
        "Path",
        "Pattern",
        "file_path",
        "path",
        "notebook_path",
        "target_file",
        "directory_path",
        "search_path",
        "search_directory",
        "pattern",
        "glob",
    ] {
        if let Some(s) = args.get(key).and_then(Value::as_str) {
            paths.push(s.to_string());
        }
    }
    for key in ["Includes", "includes", "Files", "files"] {
        if let Some(arr) = args.get(key).and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    paths.push(s.to_string());
                }
            }
        }
    }
    Ok(Call { tool, command, paths })
}

fn resolve_guard_context(start_dir: &Path) -> Result<(PathBuf, GlobSet), String> {
    let mut cur = start_dir.to_path_buf();
    let wt_dir = loop {
        if cur.join(".git").exists() {
            break cur;
        }
        if !cur.pop() {
            return Err("missing guard context".into());
        }
    };
    let dot_git = wt_dir.join(".git");
    let repo_dir = if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git)
            .map_err(|_| "missing guard context".to_string())?;
        let gitdir_raw = content
            .lines()
            .find_map(|l| l.strip_prefix("gitdir:"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "missing guard context".to_string())?;
        let gitdir = resolve_against(Path::new(gitdir_raw), &wt_dir);
        let common_git = if let Ok(cd) = std::fs::read_to_string(gitdir.join("commondir")) {
            let rel = cd.trim();
            if rel.is_empty() {
                return Err("missing guard context".into());
            }
            resolve_against(Path::new(rel), &gitdir)
        } else {
            gitdir
                .parent()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .ok_or_else(|| "missing guard context".to_string())?
        };
        common_git
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| "missing guard context".to_string())?
    } else {
        wt_dir.clone()
    };

    let ctx_path = repo_dir
        .join(".relay")
        .join("guards")
        .join(format!("{}.json", crate::state::guard_key(&wt_dir)));
    let raw =
        std::fs::read_to_string(&ctx_path).map_err(|_| "missing guard context".to_string())?;
    let json: Value =
        serde_json::from_str(&raw).map_err(|_| "invalid guard context".to_string())?;
    let wt_str = json
        .get("worktree")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && Path::new(s).is_absolute())
        .ok_or_else(|| "invalid worktree context".to_string())?;
    let arr = json
        .get("protected")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid protected paths".to_string())?;
    let protected = compile_protected(arr.iter().filter_map(Value::as_str))?;
    Ok((PathBuf::from(wt_str), protected))
}

fn evaluate_stdin(format: &str) -> Result<Verdict, String> {
    let env_wt = std::env::var("RELAY_WORKTREE").ok();
    let env_prot = std::env::var("RELAY_PROTECTED").ok();

    let env_context = match (env_wt, env_prot) {
        (Some(worktree), Some(raw_protected)) => {
            if worktree.is_empty() || !Path::new(&worktree).is_absolute() {
                return Err("invalid worktree context".to_string());
            }
            let protected = compile_protected(raw_protected.lines())?;
            Some((PathBuf::from(worktree), protected))
        }
        (Some(_), None) => return Err("missing protected paths".to_string()),
        (None, Some(_)) => return Err("missing worktree context".to_string()),
        (None, None) => None,
    };

    let mut stdin_buf = String::new();
    std::io::stdin()
        .read_to_string(&mut stdin_buf)
        .map_err(|e| format!("stdin read error: {e}"))?;
    let val: Value = serde_json::from_str(&stdin_buf).map_err(|e| format!("invalid JSON: {e}"))?;

    let (worktree, protected) = match env_context {
        Some(ctx) => ctx,
        None => {
            let start_dir = val
                .get("cwd")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
                .or_else(|| std::env::current_dir().ok())
                .ok_or_else(|| "missing guard context".to_string())?;
            resolve_guard_context(&start_dir)?
        }
    };

    let call = match format {
        "claude" => parse_claude(&val)?,
        "agy" => parse_agy(&val)?,
        _ => return Err(format!("unknown guard format {format:?}")),
    };

    Ok(decide(&call, &worktree, &protected))
}

/// Reads a PreToolUse payload from stdin, writes host-formatted denial JSON if denied, and returns the exit code.
pub fn run(format: &str) -> i32 {
    match evaluate_stdin(format) {
        Ok(Verdict::Allow) => 0,
        Ok(Verdict::Deny(reason)) => {
            let payload = match format {
                "claude" => json!({
                    "hookSpecificOutput": {
                        "hookEventName": "PreToolUse",
                        "permissionDecision": "deny",
                        "permissionDecisionReason": reason,
                    }
                }),
                _ => json!({
                    "decision": "deny",
                    "reason": reason,
                }),
            };
            println!("{payload}");
            0
        }
        Err(err) => {
            if format == "claude" {
                eprintln!("guard error: {err}");
                2
            } else {
                println!(
                    "{}",
                    json!({
                        "decision": "deny",
                        "reason": format!("guard error: {err}"),
                    })
                );
                0
            }
        }
    }
}
