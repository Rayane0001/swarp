// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
use std::path::Path;
use swarp::config::{Config, Provider};
use swarp::provider::{self, CallSpec, Effort};

fn cfg() -> Config {
    let mut c: Config = toml::from_str(swarp::config::DEFAULTS).unwrap();
    let usage = include_str!("fixtures/agy_usage.json");
    c.models.extend(swarp::config::agy_families(
        include_str!("fixtures/agy_models.txt"),
        usage,
        &c.agy_exclude,
    ));
    c
}

fn argv(c: &Config, id: &str, effort: Effort, resume: Option<&str>) -> Vec<String> {
    let m = c.models.iter().find(|m| m.id == id).unwrap();
    provider::argv(&CallSpec {
        model: m,
        effort,
        prompt: "P",
        resume,
        guard_bin: Path::new("/x/a & b/swarp"),
        timeout_s: 60,
    })
}

fn after<'a>(a: &'a [String], flag: &str) -> &'a str {
    let i = a
        .iter()
        .position(|x| x == flag)
        .unwrap_or_else(|| panic!("{flag} missing in {a:?}"));
    &a[i + 1]
}

#[test]
fn claude_argv() {
    let c = cfg();
    let a = argv(&c, "claude-opus", Effort::High, None);
    assert_eq!(&a[..3], &["claude", "-p", "P"]);
    for flag in [
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
    ] {
        assert!(a.contains(&flag.into()), "{flag} missing in {a:?}");
    }
    assert_eq!(after(&a, "--model"), "opus");
    assert_eq!(after(&a, "--effort"), "high");
    assert_eq!(after(&a, "--output-format"), "json");
    assert_eq!(after(&a, "--setting-sources"), "");
    assert_eq!(
        after(&a, "--allowedTools"),
        "Read,Glob,Grep,Edit,Write,Bash"
    );
    let mcp: serde_json::Value = serde_json::from_str(after(&a, "--mcp-config")).unwrap();
    assert_eq!(mcp, serde_json::json!({"mcpServers": {}}));
    let s: serde_json::Value = serde_json::from_str(after(&a, "--settings")).unwrap();
    let h = &s["hooks"]["PreToolUse"][0];
    assert_eq!(
        (h["matcher"].as_str(), h["hooks"][0]["type"].as_str()),
        (Some("*"), Some("command"))
    );
    assert_eq!(
        h["hooks"][0]["command"],
        "'/x/a & b/swarp' guard --format claude"
    );
    assert!(!a.contains(&"--resume".into()) && !a.contains(&"--print-timeout".into()));
}

#[test]
fn agy_argv_puts_effort_in_the_model_slug_when_it_can() {
    let mut c = cfg();
    let a = argv(&c, "gemini-4-hydrogen", Effort::High, None);
    assert_eq!(&a[..3], &["agy", "-p", "P"]);
    assert_eq!(after(&a, "--model"), "gemini-4-hydrogen-high");
    assert_eq!(after(&a, "--agent"), "worker");
    assert_eq!(after(&a, "--print-timeout"), "60s");
    assert_eq!(after(&a, "--output-format"), "json");
    assert!(a.contains(&"--disable-slash-commands".into()) && !a.contains(&"--effort".into()));
    assert_eq!(
        after(&argv(&c, "gemini-4-argon", Effort::Medium, None), "--model"),
        "gemini-4-argon-medium"
    );
    c.models.push(swarp::config::ModelCfg {
        id: "agy-plain".into(),
        provider: Provider::Agy,
        model: "gemini-custom".into(),
        pool: "Gemini Models".into(),
    });
    let b = argv(&c, "agy-plain", Effort::Medium, None);
    assert_eq!(
        (after(&b, "--model"), after(&b, "--effort")),
        ("gemini-custom", "medium")
    );
}

#[test]
fn codex_argv_sandboxes_the_worker_and_ends_with_the_prompt() {
    let a = argv(&cfg(), "codex", Effort::Medium, Some("r"));
    assert_eq!(&a[..3], &["codex", "exec", "--json"]);
    assert_eq!(after(&a, "--sandbox"), "workspace-write");
    assert_eq!(after(&a, "--model"), "gpt-6.3-astra");
    assert!(a.contains(&"model_reasoning_effort=\"medium\"".into()));
    assert!(a.contains(&"--ephemeral".into()) && a.contains(&"--ignore-user-config".into()));
    assert_eq!(&a[a.len() - 2..], &["--", "P"]);
    assert!(!a.contains(&"--effort".into()) && !a.contains(&"r".into()));
}

#[test]
fn codex_events() {
    let p = provider::parse(Provider::Codex, include_str!("fixtures/codex_result.jsonl"));
    assert_eq!(p.answer.as_deref(), Some("done: tests pass"));
    assert_eq!(
        p.session.as_deref(),
        Some("0199a213-81c0-7800-8aa1-bbab2a035a53")
    );
    assert_eq!(
        (p.input_tokens, p.cache_read_tokens, p.output_tokens),
        (315, 24448, 122)
    );
    assert!(p.error.is_none() && !p.limit_hit);
    let failed = r#"{"type":"turn.failed","error":{"message":"You've hit your usage limit."}}"#;
    let p = provider::parse(Provider::Codex, failed);
    assert!(p.answer.is_none() && p.limit_hit);
    let cut = r#"{"type":"error","message":"stream disconnected"}"#;
    assert_eq!(
        provider::parse(Provider::Codex, cut).error.as_deref(),
        Some("stream disconnected")
    );
    assert!(provider::parse(Provider::Codex, "").error.is_some());
}

#[test]
fn resume_flags() {
    let c = cfg();
    assert_eq!(
        after(
            &argv(&c, "claude-opus", Effort::High, Some("s1")),
            "--resume"
        ),
        "s1"
    );
    assert_eq!(
        after(
            &argv(&c, "claude-opus-5-5", Effort::High, Some("c1")),
            "--conversation"
        ),
        "c1"
    );
}

#[test]
fn no_bypass_flags() {
    let c = cfg();
    for m in &c.models {
        for e in [Effort::Medium, Effort::High] {
            let a = argv(&c, &m.id, e, Some("r"));
            let j = a.join(" ");
            for bad in ["dangerously", "yolo", "bypassPermissions"] {
                assert!(!j.contains(bad), "{}: {bad} in {j}", m.id);
            }
            for w in &a {
                for bad in ["low", "xhigh", "max"] {
                    assert!(
                        w != bad && !w.ends_with(&format!("-{bad}")),
                        "{}: effort {bad} in {j}",
                        m.id
                    );
                }
            }
        }
    }
}

#[test]
fn parse_fixtures() {
    let p = provider::parse(
        Provider::Claude,
        include_str!("fixtures/claude_result.json"),
    );
    assert!(p.answer.as_deref().unwrap().contains("\"done\""));
    assert_eq!(
        p.session.as_deref(),
        Some("6c1f0e8e-2b9a-4b8e-9d55-0d3c1a2b4c5d")
    );
    assert_eq!(
        (p.input_tokens, p.output_tokens, p.cache_read_tokens),
        (4, 38, 15210)
    );
    assert_eq!(p.cost_usd, Some(0.0712));
    assert!(!p.limit_hit && p.error.is_none());

    let p = provider::parse(Provider::Agy, include_str!("fixtures/agy_result.json"));
    assert_eq!(p.answer.as_deref(), Some("{\"status\":\"ok\"}\n"));
    assert_eq!(
        p.session.as_deref(),
        Some("8f4dd4fd-7a05-47d8-95e5-1091a5debbd9")
    );
    assert_eq!(
        (p.input_tokens, p.output_tokens, p.cache_read_tokens),
        (9688, 53, 0)
    );
    assert_eq!(p.cost_usd, None);
    assert!(!p.limit_hit && p.error.is_none());
}

#[test]
fn limit_detection() {
    let p = provider::parse(Provider::Claude, include_str!("fixtures/claude_limit.json"));
    assert!(p.limit_hit && p.answer.is_none() && p.error.is_some());
    assert_eq!(
        p.session.as_deref(),
        Some("6c1f0e8e-2b9a-4b8e-9d55-0d3c1a2b4c5e")
    );
    let p = provider::parse(Provider::Agy, include_str!("fixtures/agy_limit.json"));
    assert!(p.limit_hit && p.answer.is_none());
    let p = provider::parse(
        Provider::Claude,
        r#"{"type":"result","is_error":true,"api_error_status":null,"result":"Rate limit exceeded"}"#,
    );
    assert!(p.limit_hit);
    let p = provider::parse(
        Provider::Agy,
        r#"{"status":"ERROR","response":"tool failed"}"#,
    );
    assert!(!p.limit_hit && p.error.as_deref() == Some("ERROR: tool failed"));
    let p = provider::parse(
        Provider::Agy,
        r#"{"status":"ERROR","response":"Now main.rs.","error":"RESOURCE_EXHAUSTED: quota"}"#,
    );
    assert!(p.limit_hit && p.error.as_deref() == Some("ERROR: RESOURCE_EXHAUSTED: quota"));
}

#[test]
fn auth_errors_count_as_limits() {
    for (prov, out) in [
        (
            Provider::Claude,
            r#"{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}"#,
        ),
        (
            Provider::Agy,
            r#"{"status":"ERROR","response":"Authentication failed: unauthenticated"}"#,
        ),
        (Provider::Claude, "Error: Not logged in. Please run /login"),
    ] {
        assert!(provider::parse(prov, out).limit_hit, "{out}");
    }
}

#[test]
fn garbage_output() {
    for prov in [Provider::Claude, Provider::Agy] {
        let p = provider::parse(prov, "panic: boom");
        assert!(p.answer.is_none() && p.error.is_some() && !p.limit_hit);
    }
}

#[test]
fn env_strips_secrets_and_forces_no_telemetry() {
    const TELEMETRY: [&str; 5] = [
        "DISABLE_TELEMETRY",
        "DISABLE_ERROR_REPORTING",
        "DISABLE_FEEDBACK_COMMAND",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "DO_NOT_TRACK",
    ];
    const SECRETS: [&str; 4] = [
        "ANTHROPIC_API_KEY",
        "FOO_API_KEY",
        "FOO_AUTH_TOKEN",
        "GH_TOKEN",
    ];
    unsafe {
        for k in SECRETS {
            std::env::set_var(k, "x");
        }
        std::env::set_var("DISABLE_TELEMETRY", "0");
        std::env::set_var("DO_NOT_TRACK", "false");
    }
    let mut c = cfg();
    for allow in [SECRETS.to_vec(), vec![], TELEMETRY.to_vec()] {
        c.env_allow = allow
            .iter()
            .map(|s| s.to_string())
            .chain(["PATH".into()])
            .collect();
        let env = provider::env_for(&c, Provider::Claude);
        for k in SECRETS {
            assert!(!env.iter().any(|(n, _)| n == k), "{k} leaked");
        }
        for key in TELEMETRY {
            let vals: Vec<&str> = env
                .iter()
                .filter(|(k, _)| k == key)
                .map(|(_, v)| v.as_str())
                .collect();
            assert_eq!(vals, vec!["1"], "{key} with env_allow {allow:?}");
        }
        assert!(env.iter().any(|(n, _)| n == "PATH"));
    }
}
