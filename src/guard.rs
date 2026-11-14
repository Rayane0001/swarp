//! PreToolUse guard for Claude Code and Antigravity workers (fail-closed).

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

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

const GIT_OK: &[&str] = &[
    "status",
    "diff",
    "log",
    "show",
    "add",
    "commit",
    "branch",
    "checkout",
    "restore",
    "stash",
    "rev-parse",
    "ls-files",
    "blame",
    "mv",
    "rm",
    "reset",
];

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

/// Normalizes `.` and `..` components without touching the filesystem.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn is_write_tool(tool: &str) -> bool {
    let lower = tool.to_ascii_lowercase();
    if lower == "bash" || lower == "run_command" {
        return false;
    }
    [
        "write", "edit", "replace", "delete", "move", "remove", "create", "rename", "patch",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn is_command_tool(tool: &str) -> bool {
    let lower = tool.to_ascii_lowercase();
    lower == "bash" || lower == "run_command"
}

fn contains_credential(s: &str) -> bool {
    let norm = s.replace('\\', "/").to_ascii_lowercase();
    const SUBSTRS: &[&str] = &[
        ".ssh/",
        ".git-credentials",
        ".netrc",
        ".config/gh",
        ".claude/.credentials",
        ".gemini/",
        ".antigravity",
        "credentials.json",
        "id_rsa",
        "id_ed25519",
    ];
    if SUBSTRS.iter().any(|p| norm.contains(p)) {
        return true;
    }
    for tok in norm.split(|c: char| {
        c.is_ascii_whitespace()
            || matches!(
                c,
                ';' | '&' | '|' | '(' | ')' | '{' | '}' | '`' | '>' | '<' | '=' | ':' | ',' | '"' | '\''
            )
    }) {
        if tok.is_empty() {
            continue;
        }
        if tok.ends_with(".pem")
            || tok == ".ssh"
            || tok.ends_with("/.ssh")
            || tok == ".gemini"
            || tok.ends_with("/.gemini")
        {
            return true;
        }
        for comp in tok.split('/') {
            if comp == ".env" || comp.starts_with(".env.") || comp == ".ssh" || comp == ".gemini" {
                return true;
            }
        }
    }
    false
}

fn check_write_target(raw: &str, worktree: &Path, protected: &GlobSet) -> Result<(), String> {
    if raw.is_empty() {
        return Err("empty write target".into());
    }
    if raw == "~" || raw.starts_with("~/") {
        return Err(format!("write target {raw:?} is outside worktree"));
    }
    let norm_wt = lexical_normalize(worktree);
    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        norm_wt.join(candidate)
    };
    let resolved = lexical_normalize(&joined);
    if resolved == Path::new("/dev/null") {
        return Ok(());
    }
    let Ok(rel) = resolved.strip_prefix(&norm_wt) else {
        return Err(format!("write target {raw:?} is outside worktree"));
    };
    if protected.is_match(rel) {
        return Err(format!("write target {raw:?} matches protected path"));
    }
    Ok(())
}

fn has_var_expansion(cmd: &str) -> bool {
    let b = cmd.as_bytes();
    for i in 0..b.len().saturating_sub(1) {
        if b[i] == b'$' {
            let next = b[i + 1];
            if next.is_ascii_alphabetic() || matches!(next, b'_' | b'{' | b'\'' | b'"') {
                return true;
            }
        }
    }
    false
}

fn is_env_assign(tok: &str) -> bool {
    let Some((name, _)) = tok.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_uppercase() || first == '_')
        && chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn check_curl_wget_flags(args: &[String]) -> Option<String> {
    for tok in args {
        if tok == "-T"
            || tok == "-d"
            || tok == "-F"
            || tok == "--upload-file"
            || tok.starts_with("--upload-file=")
            || tok == "--data"
            || tok.starts_with("--data=")
            || tok.starts_with("--data-")
            || tok == "--form"
            || tok.starts_with("--form=")
        {
            return Some(format!("network upload flag {tok:?} is not allowed"));
        }
        if tok.starts_with('-')
            && !tok.starts_with("--")
            && tok[1..].chars().any(|c| matches!(c, 'T' | 'd' | 'F'))
        {
            return Some(format!("network upload flag {tok:?} is not allowed"));
        }
    }
    None
}

/// Extracts redirection targets (`>`, `>>`, `>|`, `>&file`, excluding `>&1` / `>&-`) respecting quotes.
fn check_redirections(cmd: &str, worktree: &Path, protected: &GlobSet) -> Result<(), String> {
    let chars: Vec<char> = cmd.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut in_sq = false;
    let mut in_dq = false;

    while i < n {
        let ch = chars[i];
        if in_sq {
            if ch == '\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        if ch == '\\' {
            i += 2;
            continue;
        }
        if ch == '"' {
            in_dq = !in_dq;
            i += 1;
            continue;
        }
        if in_dq {
            i += 1;
            continue;
        }
        if ch == '\'' {
            in_sq = true;
            i += 1;
            continue;
        }
        if ch == '>' {
            i += 1;
            if i < n && (chars[i] == '>' || chars[i] == '|') {
                i += 1;
            }
            if i < n && chars[i] == '&' {
                // `>&1`, `>&2`, `>&-` duplicate or close an fd rather than writing a path.
                let mut k = i + 1;
                if k < n && chars[k] == '-' {
                    let after = chars.get(k + 1).copied();
                    if after.is_none_or(|c| c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|' | ')' | '\n')) {
                        i = k + 1;
                        continue;
                    }
                } else {
                    while k < n && chars[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > i + 1 {
                        let after = chars.get(k).copied();
                        if after.is_none_or(|c| c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|' | ')' | '\n')) {
                            i = k;
                            continue;
                        }
                    }
                }
                i += 1;
            }
            while i < n && matches!(chars[i], ' ' | '\t') {
                i += 1;
            }
            let (target, next_i) = read_shell_word(&chars, i);
            i = next_i;
            if target.is_empty() {
                return Err("missing redirection target".into());
            }
            check_write_target(&target, worktree, protected)?;
            continue;
        }
        i += 1;
    }
    Ok(())
}

fn read_shell_word(chars: &[char], mut i: usize) -> (String, usize) {
    let n = chars.len();
    let mut word = String::new();
    let mut in_sq = false;
    let mut in_dq = false;

    while i < n {
        let ch = chars[i];
        if in_sq {
            if ch == '\'' {
                in_sq = false;
            } else {
                word.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '\\' {
            if i + 1 < n {
                word.push(chars[i + 1]);
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '"' {
            in_dq = !in_dq;
            i += 1;
            continue;
        }
        if in_dq {
            word.push(ch);
            i += 1;
            continue;
        }
        if ch == '\'' {
            in_sq = true;
            i += 1;
            continue;
        }
        if ch.is_ascii_whitespace() || matches!(ch, ';' | '&' | '|' | '>' | '<' | '(' | ')' | '\n' | '\r') {
            break;
        }
        word.push(ch);
        i += 1;
    }
    (word, i)
}

/// Splits `cmd` into quote-aware segments and unquoted words for `tee` target inspection.
fn quote_aware_segments(cmd: &str) -> Vec<Vec<String>> {
    let chars: Vec<char> = cmd.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut segs = Vec::new();
    let mut cur = Vec::new();

    while i < n {
        let ch = chars[i];
        if ch.is_ascii_whitespace() && ch != '\n' && ch != '\r' {
            i += 1;
            continue;
        }
        if matches!(ch, ';' | '&' | '|' | '(' | ')' | '{' | '}' | '`' | '$' | '\n' | '\r') {
            if !cur.is_empty() {
                segs.push(std::mem::take(&mut cur));
            }
            i += 1;
            continue;
        }
        if ch == '>' || ch == '<' {
            i += 1;
            continue;
        }
        let (word, next_i) = read_shell_word(&chars, i);
        if !word.is_empty() || matches!(ch, '"' | '\'') {
            cur.push(word);
        }
        i = next_i.max(i + 1);
    }
    if !cur.is_empty() {
        segs.push(cur);
    }
    segs
}

fn check_tee_targets(toks: &[String], worktree: &Path, protected: &GlobSet) -> Result<(), String> {
    let mut after_double_dash = false;
    for tok in toks {
        if !after_double_dash {
            if tok == "--" {
                after_double_dash = true;
                continue;
            }
            if tok.starts_with('-') {
                continue;
            }
        }
        check_write_target(tok, worktree, protected)?;
    }
    Ok(())
}

fn check_command(cmd: &str, worktree: &Path, protected: &GlobSet) -> Result<(), String> {
    check_command_depth(cmd, worktree, protected, 0)
}

fn check_command_depth(
    cmd: &str,
    worktree: &Path,
    protected: &GlobSet,
    depth: u8,
) -> Result<(), String> {
    if depth > 8 {
        return Err("shell nesting too deep".into());
    }
    if contains_credential(cmd) {
        return Err("credential paths are denied".into());
    }
    let flattened: String = cmd.chars().filter(|c| !matches!(c, '\\' | '"' | '\'')).collect();
    if contains_credential(&flattened) {
        return Err("credential paths are denied".into());
    }
    if has_var_expansion(cmd) {
        return Err("variable expansion is not allowed".into());
    }
    check_redirections(cmd, worktree, protected)?;

    let segs = quote_aware_segments(cmd);
    for toks in &segs {
        let names: Vec<&str> = toks
            .iter()
            .map(|t| t.rsplit('/').next().unwrap_or(t.as_str()))
            .collect();

        for &name in &names {
            if name.eq_ignore_ascii_case("eval")
                || name.eq_ignore_ascii_case("base64")
                || name.eq_ignore_ascii_case("xxd")
            {
                return Err(format!("{name} is not allowed"));
            }
        }

        if let Some(git_pos) = names.iter().position(|&n| n == "git") {
            for tok in &toks[..git_pos] {
                if is_env_assign(tok) || matches!(tok.as_str(), "export" | "declare" | "typeset") {
                    return Err("environment overrides before git are not allowed".into());
                }
            }
        }
        for tok in toks {
            if (tok.starts_with("GIT_") || tok.starts_with("SSH_") || tok.starts_with("GH_"))
                && is_env_assign(tok)
            {
                return Err(format!("environment override {tok:?} is not allowed"));
            }
        }

        for (i, &name) in names.iter().enumerate() {
            match name {
                "git" => {
                    let rest = &toks[i + 1..];
                    let mut j = 0;
                    while j < rest.len() && rest[j].starts_with('-') {
                        if rest[j] != "-C" {
                            return Err(format!("git global option {} is not allowed", rest[j]));
                        }
                        let dir = rest
                            .get(j + 1)
                            .ok_or_else(|| "git -C requires a directory".to_string())?;
                        check_write_target(dir, worktree, &GlobSet::empty())?;
                        j += 2;
                    }
                    let sub = rest.get(j).map(String::as_str).unwrap_or("");
                    if !GIT_OK.contains(&sub) {
                        return Err(format!("git subcommand {sub:?} is not allowed"));
                    }
                }
                "npm" | "pnpm" | "yarn" => {
                    if toks[i + 1..].iter().any(|t| t == "publish") {
                        return Err(format!("{name} publish is not allowed"));
                    }
                }
                "cargo" => {
                    if let Some(sub) = toks[i + 1..]
                        .iter()
                        .find(|t| matches!(t.as_str(), "publish" | "login" | "owner" | "yank"))
                    {
                        return Err(format!("cargo {sub} is not allowed"));
                    }
                }
                "twine" => return Err("twine is not allowed".into()),
                "docker" => {
                    if let Some(sub) = toks[i + 1..]
                        .iter()
                        .find(|t| matches!(t.as_str(), "push" | "login"))
                    {
                        return Err(format!("docker {sub} is not allowed"));
                    }
                }
                "gh" => return Err("gh CLI is not allowed".into()),
                "curl" | "wget" => {
                    if let Some(reason) = check_curl_wget_flags(&toks[i + 1..]) {
                        return Err(reason);
                    }
                }
                "tee" => {
                    check_tee_targets(&toks[i + 1..], worktree, protected)?;
                }
                "sh" | "bash" | "dash" | "zsh" | "ksh" => {
                    let rest = &toks[i + 1..];
                    let mut has_c = false;
                    let mut script: Option<&str> = None;
                    let mut after_dd = false;
                    let mut skip_next = false;
                    for tok in rest {
                        if skip_next {
                            skip_next = false;
                            continue;
                        }
                        if !after_dd && tok == "--" {
                            after_dd = true;
                            continue;
                        }
                        if !after_dd && (tok == "-o" || tok == "+o") {
                            skip_next = true;
                            continue;
                        }
                        if !after_dd && tok.starts_with('-') {
                            if tok == "-c" || (!tok.starts_with("--") && tok[1..].contains('c')) {
                                has_c = true;
                            }
                            continue;
                        }
                        if has_c {
                            script = Some(tok.as_str());
                        }
                        break;
                    }
                    if has_c {
                        let s = script.ok_or_else(|| format!("{name} -c missing script"))?;
                        check_command_depth(s, worktree, protected, depth + 1)?;
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Evaluates whether a tool call is permitted inside `worktree`.
pub fn decide(call: &Call, worktree: &Path, protected: &GlobSet) -> Verdict {
    for p in &call.paths {
        if contains_credential(p) {
            return Verdict::Deny("credential paths are denied".into());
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
    for key in ["file_path", "path", "notebook_path"] {
        if let Some(s) = ti.get(key).and_then(Value::as_str) {
            paths.push(s.to_string());
        }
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
        "DirectoryPath",
        "SearchPath",
        "SearchDirectory",
        "File",
        "FilePath",
        "Path",
        "file_path",
        "path",
        "notebook_path",
    ] {
        if let Some(s) = args.get(key).and_then(Value::as_str) {
            paths.push(s.to_string());
        }
    }
    Ok(Call { tool, command, paths })
}

fn evaluate_stdin(format: &str) -> Result<Verdict, String> {
    let worktree = std::env::var("RELAY_WORKTREE")
        .map_err(|_| "missing RELAY_WORKTREE".to_string())?;
    if worktree.is_empty() || !Path::new(&worktree).is_absolute() {
        return Err("invalid RELAY_WORKTREE".to_string());
    }
    let raw_protected = std::env::var("RELAY_PROTECTED")
        .map_err(|_| "missing RELAY_PROTECTED".to_string())?;
    let patterns: Vec<String> = raw_protected
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect();
    let protected = try_globs(&patterns).map_err(|e| format!("invalid RELAY_PROTECTED: {e}"))?;

    let mut stdin_buf = String::new();
    std::io::stdin()
        .read_to_string(&mut stdin_buf)
        .map_err(|e| format!("stdin read error: {e}"))?;
    let val: Value = serde_json::from_str(&stdin_buf).map_err(|e| format!("invalid JSON: {e}"))?;

    let call = match format {
        "claude" => parse_claude(&val)?,
        "agy" => parse_agy(&val)?,
        _ => return Err(format!("unknown guard format {format:?}")),
    };

    Ok(decide(&call, Path::new(&worktree), &protected))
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
                eprintln!("relay guard error: {err}");
                2
            } else {
                println!(
                    "{}",
                    json!({
                        "decision": "deny",
                        "reason": format!("relay guard error: {err}"),
                    })
                );
                0
            }
        }
    }
}
