use globset::GlobSet;
use std::path::Path;

use super::command::check_command_depth;

pub(super) fn is_shell(name: &str) -> bool {
    matches!(
        name,
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash" | "csh" | "tcsh" | "fish" | "pwsh"
    )
}

pub(super) fn is_posix_like_shell(name: &str) -> bool {
    matches!(name, "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash")
}

fn has_version_suffix(name: &str, prefix: &str) -> bool {
    name == prefix
        || (name.starts_with(prefix)
            && name[prefix.len()..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.'))
}

pub(super) fn is_python(name: &str) -> bool {
    name == "pypy" || name == "pypy3" || has_version_suffix(name, "python")
}

pub(super) fn is_perl(name: &str) -> bool {
    has_version_suffix(name, "perl")
}

pub(super) fn is_ruby(name: &str) -> bool {
    has_version_suffix(name, "ruby")
}

pub(super) fn is_node(name: &str) -> bool {
    matches!(name, "node" | "nodejs")
}

pub(super) fn is_interpreter_or_shell(name: &str) -> bool {
    is_shell(name)
        || is_python(name)
        || is_perl(name)
        || is_ruby(name)
        || is_node(name)
        || matches!(name, "deno" | "bun" | "php" | "lua" | "luajit")
}

/// Validates a `sh`/`bash`/`dash`/`zsh`/`ksh`/`ash` invocation, denying any option layout
/// whose `-c` script cannot be located with certainty and recursively checking located scripts.
pub(super) fn check_shell_invocation(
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
