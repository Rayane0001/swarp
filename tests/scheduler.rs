mod common;
use common::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

struct Env {
    tmp: tempfile::TempDir,
    repo: PathBuf,
}

fn task(id: &str, deps: &[&str]) -> serde_json::Value {
    let mut t = task_json(id, deps);
    t["tests"] = serde_json::json!([format!("tests/{id}.sh")]);
    t["verify"] = serde_json::json!([format!("sh tests/{id}.sh")]);
    t
}

fn setup(flags: &str, extra_cfg: &str, tasks: Vec<serde_json::Value>) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let repo = repo(tmp.path());
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake_sched.sh");
    let cfg_dir = tmp.path().join("xdg-config/relay");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "fake_command = \"{flags} sh '{}'\"\n{extra_cfg}\n\
             [[models]]\nid = \"a\"\nprovider = \"fake\"\nmodel = \"m1\"\ntier = 2\nfamily = \"f\"\npool = \"p1\"\n\
             [[models]]\nid = \"b\"\nprovider = \"fake\"\nmodel = \"m2\"\ntier = 1\nfamily = \"g\"\npool = \"p2\"\n",
            script.display()
        ),
    )
    .unwrap();
    let e = Env { tmp, repo };
    let file = e.tmp.path().join("plan.json");
    std::fs::write(&file, plan_json(tasks).to_string()).unwrap();
    let o = e.relay(&["plan", "import", file.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    e
}

impl Env {
    fn relay(&self, args: &[&str]) -> Output {
        self.relay_in(&self.repo, args)
    }
    fn relay_in(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new(bin())
            .current_dir(dir)
            .args(args)
            .env("XDG_CONFIG_HOME", self.tmp.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", self.tmp.path().join("xdg-cache"))
            .output()
            .unwrap()
    }
    fn plan(&self) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(self.repo.join(".relay/plan.json")).unwrap()).unwrap()
    }
    fn status(&self, i: usize) -> String {
        self.plan()["tasks"][i]["rt"]["status"].as_str().unwrap().to_string()
    }
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[test]
fn two_tasks_parallel_merge() {
    let e = setup("", "", vec![task("T1", &[]), task("T2", &[]), task("T3", &["T1", "T2"])]);
    let o = e.relay(&["run", "--parallel", "2"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    for i in 0..3 {
        assert_eq!(e.status(i), "merged");
    }
    let integ = e.repo.parent().unwrap().join(".worktrees/repo/_integration");
    for t in ["T1", "T2", "T3"] {
        assert!(integ.join(format!("done-{t}.txt")).exists(), "{t}");
    }
    assert!(!e.repo.join("done-T1.txt").exists());
    let runs = std::fs::read_to_string(e.repo.join(".relay/runs.jsonl")).unwrap();
    let lines: Vec<serde_json::Value> = runs.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["event"], "start");
    assert_eq!(lines[1]["event"], "end");
    assert_eq!(lines[1]["merged"], 3);
    assert_eq!(lines[1]["host"], "claude");
}

#[test]
fn blocked_exit_3() {
    let e = setup("FAKE_NEVER=1", "max_attempts = 1", vec![task("T1", &[]), task("T2", &["T1"])]);
    let o = e.relay(&["run"]);
    assert_eq!(o.status.code(), Some(3), "{}", err(&o));
    assert_eq!(e.status(0), "blocked");
    assert_eq!(e.status(1), "todo");
    assert!(e.repo.join(".relay/escalations/T1.md").exists());
}

#[test]
fn second_run_refused() {
    let e = setup("", "", vec![task("T1", &[])]);
    let p = relay::state::paths(&e.repo).unwrap();
    let _lock = relay::state::lock(&p).unwrap();
    let o = e.relay(&["run"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("another relay run is active"), "{}", err(&o));
    assert_eq!(e.status(0), "todo");
}

#[test]
fn usage_errors_exit_2() {
    let e = setup("", "", vec![task("T1", &[])]);
    let o = e.relay_in(e.tmp.path(), &["run"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("not a git repository"));
    std::fs::write(e.repo.join("README"), "dirty\n").unwrap();
    let o = e.relay(&["run"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("commit or stash your changes first"), "{}", err(&o));
    assert_eq!(err(&o).trim().lines().count(), 1);
}

#[test]
fn waits_then_resumes() {
    let e = setup("", "", vec![task("T1", &[])]);
    let p = relay::state::paths(&e.repo).unwrap();
    let now = relay::state::now();
    relay::quota::pause(&p, "p1", now + 2).unwrap();
    relay::quota::pause(&p, "p2", now + 2).unwrap();
    let t0 = Instant::now();
    let o = e.relay(&["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(t0.elapsed() >= Duration::from_secs(1));
    assert!(t0.elapsed() < Duration::from_secs(30));
    assert_eq!(e.status(0), "merged");
}

#[test]
fn approve_unblocks() {
    let e = setup("FAKE_NEVER=1", "max_attempts = 1", vec![task("T1", &[]), task("T2", &[])]);
    assert_eq!(e.relay(&["run"]).status.code(), Some(3));
    let o = e.relay(&["approve", "T1"]);
    assert!(o.status.success(), "{}", err(&o));
    let rt = &e.plan()["tasks"][0]["rt"];
    assert_eq!(rt["status"], "todo");
    assert_eq!(rt["attempts"], 0);
    assert_eq!(rt["arbiter_used"], false);
    let mut plan = e.plan();
    plan["tasks"][1]["rt"]["status"] = "needs_approval".into();
    std::fs::write(e.repo.join(".relay/plan.json"), plan.to_string()).unwrap();
    assert!(e.relay(&["approve", "T2"]).status.success());
    assert_eq!(e.plan()["tasks"][1]["rt"]["approved"], true);
    assert!(e.relay(&["skip", "T1"]).status.success());
    assert_eq!(e.status(0), "skipped");
    let o = e.relay(&["approve", "T9"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn next_reports_step() {
    let e = setup("", "", vec![task("T1", &[]), task("T2", &["T1"])]);
    let o = e.relay(&["next"]);
    assert!(o.status.success(), "{}", err(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v, serde_json::json!({"task": "T1", "step": "write_tests"}));
    assert_eq!(e.relay(&["run"]).status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&e.relay(&["next"]).stdout).unwrap();
    assert_eq!(v, serde_json::json!({"step": "done"}));
}

#[test]
fn implementer_retry_resumes_agy_conversation_only() {
    for (prov, bin_name, bad_flag) in [
        ("claude", "claude", "--resume"),
        ("agy", "agy", "--conversation"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let cfg_dir = tmp.path().join("xdg-config/relay");
        let cache_dir = tmp.path().join("xdg-cache/relay");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();

        if prov == "agy" {
            std::fs::write(
                cache_dir.join("agy-usage.json"),
                include_str!("fixtures/agy_usage.json"),
            )
            .unwrap();
        }
        std::fs::write(
            cfg_dir.join("config.toml"),
            format!(
                "max_attempts = 2\n\
                 [[models]]\nid = \"m\"\nprovider = \"{prov}\"\nmodel = \"m\"\ntier = 2\nfamily = \"f\"\npool = \"Gemini Models\"\n"
            ),
        )
        .unwrap();

        let impl_count = tmp.path().join("impl_count");
        let script = if prov == "claude" {
            format!(
                r#"#!/bin/sh
for a in "$@"; do
  if [ "$a" = "{bad_flag}" ]; then
    printf '{{"type":"result","is_error":true,"result":"No conversation found"}}\n'
    exit 1
  fi
done
case "$*" in
  *Edit,Write,Bash*)
    if [ ! -f "{ic}" ]; then
      touch "{ic}"
    else
      echo ok > done.txt
    fi
    printf '{{"type":"result","is_error":false,"session_id":"s-impl-1","structured_output":{{"status":"done","summary":"ok","files_changed":[]}},"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":0}}}}\n'
    ;;
  *)
    printf '{{"type":"result","is_error":false,"session_id":"s-rev","structured_output":{{"verdict":"approve","issues":[],"summary":"ok"}},"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":0}}}}\n'
    ;;
esac
"#,
                ic = impl_count.display()
            )
        } else {
            format!(
                r#"#!/bin/sh
resumed=no
for a in "$@"; do [ "$a" = "{bad_flag}" ] && resumed=yes; done
case "$*" in
  *"--agent reader"*)
    printf '{{"conversation_id":"00000000-0000-4000-8000-000000000002","status":"SUCCESS","structured_output":{{"verdict":"approve","issues":[],"summary":"ok"}},"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_tokens":0}}}}\n'
    ;;
  *)
    if [ ! -f "{ic}" ]; then
      touch "{ic}"
    elif [ "$resumed" = yes ]; then
      echo ok > done.txt
    fi
    printf '{{"conversation_id":"00000000-0000-4000-8000-000000000001","status":"SUCCESS","structured_output":{{"status":"done","summary":"ok","files_changed":[]}},"usage":{{"input_tokens":1,"output_tokens":1,"cache_read_tokens":0}}}}\n'
    ;;
esac
"#,
                ic = impl_count.display()
            )
        };
        let cli_bin = bin_dir.join(bin_name);
        std::fs::write(&cli_bin, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cli_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let r = repo(tmp.path());
        let mut t = task_json("T1", &[]);
        t["kind"] = serde_json::json!("mechanical");
        t["tests"] = serde_json::json!([]);
        let file = tmp.path().join("plan.json");
        std::fs::write(&file, plan_json(vec![t]).to_string()).unwrap();

        let path_env = format!("{}:{}", bin_dir.display(), std::env::var("PATH").unwrap_or_default());
        let imp = Command::new(bin())
            .current_dir(&r)
            .args(["plan", "import", file.to_str().unwrap()])
            .env("HOME", &home)
            .env("RELAY_MITM_DIR", mitm_dir())
            .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
            .output()
            .unwrap();
        assert!(imp.status.success(), "{}", err(&imp));

        let run = Command::new(bin())
            .current_dir(&r)
            .args(["run", "--host", prov])
            .env("HOME", &home)
            .env("RELAY_MITM_DIR", mitm_dir())
            .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
            .env("PATH", path_env)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(0), "{prov}: {}", err(&run));
    }
}

#[test]
fn missing_cli_and_logged_out_cli_rerouted() {
    let make_exec = |path: &Path, body: &str| {
        std::fs::write(path, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    };

    let claude_script = r#"#!/bin/sh
case "$*" in
  *Edit,Write,Bash*)
    echo ok > done.txt
    printf '{"type":"result","is_error":false,"session_id":"s1","structured_output":{"status":"done","summary":"ok","files_changed":[]},"usage":{"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":0}}\n'
    ;;
  *)
    printf '{"type":"result","is_error":false,"session_id":"s2","structured_output":{"verdict":"approve","issues":[],"summary":"ok"},"usage":{"input_tokens":1,"output_tokens":1,"cache_read_input_tokens":0}}\n'
    ;;
esac
"#;

    // Subcase A: agy missing from PATH, claude available.
    {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let cfg_dir = tmp.path().join("xdg-config/relay");
        let cache_dir = tmp.path().join("xdg-cache/relay");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        make_exec(&bin_dir.join("claude"), claude_script);

        let r = repo(tmp.path());
        let mut t = task_json("T1", &[]);
        t["kind"] = serde_json::json!("mechanical");
        t["tests"] = serde_json::json!([]);
        let file = tmp.path().join("plan.json");
        std::fs::write(&file, plan_json(vec![t]).to_string()).unwrap();

        let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
        assert!(
            Command::new(bin())
                .current_dir(&r)
                .args(["plan", "import", file.to_str().unwrap()])
                .env("HOME", &home)
                .env("RELAY_MITM_DIR", mitm_dir())
                .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
                .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
                .output()
                .unwrap()
                .status
                .success()
        );
        let run = Command::new(bin())
            .current_dir(&r)
            .args(["run", "--host", "claude"])
            .env("HOME", &home)
            .env("RELAY_MITM_DIR", mitm_dir())
            .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
            .env("PATH", &path_env)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(0), "missing agy: {}", err(&run));
    }

    // Subcase B: agy on PATH but logged out -> paused and rerouted to claude without burning attempts.
    {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let cfg_dir = tmp.path().join("xdg-config/relay");
        let cache_dir = tmp.path().join("xdg-cache/relay");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cache_dir.join("agy-usage.json"), include_str!("fixtures/agy_usage.json")).unwrap();
        make_exec(&bin_dir.join("claude"), claude_script);
        make_exec(
            &bin_dir.join("agy"),
            "#!/bin/sh\nprintf '{\"status\":\"ERROR\",\"response\":\"Not logged in · Please run /login\"}\\n'\nexit 1\n",
        );

        let r = repo(tmp.path());
        let mut t = task_json("T1", &[]);
        t["kind"] = serde_json::json!("mechanical");
        t["tests"] = serde_json::json!([]);
        let file = tmp.path().join("plan.json");
        std::fs::write(&file, plan_json(vec![t]).to_string()).unwrap();

        let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
        assert!(
            Command::new(bin())
                .current_dir(&r)
                .args(["plan", "import", file.to_str().unwrap()])
                .env("HOME", &home)
                .env("RELAY_MITM_DIR", mitm_dir())
                .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
                .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
                .output()
                .unwrap()
                .status
                .success()
        );
        let run = Command::new(bin())
            .current_dir(&r)
            .args(["run", "--host", "claude"])
            .env("HOME", &home)
            .env("RELAY_MITM_DIR", mitm_dir())
            .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
            .env("PATH", &path_env)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(0), "logged out agy: {}", err(&run));
        let p: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(r.join(".relay/plan.json")).unwrap()).unwrap();
        assert_eq!(p["tasks"][0]["rt"]["attempts"], 0);
    }

    // Subcase C: exhausted quota window resets -> relay run wakes and completes instead of looping 60s.
    {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let bin_dir = tmp.path().join("bin");
        let cfg_dir = tmp.path().join("xdg-config/relay");
        let cache_dir = tmp.path().join("xdg-cache/relay");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(
            cfg_dir.join("config.toml"),
            "[[models]]\nid = \"c\"\nprovider = \"claude\"\nmodel = \"sonnet\"\ntier = 2\nfamily = \"claude\"\npool = \"claude\"\n",
        )
        .unwrap();
        let now = relay::state::now();
        std::fs::write(
            cache_dir.join("claude-usage.json"),
            serde_json::json!({
                "at": now,
                "rate_limits": {
                    "five_hour": {"used_percentage": 100, "resets_at": now + 2},
                    "seven_day": {"used_percentage": 10, "resets_at": now + 3600}
                }
            })
            .to_string(),
        )
        .unwrap();
        make_exec(&bin_dir.join("claude"), claude_script);

        let r = repo(tmp.path());
        let mut t = task_json("T1", &[]);
        t["kind"] = serde_json::json!("mechanical");
        t["tests"] = serde_json::json!([]);
        let file = tmp.path().join("plan.json");
        std::fs::write(&file, plan_json(vec![t]).to_string()).unwrap();

        let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
        assert!(
            Command::new(bin())
                .current_dir(&r)
                .args(["plan", "import", file.to_str().unwrap()])
                .env("HOME", &home)
                .env("RELAY_MITM_DIR", mitm_dir())
                .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
                .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
                .output()
                .unwrap()
                .status
                .success()
        );
        let t0 = Instant::now();
        let run = Command::new(bin())
            .current_dir(&r)
            .args(["run", "--host", "claude"])
            .env("HOME", &home)
            .env("RELAY_MITM_DIR", mitm_dir())
            .env("XDG_CONFIG_HOME", tmp.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", tmp.path().join("xdg-cache"))
            .env("PATH", &path_env)
            .output()
            .unwrap();
        assert_eq!(run.status.code(), Some(0), "reset unblocks: {}", err(&run));
        assert!(t0.elapsed() < Duration::from_secs(20), "{:?}", t0.elapsed());
    }
}

fn mitm_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/share/relay/mitm")
}

fn import_slug(e: &Env, slug: &str, tasks: Vec<serde_json::Value>) -> Output {
    let file = e.tmp.path().join(format!("{slug}.json"));
    std::fs::write(&file, serde_json::json!({ "slug": slug, "tasks": tasks }).to_string()).unwrap();
    e.relay(&["plan", "import", file.to_str().unwrap()])
}

#[test]
fn milestones_land_then_next_plan_builds_on_them() {
    let e = setup("", "", vec![task("T1", &[])]);
    let o = e.relay(&["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));

    let refused = import_slug(&e, "second", vec![task("T2", &[])]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(err(&refused).contains("relay land"), "{}", err(&refused));

    let o = e.relay(&["land"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(e.repo.join("done-T1.txt").exists(), "first milestone not on main");
    assert_eq!(git(&e.repo, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert!(!e.repo.join(".relay/plan.json").exists());
    assert!(std::fs::read_dir(e.repo.join(".relay/plans")).unwrap().count() >= 1);
    let wt_root = e.repo.parent().unwrap().join(".worktrees/repo");
    assert!(!wt_root.join("_integration").exists() && !wt_root.join("T1").exists());
    assert_eq!(git(&e.repo, &["branch", "--list", "integration/*", "task/*"]), "");

    let o = import_slug(&e, "second", vec![task("T2", &[])]);
    assert!(o.status.success(), "{}", err(&o));
    let o = e.relay(&["run"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    let o = e.relay(&["land"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(e.repo.join("done-T1.txt").exists() && e.repo.join("done-T2.txt").exists());
}

#[test]
fn land_refuses_unfinished_plan_and_dirty_checkout() {
    let e = setup("FAKE_NEVER=1", "max_attempts = 1", vec![task("T1", &[])]);
    assert_eq!(e.relay(&["run"]).status.code(), Some(3));
    let o = e.relay(&["land"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("T1"), "{}", err(&o));

    assert!(e.relay(&["skip", "T1"]).status.success());
    std::fs::write(e.repo.join("README"), "changed\n").unwrap();
    let o = e.relay(&["land"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("commit or stash"), "{}", err(&o));
    assert!(e.repo.join(".relay/plan.json").exists());

    git(&e.repo, &["checkout", "README"]);
    let o = e.relay(&["land"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(!e.repo.join("done-T1.txt").exists());
}

#[test]
fn wait_reports_finished_attention_or_timeout() {
    let e = setup("", "", vec![task("T1", &[])]);
    let o = e.relay(&["wait", "--max", "1"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("0/1 merged"));

    let p = relay::state::paths(&e.repo).unwrap();
    let lock = relay::state::lock(&p).unwrap();
    let o = e.relay(&["wait", "--max", "1"]);
    assert_eq!(o.status.code(), Some(4), "{}", err(&o));
    drop(lock);
}

#[test]
fn approve_during_run_is_applied_by_the_run() {
    let e = setup("FAKE_NEVER=1", "max_attempts = 1", vec![task("T1", &[]), task("T2", &[])]);
    let repo = e.repo.clone();
    let tmp = e.tmp.path().to_path_buf();
    let mut run = Command::new(bin())
        .current_dir(&repo)
        .args(["run"])
        .env("XDG_CONFIG_HOME", tmp.join("xdg-config"))
        .env("XDG_CACHE_HOME", tmp.join("xdg-cache"))
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    while e.status(0) != "blocked" && t0.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(200));
    }
    let o = e.relay(&["approve", "T1"]);
    assert!(o.status.success(), "{}", err(&o));
    let t0 = Instant::now();
    while !repo.join(".relay/escalations").exists() || t0.elapsed() < Duration::from_secs(3) {
        if t0.elapsed() > Duration::from_secs(20) { break; }
        std::thread::sleep(Duration::from_millis(200));
    }
    let journal = std::fs::read_to_string(repo.join(".relay/journal.md")).unwrap();
    assert!(journal.contains("| T1 | approve | ok"), "{journal}");
    let _ = run.wait();
}

#[test]
fn land_on_a_moved_branch_keeps_the_work_aside_and_frees_the_next_plan() {
    let e = setup("", "", vec![task("T1", &[])]);
    assert_eq!(e.relay(&["run"]).status.code(), Some(0));
    std::fs::write(e.repo.join("done-T1.txt"), "owner\n").unwrap();
    git(&e.repo, &["add", "."]);
    git(&e.repo, &["commit", "-qm", "owner work"]);
    let o = e.relay(&["land"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("integration/demo"));
    assert_eq!(std::fs::read_to_string(e.repo.join("done-T1.txt")).unwrap(), "owner\n");
    assert_eq!(git(&e.repo, &["branch", "--list", "integration/*"]).trim(), "integration/demo");
    assert!(import_slug(&e, "second", vec![task("T2", &[])]).status.success());
}
