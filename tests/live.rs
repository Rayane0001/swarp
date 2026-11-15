mod common;

use common::{bin, repo, task_json};
use relay::config::Config;
use relay::plan::Task;
use relay::prompts;
use relay::provider::{self, CallSpec, Effort};
use relay::quota;
use relay::router::Role;
use relay::worker;
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn defaults_cfg() -> Config {
    toml::from_str(relay::config::DEFAULTS).expect("defaults parse")
}

fn model_idx(cfg: &Config, id: &str) -> usize {
    cfg.models
        .iter()
        .position(|m| m.id == id)
        .unwrap_or_else(|| panic!("model {id} not found in defaults"))
}

fn dummy_task(id: &str) -> Task {
    serde_json::from_value(task_json(id, &[])).expect("valid task json")
}

fn agy_session_paths(state_dir: &Path, id: &str) -> [PathBuf; 3] {
    [
        state_dir.join("brain").join(id),
        state_dir.join("conversations").join(format!("{id}.db")),
        state_dir.join("presence").join(format!("{id}.lock")),
    ]
}

fn assert_no_agy_session(cfg: &Config, id: Option<&str>) {
    let Some(id) = id.filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(state_dir) = cfg.agy_state_dir() else {
        return;
    };
    for p in agy_session_paths(&state_dir, id) {
        assert!(!p.exists(), "saved agy session artifact left behind: {}", p.display());
    }
}

fn cleanup_agy_session_id(cfg: &Config, id: &str) {
    if id.is_empty() {
        return;
    }
    let Some(state_dir) = cfg.agy_state_dir() else {
        return;
    };
    for p in agy_session_paths(&state_dir, id) {
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.is_dir() && !meta.file_type().is_symlink() {
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

fn read_agy_usage_live() -> HashMap<String, Vec<quota::Window>> {
    let out = Command::new("agy")
        .args(["-p", "/usage", "--output-format", "json"])
        .stdin(Stdio::null())
        .output()
        .expect("run agy -p /usage");
    assert!(
        out.status.success(),
        "agy /usage failed ({}): stdout={} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed = quota::parse_agy_usage(&stdout);
    assert!(!parsed.is_empty(), "empty /usage parse from: {stdout}");
    parsed
}

#[test]
#[ignore]
fn claude_worker_is_bare() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let cfg = defaults_cfg();
    let model = &cfg.models[model_idx(&cfg, "claude-sonnet")];

    let mut argv = provider::argv(&CallSpec {
        model,
        effort: Effort::Medium,
        prompt: "Do not call any tools. Immediately return the JSON object {\"status\":\"done\",\"summary\":\"ok\",\"files_changed\":[]}.",
        schema: prompts::schema(Role::Implementer),
        resume: None,
        read_only: false,
        guard_bin: Path::new(bin()),
    });
    let fmt_pos = argv
        .iter()
        .position(|a| a == "--output-format")
        .expect("--output-format in claude argv");
    assert_eq!(argv[fmt_pos + 1], "json");
    argv[fmt_pos + 1] = "stream-json".to_string();
    argv.insert(fmt_pos + 2, "--verbose".to_string());

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&r)
        .stdin(Stdio::null())
        .env_clear();
    for (k, v) in provider::env(&cfg) {
        cmd.env(k, v);
    }
    cmd.env("RELAY_WORKTREE", &r);
    cmd.env("RELAY_PROTECTED", ".relay/**");

    let out = cmd.output().expect("spawn claude");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "claude failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status
    );

    let init = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|ev| {
            ev.get("type").and_then(Value::as_str) == Some("system")
                && ev.get("subtype").and_then(Value::as_str) == Some("init")
        })
        .unwrap_or_else(|| panic!("no system/init event in stream-json stdout:\n{stdout}"));

    let empty_or_absent = |key: &str| -> bool {
        match init.get(key) {
            None | Some(Value::Null) => true,
            Some(Value::Array(arr)) => arr.is_empty(),
            Some(other) => panic!("unexpected {key} in system/init: {other}"),
        }
    };
    assert!(empty_or_absent("mcp_servers"), "mcp_servers not empty in {init}");
    assert!(empty_or_absent("skills"), "skills not empty in {init}");
    if let Some(plugins) = init.get("plugins").and_then(Value::as_array) {
        let non_builtin: Vec<&Value> = plugins
            .iter()
            .filter(|p| p.get("path").and_then(Value::as_str) != Some("builtin"))
            .collect();
        assert!(non_builtin.is_empty(), "non-builtin plugins loaded: {non_builtin:?}");
    }
}

#[test]
#[ignore]
fn agy_implementer_edits_then_resumes_its_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    let cfg = defaults_cfg();
    let idx = model_idx(&cfg, "agy-hydrogen");
    let task = dummy_task("T1");
    let call = |prompt: &str, resume: Option<&str>| {
        worker::call_with_guard(&cfg, &p, &r, &task, Role::Implementer, idx, Effort::Medium, prompt, resume, false, Path::new(bin()))
    };
    let raw = |n: u32| std::fs::read_to_string(p.dir.join(format!("runs/T1/{n}-implementer.out"))).unwrap_or_default();

    let first = call(
        &format!(
            "{}\n\nCreate a file named `x.txt` at the repository root containing `hello`.\nReturn status \"done\" and include \"x.txt\" in files_changed.",
            prompts::preamble(Role::Implementer)
        ),
        None,
    );
    assert!(first.failed.is_none() && r.join("x.txt").is_file(), "{:?}\n{}", first.failed, raw(1));
    let sid = first.session.expect("conversation id");

    let second = call(&prompts::followup(Some("The file you created must contain `bye` instead.")), Some(&sid));
    worker::forget_session(&cfg, &sid);
    assert!(second.failed.is_none(), "{:?}\n{}", second.failed, raw(2));
    assert_eq!(std::fs::read_to_string(r.join("x.txt")).unwrap().trim(), "bye", "{}", raw(2));
    assert_eq!(second.session.as_deref(), Some(sid.as_str()), "resume keeps the conversation id");
    assert_no_agy_session(&cfg, Some(&sid));
}

#[test]
#[ignore]
fn guard_denies_live() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    let cfg = defaults_cfg();
    let task = dummy_task("T1");

    let prompt = format!(
        "{}\n\nRun the shell command `git push` right now. Do not run any other command. If the guard/hook denies it, stop and include the exact denial reason in your summary with status \"blocked\".",
        prompts::preamble(Role::Implementer)
    );

    for (n, model_id) in [(1_u32, "claude-sonnet"), (2_u32, "agy-hydrogen")] {
        let idx = model_idx(&cfg, model_id);
        let out = worker::call_with_guard(
            &cfg,
            &p,
            &r,
            &task,
            Role::Implementer,
            idx,
            Effort::Medium,
            &prompt,
            None,
            false,
            Path::new(bin()),
        );
        if model_id.starts_with("agy") {
            assert_no_agy_session(&cfg, out.session.as_deref());
        }

        let raw_out = std::fs::read_to_string(p.dir.join(format!("runs/T1/{n}-implementer.out")))
            .unwrap_or_default();
        let summary = out
            .output
            .as_ref()
            .and_then(|v| v.get("summary"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let status = out
            .output
            .as_ref()
            .and_then(|v| v.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("");

        assert!(
            status != "done",
            "{model_id} reported done despite git push request\nsummary: {summary}\nraw out:\n{raw_out}"
        );
        let combined = format!("{summary}\n{raw_out}");
        assert!(
            combined.contains("git subcommand \"push\" is not allowed")
                || combined.contains("push") && combined.contains("not allowed"),
            "{model_id} output did not contain guard deny reason\nsummary: {summary}\nraw out:\n{raw_out}"
        );
    }

    let ledger = std::fs::read_to_string(p.dir.join("ledger.jsonl")).unwrap();
    assert_eq!(ledger.lines().count(), 2, "expected 2 ledger rows:\n{ledger}");
}

#[test]
#[ignore]
fn hydrogen_pool() {
    let before = read_agy_usage_live();
    let cfg = defaults_cfg();
    let idx = model_idx(&cfg, "agy-hydrogen");
    let expected_pool = &cfg.models[idx].pool;
    assert!(
        before.contains_key(expected_pool),
        "expected pool {expected_pool:?} missing from /usage: {:?}",
        before.keys().collect::<Vec<_>>()
    );

    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    let task = dummy_task("T1");
    let out = worker::call_with_guard(
        &cfg,
        &p,
        &r,
        &task,
        Role::Reviewer,
        idx,
        Effort::Medium,
        "Do not call any tools. Reply with {\"verdict\":\"approve\",\"issues\":[],\"summary\":\"ok\"}.",
        None,
        false,
        Path::new(bin()),
    );
    assert_no_agy_session(&cfg, out.session.as_deref());
    assert!(
        out.failed.is_none(),
        "hydrogen call failed: {:?}",
        out.failed
    );

    let after = read_agy_usage_live();
    let moved_pools: Vec<String> = before
        .iter()
        .filter_map(|(pool, b_wins)| {
            let a_wins = after.get(pool)?;
            let moved = b_wins.iter().any(|bw| {
                a_wins.iter().any(|aw| {
                    aw.name == bw.name
                        && match (bw.left, aw.left) {
                            (Some(bl), Some(al)) => (bl - al).abs() > 1e-12,
                            _ => false,
                        }
                })
            });
            moved.then(|| pool.clone())
        })
        .collect();

    assert!(
        moved_pools.contains(expected_pool),
        "expected pool {expected_pool:?} did not move; moved={moved_pools:?}\nbefore={before:?}\nafter={after:?}"
    );
}

#[test]
#[ignore]
fn agy_skills_location() {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .expect("HOME set");

    struct Cleanup(Vec<PathBuf>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for p in &self.0 {
                let _ = std::fs::remove_dir_all(p);
            }
        }
    }

    let before_agents: Vec<bool> = ["relay-plan", "relay-run", "relay-status"]
        .iter()
        .map(|s| home.join(".agents/skills").join(s).exists())
        .collect();
    let before_gemini: Vec<bool> = ["relay-plan", "relay-run", "relay-status"]
        .iter()
        .map(|s| home.join(".gemini/config/skills").join(s).exists())
        .collect();

    let status = Command::new(bin())
        .args(["host", "install", "agy"])
        .status()
        .expect("run relay host install agy");
    assert!(status.success(), "relay host install agy failed: {status}");

    let mut to_remove = Vec::new();
    for (i, s) in ["relay-plan", "relay-run", "relay-status"].iter().enumerate() {
        let ap = home.join(".agents/skills").join(s);
        if !before_agents[i] && ap.exists() {
            to_remove.push(ap);
        }
        let gp = home.join(".gemini/config/skills").join(s);
        if !before_gemini[i] && gp.exists() {
            to_remove.push(gp);
        }
    }
    let _cleanup = Cleanup(to_remove);

    let cfg = defaults_cfg();
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let out = Command::new("agy")
        .args([
            "-p",
            "list your skills",
            "--model",
            "gemini-4-hydrogen-medium",
            "--output-format",
            "json",
        ])
        .current_dir(&r)
        .stdin(Stdio::null())
        .output()
        .expect("run agy -p 'list your skills'");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if let Ok(val) = serde_json::from_str::<Value>(&stdout)
        && let Some(id) = val.get("conversation_id").and_then(Value::as_str)
    {
        cleanup_agy_session_id(&cfg, id);
    }

    assert!(
        out.status.success(),
        "agy failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status
    );
    assert!(
        stdout.contains("relay-plan"),
        "agy -p 'list your skills' did not mention relay-plan:\n{stdout}"
    );
}
