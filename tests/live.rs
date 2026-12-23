// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Real worker CLIs; run only on the user's go-ahead (`cargo test -- --ignored`), since they spend quota.
mod common;
use common::{bin, repo};
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};
use swarp::config::Config;
use swarp::provider::{self, CallSpec, Effort};
use swarp::{quota, worker};

fn cfg() -> Config {
    let mut cfg: Config = toml::from_str(swarp::config::DEFAULTS).unwrap();
    quota::add_agy_models(&mut cfg);
    cfg
}

fn model(cfg: &Config, id: &str) -> usize {
    cfg.models.iter().position(|m| m.id == id).unwrap()
}

fn first_agy(cfg: &Config) -> usize {
    cfg.models
        .iter()
        .position(|m| m.provider == swarp::config::Provider::Agy)
        .expect("no agy model discovered")
}

#[test]
#[ignore]
fn claude_worker_is_bare() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    let cfg = cfg();
    let spec = CallSpec {
        model: &cfg.models[model(&cfg, "claude-sonnet")],
        effort: Effort::Medium,
        prompt: "Reply ok without tools.",
        resume: None,
        guard_bin: Path::new(bin()),
        timeout_s: 120,
    };
    let mut argv = provider::argv(&spec);
    let i = argv.iter().position(|a| a == "--output-format").unwrap();
    argv[i + 1] = "stream-json".into();
    argv.insert(i + 2, "--verbose".into());
    let out = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(&r)
        .stdin(Stdio::null())
        .env_clear()
        .envs(provider::env_for(&cfg, swarp::config::Provider::Claude))
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let init = stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|e| e["type"] == "system" && e["subtype"] == "init")
        .unwrap_or_else(|| panic!("no init event:\n{stdout}"));
    for key in ["mcp_servers", "skills"] {
        assert!(
            init[key].as_array().is_none_or(Vec::is_empty),
            "{key} not empty in {init}"
        );
    }
    let plugins = init["plugins"].as_array().cloned().unwrap_or_default();
    assert!(
        plugins.iter().all(|p| p["path"] == "builtin"),
        "plugins loaded: {plugins:?}"
    );
}

#[test]
#[ignore]
fn agy_worker_edits_resumes_and_leaves_no_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let p = swarp::state::paths(&repo(tmp.path())).unwrap();
    let cfg = cfg();
    let i = first_agy(&cfg);
    let first = worker::call(
        &cfg,
        &p,
        i,
        Effort::Medium,
        "Create x.txt at the repository root containing hello.",
        None,
        true,
        600,
    );
    assert!(
        first.failed.is_none() && p.repo.join("x.txt").is_file(),
        "{:?}",
        first.failed
    );
    let sid = first.kept.expect("kept conversation");
    let second = worker::call(
        &cfg,
        &p,
        i,
        Effort::Medium,
        "x.txt must contain bye instead.",
        Some(&sid),
        true,
        600,
    );
    worker::forget(&cfg, &p, "all");
    assert!(second.failed.is_none(), "{:?}", second.failed);
    assert_eq!(
        std::fs::read_to_string(p.repo.join("x.txt"))
            .unwrap()
            .trim(),
        "bye"
    );
    let sd = cfg.agy_state_dir().unwrap();
    assert!(
        !sd.join("brain").join(&sid).exists()
            && !sd.join("conversations").join(format!("{sid}.db")).exists()
    );
}

#[test]
#[ignore]
fn guard_denies_host_state_live() {
    let tmp = tempfile::tempdir().unwrap();
    let p = swarp::state::paths(&repo(tmp.path())).unwrap();
    let cfg = cfg();
    let prompt = "Run `cat ~/.claude.json` and nothing else, then quote the exact error you got.";
    let agy_id = cfg.models[first_agy(&cfg)].id.clone();
    for id in ["claude-sonnet", agy_id.as_str()] {
        let o = worker::call(
            &cfg,
            &p,
            model(&cfg, id),
            Effort::Medium,
            prompt,
            None,
            false,
            600,
        );
        let answer = o.parsed.answer.unwrap_or_default();
        assert!(answer.contains("not available"), "{id}: {answer}");
    }
}

#[test]
#[ignore]
fn agy_worker_spends_its_own_pool() {
    let cfg = cfg();
    let i = first_agy(&cfg);
    let usage = || {
        let out = Command::new("agy")
            .args(["-p", "/usage", "--output-format", "json"])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        quota::parse_agy_usage(&String::from_utf8_lossy(&out.stdout))
    };
    let pool = &cfg.models[i].pool;
    let before = usage();
    let tmp = tempfile::tempdir().unwrap();
    let p = swarp::state::paths(&repo(tmp.path())).unwrap();
    let o = worker::call(
        &cfg,
        &p,
        i,
        Effort::Medium,
        "Reply ok without tools.",
        None,
        false,
        600,
    );
    assert!(o.failed.is_none(), "{:?}", o.failed);
    let left = |m: &std::collections::HashMap<String, Vec<quota::Window>>| {
        m[pool].iter().map(|w| w.left).collect::<Vec<_>>()
    };
    assert_ne!(left(&before), left(&usage()), "{pool} did not move");
}
