// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
mod common;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use swarp::quota;

static ENV: Mutex<()> = Mutex::new(());
const AGY: &str = include_str!("fixtures/agy_usage.json");
const CLAUDE: &str = include_str!("fixtures/claude_statusline.json");

fn win<'a>(ws: &'a [quota::Window], name: &str) -> &'a quota::Window {
    ws.iter()
        .find(|w| w.name == name)
        .unwrap_or_else(|| panic!("no window {name} in {ws:?}"))
}

#[test]
fn agy_fixture() {
    let m = quota::parse_agy_usage(AGY);
    assert_eq!(m.len(), 3);
    let g = &m["Gemini Models"];
    assert!((win(g, "5h").left.unwrap() - 0.97).abs() < 0.01);
    assert_eq!(
        win(g, "5h").resets_at,
        swarp::state::parse_rfc3339("2026-11-14T17:54:16Z")
    );
    assert!(win(&m["Claude and GPT models"], "weekly").left.unwrap() < 0.001);
    assert_eq!(m["Gemini 4 Argon"].len(), 1);
}

#[test]
fn agy_disabled_dropped() {
    let j = r#"{"command":{"data":{"groups":[{"name":"G","buckets":[
        {"window":"5h","remaining_fraction":0.5,"reset_time":"2026-11-14T17:54:16Z","disabled":true},
        {"window":"weekly","remaining_fraction":0.4,"reset_time":"2026-11-14T17:54:16Z"}]}]}}}"#;
    let m = quota::parse_agy_usage(j);
    assert_eq!(m["G"].len(), 1);
    assert_eq!(m["G"][0].name, "weekly");
}

#[test]
fn claude_fixture() {
    let ws = quota::parse_claude_cache(CLAUDE);
    assert!((win(&ws, "5h").left.unwrap() - 0.62).abs() < 1e-9);
    assert!((win(&ws, "7d").left.unwrap() - 0.77).abs() < 1e-9);
    assert_eq!(win(&ws, "5h").resets_at, Some(1794678000));
}

#[test]
fn garbage_is_unknown() {
    assert!(quota::parse_agy_usage("not json").is_empty());
    assert!(quota::parse_agy_usage("{}").is_empty());
    assert!(quota::parse_claude_cache("{").is_empty());
    assert!(quota::parse_claude_cache("[1,2]").is_empty());
}

fn statusline(xdg: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut c = Command::new(common::bin())
        .arg("statusline")
        .args(args)
        .env("XDG_CACHE_HOME", xdg)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(CLAUDE.as_bytes())
        .unwrap();
    c.wait_with_output().unwrap()
}

#[test]
fn statusline_chains() {
    let xdg = tempfile::tempdir().unwrap();
    let o = statusline(xdg.path(), &["--chain", "cat"]);
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), CLAUDE);
    let cache = std::fs::read_to_string(xdg.path().join("swarp/claude-usage.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&cache).unwrap();
    assert!(v["at"].as_i64().unwrap() > 1_700_000_000);
    assert_eq!(v["rate_limits"]["five_hour"]["used_percentage"], 38);
    let moved = quota::session_moved(
        &xdg.path().join("swarp"),
        "00000000-0000-0000-0000-000000000000",
    );
    assert_eq!(
        moved.as_deref(),
        Some("5h 38% → 38%  7d 23% → 23%  $0.41 counted by Claude Code")
    );
    let o = statusline(xdg.path(), &[]);
    assert!(o.status.success());
    assert!(o.stdout.is_empty());
}

#[test]
fn stale_cache_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let now = swarp::state::now();
    let write = |at: i64| {
        let v = serde_json::json!({"at": at, "rate_limits": {"five_hour": {"used_percentage": 10, "resets_at": now + 100}}});
        std::fs::write(dir.path().join("claude-usage.json"), v.to_string()).unwrap();
    };
    write(now - 60);
    assert_eq!(quota::read_claude(dir.path(), now).len(), 1);
    write(now - 7 * 3600);
    assert!(quota::read_claude(dir.path(), now).is_empty());
    std::fs::remove_file(dir.path().join("claude-usage.json")).unwrap();
    assert!(quota::read_claude(dir.path(), now).is_empty());
}

#[test]
fn a_window_past_its_reset_reads_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    let now = swarp::state::now();
    let v = serde_json::json!({"at": now - 60, "rate_limits": {"five_hour": {"used_percentage": 100, "resets_at": now - 10},
                                                           "seven_day": {"used_percentage": 40, "resets_at": now + 100}}});
    std::fs::write(dir.path().join("claude-usage.json"), v.to_string()).unwrap();
    let w = quota::read_claude(dir.path(), now);
    assert_eq!((w[0].left, w[0].resets_at), (Some(1.0), None));
    assert_eq!(w[1].left, Some(0.6));
}

#[test]
fn read_all_from_caches() {
    let _g = ENV.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    std::fs::create_dir_all(cache.join("swarp")).unwrap();
    // Resets in the future, so the cache stays valid and the real agy is never called.
    std::fs::write(
        cache.join("swarp/agy-usage.json"),
        AGY.replace("2026-11-", "2099-11-"),
    )
    .unwrap();
    let now = swarp::state::now();
    // Resets in the future too: a window past its reset reads as empty.
    let c = serde_json::json!({"at": now, "rate_limits": serde_json::from_str::<serde_json::Value>(&CLAUDE.replace(":179", ":409")).unwrap()["rate_limits"]});
    std::fs::write(cache.join("swarp/claude-usage.json"), c.to_string()).unwrap();
    unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
    std::fs::write(
        cache.join("swarp/agy-models.txt"),
        include_str!("fixtures/agy_models.txt"),
    )
    .unwrap();
    let mut cfg: swarp::config::Config = toml::from_str(swarp::config::DEFAULTS).unwrap();
    quota::add_agy_models(&mut cfg);
    assert_eq!(
        cfg.models[0].id, "gemini-4-argon",
        "discovered agy models come first"
    );
    let q = quota::read_all(&cfg);
    assert!((win(&q["claude"], "5h").left.unwrap() - 0.62).abs() < 1e-9);
    assert!(!q["Gemini Models"].is_empty());
    let text = quota::format_view(&q);
    assert_eq!(text.lines().count(), 5, "{text}");
    assert!(text.contains("\ncodex  [unknown]\n"), "{text}");
    let line = text.lines().find(|l| l.starts_with("claude")).unwrap();
    assert!(
        line.contains("5h 62% left (resets ") && line.ends_with("[vendor]"),
        "{line}"
    );
}

#[test]
fn unknown_pool_formats() {
    let mut q = quota::QuotaView::new();
    q.insert("x".into(), vec![]);
    assert_eq!(quota::format_view(&q).trim(), "x  [unknown]");
}

#[test]
fn quota_prints_reset_times_on_the_local_clock() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = common::repo(tmp.path());
    let xdg = tmp.path().join("xdg");
    std::fs::create_dir_all(xdg.join("swarp")).unwrap();
    std::fs::write(xdg.join("swarp/config.toml"), "agy_discover = false\n").unwrap();
    let reset = swarp::state::now() + 3600;
    let seen = serde_json::json!({"at": reset - 3600, "rate_limits": {"five_hour": {"used_percentage": 10, "resets_at": reset}}});
    std::fs::write(xdg.join("swarp/claude-usage.json"), seen.to_string()).unwrap();
    // A zone given by its offset, five and a half hours ahead of UTC, needs no zone database.
    let envs = [
        ("XDG_CONFIG_HOME", xdg.as_os_str()),
        ("XDG_CACHE_HOME", xdg.as_os_str()),
        ("TZ", "XXX-5:30".as_ref()),
    ];
    let o = Command::new(common::bin())
        .arg("quota")
        .current_dir(&repo)
        .envs(envs)
        .output()
        .unwrap();
    let local = (reset + 19_800).rem_euclid(86_400);
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(
        out.contains(&format!(
            "5h 90% left (resets {:02}:{:02})",
            local / 3600,
            local % 3600 / 60
        )),
        "{out}"
    );
}

#[test]
fn resolved_models_flag_older_versions_and_show_live_records() {
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    // Sonnet comes from Claude settings fallback; Opus comes from a live statusline observation.
    std::fs::write(
        home.join(".claude/settings.json"),
        r#"{"env":{"ANTHROPIC_DEFAULT_SONNET_MODEL":"claude-sonnet-5-6"}}"#,
    )
    .unwrap();
    quota::record_resolved_model(
        &cache,
        swarp::config::Provider::Claude,
        "opus",
        "claude-opus-5-6",
    );
    // Record runs separately for 5-5 and 5-6: upgrading must not mix versions.
    quota::record_run(&cache, "claude-opus-5-5", true, 175.0);
    quota::record_run(&cache, "claude-opus-5-6", true, 90.0);
    quota::record_run(&cache, "claude-opus-5-6", true, 110.0);
    quota::record_run(&cache, "claude-opus-5-6", false, 130.0);

    let mut cfg: swarp::config::Config = toml::from_str(swarp::config::DEFAULTS).unwrap();
    let agy = swarp::config::agy_families(
        include_str!("fixtures/agy_models.txt"),
        include_str!("fixtures/agy_usage.json"),
        &cfg.agy_exclude,
    );
    cfg.models.splice(0..0, agy);

    let out = quota::format_models_with(&cfg, Some(&cache), Some(&home), |_| true);
    assert!(
        out.contains(
            "model claude-opus  [claude]  → claude-opus-5-6; 3 runs (67% ok), median 110 s"
        ),
        "{out}"
    );
    assert!(
        out.contains("model claude-sonnet  [claude]  → claude-sonnet-5-6"),
        "{out}"
    );
    assert!(
        out.contains(
            "model claude-opus-5-5  [Claude and GPT models]  older than claude-opus (claude-opus-5-6); 1 run (100% ok), 175 s"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "model claude-sonnet-5-5  [Claude and GPT models]  older than claude-sonnet (claude-sonnet-5-6)"
        ),
        "{out}"
    );
    assert!(out.contains("model codex  [codex]  (default)"), "{out}");
    assert!(
        !out.lines()
            .find(|l| l.starts_with("model gemini-4-argon "))
            .unwrap()
            .contains("older than"),
        "{out}"
    );
}

#[test]
fn statusline_records_concrete_claude_model() {
    let xdg = tempfile::tempdir().unwrap();
    let payload = CLAUDE.replace("claude-opus-5-5", "claude-opus-5-6");
    let mut c = Command::new(common::bin())
        .arg("statusline")
        .env("XDG_CACHE_HOME", xdg.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    assert!(c.wait_with_output().unwrap().status.success());
    let seen: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(xdg.path().join("swarp/resolved-models.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(seen["claude:opus"], "claude-opus-5-6");
}

#[test]
fn parse_family_version_handles_versions_and_ignores_codenames() {
    assert_eq!(
        quota::parse_family_version("claude-opus-5-6"),
        Some(("claude-opus".into(), vec![5, 6]))
    );
    assert_eq!(
        quota::parse_family_version("gpt-6.4"),
        Some(("gpt".into(), vec![6, 4]))
    );
    assert_eq!(quota::parse_family_version("claude-opus"), None);
    assert_eq!(quota::parse_family_version("gemini-4-neon"), None);
    assert_eq!(quota::parse_family_version("gemini-helium"), None);
    assert_eq!(quota::claude_alias_from_id("claude-opus-5-6"), Some("opus"));
    assert_eq!(quota::claude_alias_from_id("claude-opus"), None);
}

#[test]
fn stale_claude_cache_never_overwrites_fresh_statusline() {
    let xdg = tempfile::tempdir().unwrap();
    let dir = xdg.path().join("swarp");
    std::fs::create_dir_all(&dir).unwrap();
    let now = swarp::state::now();
    // Stale (> 6 h old) cached reading with higher used_percentage on the same reset timestamp.
    let stale = serde_json::json!({
        "at": now - 10 * 3600,
        "rate_limits": {
            "five_hour": {"used_percentage": 90, "resets_at": now + 3600},
            "seven_day": {"used_percentage": 48, "resets_at": now + 86400}
        }
    });
    std::fs::write(dir.join("claude-usage.json"), stale.to_string()).unwrap();
    let fresh = serde_json::json!({
        "rate_limits": {
            "five_hour": {"used_percentage": 51, "resets_at": now + 3600},
            "seven_day": {"used_percentage": 22, "resets_at": now + 86400}
        }
    });
    let mut c = Command::new(common::bin())
        .arg("statusline")
        .env("XDG_CACHE_HOME", xdg.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(fresh.to_string().as_bytes())
        .unwrap();
    assert!(c.wait_with_output().unwrap().status.success());
    let ws = quota::read_claude(&dir, swarp::state::now());
    assert!((win(&ws, "5h").left.unwrap() - 0.49).abs() < 1e-6);
    assert!((win(&ws, "7d").left.unwrap() - 0.78).abs() < 1e-6);
}
