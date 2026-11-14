mod common;
use relay::quota::{self, Source};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;

static ENV: Mutex<()> = Mutex::new(());
const AGY: &str = include_str!("fixtures/agy_usage.json");
const CLAUDE: &str = include_str!("fixtures/claude_statusline.json");

fn win<'a>(ws: &'a [quota::Window], name: &str) -> &'a quota::Window {
    ws.iter().find(|w| w.name == name).unwrap_or_else(|| panic!("no window {name} in {ws:?}"))
}

#[test]
fn agy_fixture() {
    let m = quota::parse_agy_usage(AGY);
    assert_eq!(m.len(), 3);
    let g = &m["Gemini Models"];
    assert!((win(g, "5h").left.unwrap() - 0.97).abs() < 0.01);
    assert_eq!(win(g, "5h").resets_at, relay::state::parse_rfc3339("2026-11-14T17:54:16Z"));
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
    c.stdin.take().unwrap().write_all(CLAUDE.as_bytes()).unwrap();
    c.wait_with_output().unwrap()
}

#[test]
fn statusline_chains() {
    let xdg = tempfile::tempdir().unwrap();
    let o = statusline(xdg.path(), &["--chain", "cat"]);
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout), CLAUDE);
    let cache = std::fs::read_to_string(xdg.path().join("relay/claude-usage.json")).unwrap();
    let v: serde_json::Value = serde_json::from_str(&cache).unwrap();
    assert!(v["at"].as_i64().unwrap() > 1_700_000_000);
    assert_eq!(v["rate_limits"]["five_hour"]["used_percentage"], 38);
    let o = statusline(xdg.path(), &[]);
    assert!(o.status.success());
    assert!(o.stdout.is_empty());
}

#[test]
fn stale_cache_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let now = relay::state::now();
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
fn read_all_from_caches_with_pauses() {
    let _g = ENV.lock().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let r = common::repo(tmp.path());
    let p = relay::state::paths(&r).unwrap();
    let cache = tmp.path().join("cache");
    std::fs::create_dir_all(cache.join("relay")).unwrap();
    std::fs::write(cache.join("relay/agy-usage.json"), AGY).unwrap();
    let now = relay::state::now();
    let c = serde_json::json!({"at": now, "rate_limits": serde_json::from_str::<serde_json::Value>(CLAUDE).unwrap()["rate_limits"]});
    std::fs::write(cache.join("relay/claude-usage.json"), c.to_string()).unwrap();
    unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
    let cfg: relay::config::Config = toml::from_str(relay::config::DEFAULTS).unwrap();
    quota::pause(&p, "Gemini 4 Argon", now + 600).unwrap();
    quota::pause(&p, "Gemini Models", now - 10).unwrap();
    let q = quota::read_all(&cfg, &p);
    assert!(matches!(q["claude"].source, Source::Vendor));
    assert!((win(&q["claude"].windows, "5h").left.unwrap() - 0.62).abs() < 1e-9);
    assert!(matches!(q["Gemini Models"].source, Source::Vendor));
    assert_eq!(q["Gemini 4 Argon"].paused_until, Some(now + 600));
    assert_eq!(q["Gemini Models"].paused_until, None);
    let text = quota::format_view(&q);
    assert_eq!(text.lines().count(), 4, "{text}");
    let line = text.lines().find(|l| l.starts_with("claude")).unwrap();
    assert!(line.contains("5h 62% left (resets ") && line.ends_with("[vendor]"), "{line}");
}

#[test]
fn unknown_pool_formats() {
    let mut q = quota::QuotaView::new();
    q.insert("x".into(), quota::PoolQuota { windows: vec![], source: Source::Unknown, paused_until: None });
    assert_eq!(quota::format_view(&q).trim(), "x  [unknown]");
}
