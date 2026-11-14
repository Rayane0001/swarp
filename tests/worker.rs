mod common;
use common::*;
use relay::config::{Config, ModelCfg, Provider};
use relay::plan::Task;
use relay::provider::Effort;
use relay::router::Role;
use relay::worker;
use std::time::{Duration, Instant};

struct Env {
    _tmp: tempfile::TempDir,
    p: relay::state::Paths,
    cfg: Config,
    task: Task,
}

fn env(fake_env: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    let mut cfg: Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    cfg.models = vec![ModelCfg {
        id: "fake".into(),
        provider: Provider::Fake,
        model: "m".into(),
        tier: 2,
        family: "f".into(),
        pool: "fp".into(),
    }];
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_provider.sh");
    cfg.fake_command = Some(format!("{fake_env} sh '{}'", script.display()));
    let task = serde_json::from_value(task_json("T1", &[])).unwrap();
    Env { _tmp: tmp, p, cfg, task }
}

fn call(e: &Env, role: Role) -> worker::Outcome {
    worker::call(&e.cfg, &e.p, &e.p.repo, &e.task, role, 0, Effort::High, "PROMPT TEXT", None, false)
}

fn ledger(e: &Env) -> Vec<serde_json::Value> {
    std::fs::read_to_string(e.p.dir.join("ledger.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn fake_call_ok() {
    let e = env("");
    let o = call(&e, Role::Implementer);
    assert!(o.failed.is_none(), "{:?}", o.failed);
    assert_eq!(o.output.as_ref().unwrap()["status"], "done");
    assert_eq!(o.session.as_deref(), Some("fake-1"));
    assert!(!o.limit_hit);
    let l = ledger(&e);
    assert_eq!(l.len(), 1);
    for k in ["ts", "task", "role", "model_id", "provider", "effort", "tier", "attempt", "input_tokens", "output_tokens",
              "cache_read_tokens", "cost_usd", "duration_s", "limit_hit", "failed", "degraded"] {
        assert!(l[0].get(k).is_some(), "ledger lacks {k}: {}", l[0]);
    }
    assert_eq!(l[0]["role"], "implementer");
    assert_eq!(l[0]["task"], "T1");
    assert_eq!(l[0]["model_id"], "fake");
    assert_eq!(l[0]["effort"], "high");
    assert_eq!(l[0]["input_tokens"], 10);
    let seen = std::fs::read_to_string(e.p.repo.join("seen.txt")).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(lines[0], "implementer");
    assert_eq!(lines[1], e.p.repo.to_str().unwrap());
    assert!(seen.contains("PROMPT TEXT"));
    assert!(seen.contains("tests/t.sh") && seen.contains("tests/**") && seen.contains(".relay/**"));
    let runs = e.p.dir.join("runs/T1");
    assert_eq!(std::fs::read_to_string(runs.join("1-implementer.prompt")).unwrap(), "PROMPT TEXT");
    assert!(std::fs::read_to_string(runs.join("1-implementer.out")).unwrap().contains("fake-1"));
    call(&e, Role::Reviewer);
    assert!(runs.join("2-reviewer.out").exists());
    assert_eq!(ledger(&e).len(), 2);
}

#[test]
fn test_author_may_write_tests() {
    let e = env("");
    call(&e, Role::TestAuthor);
    let seen = std::fs::read_to_string(e.p.repo.join("seen.txt")).unwrap();
    let protected = seen.lines().skip(2).take_while(|l| !l.contains("PROMPT")).collect::<Vec<_>>().join("\n");
    assert!(!protected.contains("tests/t.sh") && !protected.contains("tests/**"), "{protected}");
}

#[test]
fn timeout_kills() {
    let mut e = env("FAKE_SLEEP=5");
    e.cfg.worker_timeout_s = 1;
    let t0 = Instant::now();
    let o = call(&e, Role::Implementer);
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(o.failed.as_deref(), Some("timeout"));
    assert_eq!(ledger(&e)[0]["failed"], "timeout");
}

#[test]
fn invalid_output() {
    let e = env("FAKE_GARBAGE=1");
    let o = call(&e, Role::Implementer);
    assert_eq!(o.failed.as_deref(), Some("no structured output"));
    assert!(o.output.is_none());
    let raw = std::fs::read_to_string(e.p.dir.join("runs/T1/1-implementer.out")).unwrap();
    assert!(raw.contains("garbage output"));
}

#[test]
fn schema_invalid_output() {
    let e = env("FAKE_BAD=1");
    let o = call(&e, Role::Implementer);
    assert_eq!(o.failed.as_deref(), Some("no structured output"));
    assert!(o.output.is_none());
}

#[test]
fn limit_reported() {
    let e = env("FAKE_LIMIT=1");
    let o = call(&e, Role::Implementer);
    assert!(o.limit_hit);
    assert!(o.output.is_none());
    assert_eq!(ledger(&e)[0]["limit_hit"], true);
}

#[test]
fn agy_files_written() {
    let e = env("");
    worker::setup_agy(&e.p.repo, std::path::Path::new("/x/a & b/relay")).unwrap();
    let a = e.p.repo.join(".agents");
    let w = std::fs::read_to_string(a.join("agents/relay-worker.md")).unwrap();
    assert!(w.contains("read_file") && w.contains("edit_file") && w.contains("write_file") && w.contains("run_command"));
    let r = std::fs::read_to_string(a.join("agents/relay-reader.md")).unwrap();
    assert!(r.contains("read_file") && !r.contains("run_command") && !r.contains("write_file"));
    let h: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(a.join("hooks.json")).unwrap()).unwrap();
    assert!(h.to_string().contains("'/x/a & b/relay' guard --format agy"), "{h}");
    assert!(h.to_string().contains("PreToolUse"));
    assert_eq!(git(&e.p.repo, &["status", "--porcelain"]), "");
    worker::setup_agy(&e.p.repo, std::path::Path::new("/x/a & b/relay")).unwrap();
    let ex = std::fs::read_to_string(e.p.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(ex.lines().filter(|l| l.trim() == ".agents/").count(), 1);
}
