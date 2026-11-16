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
    let mut e = env("");
    e.task.rt.test_family = Some("f".into());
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
    let w = std::fs::read_to_string(a.join("agents/worker.md")).unwrap();
    assert!(w.contains("read_file") && w.contains("edit_file") && w.contains("write_file") && w.contains("run_command"));
    let r = std::fs::read_to_string(a.join("agents/reader.md")).unwrap();
    assert!(r.contains("read_file") && !r.contains("run_command") && !r.contains("write_file"));
    let h: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(a.join("hooks.json")).unwrap()).unwrap();
    assert!(h.to_string().contains("'/x/a & b/relay' guard --format agy"), "{h}");
    assert!(h.to_string().contains("PreToolUse"));
    assert_eq!(git(&e.p.repo, &["status", "--porcelain"]), "");
    worker::setup_agy(&e.p.repo, std::path::Path::new("/x/a & b/relay")).unwrap();
    let ex = std::fs::read_to_string(e.p.repo.join(".git/info/exclude")).unwrap();
    assert_eq!(ex.lines().filter(|l| l.trim() == ".agents/").count(), 1);
}

fn run_fake_agy(
    state_dir_cfg: Option<&std::path::Path>,
    script_body: &str,
) -> (tempfile::TempDir, std::path::PathBuf, std::process::Output) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let xdg_cfg = tmp.path().join("xdg-cfg/relay");
    let xdg_cache = tmp.path().join("xdg-cache/relay");
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg_cfg).unwrap();
    std::fs::create_dir_all(&xdg_cache).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    std::fs::write(
        xdg_cache.join("agy-usage.json"),
        include_str!("fixtures/agy_usage.json"),
    )
    .unwrap();

    let state_line = match state_dir_cfg {
        Some(p) => format!("agy_state_dir = {:?}\n", p.to_string_lossy()),
        None => String::new(),
    };
    std::fs::write(
        xdg_cfg.join("config.toml"),
        format!(
            "max_attempts = 1\n{state_line}\
             [[models]]\nid = \"a\"\nprovider = \"agy\"\nmodel = \"m\"\ntier = 2\nfamily = \"f\"\npool = \"Gemini Models\"\n"
        ),
    )
    .unwrap();

    let agy_bin = bin_dir.join("agy");
    std::fs::write(&agy_bin, format!("#!/bin/sh\n{script_body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&agy_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let r = repo(tmp.path());
    let mut t = task_json("T1", &[]);
    t["kind"] = serde_json::json!("mechanical");
    t["tests"] = serde_json::json!([]);
    let plan_file = tmp.path().join("plan.json");
    std::fs::write(&plan_file, plan_json(vec![t]).to_string()).unwrap();

    let path_env = format!(
        "{}:{}",
        bin_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let import = std::process::Command::new(bin())
        .current_dir(&r)
        .args(["plan", "import", plan_file.to_str().unwrap()])
        .env("HOME", &home)
        .env("RELAY_MITM_DIR", mitm_dir())
        .env("XDG_CONFIG_HOME", tmp.path().join("xdg-cfg"))
        .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
        .output()
        .unwrap();
    assert!(import.status.success(), "{}", String::from_utf8_lossy(&import.stderr));

    let out = std::process::Command::new(bin())
        .current_dir(&r)
        .args(["run", "--host", "agy"])
        .env("HOME", &home)
        .env("RELAY_MITM_DIR", mitm_dir())
        .env("XDG_CONFIG_HOME", tmp.path().join("xdg-cfg"))
        .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
        .env("PATH", path_env)
        .output()
        .unwrap();
    (tmp, home, out)
}

fn seed_session(state_dir: &std::path::Path, id: &str) {
    std::fs::create_dir_all(state_dir.join("brain").join(id)).unwrap();
    std::fs::create_dir_all(state_dir.join("conversations")).unwrap();
    std::fs::create_dir_all(state_dir.join("presence")).unwrap();
    std::fs::write(state_dir.join("brain").join(id).join("meta.txt"), "x").unwrap();
    std::fs::write(state_dir.join("conversations").join(format!("{id}.db")), "x").unwrap();
    std::fs::write(state_dir.join("presence").join(format!("{id}.lock")), "x").unwrap();
}

fn session_exists(state_dir: &std::path::Path, id: &str) -> (bool, bool, bool) {
    (
        state_dir.join("brain").join(id).exists(),
        state_dir.join("conversations").join(format!("{id}.db")).exists(),
        state_dir.join("presence").join(format!("{id}.lock")).exists(),
    )
}

#[test]
fn agy_cleans_up_session_on_success_and_failure() {
    let keep_id = "99999999-9999-4999-8999-999999999999";

    // Success case with overridden agy_state_dir
    let state_tmp = tempfile::tempdir().unwrap();
    let state_dir = state_tmp.path().join("agy-state");
    let ok_id = "11111111-2222-4333-8444-555555555555";
    let rev_id = "22222222-2222-4333-8444-555555555555";
    seed_session(&state_dir, keep_id);
    std::fs::write(state_dir.join("extra.txt"), "keep").unwrap();
    let script_ok = format!(
        r#"
case "$*" in
  *"--agent reader"*)
    id="{rev_id}"
    mkdir -p "{sd}/brain/$id" "{sd}/conversations" "{sd}/presence"
    echo x > "{sd}/brain/$id/note.md"
    echo x > "{sd}/conversations/$id.db"
    echo x > "{sd}/presence/$id.lock"
    printf '{{"conversation_id":"%s","status":"SUCCESS","structured_output":{{"verdict":"approve","issues":[],"summary":"ok"}},"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_tokens":0}}}}\n' "$id"
    ;;
  *)
    id="{ok_id}"
    mkdir -p "{sd}/brain/$id" "{sd}/conversations" "{sd}/presence"
    echo x > "{sd}/brain/$id/note.md"
    echo x > "{sd}/conversations/$id.db"
    echo x > "{sd}/presence/$id.lock"
    echo ok > done.txt
    printf '{{"conversation_id":"%s","status":"SUCCESS","structured_output":{{"status":"done","summary":"ok","files_changed":[]}},"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_tokens":0}}}}\n' "$id"
    ;;
esac
"#,
        sd = state_dir.display()
    );
    let (_tmp1, _h1, out1) = run_fake_agy(Some(&state_dir), &script_ok);
    assert_eq!(out1.status.code(), Some(0), "{}", String::from_utf8_lossy(&out1.stderr));
    assert_eq!(session_exists(&state_dir, ok_id), (false, false, false));
    assert_eq!(session_exists(&state_dir, rev_id), (false, false, false));
    assert_eq!(session_exists(&state_dir, keep_id), (true, true, true));
    assert!(state_dir.join("extra.txt").exists());

    // Failure case using default ~/.gemini/antigravity-cli under isolated HOME
    let fail_id = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let script_fail = format!(
        r#"
sd="$HOME/.gemini/antigravity-cli"
id="{fail_id}"
mkdir -p "$sd/brain/$id" "$sd/conversations" "$sd/presence"
echo x > "$sd/brain/$id/note.md"
echo x > "$sd/conversations/$id.db"
echo x > "$sd/presence/$id.lock"
mkdir -p "$sd/brain/{keep_id}"
echo keep > "$sd/brain/{keep_id}/keep.txt"
printf '{{"conversation_id":"%s","status":"ERROR","response":"boom"}}\n' "$id"
exit 1
"#
    );
    let (_tmp2, home2, out2) = run_fake_agy(None, &script_fail);
    assert_eq!(out2.status.code(), Some(3), "{}", String::from_utf8_lossy(&out2.stderr));
    let def_sd = home2.join(".gemini/antigravity-cli");
    assert_eq!(session_exists(&def_sd, fail_id), (false, false, false));
    assert!(def_sd.join("brain").join(keep_id).join("keep.txt").exists());
}

#[test]
fn agy_skips_cleanup_for_non_uuid_conversation_id() {
    let state_tmp = tempfile::tempdir().unwrap();
    let state_dir = state_tmp.path().join("agy-state");
    seed_session(&state_dir, "not-a-uuid");
    let script = r#"
printf '{"conversation_id":"not-a-uuid","status":"ERROR","response":"boom"}\n'
exit 1
"#;
    let (_tmp, _h, out) = run_fake_agy(Some(&state_dir), script);
    assert_eq!(out.status.code(), Some(3), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(session_exists(&state_dir, "not-a-uuid"), (true, true, true));
}

#[test]
fn call_with_guard_uses_explicit_guard_bin() {
    let mut e = env("");
    e.cfg.models = vec![ModelCfg {
        id: "agy-h".into(),
        provider: Provider::Agy,
        model: "m".into(),
        tier: 2,
        family: "gemini".into(),
        pool: "Gemini Models".into(),
    }];
    e.cfg.env_allow.clear();
    let guard = std::path::Path::new("/custom/bin/relay-guard");
    let _ = worker::call_with_guard(
        &e.cfg,
        &e.p,
        &e.p.repo,
        &e.task,
        Role::Implementer,
        0,
        Effort::Medium,
        "p",
        None,
        false,
        guard,
    );
    let hooks = std::fs::read_to_string(e.p.repo.join(".agents/hooks.json")).unwrap();
    assert!(hooks.contains("'/custom/bin/relay-guard' guard --format agy"), "{hooks}");
}

#[test]
fn agy_agents_include_finish_tool() {
    let e = env("");
    worker::setup_agy(&e.p.repo, std::path::Path::new("relay")).unwrap();
    let agents = e.p.repo.join(".agents/agents");
    let worker_md = std::fs::read_to_string(agents.join("worker.md")).unwrap();
    let reader_md = std::fs::read_to_string(agents.join("reader.md")).unwrap();
    assert!(worker_md.contains("finish"), "worker.md must allow finish tool:\n{worker_md}");
    assert!(reader_md.contains("finish"), "reader.md must allow finish tool:\n{reader_md}");
    assert!(!reader_md.contains("run_command") && !reader_md.contains("write_file") && !reader_md.contains("edit_file"));
}

fn mitm_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/share/relay/mitm")
}

#[test]
fn check_answers_ok_or_the_first_failure_briefly() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let bin = relay::check::install(
        std::path::Path::new(env!("CARGO_BIN_EXE_relay")),
        &tmp.path().join("bin"),
        &["echo fine".into(), "echo boom >&2; exit 3".into(), "echo never".into()],
        60,
    )
    .unwrap();
    let out = run_check(&bin, &work);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success());
    assert!(text.contains("boom") && !text.contains("never"), "{text}");
    assert!(!text.to_lowercase().contains("relay"), "{text}");
    let bin = relay::check::install(std::path::Path::new(env!("CARGO_BIN_EXE_relay")), &tmp.path().join("bin2"), &["true".into()], 60).unwrap();
    let out = run_check(&bin, &work);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ok");
}

/// Runs `check`, retrying while another test's fork still holds the freshly written binary open.
fn run_check(bin: &std::path::Path, work: &std::path::Path) -> std::process::Output {
    loop {
        match std::process::Command::new(bin.join("check")).current_dir(work).output() {
            Err(e) if e.raw_os_error() == Some(26) => std::thread::sleep(std::time::Duration::from_millis(20)),
            r => return r.unwrap(),
        }
    }
}

#[test]
fn a_resumed_call_is_recorded_as_what_it_added() {
    let mut e = env("");
    call(&e, Role::Implementer);
    e.cfg.fake_command = e.cfg.fake_command.map(|c| format!("FAKE_IN=25 {c}"));
    worker::call(&e.cfg, &e.p, &e.p.repo, &e.task, Role::Implementer, 0, Effort::High, "MORE", Some("fake-1"), false);
    let l = ledger(&e);
    assert_eq!((l[0]["input_tokens"].as_u64(), l[1]["input_tokens"].as_u64()), (Some(10), Some(15)));
    assert_eq!(l[1]["output_tokens"], 0);
}
