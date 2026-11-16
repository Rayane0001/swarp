use globset::GlobSet;
use std::path::Path;

use super::paths::check_write_target;

pub(super) fn is_env_assign(tok: &str) -> bool {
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

fn skip_wrapper_flags(toks: &[String], idx: &mut usize, value_flags: &[&str]) {
    *idx += 1;
    while *idx < toks.len() && toks[*idx].starts_with('-') {
        if toks[*idx] == "--" {
            *idx += 1;
            break;
        }
        if value_flags.contains(&toks[*idx].as_str()) {
            *idx += 2;
        } else {
            *idx += 1;
        }
    }
}

/// Resolves the actual executed command basename after env assignments and command wrappers.
pub(super) fn unwrap_exec_command(toks: &[String]) -> Option<&str> {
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
                    if toks[idx].contains(['v', 'V']) {
                        return None;
                    }
                    idx += 1;
                }
            }
            "exec" => skip_wrapper_flags(toks, &mut idx, &["-a"]),
            "nohup" | "time" | "setsid" => skip_wrapper_flags(toks, &mut idx, &[]),
            "nice" => skip_wrapper_flags(toks, &mut idx, &["-n", "--adjustment"]),
            "timeout" => {
                skip_wrapper_flags(toks, &mut idx, &["-k", "--kill-after", "-s", "--signal"]);
                // Skip duration positional argument.
                if idx < toks.len() {
                    idx += 1;
                }
            }
            "stdbuf" => skip_wrapper_flags(toks, &mut idx, &["-i", "-o", "-e"]),
            "xargs" => skip_wrapper_flags(
                toks,
                &mut idx,
                &[
                    "-a",
                    "-d",
                    "-E",
                    "-I",
                    "-L",
                    "-n",
                    "-P",
                    "-s",
                    "--arg-file",
                    "--delimiter",
                    "--eof",
                    "--replace",
                    "--max-lines",
                    "--max-args",
                    "--max-procs",
                    "--max-chars",
                    "--process-slot-var",
                ],
            ),
            "sudo" => skip_wrapper_flags(
                toks,
                &mut idx,
                &["-u", "-g", "-C", "-D", "-h", "-p", "-r", "-t", "-U"],
            ),
            _ => return Some(cmd),
        }
    }
    None
}

pub(super) fn check_env_args(args: &[String], worktree: &Path) -> Result<(), String> {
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
