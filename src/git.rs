//! Git worktree, diff, revert, commit, and integration-branch merge helpers.

use crate::state::Paths;
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Merge {
    Done,
    Conflict,
}

fn git_raw_with_env<I, S>(dir: &Path, args: I, envs: &[(&str, &str)]) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output().context("failed to spawn git")
}

fn git_raw<I, S>(dir: &Path, args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    git_raw_with_env(dir, args, &[])
}

const NEUTRAL_GIT_ENV: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "task"),
    ("GIT_AUTHOR_EMAIL", "task@local"),
    ("GIT_COMMITTER_NAME", "task"),
    ("GIT_COMMITTER_EMAIL", "task@local"),
];

fn git_ok<I, S>(dir: &Path, args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = git_raw(dir, args)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("git failed: {}", stderr.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn branch_exists(repo: &Path, branch: &str) -> Result<bool> {
    let ref_name = format!("refs/heads/{branch}");
    let out = git_raw(repo, ["show-ref", "--verify", "--quiet", &ref_name])?;
    Ok(out.status.success())
}

/// Ensures `<wt_root>/_integration` exists on `relay/<slug>` branched from main checkout's HEAD.
/// Refuses if the main checkout has tracked uncommitted changes on first creation.
pub fn ensure_integration(p: &Paths, slug: &str) -> Result<PathBuf> {
    let wt = p.wt_root.join("_integration");
    let branch = integration_branch(slug);
    if wt.exists() {
        let current = git_ok(&wt, ["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
        if current.trim() != branch {
            bail!("a previous plan is not landed: finish or skip its tasks, then run `relay land`");
        }
        return Ok(wt);
    }

    let dirty = git_ok(&p.repo, ["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.trim().is_empty() {
        bail!("commit or stash your changes first");
    }

    std::fs::create_dir_all(&p.wt_root)
        .with_context(|| format!("cannot create {}", p.wt_root.display()))?;

    if branch_exists(&p.repo, &branch)? {
        git_ok(
            &p.repo,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                wt.as_os_str(),
                OsStr::new(&branch),
            ],
        )?;
    } else {
        git_ok(
            &p.repo,
            [
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-b"),
                OsStr::new(&branch),
                wt.as_os_str(),
                OsStr::new("HEAD"),
            ],
        )?;
    }

    Ok(wt)
}

/// Ensures `<wt_root>/<task>` exists on `task/<slug>/<task>` and returns `(path, base_sha)`
/// where `base_sha` is the merge-base with `integration/<slug>`.
pub fn task_worktree(p: &Paths, slug: &str, task: &str) -> Result<(PathBuf, String)> {
    let wt = p.wt_root.join(task);
    let int_branch = integration_branch(slug);
    let task_branch = task_branch(slug, task);

    if !wt.exists() {
        std::fs::create_dir_all(&p.wt_root)
            .with_context(|| format!("cannot create {}", p.wt_root.display()))?;
        if branch_exists(&p.repo, &task_branch)? {
            git_ok(
                &p.repo,
                [
                    OsStr::new("worktree"),
                    OsStr::new("add"),
                    wt.as_os_str(),
                    OsStr::new(&task_branch),
                ],
            )?;
        } else {
            git_ok(
                &p.repo,
                [
                    OsStr::new("worktree"),
                    OsStr::new("add"),
                    OsStr::new("-b"),
                    OsStr::new(&task_branch),
                    wt.as_os_str(),
                    OsStr::new(&int_branch),
                ],
            )?;
        }
    }

    let base = git_ok(&wt, ["merge-base", "HEAD", &int_branch])?;
    Ok((wt, base.trim().to_string()))
}

fn collect_z_paths(bytes: &[u8], out: &mut BTreeSet<String>) {
    for part in bytes.split(|&b| b == 0) {
        if !part.is_empty() {
            out.insert(String::from_utf8_lossy(part).into_owned());
        }
    }
}

/// Lists all files changed relative to `base`: committed, staged, unstaged, and untracked.
pub fn changed(dir: &Path, base: &str) -> Result<Vec<String>> {
    let mut files = BTreeSet::new();
    let wt_diff = git_raw(dir, ["diff", "--no-renames", "--name-only", "-z", base])?;
    if !wt_diff.status.success() {
        bail!("git diff failed: {}", String::from_utf8_lossy(&wt_diff.stderr).trim());
    }
    collect_z_paths(&wt_diff.stdout, &mut files);

    let cached_diff = git_raw(dir, ["diff", "--no-renames", "--cached", "--name-only", "-z", base])?;
    if !cached_diff.status.success() {
        bail!(
            "git diff --cached failed: {}",
            String::from_utf8_lossy(&cached_diff.stderr).trim()
        );
    }
    collect_z_paths(&cached_diff.stdout, &mut files);

    let untracked = git_raw(dir, ["ls-files", "--others", "--exclude-standard", "-z"])?;
    if !untracked.status.success() {
        bail!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&untracked.stderr).trim()
        );
    }
    collect_z_paths(&untracked.stdout, &mut files);

    Ok(files.into_iter().collect())
}

/// Removes any intermediate symlink or non-directory ancestor before `rel`'s final component.
/// Returns `true` if all intermediate ancestors exist and are real directories.
fn clear_symlink_ancestors(dir: &Path, rel: &str) -> Result<bool> {
    let mut cur = dir.to_path_buf();
    let comps: Vec<_> = Path::new(rel).components().collect();
    if comps.len() <= 1 {
        return Ok(true);
    }
    for comp in &comps[..comps.len() - 1] {
        let std::path::Component::Normal(seg) = comp else {
            bail!("unsafe path component in {rel:?}");
        };
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    std::fs::remove_file(&cur)
                        .with_context(|| format!("cannot remove {}", cur.display()))?;
                    return Ok(false);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e).with_context(|| format!("cannot stat {}", cur.display())),
        }
    }
    Ok(true)
}

/// Restores `paths` from `base` if present there, or deletes them from index and working tree if new.
pub fn revert(dir: &Path, base: &str, paths: &[String]) -> Result<()> {
    for rel in paths {
        let ancestors_real_dirs = clear_symlink_ancestors(dir, rel)?;
        let spec = format!("{base}:{rel}");
        let type_out = git_raw(dir, ["cat-file", "-t", &spec])?;
        if type_out.status.success() {
            let obj_type = String::from_utf8_lossy(&type_out.stdout);
            if obj_type.trim() == "tree" && ancestors_real_dirs {
                let full = dir.join(rel);
                if let Ok(meta) = std::fs::symlink_metadata(&full)
                    && (meta.file_type().is_symlink() || !meta.is_dir())
                {
                    std::fs::remove_file(&full)
                        .with_context(|| format!("cannot remove {}", full.display()))?;
                }
            }
            git_ok(dir, ["checkout", base, "--", rel])?;
        } else {
            git_raw(dir, ["rm", "-rf", "--cached", "--ignore-unmatch", "--", rel])?;
            if ancestors_real_dirs {
                let full = dir.join(rel);
                if let Ok(meta) = std::fs::symlink_metadata(&full) {
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        std::fs::remove_file(&full)
                            .with_context(|| format!("cannot remove {}", full.display()))?;
                    } else {
                        std::fs::remove_dir_all(&full)
                            .with_context(|| format!("cannot remove {}", full.display()))?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// Drops every uncommitted change, tracked or not, back to HEAD.
pub fn restore(dir: &Path) -> Result<()> {
    git_ok(dir, ["reset", "--hard", "-q", "HEAD"])?;
    git_ok(dir, ["clean", "-fdq"])?;
    Ok(())
}

/// Stages all changes and commits them; returns `false` if there was nothing to commit.
pub fn commit_all(dir: &Path, msg: &str) -> Result<bool> {
    git_ok(dir, ["add", "-A"])?;
    let status = git_ok(dir, ["status", "--porcelain"])?;
    if status.trim().is_empty() {
        return Ok(false);
    }
    let out = git_raw_with_env(dir, ["commit", "-qm", msg], &NEUTRAL_GIT_ENV)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("git failed: {}", stderr.trim());
    }
    Ok(true)
}

/// Returns `git diff -U3 <base>..HEAD`.
pub fn diff(dir: &Path, base: &str) -> Result<String> {
    let range = format!("{base}..HEAD");
    git_ok(dir, ["diff", "-U3", &range])
}

/// Merges `branch` into the integration worktree with `--no-ff`, aborting cleanly on conflict.
pub fn merge(integration: &Path, branch: &str, msg: &str) -> Result<Merge> {
    let out = git_raw_with_env(integration, ["merge", "--no-ff", "-m", msg, branch], &NEUTRAL_GIT_ENV)?;
    if out.status.success() {
        return Ok(Merge::Done);
    }
    let merge_head = git_raw(integration, ["rev-parse", "-q", "--verify", "MERGE_HEAD"])?;
    if merge_head.status.success() {
        git_ok(integration, ["merge", "--abort"])?;
        return Ok(Merge::Conflict);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    bail!("git merge failed: {} {}", stdout.trim(), stderr.trim());
}

/// Removes the task worktree `<wt_root>/<task>` if it exists.
pub fn remove_worktree(p: &Paths, task: &str) -> Result<()> {
    let wt = p.wt_root.join(task);
    if !wt.exists() {
        return Ok(());
    }
    git_ok(
        &p.repo,
        [
            OsStr::new("worktree"),
            OsStr::new("remove"),
            OsStr::new("--force"),
            wt.as_os_str(),
        ],
    )?;
    Ok(())
}

/// True when the integration worktree exists, i.e. some plan has run and is not landed yet.
pub fn has_integration(p: &Paths) -> bool {
    p.wt_root.join("_integration").exists()
}

/// Merges `integration/<slug>` into the branch checked out in the main checkout, then removes the plan's
/// worktrees and branches. Returns the target branch. Refuses on tracked uncommitted changes, a detached
/// HEAD, or a conflict (which is aborted, leaving everything as it was).
/// Returns the target branch and whether the plan's work reached it. On a conflict the target is left
/// untouched and the integration branch is kept.
pub fn land(p: &Paths, slug: &str, tasks: &[String]) -> Result<(String, bool)> {
    let branch = integration_branch(slug);
    let target = git_ok(&p.repo, ["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .context("the main checkout is on a detached HEAD")?;
    let mut landed = true;
    if branch_exists(&p.repo, &branch)? {
        let dirty = git_ok(&p.repo, ["status", "--porcelain", "--untracked-files=no"])?;
        if !dirty.trim().is_empty() {
            bail!("commit or stash your changes first");
        }
        let out = git_raw(&p.repo, ["merge", "--no-edit", "-m", slug, &branch])?;
        if !out.status.success() {
            let merge_head = git_raw(&p.repo, ["rev-parse", "-q", "--verify", "MERGE_HEAD"])?;
            if merge_head.status.success() {
                git_ok(&p.repo, ["merge", "--abort"])?;
                landed = false;
            } else {
                bail!(
                    "git merge failed: {} {}",
                    String::from_utf8_lossy(&out.stdout).trim(),
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
    }
    let integ = p.wt_root.join("_integration");
    for wt in tasks.iter().map(|t| p.wt_root.join(t)).chain([integ]) {
        if wt.exists() {
            git_ok(
                &p.repo,
                [OsStr::new("worktree"), OsStr::new("remove"), OsStr::new("--force"), wt.as_os_str()],
            )?;
        }
    }
    git_ok(&p.repo, ["worktree", "prune"])?;
    let task_refs = git_ok(
        &p.repo,
        ["for-each-ref", "--format=%(refname:short)", &format!("refs/heads/task/{slug}/")],
    )?;
    for b in task_refs.lines().map(str::trim).filter(|b| !b.is_empty()).chain(landed.then_some(branch.as_str())) {
        if branch_exists(&p.repo, b)? {
            git_ok(&p.repo, ["branch", "-D", b])?;
        }
    }
    Ok((target, landed))
}

/// Integration branch name for a plan slug.
pub fn integration_branch(slug: &str) -> String {
    format!("integration/{slug}")
}

/// Task branch name under `task/` so it never collides with `integration/<slug>`.
pub fn task_branch(slug: &str, task: &str) -> String {
    format!("task/{slug}/{task}")
}

/// Returns the current `HEAD` commit SHA in `dir`.
pub fn head(dir: &Path) -> Result<String> {
    let out = git_ok(dir, ["rev-parse", "HEAD"])?;
    Ok(out.trim().to_string())
}

/// The blob hash `path` has at HEAD in `dir`, if it exists there.
pub fn blob(dir: &Path, path: &str) -> Option<String> {
    git_ok(dir, ["rev-parse", "--verify", "-q", &format!("HEAD:{path}")]).ok().map(|s| s.trim().to_string())
}

/// Merges `rev` into `dir`, leaving any conflict in the working tree, and returns the conflicted paths.
pub fn merge_keeping_conflicts(dir: &Path, rev: &str) -> Result<Vec<String>> {
    git_raw_with_env(dir, ["merge", "--no-ff", "--no-edit", rev], &NEUTRAL_GIT_ENV)?;
    Ok(git_ok(dir, ["diff", "--name-only", "--diff-filter=U"])?.lines().map(str::to_string).collect())
}

/// Lists paths changed between `from` and `to` commits in `dir`.
pub fn diff_names(dir: &Path, from: &str, to: &str) -> Result<Vec<String>> {
    let range = format!("{from}..{to}");
    let out = git_raw(dir, ["diff", "--no-renames", "--name-only", "-z", &range])?;
    if !out.status.success() {
        bail!("git diff failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let mut files = BTreeSet::new();
    collect_z_paths(&out.stdout, &mut files);
    Ok(files.into_iter().collect())
}
