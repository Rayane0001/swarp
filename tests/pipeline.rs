mod common;
use common::*;
use relay::config::{Config, ModelCfg, Provider};
use relay::pipeline::{self, Ctx, Step, TaskResult};
use relay::plan::{self, Difficulty, Kind, Plan, Status, Task};
use std::sync::Mutex;

struct Env {
    _tmp: tempfile::TempDir,
    log: std::path::PathBuf,
    ctx: Ctx,
}

fn model(id: &str, m: &str, family: &str, pool: &str) -> ModelCfg {
    ModelCfg { id: id.into(), provider: Provider::Fake, model: m.into(), tier: 2, family: family.into(), pool: pool.into() }
}

fn env_with(flags: &str, models: Vec<ModelCfg>, edit: impl FnOnce(&mut Config, &mut Task)) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let paths = relay::state::paths(&r).unwrap();
    let log = tmp.path().join("calls.log");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_pipeline.sh");
    let mut cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    cfg.models = models;
    cfg.fake_command = Some(format!("FAKE_LOG='{}' {flags} sh '{}'", log.display(), script.display()));
    let mut t: Task = serde_json::from_value(task_json("T1", &[])).unwrap();
    t.verify = vec!["sh tests/t.sh".into()];
    edit(&mut cfg, &mut t);
    let p = Plan { slug: "demo".into(), tasks: vec![t] };
    plan::save(&paths, &p).unwrap();
    let ctx = Ctx { cfg, paths, host_pool: "claude".into(), plan: Mutex::new(p), merge_lock: Mutex::new(()) };
    Env { _tmp: tmp, log, ctx }
}

fn env(flags: &str) -> Env {
    env_with(flags, vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")], |_, _| {})
}

impl Env {
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(|l| l.split(' ').next().unwrap().to_string()).collect()
    }
    fn prompt(&self, role: &str, n: usize) -> String {
        std::fs::read_to_string(format!("{}.{role}.{n}", self.log.display())).unwrap()
    }
    fn task(&self) -> Task {
        self.ctx.plan.lock().unwrap().tasks[0].clone()
    }
    fn integration(&self) -> std::path::PathBuf {
        self.ctx.paths.wt_root.join("_integration")
    }
    fn run(&self) -> TaskResult {
        pipeline::run_task(&self.ctx, "T1").unwrap()
    }
}

#[test]
fn next_step_table() {
    let cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    let base: Task = serde_json::from_value(task_json("T1", &[])).unwrap();
    let with = |f: &dyn Fn(&mut Task)| {
        let mut t = base.clone();
        f(&mut t);
        pipeline::next_step(&t, &cfg)
    };
    assert_eq!(with(&|_| {}), Step::WriteTests);
    assert_eq!(with(&|t| t.kind = Kind::Mechanical), Step::Implement);
    assert_eq!(with(&|t| t.difficulty = Difficulty::Normal), Step::Implement);
    assert_eq!(with(&|t| t.rt.status = Status::Tests), Step::WriteTests);
    assert_eq!(with(&|t| t.rt.status = Status::Impl), Step::Implement);
    assert_eq!(with(&|t| t.rt.status = Status::Gates), Step::RunGates);
    assert_eq!(with(&|t| t.rt.status = Status::Review), Step::Review);
    assert_eq!(with(&|t| t.rt.status = Status::NeedsApproval), Step::AwaitApproval);
    assert_eq!(with(&|t| { t.rt.status = Status::NeedsApproval; t.rt.approved = true; }), Step::Merge);
    assert_eq!(with(&|t| t.rt.status = Status::Merged), Step::Done);
    assert_eq!(with(&|t| t.rt.status = Status::Skipped), Step::Done);
    assert!(matches!(with(&|t| t.rt.status = Status::Blocked), Step::Block(_)));
    assert_eq!(with(&|t| { t.rt.status = Status::Impl; t.rt.attempts = 4; }), Step::Arbitrate);
    assert_eq!(with(&|t| { t.rt.status = Status::Tests; t.rt.attempts = 4; }), Step::Arbitrate);
    assert_eq!(with(&|t| { t.rt.status = Status::Impl; t.rt.attempts = 3; }), Step::Implement);
    assert_eq!(with(&|t| { t.rt.status = Status::Impl; t.rt.attempts = 5; t.rt.arbiter_used = true; }), Step::Implement);
    assert!(matches!(with(&|t| { t.rt.status = Status::Impl; t.rt.attempts = 6; t.rt.arbiter_used = true; }), Step::Block(_)));
    assert_eq!(with(&|t| { t.rt.status = Status::Impl; t.rt.disputes = 2; }), Step::Arbitrate);
    assert!(matches!(with(&|t| { t.rt.status = Status::Impl; t.rt.disputes = 2; t.rt.arbiter_used = true; }), Step::Block(_)));
}

#[test]
fn happy_path_merges() {
    let e = env("");
    let main_head = git(&e.ctx.paths.repo, &["rev-parse", "main"]);
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["test_author", "implementer", "reviewer"]);
    let i = e.integration();
    assert_eq!(git(&i, &["branch", "--show-current"]), "integration/demo");
    assert!(i.join("done.txt").exists());
    assert_eq!(std::fs::read_to_string(i.join("tests/t.sh")).unwrap(), "test -f done.txt\n");
    let log = git(&i, &["log", "--format=%s"]);
    assert!(log.contains("T1: tests") && log.contains("T1: impl"), "{log}");
    assert_eq!(git(&e.ctx.paths.repo, &["rev-parse", "main"]), main_head);
    assert!(!e.ctx.paths.repo.join("done.txt").exists());
    assert!(!e.ctx.paths.wt_root.join("T1").exists());
    let t = e.task();
    assert_eq!(t.rt.status, Status::Merged);
    assert_eq!(t.rt.test_family.as_deref(), Some("f"));
    assert_eq!(t.rt.impl_family.as_deref(), Some("g"));
    assert_eq!(plan::load(&e.ctx.paths).unwrap().tasks[0].rt.status, Status::Merged);
    assert!(std::fs::read_to_string(e.ctx.paths.dir.join("journal.md")).unwrap().lines().count() >= 4);
    let reviewer = e.prompt("reviewer", 1);
    assert!(reviewer.contains("Diff: ") && reviewer.contains("review-1.diff"), "{reviewer}");
    assert!(!reviewer.contains("+ok"), "the reviewer gets the diff path, not the diff");
}

#[test]
fn mechanical_skips_tests() {
    let e = env_with("", vec![model("a", "m1", "f", "p1")], |c, t| {
        t.kind = Kind::Mechanical;
        t.tests.clear();
        t.verify = vec!["test -f done.txt".into()];
        c.gates = vec!["true".into()];
    });
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["implementer", "reviewer"]);
}

#[test]
fn implementer_edits_test_reverted() {
    let e = env("FAKE_EDIT_TEST=1");
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["test_author", "implementer", "implementer", "reviewer"]);
    assert!(e.prompt("implementer", 2).contains("edited protected paths: tests/t.sh"));
    assert_eq!(std::fs::read_to_string(e.integration().join("tests/t.sh")).unwrap(), "test -f done.txt\n");
}

#[test]
fn tests_pass_early_rejected() {
    let e = env("FAKE_EARLY=1");
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["test_author", "test_author", "implementer", "reviewer"]);
    assert!(e.prompt("test_author", 2).contains("tests pass before implementation"));
}

#[test]
fn gate_failure_feeds_back_excerpt() {
    let e = env_with("", vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")], |c, _| {
        c.gates = vec!["test -f gate_ok || (echo GATE-FAILED; touch gate_ok; exit 1)".into()];
    });
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["test_author", "implementer", "implementer", "reviewer"]);
    assert!(e.prompt("implementer", 2).contains("GATE-FAILED"));
    assert_eq!(e.task().rt.attempts, 1);
}

#[test]
fn dispute_goes_back_to_tests() {
    let e = env("FAKE_DISPUTE=1");
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["test_author", "implementer", "test_author", "implementer", "reviewer"]);
    assert!(e.prompt("test_author", 2).contains("t.sh is wrong"));
    assert_eq!(e.task().rt.disputes, 1);
}

#[test]
fn high_review_one_fix_round() {
    let e = env("FAKE_REVIEW_HIGH=1");
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["test_author", "implementer", "reviewer", "implementer", "reviewer"]);
    assert!(e.prompt("implementer", 2).contains("- done.txt: wrong content"));
    assert_eq!(e.task().rt.review_rounds, 1);
}

#[test]
fn dependency_needs_approval() {
    let e = env("FAKE_DEP=1");
    assert_eq!(e.run(), TaskResult::NeedsApproval);
    assert_eq!(e.task().rt.status, Status::NeedsApproval);
    let esc = std::fs::read_to_string(e.ctx.paths.dir.join("escalations/T1.md")).unwrap();
    assert!(esc.contains("package.json"), "{esc}");
    assert!(!e.integration().join("package.json").exists());
    e.ctx.plan.lock().unwrap().tasks[0].rt.approved = true;
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls().iter().filter(|c| *c == "reviewer").count(), 1);
    assert!(e.integration().join("package.json").exists());
}

#[test]
fn max_attempts_calls_arbiter() {
    let e = env_with("FAKE_NEVER=1", vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")], |c, _| {
        c.max_attempts = 2;
    });
    assert_eq!(e.run(), TaskResult::Blocked);
    let calls = e.calls();
    assert_eq!(calls.iter().filter(|c| *c == "arbiter").count(), 1);
    assert_eq!(calls.iter().filter(|c| *c == "implementer").count(), 4);
    assert!(e.prompt("implementer", 3).contains("try harder"));
    let t = e.task();
    assert_eq!(t.rt.status, Status::Blocked);
    assert!(t.rt.arbiter_used);
    assert!(e.ctx.paths.dir.join("escalations/T1.md").exists());
}

#[test]
fn limit_hit_pauses_and_reroutes() {
    let e = env_with(
        "FAKE_LIMIT_MODEL=m1",
        vec![model("a", "m1", "f", "p1"), model("b", "m2", "f", "p2"), model("c", "m3", "g", "p3")],
        |_, _| {},
    );
    assert_eq!(e.run(), TaskResult::Merged);
    let pauses: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(e.ctx.paths.dir.join("pauses.json")).unwrap()).unwrap();
    assert!(pauses["p1"].as_i64().unwrap() > relay::state::now());
    let log = std::fs::read_to_string(&e.log).unwrap();
    assert_eq!(log.lines().filter(|l| l.ends_with(" m1")).count(), 1, "{log}");
    assert_eq!(e.task().rt.attempts, 0);
    let ledger = std::fs::read_to_string(e.ctx.paths.dir.join("ledger.jsonl")).unwrap();
    assert!(ledger.contains("\"limit_hit\":true"));
}

#[test]
fn no_model_waits() {
    let e = env_with("", vec![model("h", "m1", "f", "claude")], |_, _| {});
    relay::quota::pause(&e.ctx.paths, "claude", relay::state::now() + 600).unwrap();
    assert_eq!(e.run(), TaskResult::Waiting);
    assert_eq!(e.task().rt.status, Status::Todo);
    assert!(e.calls().is_empty());
}

#[test]
fn write_tests_reverts_protected_matching_test_glob() {
    let e = env("FAKE_TEST_PROTECTED=1");
    std::fs::create_dir_all(e.ctx.paths.repo.join(".github")).unwrap();
    std::fs::write(e.ctx.paths.repo.join(".github/test_ci.yml"), "orig\n").unwrap();
    git(&e.ctx.paths.repo, &["add", ".github/test_ci.yml"]);
    git(&e.ctx.paths.repo, &["commit", "-qm", "add protected test_ci"]);

    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(
        std::fs::read_to_string(e.integration().join(".github/test_ci.yml")).unwrap(),
        "orig\n"
    );
    assert!(!e.integration().join(".claude/foo.test.js").exists());
}

#[test]
fn protected_reverted_in_every_step_and_blocked_before_merge() {
    // Part A: verify/gates and reviewer touching protected paths are reverted and never committed.
    let e = env("FAKE_VERIFY_TOUCHES_PROTECTED=1 FAKE_REVIEWER_TOUCHES_PROTECTED=1");
    assert_eq!(e.run(), TaskResult::Merged);
    assert!(!e.integration().join(".github/ci.yml").exists());
    assert!(!e.integration().join(".github/rev.yml").exists());

    // Part B: a protected file already committed on the task branch cannot reach merge without approval.
    let e2 = env("");
    let _integ = relay::git::ensure_integration(&e2.ctx.paths, "demo").unwrap();
    let (wt, _) = relay::git::task_worktree(&e2.ctx.paths, "demo", "T1").unwrap();
    std::fs::create_dir_all(wt.join(".github")).unwrap();
    std::fs::write(wt.join(".github/ci.yml"), "evil\n").unwrap();
    std::fs::write(wt.join("done.txt"), "ok\n").unwrap();
    relay::git::commit_all(&wt, "sneaky protected commit").unwrap();
    {
        let mut p = e2.ctx.plan.lock().unwrap();
        p.tasks[0].rt.status = Status::Review;
        relay::plan::save(&e2.ctx.paths, &p).unwrap();
    }
    assert_eq!(e2.run(), TaskResult::NeedsApproval);
    assert!(!e2.task().rt.approved);
    assert!(!e2.integration().join(".github/ci.yml").exists());
}

#[test]
fn protected_dir_symlink_reverted_cleanly() {
    let outside = tempfile::tempdir().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let paths = relay::state::paths(&r).unwrap();
    let script = tmp.path().join("fake.sh");
    let count_file = tmp.path().join("count");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
cat > /dev/null
case "$RELAY_ROLE" in
test_author)
  mkdir -p tests
  echo 'test -f done.txt' > tests/t.sh
  printf '{{"status":"SUCCESS","structured_output":{{"status":"done","summary":"s","files_changed":[]}}}}\n'
  ;;
implementer)
  if [ ! -f "{cf}" ]; then
    touch "{cf}"
    ln -s "{out}" .github
    rm -rf tests
    ln -s "{out}" tests
  else
    echo ok > done.txt
  fi
  printf '{{"status":"SUCCESS","structured_output":{{"status":"done","summary":"s","files_changed":[]}}}}\n'
  ;;
reviewer)
  printf '{{"status":"SUCCESS","structured_output":{{"verdict":"approve","issues":[],"summary":"s"}}}}\n'
  ;;
esac
"#,
            cf = count_file.display(),
            out = outside.path().display(),
        ),
    )
    .unwrap();
    let mut cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    cfg.models = vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")];
    cfg.fake_command = Some(format!("sh '{}'", script.display()));
    let mut t: Task = serde_json::from_value(task_json("T1", &[])).unwrap();
    t.verify = vec!["sh tests/t.sh".into()];
    let p = Plan { slug: "demo".into(), tasks: vec![t] };
    plan::save(&paths, &p).unwrap();
    let ctx = Ctx { cfg, paths, host_pool: "claude".into(), plan: Mutex::new(p), merge_lock: Mutex::new(()) };
    assert_eq!(pipeline::run_task(&ctx, "T1").unwrap(), TaskResult::Merged);
    let integ = ctx.paths.wt_root.join("_integration");
    assert!(!integ.join(".github").exists());
    assert_eq!(std::fs::read_to_string(integ.join("tests/t.sh")).unwrap(), "test -f done.txt\n");
}

#[test]
fn merge_conflict_preserves_tests_and_completes() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    std::fs::write(r.join("shared.txt"), "base\n").unwrap();
    git(&r, &["add", "shared.txt"]);
    git(&r, &["commit", "-qm", "add shared"]);
    let paths = relay::state::paths(&r).unwrap();

    // Case A: conflict on shared.txt, non-conflicting tests/T2.sh must be preserved across reset.
    let script = tmp.path().join("fake.sh");
    std::fs::write(
        &script,
        r#"#!/bin/sh
cat > /dev/null
case "$RELAY_ROLE" in
test_author)
  mkdir -p tests
  echo 'grep -q t2 shared.txt' > tests/T2.sh
  printf '{"status":"SUCCESS","structured_output":{"status":"done","summary":"s","files_changed":[]}}\n'
  ;;
implementer)
  echo "t2" >> shared.txt
  printf '{"status":"SUCCESS","structured_output":{"status":"done","summary":"s","files_changed":[]}}\n'
  ;;
reviewer)
  printf '{"status":"SUCCESS","structured_output":{"verdict":"approve","issues":[],"summary":"s"}}\n'
  ;;
arbiter)
  printf '{"status":"SUCCESS","structured_output":{"action":"block","guidance":"stuck"}}\n'
  ;;
esac
"#,
    )
    .unwrap();

    let mut cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    cfg.models = vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")];
    cfg.fake_command = Some(format!("sh '{}'", script.display()));
    let mut t2: Task = serde_json::from_value(task_json("T2", &[])).unwrap();
    t2.tests = vec!["tests/T2.sh".into()];
    t2.verify = vec!["sh tests/T2.sh".into()];
    let p = Plan { slug: "demo".into(), tasks: vec![t2] };
    plan::save(&paths, &p).unwrap();

    let integ = relay::git::ensure_integration(&paths, "demo").unwrap();
    // Create T2 worktree at initial base BEFORE another task merges shared.txt into integration.
    let _ = relay::git::task_worktree(&paths, "demo", "T2").unwrap();
    std::fs::write(integ.join("shared.txt"), "t1\n").unwrap();
    relay::git::commit_all(&integ, "relay: T1 impl").unwrap();

    let ctx = Ctx { cfg, paths, host_pool: "claude".into(), plan: Mutex::new(p), merge_lock: Mutex::new(()) };
    assert_eq!(pipeline::run_task(&ctx, "T2").unwrap(), TaskResult::Merged);
    let final_shared = std::fs::read_to_string(integ.join("shared.txt")).unwrap();
    assert!(final_shared.contains("t1") && final_shared.contains("t2"), "{final_shared}");
    let journal = std::fs::read_to_string(ctx.paths.dir.join("journal.md")).unwrap();
    assert_eq!(journal.matches("| tests | ok").count(), 1, "a conflict keeps the task's work: {journal}");
    assert_eq!(final_shared.matches("t2").count(), 2, "the first implementation survived the conflict: {final_shared}");
    assert!(integ.join("tests/T2.sh").exists());
}

#[test]
fn dispute_after_impl_commit_resets_for_red_gate() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let paths = relay::state::paths(&r).unwrap();
    let ta_flag = tmp.path().join("ta1");
    let im_flag = tmp.path().join("im1");
    let script = tmp.path().join("fake.sh");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
cat > /dev/null
case "$RELAY_ROLE" in
test_author)
  mkdir -p tests
  if [ ! -f "{ta}" ]; then
    touch "{ta}"
    echo 'test -f wrong.txt' > tests/t.sh
  else
    echo 'test -f done.txt' > tests/t.sh
  fi
  printf '{{"status":"SUCCESS","structured_output":{{"status":"done","summary":"s","files_changed":[]}}}}\n'
  ;;
implementer)
  if [ ! -f "{im}" ]; then
    touch "{im}"
    echo ok > done.txt
    printf '{{"status":"SUCCESS","structured_output":{{"status":"done","summary":"s","files_changed":[]}}}}\n'
  elif [ ! -f "{im}.disputed" ]; then
    touch "{im}.disputed"
    printf '{{"status":"SUCCESS","structured_output":{{"status":"test_disputed","summary":"fix test","files_changed":[]}}}}\n'
  else
    echo ok > done.txt
    printf '{{"status":"SUCCESS","structured_output":{{"status":"done","summary":"s","files_changed":[]}}}}\n'
  fi
  ;;
reviewer)
  printf '{{"status":"SUCCESS","structured_output":{{"verdict":"approve","issues":[],"summary":"s"}}}}\n'
  ;;
arbiter)
  printf '{{"status":"SUCCESS","structured_output":{{"action":"block","guidance":"stuck"}}}}\n'
  ;;
esac
"#,
            ta = ta_flag.display(),
            im = im_flag.display(),
        ),
    )
    .unwrap();

    let mut cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    cfg.models = vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")];
    cfg.fake_command = Some(format!("sh '{}'", script.display()));
    let mut t: Task = serde_json::from_value(task_json("T1", &[])).unwrap();
    t.verify = vec!["sh tests/t.sh".into()];
    let p = Plan { slug: "demo".into(), tasks: vec![t] };
    plan::save(&paths, &p).unwrap();

    let ctx = Ctx { cfg, paths, host_pool: "claude".into(), plan: Mutex::new(p), merge_lock: Mutex::new(()) };
    assert_eq!(pipeline::run_task(&ctx, "T1").unwrap(), TaskResult::Merged);
    assert!(ctx.paths.wt_root.join("_integration/done.txt").exists());
}

#[test]
fn failed_test_author_reverts_uncommitted_tests_and_arbiter_retry_stays_in_tests() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let paths = relay::state::paths(&r).unwrap();
    let log = tmp.path().join("calls.log");
    let ta_count = tmp.path().join("ta_count");
    let script = tmp.path().join("fake.sh");
    // Reproduces the real e2e failure: test_author writes tests/t.sh but omits required JSON fields
    // ("status", "files_changed"), repeated 4 turns, then arbiter returns "retry".
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/sh
cat > /dev/null
echo "$RELAY_ROLE" >> "{log}"
case "$RELAY_ROLE" in
test_author)
  n=0
  [ -f "{tc}" ] && n=$(cat "{tc}")
  n=$((n + 1))
  echo "$n" > "{tc}"
  mkdir -p tests
  echo 'test -f done.txt' > tests/t.sh
  if [ "$n" -le 2 ]; then
    printf '{{"conversation_id":"33f4bb5b-00fa-4404-8781-4fe82bb245c6","status":"SUCCESS","response":"{{\\"summary\\": \\"Wrote tests/t.sh\\"}}\\n{{\\"summary\\": \\"Wrote tests/t.sh\\"}}\\n","num_turns":4,"usage":{{"input_tokens":10,"output_tokens":5,"cache_read_tokens":0}}}}\n'
  else
    printf '{{"conversation_id":"33f4bb5b-00fa-4404-8781-4fe82bb245c6","status":"SUCCESS","structured_output":{{"status":"done","summary":"Wrote tests/t.sh","files_changed":["tests/t.sh"]}},"usage":{{"input_tokens":10,"output_tokens":5,"cache_read_tokens":0}}}}\n'
  fi
  ;;
arbiter)
  printf '{{"conversation_id":"ced50b88-6ad2-44ec-bf7f-f50e21ffc220","status":"SUCCESS","structured_output":{{"action":"retry","guidance":"Try writing the tests again with the required schema."}}}}\n'
  ;;
implementer)
  [ -f tests/t.sh ] || {{ echo "tests missing" >&2; exit 1; }}
  echo ok > done.txt
  printf '{{"conversation_id":"0d9c24cf-3e0b-457c-ad40-bb8b66fa3549","status":"SUCCESS","structured_output":{{"status":"done","summary":"ok","files_changed":["done.txt"]}}}}\n'
  ;;
reviewer)
  printf '{{"conversation_id":"r1","status":"SUCCESS","structured_output":{{"verdict":"approve","issues":[],"summary":"ok"}}}}\n'
  ;;
esac
"#,
            log = log.display(),
            tc = ta_count.display(),
        ),
    )
    .unwrap();

    let mut cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    cfg.max_attempts = 2;
    cfg.models = vec![model("a", "m1", "f", "p1"), model("b", "m2", "g", "p2")];
    cfg.fake_command = Some(format!("sh '{}'", script.display()));
    let mut t: Task = serde_json::from_value(task_json("T1", &[])).unwrap();
    t.verify = vec!["sh tests/t.sh".into()];
    let p = Plan { slug: "demo".into(), tasks: vec![t] };
    plan::save(&paths, &p).unwrap();

    let ctx = Ctx { cfg, paths, host_pool: "claude".into(), plan: Mutex::new(p), merge_lock: Mutex::new(()) };
    assert_eq!(pipeline::run_task(&ctx, "T1").unwrap(), TaskResult::Merged);
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(calls, ["test_author", "test_author", "arbiter", "test_author", "implementer", "reviewer"]);
    assert!(!ctx.paths.dir.join("journal.md").exists() || !std::fs::read_to_string(ctx.paths.dir.join("journal.md")).unwrap().contains("edited protected paths"));
}

#[test]
fn tests_that_pass_without_the_code_send_the_task_back() {
    let e = env_with("FAKE_OWN_TESTS=1 FAKE_WEAK_TESTS=1", vec![model("a", "m1", "f", "p1")], |_, t| t.difficulty = Difficulty::Normal);
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["implementer", "implementer", "implementer"]);
    assert!(e.prompt("implementer", 3).contains("prove nothing"));
    assert!(std::fs::read_to_string(e.integration().join("tests/t.sh")).unwrap().contains("done.txt"));
}

#[test]
fn notes_from_a_merged_task_last_while_their_file_is_unchanged() {
    let e = env_with("FAKE_OWN_TESTS=1 FAKE_NOTES=1", vec![model("a", "m1", "f", "p1")], |_, t| t.difficulty = Difficulty::Normal);
    assert_eq!(e.run(), TaskResult::Merged);
    let files = ["done.txt".to_string()];
    let tree = e.integration();
    assert!(relay::notes::known(&e.ctx.paths, &tree, &files).contains("done.txt: holds the marker"));
    assert!(relay::notes::known(&e.ctx.paths, &tree, &["other".to_string()]).is_empty());
    std::fs::write(tree.join("done.txt"), "changed\n").unwrap();
    relay::git::commit_all(&tree, "edit").unwrap();
    assert!(relay::notes::known(&e.ctx.paths, &tree, &files).is_empty());
}

#[test]
fn normal_task_is_one_worker_that_owns_the_tests_then_gates() {
    let e = env_with("FAKE_OWN_TESTS=1", vec![model("a", "m1", "f", "p1")], |_, t| t.difficulty = Difficulty::Normal);
    assert_eq!(e.run(), TaskResult::Merged);
    assert_eq!(e.calls(), ["implementer", "implementer"], "no test author, no reviewer");
    assert!(e.prompt("implementer", 1).contains("yours to write"));
    assert!(e.prompt("implementer", 2).contains("missing test paths"));
    assert!(e.integration().join("tests/t.sh").exists());
}
