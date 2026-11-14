mod common;
use common::*;
use relay::{gates, git};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn setup() -> (tempfile::TempDir, relay::state::Paths) {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    (tmp, p)
}

fn head(dir: &Path, rev: &str) -> String {
    git(dir, &["rev-parse", rev])
}

#[test]
fn integration_from_head() {
    let (_t, p) = setup();
    let i = git::ensure_integration(&p, "demo").unwrap();
    assert_eq!(i, p.wt_root.join("_integration"));
    assert_eq!(head(&i, "HEAD"), head(&p.repo, "main"));
    assert_eq!(git(&i, &["branch", "--show-current"]), "relay/demo");
    assert_eq!(git(&p.repo, &["branch", "--show-current"]), "main");
    assert_eq!(git::ensure_integration(&p, "demo").unwrap(), i);
}

#[test]
fn dirty_refused() {
    let (_t, p) = setup();
    std::fs::write(p.repo.join("untracked.txt"), "u").unwrap();
    std::fs::write(p.repo.join("README"), "changed\n").unwrap();
    let e = git::ensure_integration(&p, "demo").expect_err("dirty main checkout");
    assert!(e.to_string().contains("commit or stash your changes first"), "{e}");
    git(&p.repo, &["checkout", "README"]);
    git::ensure_integration(&p, "demo").expect("untracked files alone do not block");
    std::fs::write(p.repo.join("README"), "dirty again\n").unwrap();
    git::ensure_integration(&p, "demo").expect("only the first creation checks");
}

#[test]
fn task_worktree_reused() {
    let (_t, p) = setup();
    let i = git::ensure_integration(&p, "demo").unwrap();
    let (wt, base) = git::task_worktree(&p, "demo", "T1").unwrap();
    assert_eq!(wt, p.wt_root.join("T1"));
    assert_eq!(base, head(&i, "HEAD"));
    assert_eq!(git(&wt, &["branch", "--show-current"]), "relay-task/demo/T1");
    std::fs::write(wt.join("keep.txt"), "k").unwrap();
    let (wt2, base2) = git::task_worktree(&p, "demo", "T1").unwrap();
    assert_eq!((wt2.clone(), base2), (wt, base));
    assert!(wt2.join("keep.txt").exists());
}

#[test]
fn changed_includes_untracked() {
    let (_t, p) = setup();
    git::ensure_integration(&p, "demo").unwrap();
    let (wt, base) = git::task_worktree(&p, "demo", "T1").unwrap();
    std::fs::write(wt.join("a.txt"), "a").unwrap();
    git(&wt, &["add", "a.txt"]);
    git(&wt, &["commit", "-qm", "a"]);
    std::fs::write(wt.join("b.txt"), "b").unwrap();
    git(&wt, &["add", "b.txt"]);
    std::fs::write(wt.join("README"), "mod\n").unwrap();
    std::fs::create_dir_all(wt.join("d e")).unwrap();
    std::fs::write(wt.join("d e/c & d.txt"), "c").unwrap();
    let mut ch = git::changed(&wt, &base).unwrap();
    ch.sort();
    assert_eq!(ch, vec!["README", "a.txt", "b.txt", "d e/c & d.txt"]);
}

#[test]
fn changed_and_diff_names_no_renames() {
    let (_t, p) = setup();
    std::fs::create_dir_all(p.repo.join("tests")).unwrap();
    std::fs::write(p.repo.join("tests/t.sh"), "line1\nline2\nline3\nline4\nline5\n").unwrap();
    git(&p.repo, &["add", "tests/t.sh"]);
    git(&p.repo, &["commit", "-qm", "add test"]);

    git::ensure_integration(&p, "demo").unwrap();
    let (wt, base) = git::task_worktree(&p, "demo", "T1").unwrap();
    git(&wt, &["mv", "tests/t.sh", "moved.txt"]);

    let mut staged = git::changed(&wt, &base).unwrap();
    staged.sort();
    assert_eq!(staged, vec!["moved.txt", "tests/t.sh"]);

    git(&wt, &["commit", "-qm", "rename"]);
    let mut committed = git::changed(&wt, &base).unwrap();
    committed.sort();
    assert_eq!(committed, vec!["moved.txt", "tests/t.sh"]);

    let mut names = git::diff_names(&wt, &base, "HEAD").unwrap();
    names.sort();
    assert_eq!(names, vec!["moved.txt", "tests/t.sh"]);
}

#[test]
fn revert_restores_and_deletes() {
    let (_t, p) = setup();
    git::ensure_integration(&p, "demo").unwrap();
    let (wt, base) = git::task_worktree(&p, "demo", "T1").unwrap();
    std::fs::write(wt.join("README"), "mod\n").unwrap();
    std::fs::write(wt.join("new.txt"), "n").unwrap();
    std::fs::write(wt.join("committed.txt"), "c").unwrap();
    git(&wt, &["add", "committed.txt"]);
    git(&wt, &["commit", "-qm", "c"]);
    std::fs::write(wt.join("other.txt"), "o").unwrap();
    git::revert(&wt, &base, &["README".into(), "new.txt".into(), "committed.txt".into()]).unwrap();
    assert_eq!(std::fs::read_to_string(wt.join("README")).unwrap(), "x\n");
    assert!(!wt.join("new.txt").exists());
    assert!(!wt.join("committed.txt").exists());
    assert!(wt.join("other.txt").exists());
    assert!(git::commit_all(&wt, "revert").unwrap());
    let mut ch = git::changed(&wt, &base).unwrap();
    ch.sort();
    assert_eq!(ch, vec!["other.txt"]);
}

#[test]
fn commit_and_diff() {
    let (_t, p) = setup();
    git::ensure_integration(&p, "demo").unwrap();
    let (wt, base) = git::task_worktree(&p, "demo", "T1").unwrap();
    assert!(!git::commit_all(&wt, "nothing").unwrap());
    std::fs::write(wt.join("h.txt"), "hello\n").unwrap();
    assert!(git::commit_all(&wt, "add h").unwrap());
    let d = git::diff(&wt, &base).unwrap();
    assert!(d.contains("+hello") && d.contains("h.txt"), "{d}");
    assert_eq!(git(&wt, &["status", "--porcelain"]), "");
}

#[test]
fn merge_done_into_integration_only() {
    let (_t, p) = setup();
    let main_head = head(&p.repo, "main");
    let i = git::ensure_integration(&p, "demo").unwrap();
    let (wt, _) = git::task_worktree(&p, "demo", "T1").unwrap();
    std::fs::write(wt.join("f.txt"), "f").unwrap();
    git::commit_all(&wt, "f").unwrap();
    assert!(matches!(git::merge(&i, "relay-task/demo/T1", "relay: T1").unwrap(), git::Merge::Done));
    assert!(i.join("f.txt").exists());
    assert_eq!(git(&i, &["log", "-1", "--format=%s"]), "relay: T1");
    assert_eq!(git(&i, &["rev-list", "--count", "--merges", "HEAD"]), "1");
    assert_eq!(head(&p.repo, "main"), main_head);
    git::remove_worktree(&p, "T1").unwrap();
    assert!(!wt.exists());
}

#[test]
fn merge_conflict_aborts() {
    let (_t, p) = setup();
    let i = git::ensure_integration(&p, "demo").unwrap();
    let (wt, _) = git::task_worktree(&p, "demo", "T1").unwrap();
    std::fs::write(i.join("README"), "integration\n").unwrap();
    git::commit_all(&i, "i").unwrap();
    let before = head(&i, "HEAD");
    std::fs::write(wt.join("README"), "task\n").unwrap();
    git::commit_all(&wt, "t").unwrap();
    assert!(matches!(git::merge(&i, "relay-task/demo/T1", "m").unwrap(), git::Merge::Conflict));
    assert_eq!(git(&i, &["status", "--porcelain"]), "");
    assert_eq!(head(&i, "HEAD"), before);
}

#[test]
fn gate_ok_in_spaced_dir() {
    let (_t, p) = setup();
    let r = gates::run(&p.repo, &["test -f README".into(), "true".into()], 10);
    assert!(r.ok, "{}", r.excerpt);
}

#[test]
fn gate_excerpt_capped() {
    let (_t, p) = setup();
    let r = gates::run(&p.repo, &["seq 1 10000; exit 1".into()], 10);
    assert!(!r.ok);
    assert!(r.excerpt.len() <= 6000, "{}", r.excerpt.len());
    assert!(r.excerpt.starts_with("$ seq 1 10000; exit 1 (exit 1)\n"), "{}", &r.excerpt[..60]);
    assert!(r.excerpt.trim_end().ends_with("10000"));
    assert!(r.excerpt.lines().count() <= 61);
}

#[test]
fn gate_excerpt_has_stderr() {
    let (_t, p) = setup();
    let r = gates::run(&p.repo, &["echo boom >&2; exit 3".into()], 10);
    assert!(!r.ok);
    assert!(r.excerpt.contains("(exit 3)") && r.excerpt.contains("boom"), "{}", r.excerpt);
}

#[test]
fn gate_timeout() {
    let (_t, p) = setup();
    let t0 = Instant::now();
    let r = gates::run(&p.repo, &["sleep 5".into()], 1);
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert!(!r.ok);
    assert!(r.excerpt.contains("$ sleep 5 (timeout after 1s)"), "{}", r.excerpt);
}

#[test]
fn gate_stops_at_first_failure() {
    let (_t, p) = setup();
    let r = gates::run(&p.repo, &["true".into(), "false".into(), "touch ran".into()], 10);
    assert!(!r.ok);
    assert!(r.excerpt.starts_with("$ false (exit 1)"), "{}", r.excerpt);
    assert!(!p.repo.join("ran").exists());
}

#[test]
fn output_timeout_helper() {
    let t0 = Instant::now();
    let mut c = Command::new("sh");
    c.args(["-c", "sleep 5"]);
    assert!(gates::output_timeout(c, 1).unwrap().is_none());
    assert!(t0.elapsed() < Duration::from_secs(3));
    let mut c = Command::new("sh");
    c.args(["-c", "echo hi"]);
    let o = gates::output_timeout(c, 5).unwrap().unwrap();
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "hi");
}

#[test]
fn revert_never_traverses_symlinked_ancestors() {
    let (tmp, p) = setup();
    std::fs::create_dir_all(p.repo.join("tests")).unwrap();
    std::fs::write(p.repo.join("tests/t.sh"), "orig\n").unwrap();
    git(&p.repo, &["add", "tests/t.sh"]);
    git(&p.repo, &["commit", "-qm", "add tests"]);

    git::ensure_integration(&p, "demo").unwrap();
    let (wt, base) = git::task_worktree(&p, "demo", "T1").unwrap();

    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("target"), "keep\n").unwrap();
    std::fs::write(outside.join("t.sh"), "outside\n").unwrap();

    // Case A: staged path under new dir replaced by symlink to outside.
    std::fs::create_dir_all(wt.join("d")).unwrap();
    std::fs::write(wt.join("d/target"), "x").unwrap();
    git(&wt, &["add", "d/target"]);
    std::fs::remove_dir_all(wt.join("d")).unwrap();
    std::os::unix::fs::symlink(&outside, wt.join("d")).unwrap();

    git::revert(&wt, &base, &["d/target".into()]).unwrap();
    assert!(outside.join("target").exists(), "external file must not be deleted");
    assert!(std::fs::symlink_metadata(wt.join("d")).is_err());

    // Case B: tracked dir replaced by symlink to outside.
    std::fs::remove_dir_all(wt.join("tests")).unwrap();
    std::os::unix::fs::symlink(&outside, wt.join("tests")).unwrap();
    git::revert(&wt, &base, &["tests/t.sh".into()]).unwrap();
    assert_eq!(std::fs::read_to_string(wt.join("tests/t.sh")).unwrap(), "orig\n");
    assert_eq!(std::fs::read_to_string(outside.join("t.sh")).unwrap(), "outside\n");
}

#[test]
fn gate_strips_secret_env() {
    let (_t, p) = setup();
    unsafe {
        std::env::set_var("RELAY_TEST_API_KEY", "secret-api-123");
        std::env::set_var("RELAY_TEST_AUTH_TOKEN", "secret-auth-456");
        std::env::set_var("GH_TOKEN", "secret-gh-789");
        std::env::set_var("GITHUB_TOKEN", "secret-github-000");
        std::env::set_var("RELAY_TEST_SAFE_VAR", "keep-me");
    }
    let r = gates::run(
        &p.repo,
        &["echo \"$RELAY_TEST_API_KEY|$RELAY_TEST_AUTH_TOKEN|$GH_TOKEN|$GITHUB_TOKEN|$RELAY_TEST_SAFE_VAR\" >&2; exit 1".into()],
        10,
    );
    assert!(!r.ok);
    for secret in ["secret-api-123", "secret-auth-456", "secret-gh-789", "secret-github-000"] {
        assert!(!r.excerpt.contains(secret), "secret leaked in excerpt: {}", r.excerpt);
    }
    assert!(r.excerpt.contains("keep-me"), "benign env must be preserved: {}", r.excerpt);
}
