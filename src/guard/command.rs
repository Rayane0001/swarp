use globset::GlobSet;
use std::path::Path;

use super::interp::{
    PERL_SPEC, PYTHON_SPEC, RUBY_SPEC, check_interp_args, check_js_or_other_interpreter_args,
};
use super::subshell::{
    check_shell_invocation, is_interpreter_or_shell, is_node, is_perl, is_posix_like_shell,
    is_python, is_ruby, is_shell,
};
use super::paths::{contains_credential, is_restricted_path};
use super::segments::{Segment, quote_aware_segments, stripped_segments};
use super::shell::{
    check_redirections, has_command_substitution, has_var_expansion, strip_line_continuations,
};
use super::tools::{
    check_curl_wget_flags, check_git_args, check_tee_targets, is_forbidden_cli_name,
};
use super::wrappers::{check_env_args, is_env_assign, unwrap_exec_command};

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
                "tee" => check_tee_targets(&toks[i + 1..], worktree, protected)?,
                "env" => {
                    check_env_args(&toks[i + 1..], worktree)?;
                    if unwrap_exec_command(&toks[i..]).is_none() {
                        return Err("environment inspection is not allowed".into());
                    }
                }
                "printenv" => return Err("environment inspection is not allowed".into()),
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
                n if is_python(n) => check_interp_args(n, &toks[i + 1..], &PYTHON_SPEC)?,
                n if is_perl(n) => check_interp_args(n, &toks[i + 1..], &PERL_SPEC)?,
                n if is_ruby(n) => check_interp_args(n, &toks[i + 1..], &RUBY_SPEC)?,
                n if is_node(n) || matches!(n, "deno" | "bun" | "php" | "lua" | "luajit") => {
                    check_js_or_other_interpreter_args(n, &toks[i + 1..])?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

pub(super) fn check_command(cmd: &str, worktree: &Path, protected: &GlobSet) -> Result<(), String> {
    check_command_depth(cmd, worktree, protected, 0)
}

pub(super) fn check_command_depth(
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
