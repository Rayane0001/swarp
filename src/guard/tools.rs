use globset::GlobSet;
use std::path::Path;

use super::paths::check_write_target;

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

pub(super) fn is_forbidden_cli_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "relay" | "claude" | "agy" | "antigravity" | "gemini"
    )
}

pub(super) fn check_curl_wget_flags(args: &[String]) -> Option<String> {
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

pub(super) fn check_tee_targets(
    toks: &[String],
    worktree: &Path,
    protected: &GlobSet,
) -> Result<(), String> {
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

fn has_disallowed_opt(args: &[String], exact: &[&str], prefixes: &[&str]) -> bool {
    args.iter()
        .any(|a| exact.contains(&a.as_str()) || prefixes.iter().any(|p| a.starts_with(p)))
}

pub(super) fn check_git_args(rest: &[String], worktree: &Path) -> Result<(), String> {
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
        "branch" if sub_args != ["--show-current"] => {
            return Err("git branch listing is not allowed".into());
        }
        "status" if has_disallowed_opt(sub_args, &["--ignored"], &["--ignored="]) => {
            return Err("git option is not allowed".into());
        }
        "ls-files"
            if has_disallowed_opt(
                sub_args,
                &["--ignored", "--exclude", "--exclude-from", "--exclude-per-directory"],
                &["--exclude=", "--exclude-from=", "--exclude-per-directory="],
            ) || sub_args.iter().any(|a| {
                a.starts_with('-')
                    && !a.starts_with("--")
                    && a[1..].chars().any(|c| matches!(c, 'i' | 'x' | 'X'))
            }) =>
        {
            return Err("git option is not allowed".into());
        }
        "log" | "show" | "diff" | "blame"
            if has_disallowed_opt(
                sub_args,
                &["--all", "--branches", "--remotes", "--tags", "--glob", "--decorate", "--source"],
                &["--branches=", "--remotes=", "--tags=", "--glob=", "--decorate="],
            ) =>
        {
            return Err("git option is not allowed".into());
        }
        "rev-parse"
            if has_disallowed_opt(
                sub_args,
                &[
                    "--git-dir",
                    "--git-common-dir",
                    "--absolute-git-dir",
                    "--git-path",
                    "--local-env-vars",
                    "--resolve-git-dir",
                    "--all",
                    "--branches",
                    "--remotes",
                    "--tags",
                    "--glob",
                ],
                &[
                    "--git-path=",
                    "--resolve-git-dir=",
                    "--branches=",
                    "--remotes=",
                    "--tags=",
                    "--glob=",
                ],
            ) =>
        {
            return Err("git option is not allowed".into());
        }
        _ => {}
    }
    Ok(())
}
