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

fn has_restricted_component(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => matches!(
            s.to_string_lossy().to_ascii_lowercase().as_str(),
            ".relay"
                | ".relay-wt"
                | ".worktrees"
                | ".agents"
                | ".claude"
                | ".claude.json"
                | ".claudeignore"
                | ".gemini"
                | ".geminiignore"
                | ".antigravity"
                | ".agy"
                | ".git"
                | "claude.md"
                | "claude.local.md"
                | "agents.md"
                | "gemini.md"
        ),
        _ => false,
    })
}

fn is_restricted_path(raw: &str, worktree: &Path) -> bool {
    let trimmed = raw.trim().trim_start_matches(['<', '>']);
    if trimmed.is_empty() {
        return false;
    }
    let norm_s = trimmed.replace('\\', "/");
    let lower = norm_s.to_ascii_lowercase();
    if lower == "/proc" || lower.starts_with("/proc/") {
        return true;
    }
    if lower.contains(".config/relay")
        || lower.contains(".cache/relay")
        || lower.contains(".local/share/relay")
        || lower.contains("/relay/config.toml")
        || lower.ends_with("/claude-usage.json")
        || lower.ends_with("/agy-usage.json")
        || [
            ".config/claude",
            ".config/anthropic",
            ".config/gemini",
            ".config/antigravity",
            ".config/agy",
            ".config/google",
            ".cache/claude",
            ".cache/anthropic",
            ".cache/gemini",
            ".cache/antigravity",
            ".cache/agy",
            ".local/share/claude",
            ".local/share/anthropic",
            ".local/share/gemini",
            ".local/share/antigravity",
            ".local/share/agy",
        ]
        .iter()
        .any(|p| lower.contains(p))
    {
        return true;
    }
    if norm_s == "relay.toml" || norm_s.ends_with("/relay.toml") {
        return true;
    }
    if !lower.starts_with("http://")
        && !lower.starts_with("https://")
        && let Some((_, after)) = norm_s.split_once(':')
        && !after.is_empty()
        && is_restricted_path(after, worktree)
    {
        return true;
    }

    let norm_wt = lexical_normalize(worktree);
    let candidate = Path::new(&norm_s);
    if norm_s == "~" || norm_s.starts_with("~/") {
        return true;
    }

    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        norm_wt.join(candidate)
    };
    let resolved = lexical_normalize(&joined);
    if let Ok(rel) = resolved.strip_prefix(&norm_wt) {
        return rel == Path::new("relay.toml") || has_restricted_component(rel);
    }

    if let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        let norm_home = lexical_normalize(&home);
        if resolved == norm_home
            || resolved == norm_home.join(".config")
            || resolved == norm_home.join(".cache")
            || resolved == norm_home.join(".local")
            || resolved == norm_home.join(".local").join("share")
        {
            return true;
        }
    }

    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return true;
    }
    if let Some(wt_parent) = norm_wt.parent()
        && resolved.starts_with(wt_parent)
    {
        return true;
    }
    has_restricted_component(candidate) || has_restricted_component(&resolved)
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

/// Removes POSIX line continuations (`\` + `\n` or `\r\n`) outside single quotes.
fn strip_line_continuations(cmd: &str) -> String {
    let chars: Vec<char> = cmd.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(cmd.len());
    let mut i = 0;
    let mut in_sq = false;
    let mut in_dq = false;

    while i < n {
        let ch = chars[i];
        if in_sq {
            if ch == '\'' {
                in_sq = false;
            }
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '\\' {
            if i + 1 < n && chars[i + 1] == '\n' {
                i += 2;
                continue;
            }
            if i + 2 < n && chars[i + 1] == '\r' && chars[i + 2] == '\n' {
                i += 3;
                continue;
            }
            out.push(ch);
            if i + 1 < n {
                out.push(chars[i + 1]);
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '"' {
            in_dq = !in_dq;
        } else if ch == '\'' && !in_dq {
            in_sq = true;
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// Detects command substitution (`$(`, backticks) outside single quotes and process substitution (`<(`, `>(`) unquoted.
fn has_command_substitution(cmd: &str) -> bool {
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
        if ch == '`' {
            return true;
        }
        if ch == '$' && i + 1 < n && chars[i + 1] == '(' {
            return true;
        }
        if !in_dq && (ch == '<' || ch == '>') && i + 1 < n && chars[i + 1] == '(' {
            return true;
        }
        if ch == '\\' {
            // Do not skip `$(` or `` ` `` even after `\` to fail closed on backslash-parity tricks.
            if i + 1 < n && matches!(chars[i + 1], '"' | '\'' | '\\') {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '"' {
            in_dq = !in_dq;
        } else if ch == '\'' && !in_dq {
            in_sq = true;
        }
        i += 1;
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
            if contains_credential(&target) {
                return Err("credential paths are denied".into());
            }
            if is_restricted_path(&target, worktree) {
                return Err("access to restricted path is denied".into());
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

#[derive(Debug)]
struct Segment {
    toks: Vec<String>,
    piped_in: bool,
    has_here_input: bool,
    has_stdin_redir: bool,
}

/// Splits `cmd` into quote-aware segments and records pipe/stdin-redirection metadata.
fn quote_aware_segments(cmd: &str) -> Vec<Segment> {
    let chars: Vec<char> = cmd.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut segs = Vec::new();
    let mut cur = Vec::new();
    let mut piped_in = false;
    let mut cur_piped_in = false;
    let mut has_here_input = false;
    let mut has_stdin_redir = false;

    let flush = |segs: &mut Vec<Segment>,
                 cur: &mut Vec<String>,
                 cur_piped_in: &mut bool,
                 has_here_input: &mut bool,
                 has_stdin_redir: &mut bool| {
        if !cur.is_empty() {
            segs.push(Segment {
                toks: std::mem::take(cur),
                piped_in: *cur_piped_in,
                has_here_input: *has_here_input,
                has_stdin_redir: *has_stdin_redir,
            });
            *cur_piped_in = false;
            *has_here_input = false;
            *has_stdin_redir = false;
        }
    };

    while i < n {
        let ch = chars[i];
        if ch.is_ascii_whitespace() && ch != '\n' && ch != '\r' {
            i += 1;
            continue;
        }
        if ch == '|' {
            flush(
                &mut segs,
                &mut cur,
                &mut cur_piped_in,
                &mut has_here_input,
                &mut has_stdin_redir,
            );
            if i + 1 < n && chars[i + 1] == '|' {
                piped_in = false;
                i += 2;
            } else if i + 1 < n && chars[i + 1] == '&' {
                piped_in = true;
                i += 2;
            } else {
                piped_in = true;
                i += 1;
            }
            continue;
        }
        if matches!(ch, '\n' | '\r') {
            if !cur.is_empty() {
                flush(
                    &mut segs,
                    &mut cur,
                    &mut cur_piped_in,
                    &mut has_here_input,
                    &mut has_stdin_redir,
                );
                piped_in = false;
            }
            i += 1;
            continue;
        }
        if matches!(ch, '(' | '{') {
            if !cur.is_empty() {
                flush(
                    &mut segs,
                    &mut cur,
                    &mut cur_piped_in,
                    &mut has_here_input,
                    &mut has_stdin_redir,
                );
                piped_in = false;
            }
            i += 1;
            continue;
        }
        if matches!(ch, ';' | '&' | ')' | '}' | '`' | '$') {
            flush(
                &mut segs,
                &mut cur,
                &mut cur_piped_in,
                &mut has_here_input,
                &mut has_stdin_redir,
            );
            piped_in = false;
            has_here_input = false;
            has_stdin_redir = false;
            i += 1;
            continue;
        }
        if ch == '>' {
            if cur.is_empty() {
                cur_piped_in = piped_in;
                piped_in = false;
            }
            if i + 1 < n && matches!(chars[i + 1], '>' | '|' | '&') {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if ch == '<' {
            if cur.is_empty() {
                cur_piped_in = piped_in;
                piped_in = false;
            }
            if i + 2 < n && chars[i + 1] == '<' && chars[i + 2] == '<' {
                has_here_input = true;
                i += 3;
            } else if i + 1 < n && chars[i + 1] == '<' {
                has_here_input = true;
                i += 2;
            } else if i + 1 < n && matches!(chars[i + 1], '>' | '&') {
                has_stdin_redir = true;
                i += 2;
            } else {
                has_stdin_redir = true;
                i += 1;
            }
            continue;
        }
        if cur.is_empty() {
            cur_piped_in = piped_in;
            piped_in = false;
        }
        let (word, next_i) = read_shell_word(&chars, i);
        if !word.is_empty() || matches!(ch, '"' | '\'') {
            cur.push(word);
        }
        i = next_i.max(i + 1);
    }
    flush(
        &mut segs,
        &mut cur,
        &mut cur_piped_in,
        &mut has_here_input,
        &mut has_stdin_redir,
    );
    segs
}

/// Replaces boundary-matched occurrences of `worktree` containing spaces or shell separators with `.`
/// in the quote-stripped string so valid worktree paths with spaces/`&` are not falsely split.
fn replace_worktree_in_flattened(flattened: &str, worktree: &Path) -> String {
    let norm_wt = lexical_normalize(worktree);
    let wt = norm_wt.to_string_lossy();
    if wt.is_empty()
        || wt == "/"
        || !wt.contains(|c: char| {
            c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|' | '`' | '(' | ')' | '{' | '}' | '$')
        })
    {
        return flattened.to_string();
    }
    let is_left_boundary = |b: u8| {
        b.is_ascii_whitespace() || matches!(b, b';' | b'&' | b'|' | b'(' | b'{' | b'=' | b':' | b'<' | b'>')
    };
    let is_right_boundary = |b: u8| {
        b == b'/'
            || b.is_ascii_whitespace()
            || matches!(b, b';' | b'&' | b'|' | b')' | b'}' | b'<' | b'>' | b'$' | b'`')
    };

    let mut out = String::with_capacity(flattened.len());
    let bytes = flattened.as_bytes();
    let wt_bytes = wt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(wt_bytes) {
            let left_ok = i == 0 || is_left_boundary(bytes[i - 1]);
            let after = i + wt_bytes.len();
            let right_ok = after == bytes.len() || is_right_boundary(bytes[after]);
            if left_ok && right_ok {
                out.push('.');
                i = after;
                continue;
            }
        }
        let ch = flattened[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Fail-closed quote-stripping view of `cmd`, preserving pipe metadata.
fn stripped_segments(flattened: &str, worktree: &Path) -> Vec<Segment> {
    let normalized = replace_worktree_in_flattened(flattened, worktree);
    let chars: Vec<char> = normalized.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut segs = Vec::new();
    let mut cur_seg = Vec::new();
    let mut cur_tok = String::new();
    let mut piped_in = false;
    let mut cur_piped_in = false;

    let push_tok = |cur_seg: &mut Vec<String>,
                    cur_tok: &mut String,
                    cur_piped_in: &mut bool,
                    piped_in: &mut bool| {
        if !cur_tok.is_empty() {
            if cur_seg.is_empty() {
                *cur_piped_in = *piped_in;
                *piped_in = false;
            }
            cur_seg.push(std::mem::take(cur_tok));
        }
    };
    let flush_seg = |segs: &mut Vec<Segment>, cur_seg: &mut Vec<String>, cur_piped_in: &mut bool| {
        if !cur_seg.is_empty() {
            segs.push(Segment {
                toks: std::mem::take(cur_seg),
                piped_in: *cur_piped_in,
                has_here_input: false,
                has_stdin_redir: false,
            });
            *cur_piped_in = false;
        }
    };

    while i < n {
        let ch = chars[i];
        if ch == '>' && i + 1 < n && chars[i + 1] == '|' {
            // `>|` is noclobber redirection, not a pipe.
            cur_tok.push_str(">|");
            i += 2;
            continue;
        }
        if ch == '|' {
            push_tok(&mut cur_seg, &mut cur_tok, &mut cur_piped_in, &mut piped_in);
            flush_seg(&mut segs, &mut cur_seg, &mut cur_piped_in);
            if i + 1 < n && chars[i + 1] == '|' {
                piped_in = false;
                i += 2;
            } else if i + 1 < n && chars[i + 1] == '&' {
                piped_in = true;
                i += 2;
            } else {
                piped_in = true;
                i += 1;
            }
            continue;
        }
        if matches!(ch, '\n' | '\r') {
            push_tok(&mut cur_seg, &mut cur_tok, &mut cur_piped_in, &mut piped_in);
            if !cur_seg.is_empty() {
                flush_seg(&mut segs, &mut cur_seg, &mut cur_piped_in);
                piped_in = false;
            }
            i += 1;
            continue;
        }
        if matches!(ch, '(' | '{') {
            push_tok(&mut cur_seg, &mut cur_tok, &mut cur_piped_in, &mut piped_in);
            if !cur_seg.is_empty() {
                flush_seg(&mut segs, &mut cur_seg, &mut cur_piped_in);
                piped_in = false;
            }
            i += 1;
            continue;
        }
        if matches!(ch, ';' | '&' | '`' | ')' | '}' | '$') {
            push_tok(&mut cur_seg, &mut cur_tok, &mut cur_piped_in, &mut piped_in);
            flush_seg(&mut segs, &mut cur_seg, &mut cur_piped_in);
            piped_in = false;
            i += 1;
            continue;
        }
        if ch.is_ascii_whitespace() {
            push_tok(&mut cur_seg, &mut cur_tok, &mut cur_piped_in, &mut piped_in);
            i += 1;
            continue;
        }
        cur_tok.push(ch);
        i += 1;
    }
    push_tok(&mut cur_seg, &mut cur_tok, &mut cur_piped_in, &mut piped_in);
    flush_seg(&mut segs, &mut cur_seg, &mut cur_piped_in);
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

fn is_shell(name: &str) -> bool {
    matches!(
        name,
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash" | "csh" | "tcsh" | "fish" | "pwsh"
    )
}

fn is_posix_like_shell(name: &str) -> bool {
    matches!(name, "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash")
}

fn has_version_suffix(name: &str, prefix: &str) -> bool {
    name == prefix
        || (name.starts_with(prefix)
            && name[prefix.len()..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.'))
}

fn is_python(name: &str) -> bool {
    name == "pypy" || name == "pypy3" || has_version_suffix(name, "python")
}

fn is_perl(name: &str) -> bool {
    has_version_suffix(name, "perl")
}

fn is_ruby(name: &str) -> bool {
    has_version_suffix(name, "ruby")
}

fn is_node(name: &str) -> bool {
    matches!(name, "node" | "nodejs")
}

fn is_interpreter_or_shell(name: &str) -> bool {
    is_shell(name)
        || is_python(name)
        || is_perl(name)
        || is_ruby(name)
        || is_node(name)
        || matches!(name, "deno" | "bun" | "php" | "lua" | "luajit")
}

/// Resolves the actual executed command basename after env assignments and command wrappers.
fn unwrap_exec_command(toks: &[String]) -> Option<&str> {
    let mut idx = 0;
    while idx < toks.len() {
        while idx < toks.len() && is_env_assign(&toks[idx]) {
            idx += 1;
        }
        let tok = toks.get(idx)?;
        let cmd = tok.rsplit('/').next().unwrap_or(tok.as_str());
        match cmd {
            "env" => {
                idx += 1;
                while idx < toks.len() {
                    let arg = &toks[idx];
                    if arg == "--" {
                        idx += 1;
                        break;
                    }
                    if arg == "-" || is_env_assign(arg) {
                        idx += 1;
                        continue;
                    }
                    if matches!(arg.as_str(), "-u" | "--unset" | "-a" | "--argv0" | "-C" | "--chdir") {
                        idx += 2;
                        continue;
                    }
                    if arg.starts_with('-') {
                        idx += 1;
                        continue;
                    }
                    break;
                }
            }
            "command" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if toks[idx].contains('v') || toks[idx].contains('V') {
                        return None;
                    }
                    idx += 1;
                }
            }
            "exec" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if toks[idx] == "-a" {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                }
            }
            "nohup" | "time" | "setsid" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    idx += 1;
                }
            }
            "nice" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(toks[idx].as_str(), "-n" | "--adjustment") {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                }
            }
            "timeout" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(toks[idx].as_str(), "-k" | "--kill-after" | "-s" | "--signal") {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                }
                // Skip duration positional argument.
                if idx < toks.len() {
                    idx += 1;
                }
            }
            "stdbuf" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(toks[idx].as_str(), "-i" | "-o" | "-e") {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                }
            }
            "xargs" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(
                        toks[idx].as_str(),
                        "-a" | "-d"
                            | "-E"
                            | "-I"
                            | "-L"
                            | "-n"
                            | "-P"
                            | "-s"
                            | "--arg-file"
                            | "--delimiter"
                            | "--eof"
                            | "--replace"
                            | "--max-lines"
                            | "--max-args"
                            | "--max-procs"
                            | "--max-chars"
                            | "--process-slot-var"
                    ) {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                }
            }
            "sudo" => {
                idx += 1;
                while idx < toks.len() && toks[idx].starts_with('-') {
                    if toks[idx] == "--" {
                        idx += 1;
                        break;
                    }
                    if matches!(
                        toks[idx].as_str(),
                        "-u" | "-g" | "-C" | "-D" | "-h" | "-p" | "-r" | "-t" | "-U"
                    ) {
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                }
            }
            _ => return Some(cmd),
        }
    }
    None
}

/// Validates a `sh`/`bash`/`dash`/`zsh`/`ksh`/`ash` invocation, denying any option layout
/// whose `-c` script cannot be located with certainty and recursively checking located scripts.
fn check_shell_invocation(
    name: &str,
    args: &[String],
    worktree: &Path,
    protected: &GlobSet,
    depth: u8,
) -> Result<(), String> {
    let mut has_c = false;
    let mut script: Option<&str> = None;
    let mut after_dd = false;
    let mut idx = 0;

    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;

        if !after_dd && tok == "--" {
            after_dd = true;
            continue;
        }
        if !after_dd && (tok == "--rcfile" || tok == "--init-file") {
            let val = args
                .get(idx)
                .ok_or_else(|| format!("{name} {tok} missing argument"))?;
            idx += 1;
            if val != "/dev/null" {
                return Err(format!("{name} {tok} {val:?} is not allowed"));
            }
            continue;
        }
        if !after_dd
            && let Some(val) = tok
                .strip_prefix("--rcfile=")
                .or_else(|| tok.strip_prefix("--init-file="))
        {
            if val != "/dev/null" {
                return Err(format!("{name} option {tok:?} is not allowed"));
            }
            continue;
        }
        if !after_dd && tok.starts_with("--") {
            if matches!(
                tok.as_str(),
                "--login"
                    | "--noprofile"
                    | "--norc"
                    | "--posix"
                    | "--restricted"
                    | "--verbose"
                    | "--noediting"
                    | "--debug"
                    | "--debugger"
                    | "--dump-strings"
                    | "--dump-po-strings"
                    | "--pretty-print"
                    | "--help"
                    | "--version"
            ) {
                continue;
            }
            return Err(format!("{name} unrecognized option {tok:?}"));
        }
        if !after_dd && (tok == "-" || tok == "+") {
            return Err(format!("{name} ambiguous option {tok:?}"));
        }
        if !after_dd && (tok.starts_with('-') || tok.starts_with('+')) {
            let is_minus = tok.starts_with('-');
            let mut takes_opt_arg = false;
            for ch in tok[1..].chars() {
                match ch {
                    'c' if is_minus => {
                        if has_c {
                            return Err(format!("{name} duplicate -c"));
                        }
                        has_c = true;
                    }
                    'o' | 'O' => {
                        if takes_opt_arg {
                            return Err(format!("{name} ambiguous option cluster {tok:?}"));
                        }
                        takes_opt_arg = true;
                    }
                    'a' | 'b' | 'e' | 'f' | 'h' | 'i' | 'k' | 'l' | 'm' | 'n' | 'p' | 'r'
                    | 's' | 't' | 'u' | 'v' | 'x' | 'B' | 'C' | 'E' | 'H' | 'P' => {}
                    'D' | 'T' if name == "bash" => {}
                    'q' | 'I' if matches!(name, "sh" | "dash") => {}
                    _ => {
                        return Err(format!("{name} unrecognized option flag '-{ch}' in {tok:?}"));
                    }
                }
            }
            if takes_opt_arg {
                let opt_name = args
                    .get(idx)
                    .ok_or_else(|| format!("{name} option {tok:?} missing argument"))?;
                idx += 1;
                if opt_name.starts_with('-') || opt_name.starts_with('+') {
                    return Err(format!("{name} ambiguous option argument {opt_name:?}"));
                }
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
    Ok(())
}

fn check_python_args(name: &str, args: &[String]) -> Result<(), String> {
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;
        if tok == "--" || !tok.starts_with('-') {
            break;
        }
        if tok == "-" {
            return Err(format!("{name} stdin execution is not allowed"));
        }
        if tok.starts_with("--") {
            if tok == "--check-hash-based-pycs" {
                idx += 1;
                continue;
            }
            if tok.starts_with("--check-hash-based-pycs=")
                || matches!(
                    tok.as_str(),
                    "--help" | "--version" | "--help-all" | "--help-env" | "--help-xoptions"
                )
            {
                continue;
            }
            return Err(format!("{name} option {tok:?} is not allowed"));
        }
        let mut chars = tok[1..].chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                'c' => return Err(format!("{name} -c inline code is not allowed")),
                'm' => return Ok(()),
                'W' | 'X' | 'Q' => {
                    if chars.peek().is_none() {
                        idx += 1;
                    }
                    break;
                }
                'b' | 'B' | 'd' | 'E' | 'h' | 'i' | 'I' | 'O' | 'P' | 'q' | 's' | 'S' | 'u'
                | 'v' | 'V' | 'x' | '?' => {}
                _ => return Err(format!("{name} option {tok:?} is not allowed")),
            }
        }
    }
    Ok(())
}

fn check_perl_args(name: &str, args: &[String]) -> Result<(), String> {
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;
        if tok == "--" || !tok.starts_with('-') {
            break;
        }
        if tok == "-" {
            return Err(format!("{name} stdin execution is not allowed"));
        }
        if tok.starts_with("--") {
            if matches!(tok.as_str(), "--help" | "--version") {
                continue;
            }
            return Err(format!("{name} option {tok:?} is not allowed"));
        }
        let mut chars = tok[1..].chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                'e' | 'E' => return Err(format!("{name} -{ch} inline code is not allowed")),
                'I' | 'F' => {
                    if chars.peek().is_none() {
                        idx += 1;
                    }
                    break;
                }
                '0' | 'C' | 'd' | 'D' | 'i' | 'l' | 'm' | 'M' | 'V' | 'x' => break,
                'a' | 'c' | 'f' | 'g' | 'n' | 'p' | 's' | 'S' | 't' | 'T' | 'u' | 'U' | 'v'
                | 'w' | 'W' | 'X' | 'h' => {}
                _ => return Err(format!("{name} option {tok:?} is not allowed")),
            }
        }
    }
    Ok(())
}

fn check_ruby_args(name: &str, args: &[String]) -> Result<(), String> {
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;
        if tok == "--" || !tok.starts_with('-') {
            break;
        }
        if tok == "-" {
            return Err(format!("{name} stdin execution is not allowed"));
        }
        if tok.starts_with("--") {
            if matches!(
                tok.as_str(),
                "--encoding"
                    | "--external-encoding"
                    | "--internal-encoding"
                    | "--backtrace-limit"
                    | "--disable"
                    | "--enable"
                    | "--dump"
                    | "--crash-report"
            ) {
                idx += 1;
                continue;
            }
            if tok.contains('=')
                || matches!(
                    tok.as_str(),
                    "--jit" | "--yjit" | "--zjit" | "--debug" | "--copyright" | "--help" | "--version"
                )
            {
                continue;
            }
            return Err(format!("{name} option {tok:?} is not allowed"));
        }
        let mut chars = tok[1..].chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                'e' => return Err(format!("{name} -e inline code is not allowed")),
                'I' | 'C' | 'r' | 'E' | 'F' | 'W' => {
                    if chars.peek().is_none() {
                        idx += 1;
                    }
                    break;
                }
                '0' | 'i' | 'x' => break,
                'a' | 'c' | 'd' | 'l' | 'n' | 'p' | 's' | 'S' | 'v' | 'w' | 'h' => {}
                _ => return Err(format!("{name} option {tok:?} is not allowed")),
            }
        }
    }
    Ok(())
}

fn is_node_inline_flag(tok: &str) -> bool {
    tok == "-e"
        || tok == "-p"
        || tok == "--eval"
        || tok == "--print"
        || tok.starts_with("--eval=")
        || tok.starts_with("--print=")
        || (tok.starts_with('-')
            && !tok.starts_with("--")
            && !tok.starts_with("-r")
            && !tok.starts_with("-C")
            && tok[1..].chars().any(|c| matches!(c, 'e' | 'p')))
}

fn check_js_or_other_interpreter_args(name: &str, args: &[String]) -> Result<(), String> {
    match name {
        "node" | "nodejs" | "bun" => {
            let mut idx = 0;
            let mut saw_ambiguous = false;
            while idx < args.len() {
                let tok = &args[idx];
                idx += 1;
                if tok == "--" || !tok.starts_with('-') {
                    break;
                }
                if tok == "-" {
                    return Err(format!("{name} stdin execution is not allowed"));
                }
                if is_node_inline_flag(tok) {
                    return Err(format!("{name} inline eval/print code is not allowed"));
                }
                if matches!(
                    tok.as_str(),
                    "-r" | "--require"
                        | "-C"
                        | "--conditions"
                        | "--import"
                        | "--loader"
                        | "--experimental-loader"
                        | "--env-file"
                        | "--input-type"
                        | "--watch-path"
                        | "--redirect-warnings"
                        | "--diagnostic-dir"
                        | "--cpu-prof-dir"
                        | "--heap-prof-dir"
                        | "--openssl-config"
                ) {
                    idx += 1;
                    continue;
                }
                if tok.starts_with("--") && !tok.contains('=') {
                    let known_bool = matches!(
                        tok.as_str(),
                        "--check"
                            | "--help"
                            | "--interactive"
                            | "--version"
                            | "--watch"
                            | "--no-warnings"
                            | "--enable-source-maps"
                            | "--v8-options"
                            | "--completion-bash"
                            | "--jitless"
                            | "--frozen-intrinsics"
                            | "--preserve-symlinks"
                            | "--pending-deprecation"
                            | "--throw-deprecation"
                            | "--abort-on-uncaught-exception"
                            | "--zero-fill-buffers"
                    ) || tok.starts_with("--no-")
                        || tok.starts_with("--trace-")
                        || tok.starts_with("--allow-");
                    if !known_bool {
                        saw_ambiguous = true;
                    }
                }
            }
            if saw_ambiguous
                && args
                    .iter()
                    .take_while(|t| t.as_str() != "--")
                    .any(|t| is_node_inline_flag(t))
            {
                return Err(format!("{name} inline eval/print code is not allowed"));
            }
        }
        "deno" => {
            if let Some(sub) = args.iter().find(|t| !t.starts_with('-')) {
                if matches!(sub.as_str(), "eval" | "repl") {
                    return Err(format!("deno {sub} is not allowed"));
                }
                if sub == "run" && args.iter().any(|t| t == "-") {
                    return Err("deno stdin execution is not allowed".into());
                }
            }
        }
        "php" => {
            for tok in args {
                if tok == "--" || !tok.starts_with('-') {
                    break;
                }
                if tok == "-r" || (!tok.starts_with("--") && tok[1..].contains('r')) {
                    return Err("php -r inline code is not allowed".into());
                }
            }
        }
        "lua" | "luajit" => {
            for tok in args {
                if tok == "--" || !tok.starts_with('-') {
                    break;
                }
                if tok == "-e" || (!tok.starts_with("--") && tok[1..].contains('e')) {
                    return Err(format!("{name} -e inline code is not allowed"));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_env_args(args: &[String], worktree: &Path) -> Result<(), String> {
    let mut idx = 0;
    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;
        if tok == "--" {
            break;
        }
        if tok == "-" || is_env_assign(tok) {
            continue;
        }
        if tok == "-S" || tok == "--split-string" || tok.starts_with("--split-string=") {
            return Err("env -S / --split-string is not allowed".into());
        }
        if let Some(dir) = tok.strip_prefix("--chdir=") {
            check_write_target(dir, worktree, &GlobSet::empty())?;
            continue;
        }
        if tok == "--chdir" || tok == "-C" {
            let dir = args
                .get(idx)
                .ok_or_else(|| format!("env {tok} missing directory"))?;
            idx += 1;
            check_write_target(dir, worktree, &GlobSet::empty())?;
            continue;
        }
        if let Some(dir) = tok.strip_prefix("-C") {
            check_write_target(dir, worktree, &GlobSet::empty())?;
            continue;
        }
        if matches!(tok.as_str(), "-u" | "--unset" | "-a" | "--argv0") {
            idx += 1;
            continue;
        }
        if tok.starts_with('-') && !tok.starts_with("--") {
            if tok[1..].contains('S') {
                return Err("env -S is not allowed".into());
            }
            if tok[1..].contains('C') {
                let dir = args
                    .get(idx)
                    .ok_or_else(|| "env -C missing directory".to_string())?;
                idx += 1;
                check_write_target(dir, worktree, &GlobSet::empty())?;
            }
            continue;
        }
        if tok.starts_with("--") {
            continue;
        }
        break;
    }
    Ok(())
}

fn is_forbidden_cli_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "relay" | "claude" | "agy" | "antigravity" | "gemini"
    )
}

fn check_git_args(rest: &[String], worktree: &Path) -> Result<(), String> {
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
    let sub_args = if j + 1 < rest.len() { &rest[j + 1..] } else { &[] };
    match sub {
        "branch" => {
            if sub_args != ["--show-current"] {
                return Err("git branch listing is not allowed".into());
            }
        }
        "status" => {
            if sub_args
                .iter()
                .any(|a| a == "--ignored" || a.starts_with("--ignored="))
            {
                return Err("git option is not allowed".into());
            }
        }
        "ls-files" => {
            for a in sub_args {
                if a == "--ignored"
                    || a == "--exclude"
                    || a.starts_with("--exclude=")
                    || a == "--exclude-from"
                    || a.starts_with("--exclude-from=")
                    || a == "--exclude-per-directory"
                    || a.starts_with("--exclude-per-directory=")
                    || (a.starts_with('-')
                        && !a.starts_with("--")
                        && a[1..].chars().any(|c| matches!(c, 'i' | 'x' | 'X')))
                {
                    return Err("git option is not allowed".into());
                }
            }
        }
        "log" | "show" | "diff" | "blame" => {
            for a in sub_args {
                if matches!(
                    a.as_str(),
                    "--all" | "--branches" | "--remotes" | "--tags" | "--glob" | "--decorate" | "--source"
                ) || ["--branches=", "--remotes=", "--tags=", "--glob=", "--decorate="]
                    .iter()
                    .any(|p| a.starts_with(p))
                {
                    return Err("git option is not allowed".into());
                }
            }
        }
        "rev-parse" => {
            for a in sub_args {
                if matches!(
                    a.as_str(),
                    "--git-dir"
                        | "--git-common-dir"
                        | "--absolute-git-dir"
                        | "--git-path"
                        | "--local-env-vars"
                        | "--resolve-git-dir"
                        | "--all"
                        | "--branches"
                        | "--remotes"
                        | "--tags"
                        | "--glob"
                ) || [
                    "--git-path=",
                    "--resolve-git-dir=",
                    "--branches=",
                    "--remotes=",
                    "--tags=",
                    "--glob=",
                ]
                .iter()
                .any(|p| a.starts_with(p))
                {
                    return Err("git option is not allowed".into());
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn check_segments(
    segs: &[Segment],
    worktree: &Path,
    protected: &GlobSet,
    depth: u8,
    allow_shell_c_recursion: bool,
) -> Result<(), String> {
    for seg in segs {
        let toks = &seg.toks;
        let names: Vec<&str> = toks
            .iter()
            .map(|t| t.rsplit('/').next().unwrap_or(t.as_str()))
            .collect();

        if let Some(exec_name) = unwrap_exec_command(toks) {
            if is_forbidden_cli_name(exec_name) {
                return Err("command is not allowed".into());
            }
            if seg.piped_in && is_interpreter_or_shell(exec_name) {
                return Err(format!("piping into {exec_name} is not allowed"));
            }
            if seg.has_here_input && is_interpreter_or_shell(exec_name) {
                return Err(format!("here-string/here-doc into {exec_name} is not allowed"));
            }
            if seg.has_stdin_redir && is_shell(exec_name) {
                return Err(format!("input redirection into {exec_name} is not allowed"));
            }
        }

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
            if is_restricted_path(tok, worktree) {
                return Err("access to restricted path is denied".into());
            }
            if let Some((_, rhs)) = tok.split_once('=')
                && is_restricted_path(rhs, worktree)
            {
                return Err("access to restricted path is denied".into());
            }
            if (tok.starts_with("GIT_") || tok.starts_with("SSH_") || tok.starts_with("GH_"))
                && is_env_assign(tok)
            {
                return Err(format!("environment override {tok:?} is not allowed"));
            }
        }

        for (i, &name) in names.iter().enumerate() {
            match name {
                "git" => check_git_args(&toks[i + 1..], worktree)?,
                "which" | "whereis" | "type" | "hash" | "command" => {
                    if toks[i + 1..]
                        .iter()
                        .any(|t| is_forbidden_cli_name(t.rsplit('/').next().unwrap_or(t.as_str())))
                    {
                        return Err("command is not allowed".into());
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
                "env" => {
                    check_env_args(&toks[i + 1..], worktree)?;
                    if unwrap_exec_command(&toks[i..]).is_none() {
                        return Err("environment inspection is not allowed".into());
                    }
                }
                "printenv" => {
                    return Err("environment inspection is not allowed".into());
                }
                n if is_posix_like_shell(n) => {
                    if allow_shell_c_recursion {
                        check_shell_invocation(n, &toks[i + 1..], worktree, protected, depth)?;
                    }
                }
                "csh" | "tcsh" | "fish" | "pwsh" => {
                    if toks[i + 1..].iter().any(|t| {
                        t == "-c"
                            || t == "--command"
                            || t.starts_with("--command=")
                            || t.eq_ignore_ascii_case("-Command")
                    }) {
                        return Err(format!("{name} inline command is not allowed"));
                    }
                }
                n if is_python(n) => {
                    check_python_args(n, &toks[i + 1..])?;
                }
                n if is_perl(n) => {
                    check_perl_args(n, &toks[i + 1..])?;
                }
                n if is_ruby(n) => {
                    check_ruby_args(n, &toks[i + 1..])?;
                }
                n if is_node(n) || matches!(n, "deno" | "bun" | "php" | "lua" | "luajit") => {
                    check_js_or_other_interpreter_args(n, &toks[i + 1..])?;
                }
                _ => {}
            }
        }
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
    let cmd_no_cont = strip_line_continuations(cmd);
    if contains_credential(&cmd_no_cont) {
        return Err("credential paths are denied".into());
    }
    let flattened: String = cmd_no_cont
        .chars()
        .filter(|c| !matches!(c, '\\' | '"' | '\''))
        .collect();
    if contains_credential(&flattened) {
        return Err("credential paths are denied".into());
    }
    if has_var_expansion(&cmd_no_cont) {
        return Err("variable expansion is not allowed".into());
    }
    if has_command_substitution(&cmd_no_cont) {
        return Err("command substitution is not allowed".into());
    }
    check_redirections(&cmd_no_cont, worktree, protected)?;

    let quote_segs = quote_aware_segments(&cmd_no_cont);
    check_segments(&quote_segs, worktree, protected, depth, true)?;

    let stripped_segs = stripped_segments(&flattened, worktree);
    check_segments(&stripped_segs, worktree, protected, depth, false)?;

    Ok(())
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
        let gitdir_p = Path::new(gitdir_raw);
        let gitdir = if gitdir_p.is_absolute() {
            lexical_normalize(gitdir_p)
        } else {
            lexical_normalize(&wt_dir.join(gitdir_p))
        };
        let commondir_file = gitdir.join("commondir");
        let common_git = if let Ok(cd) = std::fs::read_to_string(&commondir_file) {
            let rel = cd.trim();
            if rel.is_empty() {
                return Err("missing guard context".into());
            }
            let rp = Path::new(rel);
            if rp.is_absolute() {
                lexical_normalize(rp)
            } else {
                lexical_normalize(&gitdir.join(rp))
            }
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
    let patterns: Vec<String> = json
        .get("protected")
        .and_then(Value::as_array)
        .ok_or_else(|| "invalid protected paths".to_string())?
        .iter()
        .filter_map(|v| v.as_str().map(str::trim))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    let protected =
        try_globs(&patterns).map_err(|e| format!("invalid protected paths: {e}"))?;
    Ok((PathBuf::from(wt_str), protected))
}

fn evaluate_stdin(format: &str) -> Result<Verdict, String> {
    let env_wt = std::env::var("RELAY_WORKTREE").ok();
    let env_prot = std::env::var("RELAY_PROTECTED").ok();

    let (env_context, stdin_first): (Option<(PathBuf, GlobSet)>, Option<Value>) =
        match (env_wt, env_prot) {
            (Some(worktree), Some(raw_protected)) => {
                if worktree.is_empty() || !Path::new(&worktree).is_absolute() {
                    return Err("invalid worktree context".to_string());
                }
                let patterns: Vec<String> = raw_protected
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect();
                let protected = try_globs(&patterns)
                    .map_err(|e| format!("invalid protected paths: {e}"))?;
                (Some((PathBuf::from(worktree), protected)), None)
            }
            (Some(_), None) => return Err("missing protected paths".to_string()),
            (None, Some(_)) => return Err("missing worktree context".to_string()),
            (None, None) => (None, None),
        };

    let val = match stdin_first {
        Some(v) => v,
        None => {
            let mut stdin_buf = String::new();
            std::io::stdin()
                .read_to_string(&mut stdin_buf)
                .map_err(|e| format!("stdin read error: {e}"))?;
            serde_json::from_str(&stdin_buf).map_err(|e| format!("invalid JSON: {e}"))?
        }
    };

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
