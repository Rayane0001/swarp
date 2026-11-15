//! `.relay/` state paths, exclusive run lock, journal append, and UTC timestamp helpers.

use anyhow::{Context, Result, bail};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Paths {
    pub repo: PathBuf,
    pub dir: PathBuf,
    pub wt_root: PathBuf,
}

#[allow(dead_code)]
pub struct RunLock(File);

pub fn paths(start: &Path) -> Result<Paths> {
    let out = Command::new("git")
        .arg("-C")
        .arg(start)
        .args(["rev-parse", "--show-toplevel"])
        .output();
    let out = match out {
        Ok(o) if o.status.success() => o,
        _ => bail!("not a git repository"),
    };
    let top = String::from_utf8_lossy(&out.stdout);
    let top = top.trim_end_matches(['\r', '\n']);
    if top.is_empty() {
        bail!("not a git repository");
    }
    let repo = Path::new(top)
        .canonicalize()
        .with_context(|| format!("cannot canonicalize repository path {top}"))?;
    let parent = repo.parent().context("repository has no parent directory")?;
    let name = repo.file_name().context("repository has no directory name")?;
    let dir = repo.join(".relay");
    if let Ok(m) = std::fs::symlink_metadata(&dir)
        && !m.is_dir()
    {
        bail!("{} must be a directory, not a symlink or file", dir.display());
    }
    let wt_root = parent.join(".worktrees").join(name);
    Ok(Paths { repo, dir, wt_root })
}

/// Stable FNV-1a 64-bit hex digest used for keying per-worktree guard metadata without exposing worktree paths.
pub fn guard_key(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut h: u64 = 0xcbf29ce484222325;
    for b in canonical.to_string_lossy().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub fn lock(p: &Paths) -> Result<RunLock> {
    std::fs::create_dir_all(&p.dir)
        .with_context(|| format!("cannot create {}", p.dir.display()))?;
    let lock_path = p.dir.join("run.lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("cannot open {}", lock_path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(RunLock(file)),
        Err(TryLockError::WouldBlock) => bail!("another relay run is active"),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("cannot lock {}", lock_path.display()))
        }
    }
}

pub fn journal(p: &Paths, task: &str, stage: &str, result: &str) -> Result<()> {
    std::fs::create_dir_all(&p.dir)
        .with_context(|| format!("cannot create {}", p.dir.display()))?;
    let path = p.dir.join("journal.md");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    writeln!(file, "{} | {task} | {stage} | {result}", rfc3339(now()))
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

/// Adds `pattern` to the repository's common `info/exclude` file if not already present.
pub fn exclude(repo: &Path, pattern: &str) -> Result<()> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .context("failed to run git rev-parse --git-common-dir")?;
    anyhow::ensure!(
        out.status.success(),
        "git rev-parse --git-common-dir failed"
    );
    let raw = String::from_utf8_lossy(&out.stdout);
    let raw = raw.trim_end_matches(['\r', '\n']);
    let common_dir = {
        let p = Path::new(raw);
        if p.is_relative() {
            repo.join(p)
        } else {
            p.to_path_buf()
        }
    };
    let exclude_path = common_dir.join("info").join("exclude");
    if let Some(parent) = exclude_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let existing = match std::fs::read_to_string(&exclude_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(e).with_context(|| format!("cannot read {}", exclude_path.display()));
        }
    };
    if !existing.lines().any(|l| l.trim() == pattern) {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(pattern);
        updated.push('\n');
        std::fs::write(&exclude_path, updated)
            .with_context(|| format!("cannot write {}", exclude_path.display()))?;
    }
    Ok(())
}

pub fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

pub fn rfc3339(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs_of_day = ts.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;

    if !(1..=12).contains(&month) || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) {
        return None;
    }
    if !(0..=60).contains(&second) {
        return None;
    }
    let is_leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if !(1..=max_day).contains(&day) {
        return None;
    }

    let mut rest = s.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }

    let offset_secs = if rest.eq_ignore_ascii_case("z") {
        0
    } else {
        let rb = rest.as_bytes();
        if rb.len() != 6 || rb[3] != b':' {
            return None;
        }
        let sign = match rb[0] {
            b'+' => 1_i64,
            b'-' => -1_i64,
            _ => return None,
        };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if !(0..=23).contains(&oh) || !(0..=59).contains(&om) {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    };

    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let clamped_sec = second.min(59);
    Some(days * 86_400 + hour * 3600 + minute * 60 + clamped_sec - offset_secs)
}

/// Days since the epoch in local time (changes at local midnight).
pub fn local_day() -> i64 {
    let out = Command::new("date").arg("+%z").output().ok();
    let off = out
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|z| {
            let z = z.trim();
            let sign = if z.starts_with('-') { -1 } else { 1 };
            let h: i64 = z.get(1..3)?.parse().ok()?;
            let m: i64 = z.get(3..5)?.parse().ok()?;
            Some(sign * (h * 3600 + m * 60))
        })
        .unwrap_or(0);
    (now() + off).div_euclid(86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_round_trip() {
        for ts in [0_i64, 1_700_000_000, 1_794_665_040, -86_400] {
            let formatted = rfc3339(ts);
            assert_eq!(parse_rfc3339(&formatted), Some(ts), "{formatted}");
        }
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(
            parse_rfc3339("2026-11-14T15:04:00.123456+01:00"),
            parse_rfc3339("2026-11-14T14:04:00Z")
        );
        assert_eq!(
            parse_rfc3339("2026-11-14T09:04:00-05:00"),
            parse_rfc3339("2026-11-14T14:04:00Z")
        );
        assert_eq!(parse_rfc3339("2025-02-29T00:00:00Z"), None);
        assert!(parse_rfc3339("2024-02-29T00:00:00Z").is_some());
        assert_eq!(parse_rfc3339("2026-11-14T14:04:00.Z"), None);
    }
}
