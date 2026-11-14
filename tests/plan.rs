mod common;
use common::*;
use relay::plan::{self, Plan, Status};
use std::process::Command;

fn parse(v: serde_json::Value) -> Plan {
    serde_json::from_value(v).unwrap()
}

#[test]
fn validate_rejects() {
    let mut cyc1 = task_json("T1", &["T2"]);
    cyc1["id"] = "T1".into();
    let mut empty_verify = task_json("T1", &[]);
    empty_verify["verify"] = serde_json::json!([]);
    let mut code_no_tests = task_json("T1", &[]);
    code_no_tests["tests"] = serde_json::json!([]);
    let mut bad_slug = plan_json(vec![task_json("T1", &[])]);
    bad_slug["slug"] = "Bad Slug".into();
    let cases: Vec<(&str, serde_json::Value, &str)> = vec![
        ("duplicate id", plan_json(vec![task_json("T1", &[]), task_json("T1", &[])]), "T1"),
        ("unknown dep", plan_json(vec![task_json("T1", &["T9"])]), "T1"),
        ("cycle", plan_json(vec![cyc1, task_json("T2", &["T1"])]), "T1"),
        ("empty verify", plan_json(vec![empty_verify]), "T1"),
        ("code without tests", plan_json(vec![code_no_tests]), "T1"),
        ("bad slug", bad_slug, "slug"),
    ];
    for (name, v, needle) in cases {
        let errs = plan::validate(&parse(v)).expect_err(name);
        assert!(errs.iter().any(|e| e.contains(needle)), "{name}: {errs:?}");
    }
}

#[test]
fn mechanical_without_tests_ok() {
    let mut t = task_json("T1", &[]);
    t["tests"] = serde_json::json!([]);
    t["kind"] = "mechanical".into();
    assert!(plan::validate(&parse(plan_json(vec![t]))).is_ok());
}

#[test]
fn ready_respects_deps() {
    let mut p = parse(plan_json(vec![task_json("T1", &[]), task_json("T2", &["T1"])]));
    let ids = |p: &Plan| plan::ready(p).iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&p), vec!["T1"]);
    p.tasks[0].rt.status = Status::Merged;
    assert_eq!(ids(&p), vec!["T2"]);
}

#[test]
fn lock_is_exclusive() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    let _l = relay::state::lock(&p).unwrap();
    let e = relay::state::lock(&p).err().expect("second lock must fail");
    assert!(e.to_string().contains("another relay run is active"), "{e}");
}

#[test]
fn paths_outside_git() {
    let tmp = tempfile::tempdir().unwrap();
    let e = relay::state::paths(tmp.path()).err().expect("not a repo");
    assert!(e.to_string().contains("not a git repository"), "{e}");
}

#[test]
fn paths_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r.join(".")).unwrap();
    assert_eq!(p.repo, r.canonicalize().unwrap());
    assert_eq!(p.dir, p.repo.join(".relay"));
    assert_eq!(p.wt_root, p.repo.parent().unwrap().join(".worktrees").join("repo"));
}

#[test]
fn journal_appends() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    relay::state::journal(&p, "T1", "tests", "ok").unwrap();
    relay::state::journal(&p, "T1", "impl", "fail").unwrap();
    let j = std::fs::read_to_string(p.dir.join("journal.md")).unwrap();
    let lines: Vec<_> = j.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].ends_with(" | T1 | tests | ok"), "{}", lines[0]);
    assert!(lines[0].starts_with("20") && lines[0].contains('T') && lines[0].contains("Z |"));
}

#[test]
fn import_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let file = tmp.path().join("a & b").join("plan in.json");
    let v = plan_json(vec![task_json("T1", &[]), task_json("T2", &["T1"])]);
    std::fs::write(&file, v.to_string()).unwrap();
    let o = Command::new(bin()).current_dir(&r).args(["plan", "import"]).arg(&file).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let p = relay::state::paths(&r).unwrap();
    let loaded = plan::load(&p).unwrap();
    assert_eq!(loaded.slug, "demo");
    assert_eq!(loaded.tasks.len(), 2);
    assert_eq!(loaded.tasks[1].depends_on, vec!["T2".replace('2', "1")]);
    assert_eq!(loaded.tasks[0].rt.status, Status::Todo);
    let exclude = std::fs::read_to_string(r.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.lines().filter(|l| l.trim() == ".relay/").count(), 1);
    // idempotent exclude, and git sees nothing
    let o = Command::new(bin()).current_dir(&r).args(["plan", "import"]).arg(&file).output().unwrap();
    assert!(o.status.success());
    let exclude = std::fs::read_to_string(r.join(".git/info/exclude")).unwrap();
    assert_eq!(exclude.lines().filter(|l| l.trim() == ".relay/").count(), 1);
    assert_eq!(git(&r, &["status", "--porcelain"]), "");
}

#[test]
fn import_invalid_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let file = tmp.path().join("bad.json");
    std::fs::write(&file, plan_json(vec![task_json("T1", &["T9"])]).to_string()).unwrap();
    let o = Command::new(bin()).current_dir(&r).args(["plan", "import"]).arg(&file).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("T1"));
    assert!(!r.join(".relay/plan.json").exists());
}

#[test]
fn schema_has_no_runtime() {
    let s = plan::schema();
    let txt = s.to_string();
    assert!(txt.contains("\"slug\"") && txt.contains("\"depends_on\""));
    assert!(!txt.contains("\"rt\""));
    let o = Command::new(bin()).args(["plan", "schema"]).output().unwrap();
    assert!(o.status.success());
    let printed: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(printed, s);
}

#[test]
fn not_git_exits_2() {
    let tmp = tempfile::tempdir().unwrap();
    let o = Command::new(bin()).current_dir(tmp.path()).args(["plan", "import", "x.json"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("not a git repository"), "{err}");
    assert_eq!(err.trim().lines().count(), 1, "{err}");
}

#[test]
fn task_id_restricted() {
    for bad in ["", "../x", "a b", "a|b", "-x", "a/b", "x\n"] {
        let errs = plan::validate(&parse(plan_json(vec![task_json(bad, &[])]))).expect_err(bad);
        assert!(errs.iter().any(|e| e.contains("invalid task id")), "{bad:?}: {errs:?}");
    }
    assert!(plan::validate(&parse(plan_json(vec![task_json("T1_a-2", &[])]))).is_ok());
    assert!(plan::schema().to_string().contains("[A-Za-z0-9_-]"));
}

#[test]
fn relay_symlink_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, r.join(".relay")).unwrap();
    let e = relay::state::paths(&r).err().expect("symlinked .relay must be refused");
    assert!(e.to_string().contains(".relay"), "{e}");
}

#[test]
fn validate_rejects_bad_tests_and_verify() {
    for bad_test in ["", "   ", ".", "..", "../x", "tests/../x", "tests/./x", "/abs/test.sh", "tests/[unclosed"] {
        let mut t = task_json("T1", &[]);
        t["tests"] = serde_json::json!([bad_test]);
        let errs = plan::validate(&parse(plan_json(vec![t]))).expect_err(bad_test);
        assert!(errs.iter().any(|e| e.contains("T1")), "{bad_test:?}: {errs:?}");
    }
    for bad_verify in ["", "   "] {
        let mut t = task_json("T1", &[]);
        t["verify"] = serde_json::json!([bad_verify]);
        let errs = plan::validate(&parse(plan_json(vec![t]))).expect_err(bad_verify);
        assert!(errs.iter().any(|e| e.contains("T1")), "{bad_verify:?}: {errs:?}");
    }
}

#[test]
fn import_rejects_unknown_fields_and_resets_rt() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());

    // Unknown field on task -> rejected with exit 2.
    let bad_file = tmp.path().join("unknown_field.json");
    let mut t_bad = task_json("T1", &[]);
    t_bad["depend_on"] = serde_json::json!([]);
    std::fs::write(&bad_file, plan_json(vec![t_bad]).to_string()).unwrap();
    let o = Command::new(bin()).current_dir(&r).args(["plan", "import"]).arg(&bad_file).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "unknown field must be rejected");

    // Pre-populated rt -> stripped/reset to default.
    let rt_file = tmp.path().join("with_rt.json");
    let mut t_rt = task_json("T1", &[]);
    t_rt["rt"] = serde_json::json!({"status": "needs_approval", "approved": true, "attempts": 3});
    std::fs::write(&rt_file, plan_json(vec![t_rt]).to_string()).unwrap();
    let o = Command::new(bin()).current_dir(&r).args(["plan", "import"]).arg(&rt_file).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let p = relay::state::paths(&r).unwrap();
    let loaded = plan::load(&p).unwrap();
    assert_eq!(loaded.tasks[0].rt.status, Status::Todo);
    assert!(!loaded.tasks[0].rt.approved);
    assert_eq!(loaded.tasks[0].rt.attempts, 0);
}
