use globset::GlobSet;
use std::path::Path;

use super::paths::{check_write_target, contains_credential, is_restricted_path};

pub(super) fn has_var_expansion(cmd: &str) -> bool {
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
pub(super) fn strip_line_continuations(cmd: &str) -> String {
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
pub(super) fn has_command_substitution(cmd: &str) -> bool {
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

/// Extracts redirection targets (`>`, `>>`, `>|`, `>&file`, excluding `>&1` / `>&-`) respecting quotes.
pub(super) fn check_redirections(cmd: &str, worktree: &Path, protected: &GlobSet) -> Result<(), String> {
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
                    k += 1;
                } else {
                    while k < n && chars[k].is_ascii_digit() {
                        k += 1;
                    }
                }
                if k > i + 1
                    && chars
                        .get(k)
                        .copied()
                        .is_none_or(|c| c.is_ascii_whitespace() || matches!(c, ';' | '&' | '|' | ')' | '\n'))
                {
                    i = k;
                    continue;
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

pub(super) fn read_shell_word(chars: &[char], mut i: usize) -> (String, usize) {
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
