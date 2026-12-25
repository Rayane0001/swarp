// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
use serde_json::{Value, json};
use std::io::Read;

use super::{Call, Scope, Verdict, decide_with_scope};
use crate::host::Host;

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
    Ok(Call {
        tool,
        command,
        paths,
    })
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
    Ok(Call {
        tool,
        command,
        paths,
    })
}

fn evaluate_stdin(format: Host) -> Result<Verdict, String> {
    let mut raw = String::new();
    std::io::stdin()
        .read_to_string(&mut raw)
        .map_err(|e| format!("stdin read error: {e}"))?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| format!("invalid JSON: {e}"))?;
    let call = match format {
        Host::Claude => parse_claude(&val)?,
        Host::Agy => parse_agy(&val)?,
        Host::Codex => {
            return Err("codex workers run in codex's sandbox, not under this guard".into());
        }
    };
    let scope = Scope::from_env();
    Ok(decide_with_scope(&call, scope.as_ref()))
}

/// Reads a PreToolUse payload from stdin, writes host-formatted denial JSON if denied, and returns the exit code.
/// Unreadable payloads are denied: claude by exit code 2, agy by a deny decision.
pub fn run(format: Host) -> i32 {
    let reason = match evaluate_stdin(format) {
        Ok(Verdict::Allow) => return 0,
        Ok(Verdict::Deny(reason)) => reason,
        Err(err) if format == Host::Claude => {
            eprintln!("guard error: {err}");
            return 2;
        }
        Err(err) => format!("guard error: {err}"),
    };
    let payload = match format {
        Host::Claude => json!({
            "hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": reason}
        }),
        Host::Agy | Host::Codex => json!({"decision": "deny", "reason": reason}),
    };
    println!("{payload}");
    0
}
