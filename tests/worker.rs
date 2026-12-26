// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use swarp::config::{Config, ModelCfg, Provider};
use swarp::provider::Effort;
use swarp::worker;

const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake_provider.sh"
);

fn fake_model(id: &str) -> String {
    format!(
        "[[models]]\nid = \"{id}\"\nprovider = \"fake\"\nmodel = \"m-{{effort}}\"\npool = \"{id}\"\n"
    )
}

struct Env {
    _tmp: tempfile::TempDir,
    p: swarp::state::Paths,
    cfg: Config,
}

fn env(fake_env: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let p = swarp::state::paths(&repo(tmp.path())).unwrap();
    let mut cfg: Config = toml::from_str(swarp::config::DEFAULTS).unwrap();
    cfg.models = vec![ModelCfg {
        id: "fake".into(),
        provider: Provider::Fake,
        model: "m".into(),
        pool: "fp".into(),
    }];
    cfg.fake_command = Some(format!("{fake_env} sh '{SCRIPT}'"));
    Env { _tmp: tmp, p, cfg }
}

fn call(e: &Env, prompt: &str, resume: Option<&str>) -> worker::Outcome {
    worker::call(
        &e.cfg,
        &e.p,
        0,
        Effort::High,
        prompt,
        resume,
        false,
        e.cfg.worker_timeout_s,
    )
}

#[test]
fn a_call_runs_in_the_repository_and_is_recorded() {
    let e = env("");
    let o = call(&e, "PROMPT TEXT", None);
    assert!(o.failed.is_none(), "{:?}", o.failed);
    assert_eq!(o.parsed.answer.as_deref(), Some("done: PROMPT TEXT"));
    assert!(o.kept.is_none());
    assert_eq!(
        std::fs::read_to_string(e.p.repo.join("seen.txt")).unwrap(),
        "m\nPROMPT TEXT\n"
    );
    let l = worker::ledger_rows(&e.p);
    assert_eq!(l.len(), 1);
    for k in [
        "ts",
        "provider",
        "model_id",
        "effort",
        "session",
        "input_tokens",
        "output_tokens",
        "cache_read_tokens",
        "cost_usd",
        "seconds",
        "limit_hit",
        "failed",
    ] {
        assert!(l[0].get(k).is_some(), "ledger lacks {k}");
    }
    assert_eq!(l[0]["provider"], "fake");
    assert_eq!(
        (l[0]["input_tokens"].as_u64(), l[0]["failed"].is_null()),
        (Some(10), true)
    );
    assert!(
        common::git(&e.p.repo, &["status", "--porcelain"])
            .lines()
            .all(|l| !l.contains(".swarp"))
    );
}

#[test]
fn failures_are_reported() {
    let mut e = env("FAKE_SLEEP=5");
    e.cfg.worker_timeout_s = 1;
    let t0 = Instant::now();
    let o = call(&e, "p", None);
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    assert_eq!(o.failed.as_deref(), Some("timeout after 1 s"));
    assert_eq!(worker::ledger_rows(&e.p)[0]["failed"], "timeout after 1 s");

    let o = call(&env("FAKE_GARBAGE=1"), "p", None);
    assert!(o.failed.is_some() && o.parsed.answer.is_none() && !o.parsed.limit_hit);

    let o = call(&env("FAKE_LIMIT=1"), "p", None);
    assert!(o.parsed.limit_hit && o.failed.is_some());
}

#[test]
fn a_resumed_call_is_recorded_as_what_it_added() {
    let mut e = env("");
    call(&e, "p", None);
    e.cfg.fake_command = Some(format!("FAKE_IN=25 sh '{SCRIPT}'"));
    call(&e, "more", Some("fake-1"));
    let l = worker::ledger_rows(&e.p);
    assert_eq!(
        (l[0]["input_tokens"].as_u64(), l[1]["input_tokens"].as_u64()),
        (Some(10), Some(15))
    );
    assert_eq!(l[1]["output_tokens"], 0);
}

#[test]
fn agy_setup_names_the_guard_and_stays_out_of_git() {
    let e = env("");
    worker::setup_agy(&e.p.repo, Path::new("/custom/bin/hook")).unwrap();
    let worker_md = std::fs::read_to_string(e.p.repo.join(".agents/agents/worker.md")).unwrap();
    assert!(worker_md.contains("finish") && worker_md.contains("run_command"));
    let hooks = std::fs::read_to_string(e.p.repo.join(".agents/hooks.json")).unwrap();
    assert!(
        hooks.contains("'/custom/bin/hook' guard --format agy"),
        "{hooks}"
    );
    assert_eq!(common::git(&e.p.repo, &["status", "--porcelain"]), "");
    // Concurrent setup_agy calls from parallel threads inside `swarp run` must never race on temp files.
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| worker::setup_agy(&e.p.repo, Path::new("/custom/bin/hook")).unwrap());
        }
    });
}

/// Runs swarp in a repository with the user configuration `config` and `bin` first on PATH.
fn swarp(tmp: &Path, config: &str, args: &[&str], envs: &[(&str, &str)]) -> Output {
    swarp_cmd(tmp, config, args, envs).output().unwrap()
}

fn swarp_cmd(tmp: &Path, config: &str, args: &[&str], envs: &[(&str, &str)]) -> Command {
    let xdg = tmp.join("xdg");
    std::fs::create_dir_all(xdg.join("swarp")).unwrap();
    // Only the configured fake models: the real agy must never be discovered or called.
    std::fs::write(
        xdg.join("swarp/config.toml"),
        format!("agy_discover = false\n{config}"),
    )
    .unwrap();
    let r = tmp.join("a & b/repo");
    if !r.exists() {
        repo(tmp);
    }
    let path = format!(
        "{}:{}",
        tmp.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut c = Command::new(bin());
    c.current_dir(&r)
        .args(args)
        .env("HOME", tmp.join("home"))
        .env("XDG_CONFIG_HOME", &xdg)
        .env("XDG_CACHE_HOME", tmp.join("cache"))
        .env("SWARP_MITM_DIR", mitm_dir())
        .env("PATH", path)
        .envs(envs.iter().copied());
    c
}

fn mitm_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/share/swarp/mitm")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn work_prints_the_answer_and_falls_back_when_a_quota_runs_out() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = format!(
        "fake_command = \"sh '{SCRIPT}'\"\n{}{}",
        fake_model("one"),
        fake_model("two")
    );
    let o = swarp(
        tmp.path(),
        &cfg,
        &["work", "--effort", "medium", "hello"],
        &[],
    );
    assert!(o.status.success(), "{}", text(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.starts_with("done: hello\n"), "{out}");
    assert!(
        out.contains("[one · session deleted · 10 in · 5 out · 2 cache"),
        "{out}"
    );

    let limited = format!(
        "fake_command = \"[ $SWARP_MODEL = m-high ] && FAKE_LIMIT=1; FAKE_LIMIT=$FAKE_LIMIT sh '{SCRIPT}'\"\n{}",
        fake_model("one")
    );
    let cfg =
        limited.replace("m-{effort}", "m-high") + &fake_model("two").replace("m-{effort}", "m-low");
    let o = swarp(tmp.path(), &cfg, &["work", "again"], &[]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("one is out of quota") && text(&o).contains("[two · "),
        "{}",
        text(&o)
    );

    let o = swarp(tmp.path(), &cfg, &["usage"], &[]);
    let usage = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        usage.starts_with("total  3 calls (1 failed)")
            && usage
                .lines()
                .next()
                .unwrap()
                .ends_with("  0 sessions  $0.00"),
        "{usage}"
    );
    assert!(
        usage.contains("\none  2 calls (1 failed)") && usage.contains("\ntwo  1 calls (0 failed)"),
        "{usage}"
    );
    assert_eq!(
        swarp(tmp.path(), &cfg, &["work", "--model", "nope", "x"], &[])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn work_refuses_to_resume_a_conversation_past_the_reread_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = format!("fake_command = \"sh '{SCRIPT}'\"\n{}", fake_model("one"));
    let dir = tmp.path().join("a & b/repo/.swarp");
    repo(tmp.path());
    std::fs::create_dir_all(&dir).unwrap();
    let row =
        |n: u64| format!("{{\"session\":\"s\",\"model_id\":\"one\",\"cache_read_tokens\":{n}}}\n");
    std::fs::write(dir.join("ledger.jsonl"), row(3_000_000)).unwrap();
    assert!(
        swarp(tmp.path(), &cfg, &["work", "--resume", "s", "more"], &[])
            .status
            .success()
    );
    let lower = format!("resume_max_reread = 3_000_000\n{cfg}");
    assert_eq!(
        swarp(tmp.path(), &lower, &["work", "--resume", "s", "more"], &[])
            .status
            .code(),
        Some(2),
        "the configuration sets the limit"
    );
    std::fs::write(dir.join("ledger.jsonl"), row(3_000_000) + &row(1_000_000)).unwrap();
    let o = swarp(tmp.path(), &cfg, &["work", "--resume", "s", "more"], &[]);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(
        text(&o).contains("re-read 4000000 tokens, past the limit of 4000000 (resume_max_reread)"),
        "{}",
        text(&o)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("ledger.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2,
        "no worker started"
    );
}

fn session_files(sd: &Path, id: &str) -> [PathBuf; 3] {
    [
        sd.join("brain").join(id),
        sd.join("conversations").join(format!("{id}.db")),
        sd.join("presence").join(format!("{id}.lock")),
    ]
}

/// A fake `agy` that saves a conversation `$ID` under the default state directory, logs a worker's start and end
/// in `$HOME/runs` around `$SLEEP` seconds, and reports `$STATUS`.
fn fake_agy(tmp: &Path) {
    let bin = tmp.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = r#"#!/bin/sh
sd="$HOME/.gemini/antigravity-cli"
mkdir -p "$sd/brain/$ID" "$sd/conversations" "$sd/presence"
touch "$sd/conversations/$ID.db" "$sd/presence/$ID.lock"
if [ "$1" = -p ] && [ "$2" != /usage ]; then echo start >>"$HOME/runs"; sleep "${SLEEP:-0}"; echo end >>"$HOME/runs"; fi
printf '{"conversation_id":"%s","status":"%s","response":"r","usage":{"input_tokens":1,"output_tokens":1}}\n' "$ID" "$STATUS"
"#;
    std::fs::write(bin.join("agy"), script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("agy"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn agy_conversations_are_deleted_unless_kept_until_forgotten() {
    let tmp = tempfile::tempdir().unwrap();
    fake_agy(tmp.path());
    let sd = tmp.path().join("home/.gemini/antigravity-cli");
    let cfg = "env_allow = [\"PATH\", \"HOME\", \"ID\", \"STATUS\"]\n[[models]]\nid = \"a\"\nprovider = \"agy\"\nmodel = \"m\"\npool = \"p\"\n";
    let run = |id: &str, status: &str, args: &[&str]| {
        swarp(tmp.path(), cfg, args, &[("ID", id), ("STATUS", status)])
    };
    let done = "11111111-2222-4333-8444-555555555555";
    let o = run(done, "SUCCESS", &["work", "--model", "a", "p"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(session_files(&sd, done).iter().all(|f| !f.exists()));

    let failed = "22222222-2222-4333-8444-555555555555";
    let o = run(failed, "ERROR", &["work", "--model", "a", "--keep", "p"]);
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(session_files(&sd, failed).iter().all(|f| !f.exists()));

    let kept = "33333333-2222-4333-8444-555555555555";
    let o = run(kept, "SUCCESS", &["work", "--model", "a", "--keep", "p"]);
    assert!(
        String::from_utf8_lossy(&o.stdout).contains(&format!("session {kept} kept")),
        "{}",
        text(&o)
    );
    assert!(session_files(&sd, kept).iter().all(|f| f.exists()));
    assert!(
        run(kept, "SUCCESS", &["work", "--resume", kept, "more"])
            .status
            .success()
    );
    assert!(
        session_files(&sd, kept).iter().all(|f| f.exists()),
        "a resumed conversation stays kept"
    );
    std::fs::write(sd.join("other.txt"), "x").unwrap();
    assert!(run(kept, "SUCCESS", &["forget", "all"]).status.success());
    assert!(session_files(&sd, kept).iter().all(|f| !f.exists()));
    assert!(sd.join("other.txt").exists());

    let o = run("not-a-uuid", "ERROR", &["work", "--model", "a", "p"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(
        session_files(&sd, "not-a-uuid").iter().all(|f| f.exists()),
        "only conversation ids are deleted"
    );
}

#[test]
fn at_most_two_agy_workers_run_at_once_and_a_third_waits() {
    let tmp = tempfile::tempdir().unwrap();
    fake_agy(tmp.path());
    repo(tmp.path());
    let cfg = "env_allow = [\"PATH\", \"HOME\", \"ID\", \"STATUS\", \"SLEEP\"]\n[[models]]\nid = \"a\"\nprovider = \"agy\"\nmodel = \"m\"\npool = \"p\"\n";
    let kids = ["1", "2", "3"].map(|n| {
        let id = format!("{n}{n}{n}{n}{n}{n}{n}{n}-2222-4333-8444-555555555555");
        let envs = [("ID", id.as_str()), ("STATUS", "SUCCESS"), ("SLEEP", "2")];
        let mut cmd = swarp_cmd(tmp.path(), cfg, &["work", "--model", "a", "p"], &envs);
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let outs = kids.map(|k| k.wait_with_output().unwrap());
    assert!(
        outs.iter().all(|o| o.status.success()),
        "{:?}",
        outs.each_ref().map(text)
    );
    assert!(
        outs.iter()
            .any(|o| text(o).contains("waiting for one to end"))
    );
    let runs = std::fs::read_to_string(tmp.path().join("home/runs")).unwrap();
    let mut at_once = 0;
    let most = runs
        .lines()
        .map(|l| {
            at_once += if l == "start" { 1 } else { -1 };
            at_once
        })
        .max();
    assert_eq!((most, runs.lines().count()), (Some(2), 6), "{runs}");
}

#[test]
fn codex_workers_answer_from_their_events_and_refuse_to_keep_a_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let events = include_str!("fixtures/codex_result.jsonl");
    std::fs::write(
        bin.join("codex"),
        format!("#!/bin/sh\ncat <<'EOF'\n{events}EOF\n"),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("codex"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    let cfg = "[[models]]\nid = \"c\"\nprovider = \"codex\"\nmodel = \"m\"\npool = \"codex\"\n";
    let o = swarp(tmp.path(), cfg, &["work", "--model", "c", "p"], &[]);
    assert!(
        o.status.success() && text(&o).contains("done: tests pass"),
        "{}",
        text(&o)
    );
    let o = swarp(
        tmp.path(),
        cfg,
        &["work", "--model", "c", "--keep", "p"],
        &[],
    );
    assert_eq!(o.status.code(), Some(1), "{}", text(&o));
    assert!(text(&o).contains("keep no conversation"), "{}", text(&o));
}

#[test]
fn work_agent_claims_lands_and_rolls_back_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_ok = format!(
        "fake_command = \"echo ok > a.txt && sh '{SCRIPT}'\"\n{}",
        fake_model("one")
    );
    // Initialize board in the test repo.
    let o = swarp(tmp.path(), &cfg_ok, &["start"], &[]);
    assert!(o.status.success(), "{}", text(&o));
    let mut plan_cmd = swarp_cmd(tmp.path(), &cfg_ok, &["plan"], &[]);
    plan_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = plan_cmd.spawn().unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"PIECE first\nfiles: a.txt\nfor: agy1\nlines: 10\ncheck: grep -q ok a.txt\nWrite ok.\n\
              PIECE second\nfiles: b.txt\nfor: agy1\nlines: 10\ncheck: grep -q must_match b.txt\nWrite must_match.\n",
        )
        .unwrap();
    let po = child.wait_with_output().unwrap();
    assert!(po.status.success(), "{}", text(&po));

    // Pre-populate b.txt so we verify rollback restores original content when `second` fails check.
    let r = tmp.path().join("a & b/repo");
    std::fs::write(r.join("b.txt"), "before\n").unwrap();

    // Fake command verifies SWARP_ALLOWED_FILES, writes `a.txt` cleanly (landing `first`),
    // then writes invalid content to `b.txt` (`second` fails check and rolls back).
    let script = tmp.path().join("fake_board.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\ncat > /dev/null\nif [ \"$SWARP_ALLOWED_FILES\" = \"a.txt\" ]; then\n  echo ok > a.txt\nelse\n  echo wrong > b.txt\nfi\necho '{\"conversation_id\":\"fake-1\",\"status\":\"SUCCESS\",\"response\":\"wrote file\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"cache_read_tokens\":2}}'\n",
    )
    .unwrap();
    let cfg = format!(
        "fake_command = \"sh '{}'\"\n{}",
        script.display(),
        fake_model("one")
    );
    let o = swarp(
        tmp.path(),
        &cfg,
        &[
            "work", "--agent", "agy1", "--model", "one", "--effort", "medium",
        ],
        &[],
    );
    let out = text(&o);
    assert_eq!(o.status.code(), Some(1), "{out}");
    assert!(out.contains("landed first by agy1"), "{out}");
    assert!(
        out.contains("failed second by agy1") && out.contains("reverted piece files"),
        "{out}"
    );
    // `first` landed cleanly; `second` rolled back `b.txt` to "before\n" and is now claimable by `coord`.
    assert_eq!(std::fs::read_to_string(r.join("a.txt")).unwrap(), "ok\n");
    assert_eq!(
        std::fs::read_to_string(r.join("b.txt")).unwrap(),
        "before\n"
    );
    let next_out = swarp(tmp.path(), &cfg, &["next", "coord"], &[]);
    assert!(
        next_out.status.success() && text(&next_out).contains("Your piece: second"),
        "{}",
        text(&next_out)
    );
}

#[test]
fn run_drains_board_in_parallel_and_prints_compact_landed_summary() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("fake_run.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\ncat > /dev/null\necho done > \"$SWARP_ALLOWED_FILES\"\necho '{\"conversation_id\":\"fake-1\",\"status\":\"SUCCESS\",\"response\":\"landed ok\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"cache_read_tokens\":2}}'\n",
    )
    .unwrap();
    let cfg = format!(
        "fake_command = \"sh '{}'\"\n{}",
        script.display(),
        fake_model("one")
    );
    assert!(swarp(tmp.path(), &cfg, &["start"], &[]).status.success());
    let mut plan_cmd = swarp_cmd(tmp.path(), &cfg, &["plan"], &[]);
    plan_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = plan_cmd.spawn().unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"PIECE p1\nfiles: f1.txt\nlines: 5\ncheck: grep -q done f1.txt\nWrite f1.\n\
              PIECE p2\nfiles: f2.txt\nlines: 5\ncheck: grep -q done f2.txt\nWrite f2.\n",
        )
        .unwrap();
    assert!(child.wait_with_output().unwrap().status.success());

    let o = swarp(
        tmp.path(),
        &cfg,
        &[
            "run",
            "--workers",
            "2",
            "--model",
            "one",
            "--effort",
            "medium",
        ],
        &[],
    );
    let out = text(&o);
    assert!(o.status.success(), "{out}");
    assert!(
        out.contains("f1.txt (+1 -0, 1 lines)")
            && out.contains("f2.txt (+1 -0, 1 lines)")
            && out.contains("2 of 2 pieces landed")
            && !out.contains("diff --git"),
        "swarp run must drain both pieces and emit compact landed summary: {out}"
    );
}
