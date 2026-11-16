use std::path::Path;

use super::paths::lexical_normalize;
use super::shell::read_shell_word;

#[derive(Debug)]
pub(super) struct Segment {
    pub toks: Vec<String>,
    pub piped_in: bool,
    pub has_here_input: bool,
    pub has_stdin_redir: bool,
}

#[derive(Default)]
struct SegBuilder {
    segs: Vec<Segment>,
    cur: Vec<String>,
    piped_in: bool,
    cur_piped_in: bool,
    has_here_input: bool,
    has_stdin_redir: bool,
}

impl SegBuilder {
    fn mark_start(&mut self) {
        if self.cur.is_empty() {
            self.cur_piped_in = self.piped_in;
            self.piped_in = false;
        }
    }

    fn flush(&mut self) {
        if !self.cur.is_empty() {
            self.segs.push(Segment {
                toks: std::mem::take(&mut self.cur),
                piped_in: self.cur_piped_in,
                has_here_input: self.has_here_input,
                has_stdin_redir: self.has_stdin_redir,
            });
            self.cur_piped_in = false;
            self.has_here_input = false;
            self.has_stdin_redir = false;
        }
    }

    fn on_pipe(&mut self, next: Option<char>) -> usize {
        self.flush();
        match next {
            Some('|') => {
                self.piped_in = false;
                2
            }
            Some('&') => {
                self.piped_in = true;
                2
            }
            _ => {
                self.piped_in = true;
                1
            }
        }
    }

    fn on_soft_break(&mut self) {
        if !self.cur.is_empty() {
            self.flush();
            self.piped_in = false;
        }
    }

    fn on_hard_break(&mut self) {
        self.flush();
        self.piped_in = false;
        self.has_here_input = false;
        self.has_stdin_redir = false;
    }
}

/// Splits `cmd` into quote-aware segments and records pipe/stdin-redirection metadata.
pub(super) fn quote_aware_segments(cmd: &str) -> Vec<Segment> {
    let chars: Vec<char> = cmd.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut b = SegBuilder::default();

    while i < n {
        let ch = chars[i];
        if ch.is_ascii_whitespace() && ch != '\n' && ch != '\r' {
            i += 1;
            continue;
        }
        if ch == '|' {
            i += b.on_pipe(chars.get(i + 1).copied());
            continue;
        }
        if matches!(ch, '\n' | '\r' | '(' | '{') {
            b.on_soft_break();
            i += 1;
            continue;
        }
        if matches!(ch, ';' | '&' | ')' | '}' | '`' | '$') {
            b.on_hard_break();
            i += 1;
            continue;
        }
        if ch == '>' {
            b.mark_start();
            i += if matches!(chars.get(i + 1), Some('>' | '|' | '&')) {
                2
            } else {
                1
            };
            continue;
        }
        if ch == '<' {
            b.mark_start();
            if i + 2 < n && chars[i + 1] == '<' && chars[i + 2] == '<' {
                b.has_here_input = true;
                i += 3;
            } else if i + 1 < n && chars[i + 1] == '<' {
                b.has_here_input = true;
                i += 2;
            } else if i + 1 < n && matches!(chars[i + 1], '>' | '&') {
                b.has_stdin_redir = true;
                i += 2;
            } else {
                b.has_stdin_redir = true;
                i += 1;
            }
            continue;
        }
        b.mark_start();
        let (word, next_i) = read_shell_word(&chars, i);
        if !word.is_empty() || matches!(ch, '"' | '\'') {
            b.cur.push(word);
        }
        i = next_i.max(i + 1);
    }
    b.flush();
    b.segs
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
pub(super) fn stripped_segments(flattened: &str, worktree: &Path) -> Vec<Segment> {
    let normalized = replace_worktree_in_flattened(flattened, worktree);
    let chars: Vec<char> = normalized.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut b = SegBuilder::default();
    let mut cur_tok = String::new();

    let push_tok = |b: &mut SegBuilder, cur_tok: &mut String| {
        if !cur_tok.is_empty() {
            b.mark_start();
            b.cur.push(std::mem::take(cur_tok));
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
            push_tok(&mut b, &mut cur_tok);
            i += b.on_pipe(chars.get(i + 1).copied());
            continue;
        }
        if matches!(ch, '\n' | '\r' | '(' | '{') {
            push_tok(&mut b, &mut cur_tok);
            b.on_soft_break();
            i += 1;
            continue;
        }
        if matches!(ch, ';' | '&' | '`' | ')' | '}' | '$') {
            push_tok(&mut b, &mut cur_tok);
            b.on_hard_break();
            i += 1;
            continue;
        }
        if ch.is_ascii_whitespace() {
            push_tok(&mut b, &mut cur_tok);
            i += 1;
            continue;
        }
        cur_tok.push(ch);
        i += 1;
    }
    push_tok(&mut b, &mut cur_tok);
    b.flush();
    b.segs
}
