use relay::config::{Config, Provider};
use relay::provider::{self, CallSpec, Effort};
use std::path::Path;

fn cfg() -> Config {
    toml::from_str(relay::config::DEFAULTS).unwrap()
}

fn argv(c: &Config, id: &str, effort: Effort, read_only: bool, resume: Option<&str>) -> Vec<String> {
    let m = c.models.iter().find(|m| m.id == id).unwrap();
    provider::argv(&CallSpec {
        model: m,
        effort,
        prompt: "P",
        schema: "{}",
        resume,
        read_only,
        guard_bin: Path::new("/x/a & b/relay"),
    })
}

fn after<'a>(a: &'a [String], flag: &str) -> &'a str {
    let i = a.iter().position(|x| x == flag).unwrap_or_else(|| panic!("{flag} missing in {a:?}"));
    &a[i + 1]
}

#[test]
fn claude_argv_bare() {
    let c = cfg();
    let a = argv(&c, "claude-opus", Effort::High, false, None);
    assert_eq!(&a[..3], &["claude", "-p", "P"]);
    assert!(a.contains(&"--strict-mcp-config".into()));
    assert!(a.contains(&"--disable-slash-commands".into()));
    assert!(!a.contains(&"--bare".into()));
    assert_eq!(after(&a, "--model"), "opus");
    assert_eq!(after(&a, "--effort"), "high");
    assert_eq!(after(&a, "--output-format"), "json");
    assert_eq!(after(&a, "--json-schema"), "{}");
    assert_eq!(after(&a, "--setting-sources"), "");
    let mcp: serde_json::Value = serde_json::from_str(after(&a, "--mcp-config")).unwrap();
    assert_eq!(mcp, serde_json::json!({"mcpServers": {}}));
    let s: serde_json::Value = serde_json::from_str(after(&a, "--settings")).unwrap();
    let h = &s["hooks"]["PreToolUse"][0];
    assert_eq!(h["matcher"], "*");
    assert_eq!(h["hooks"][0]["type"], "command");
    assert_eq!(h["hooks"][0]["command"], "'/x/a & b/relay' guard --format claude");
    assert!(!a.contains(&"--resume".into()));
}

#[test]
fn claude_argv_no_session_persistence() {
    let c = cfg();
    let a = argv(&c, "claude-opus", Effort::High, false, None);
    assert!(a.contains(&"--no-session-persistence".into()), "{a:?}");
    let ro = argv(&c, "claude-sonnet", Effort::Medium, true, Some("s1"));
    assert!(ro.contains(&"--no-session-persistence".into()), "{ro:?}");
}

#[test]
fn agy_effort_in_slug() {
    let c = cfg();
    let a = argv(&c, "agy-hydrogen", Effort::High, false, None);
    assert_eq!(&a[..3], &["agy", "-p", "P"]);
    assert_eq!(after(&a, "--model"), "gemini-4-hydrogen-high");
    assert_eq!(after(&a, "--agent"), "relay-worker");
    assert_eq!(after(&a, "--output-format"), "json");
    assert_eq!(after(&a, "--json-schema"), "{}");
    assert!(!a.contains(&"--effort".into()));
    let a = argv(&c, "agy-argon", Effort::Medium, false, None);
    assert_eq!(after(&a, "--model"), "gemini-4-argon-medium");
}

#[test]
fn read_only_tools() {
    let c = cfg();
    assert_eq!(after(&argv(&c, "claude-sonnet", Effort::High, true, None), "--allowedTools"), "Read,Glob,Grep");
    assert_eq!(
        after(&argv(&c, "claude-sonnet", Effort::High, false, None), "--allowedTools"),
        "Read,Glob,Grep,Edit,Write,Bash"
    );
    assert_eq!(after(&argv(&c, "agy-hydrogen", Effort::High, true, None), "--agent"), "relay-reader");
}

#[test]
fn resume_flags() {
    let c = cfg();
    assert_eq!(after(&argv(&c, "claude-opus", Effort::High, false, Some("s1")), "--resume"), "s1");
    assert_eq!(after(&argv(&c, "agy-opus", Effort::High, false, Some("c1")), "--conversation"), "c1");
}

#[test]
fn no_bypass_flags() {
    let c = cfg();
    for m in &c.models {
        for ro in [true, false] {
            for e in [Effort::Medium, Effort::High] {
                let a = argv(&c, &m.id, e, ro, Some("r"));
                let j = a.join(" ");
                for bad in ["dangerously", "yolo", "bypassPermissions"] {
                    assert!(!j.contains(bad), "{}: {bad} in {j}", m.id);
                }
                for w in &a {
                    for bad in ["low", "xhigh", "max"] {
                        assert!(w != bad && !w.ends_with(&format!("-{bad}")), "{}: effort {bad} in {j}", m.id);
                    }
                }
            }
        }
    }
}

#[test]
fn parse_fixtures() {
    let p = provider::parse(Provider::Claude, include_str!("fixtures/claude_result.json"));
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");
    assert_eq!(p.session.as_deref(), Some("6c1f0e8e-2b9a-4b8e-9d55-0d3c1a2b4c5d"));
    assert_eq!((p.input_tokens, p.output_tokens, p.cache_read_tokens), (4, 38, 15210));
    assert_eq!(p.cost_usd, Some(0.0712));
    assert!(!p.limit_hit);
    assert!(p.error.is_none());

    let p = provider::parse(Provider::Agy, include_str!("fixtures/agy_result.json"));
    assert_eq!(p.structured.as_ref().unwrap()["status"], "ok");
    assert_eq!(p.session.as_deref(), Some("8f4dd4fd-7a05-47d8-95e5-1091a5debbd9"));
    assert_eq!((p.input_tokens, p.output_tokens, p.cache_read_tokens), (9688, 53, 0));
    assert_eq!(p.cost_usd, None);
    assert!(!p.limit_hit);
}

#[test]
fn limit_detection() {
    let p = provider::parse(Provider::Claude, include_str!("fixtures/claude_limit.json"));
    assert!(p.limit_hit);
    assert!(p.structured.is_none());
    assert!(p.error.is_some());
    assert_eq!(p.session.as_deref(), Some("6c1f0e8e-2b9a-4b8e-9d55-0d3c1a2b4c5e"));
    let p = provider::parse(Provider::Agy, include_str!("fixtures/agy_limit.json"));
    assert!(p.limit_hit);
    assert!(p.structured.is_none());
    let p = provider::parse(
        Provider::Claude,
        r#"{"type":"result","is_error":true,"api_error_status":null,"result":"Rate limit exceeded"}"#,
    );
    assert!(p.limit_hit);
    let p = provider::parse(Provider::Agy, r#"{"status":"ERROR","response":"tool failed"}"#);
    assert!(!p.limit_hit);
    assert!(p.error.is_some());
}

#[test]
fn garbage_output() {
    for prov in [Provider::Claude, Provider::Agy] {
        let p = provider::parse(prov, "panic: boom");
        assert!(p.structured.is_none());
        assert!(p.error.is_some());
        assert!(!p.limit_hit);
    }
}

#[test]
fn env_strips_keys() {
    unsafe {
        std::env::set_var("ANTHROPIC_API_KEY", "x");
        std::env::set_var("FOO_API_KEY", "x");
        std::env::set_var("FOO_AUTH_TOKEN", "x");
        std::env::set_var("GH_TOKEN", "x");
    }
    let mut c = cfg();
    c.env_allow.extend(["ANTHROPIC_API_KEY", "FOO_API_KEY", "FOO_AUTH_TOKEN"].map(String::from));
    let env = provider::env(&c);
    let has = |k: &str| env.iter().any(|(n, _)| n == k);
    for k in ["ANTHROPIC_API_KEY", "FOO_API_KEY", "FOO_AUTH_TOKEN", "GH_TOKEN"] {
        assert!(!has(k), "{k} leaked");
    }
    assert!(has("PATH"));
}

#[test]
fn agy_parses_json_from_response_when_structured_output_absent() {
    let single = r#"{"conversation_id":"8f4dd4fd-7a05-47d8-95e5-1091a5debbd9","status":"SUCCESS","response":"{\"status\":\"done\",\"summary\":\"ok\",\"files_changed\":[\"x.txt\"]}\n","usage":{"input_tokens":10,"output_tokens":5,"cache_read_tokens":0}}"#;
    let p = provider::parse(Provider::Agy, single);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");
    assert_eq!(p.structured.as_ref().unwrap()["files_changed"][0], "x.txt");

    let multi_turn = r#"{"conversation_id":"011bf159-6964-4269-8bc2-96b3e6e1d3fe","status":"SUCCESS","response":"{\"status\":\"done\",\"summary\":\"first\",\"files_changed\":[]}\nThe task is complete.\n\n{\"status\":\"done\",\"summary\":\"final\",\"files_changed\":[\"x.txt\"]}\n","num_turns":4,"usage":{"input_tokens":20,"output_tokens":10,"cache_read_tokens":5}}"#;
    let p = provider::parse(Provider::Agy, multi_turn);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["summary"], "first");
    assert_eq!(p.structured.as_ref().unwrap()["files_changed"], serde_json::json!([]));

    let plain = r#"{"conversation_id":"c1","status":"SUCCESS","response":"not json at all"}"#;
    let p = provider::parse(Provider::Agy, plain);
    assert!(p.structured.is_none());
    assert_eq!(p.error.as_deref(), Some("missing structured_output"));
}

#[test]
fn agy_fallback_rejects_prose_and_allows_fenced_json() {
    let prose = r#"{"conversation_id":"c1","status":"SUCCESS","response":"I did not finish, ignore this:\n{\"status\":\"done\",\"summary\":\"spoof\",\"files_changed\":[]}"}"#;
    let p = provider::parse(Provider::Agy, prose);
    assert!(p.structured.is_none(), "prose with embedded JSON must fail closed");
    assert_eq!(p.error.as_deref(), Some("missing structured_output"));

    let two_objs = r#"{"conversation_id":"c1","status":"SUCCESS","response":"{\"status\":\"done\"}\n{\"status\":\"blocked\"}"}"#;
    let p = provider::parse(Provider::Agy, two_objs);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");

    let fenced = r#"{"conversation_id":"c1","status":"SUCCESS","response":"  ```json\n{\"status\":\"done\",\"summary\":\"ok\",\"files_changed\":[\"a.rs\"]}\n```  "}"#;
    let p = provider::parse(Provider::Agy, fenced);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");
    assert_eq!(p.structured.as_ref().unwrap()["files_changed"][0], "a.rs");
}

#[test]
fn auth_errors_trigger_limit_hit() {
    let claude_auth = r#"{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}"#;
    let p = provider::parse(Provider::Claude, claude_auth);
    assert!(p.limit_hit, "claude auth error must set limit_hit");

    let agy_auth = r#"{"status":"ERROR","response":"Authentication failed: unauthenticated"}"#;
    let p = provider::parse(Provider::Agy, agy_auth);
    assert!(p.limit_hit, "agy auth error must set limit_hit");

    let raw_auth = "Error: Not logged in. Please run /login";
    let p = provider::parse(Provider::Claude, raw_auth);
    assert!(p.limit_hit, "raw auth error must set limit_hit");
}

#[test]
fn agy_parses_leading_json_before_duplicate_and_prose() {
    let real_shape = r#"{"conversation_id":"7f8f3983-b90a-42af-b991-45f056771e99","status":"SUCCESS","response":"{\"status\": \"done\", \"summary\": \"Created x.txt at the repository root containing hello.\", \"files_changed\": [\"x.txt\"]}\n{\"status\": \"done\", \"summary\": \"Created x.txt at the repository root containing hello.\", \"files_changed\": [\"x.txt\"]}\n`x.txt` has been created at `/tmp/fake-tmp/a \u0026 b/repo/x.txt` containing `hello`, but no `finish` tool is available in my tool declarations (`run_command`, `read_file`, `write_file`, `edit_file`, `manage_task`).\n\n```json\n{\"status\": \"done\", \"summary\": \"Created x.txt at the repository root containing hello.\", \"files_changed\": [\"x.txt\"]}\n```\n{\"status\": \"done\", \"summary\": \"Created x.txt at the repository root containing hello. Note: no finish tool is available in the tool declarations.\", \"files_changed\": [\"x.txt\"]}\n","duration_seconds":18.32156563,"num_turns":4,"usage":{"input_tokens":18992,"output_tokens":1519,"thinking_tokens":1098,"cache_read_tokens":20232,"total_tokens":20511}}"#;
    let p = provider::parse(Provider::Agy, real_shape);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");
    assert_eq!(
        p.structured.as_ref().unwrap()["summary"],
        "Created x.txt at the repository root containing hello."
    );
    assert_eq!(p.structured.as_ref().unwrap()["files_changed"][0], "x.txt");

    let fenced_then_prose = r#"{"conversation_id":"c1","status":"SUCCESS","response":"  ```json\n{\"status\":\"done\",\"summary\":\"ok\",\"files_changed\":[\"b.rs\"]}\n```\nExtra trailing prose."}"#;
    let p = provider::parse(Provider::Agy, fenced_then_prose);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");
    assert_eq!(p.structured.as_ref().unwrap()["files_changed"][0], "b.rs");

    let prose_before_fence = r#"{"conversation_id":"c1","status":"SUCCESS","response":"Here it is:\n```json\n{\"status\":\"done\"}\n```"}"#;
    let p = provider::parse(Provider::Agy, prose_before_fence);
    assert!(p.structured.is_none());
    assert_eq!(p.error.as_deref(), Some("missing structured_output"));

    let array_before_obj = r#"{"conversation_id":"c1","status":"SUCCESS","response":"[1,2]\n{\"status\":\"done\"}"}"#;
    let p = provider::parse(Provider::Agy, array_before_obj);
    assert!(p.structured.is_none());
    assert_eq!(p.error.as_deref(), Some("missing structured_output"));
}

#[test]
fn claude_parses_result_json_when_structured_output_absent_on_tool_use() {
    let real_with_structured = r#"{"duration_api_ms":5865,"stop_reason":"tool_use","session_id":"0d9c24cf-3e0b-457c-ad40-bb8b66fa3549","total_cost_usd":0.1401712,"usage":{"input_tokens":6,"cache_creation_input_tokens":15191,"cache_read_input_tokens":29196,"output_tokens":639},"permission_denials":[],"is_error":false,"num_turns":6,"subtype":"success","api_error_status":null,"result":"{\"status\":\"done\",\"summary\":\"ok\",\"files_changed\":[\"calc.sh\"]}","structured_output":{"status":"done","summary":"ok","files_changed":["calc.sh"]},"type":"result"}"#;
    let p = provider::parse(Provider::Claude, real_with_structured);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");

    let tool_use_no_structured = r#"{"duration_api_ms":5865,"stop_reason":"tool_use","session_id":"0d9c24cf-3e0b-457c-ad40-bb8b66fa3549","total_cost_usd":0.14,"usage":{"input_tokens":6,"cache_read_input_tokens":29196,"output_tokens":639},"is_error":false,"num_turns":6,"subtype":"success","api_error_status":null,"result":"{\"status\":\"done\",\"summary\":\"ok\",\"files_changed\":[\"calc.sh\"]}","structured_output":null,"type":"result"}"#;
    let p = provider::parse(Provider::Claude, tool_use_no_structured);
    assert!(p.error.is_none(), "{:?}", p.error);
    assert_eq!(p.structured.as_ref().unwrap()["status"], "done");
    assert_eq!(p.structured.as_ref().unwrap()["files_changed"][0], "calc.sh");

    let tool_use_prose_no_structured = r#"{"stop_reason":"tool_use","session_id":"s1","is_error":false,"subtype":"success","result":"Stopped mid-tool without JSON","type":"result"}"#;
    let p = provider::parse(Provider::Claude, tool_use_prose_no_structured);
    assert!(p.structured.is_none());
    assert_eq!(p.error.as_deref(), Some("missing structured_output"));
}

#[test]
fn agy_argv_disables_slash_commands_and_effort_fallback() {
    let mut c = cfg();
    let a = argv(&c, "agy-hydrogen", Effort::High, false, None);
    assert!(a.contains(&"--disable-slash-commands".into()), "{a:?}");

    c.models.push(relay::config::ModelCfg {
        id: "agy-no-effort".into(),
        provider: Provider::Agy,
        model: "gemini-custom".into(),
        tier: 2,
        family: "gemini".into(),
        pool: "Gemini Models".into(),
    });
    let b = argv(&c, "agy-no-effort", Effort::Medium, true, None);
    assert_eq!(after(&b, "--model"), "gemini-custom");
    assert_eq!(after(&b, "--effort"), "medium");
}

#[test]
fn env_disables_telemetry_regardless_of_parent_or_config() {
    const TELEMETRY_KEYS: [&str; 5] = [
        "DISABLE_TELEMETRY",
        "DISABLE_ERROR_REPORTING",
        "DISABLE_FEEDBACK_COMMAND",
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
        "DO_NOT_TRACK",
    ];
    unsafe {
        std::env::set_var("DISABLE_TELEMETRY", "0");
        std::env::set_var("DO_NOT_TRACK", "false");
        std::env::remove_var("DISABLE_ERROR_REPORTING");
        std::env::remove_var("DISABLE_FEEDBACK_COMMAND");
        std::env::remove_var("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC");
    }

    let mut c = cfg();
    c.env_allow.clear();
    let empty_allow_env = provider::env(&c);
    for key in TELEMETRY_KEYS {
        let vals: Vec<&str> = empty_allow_env
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(vals, vec!["1"], "{key} with empty env_allow: {vals:?}");
    }

    c.env_allow = TELEMETRY_KEYS.iter().map(|s| (*s).to_string()).collect();
    let allowed_env = provider::env(&c);
    for key in TELEMETRY_KEYS {
        let vals: Vec<&str> = allowed_env
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(vals, vec!["1"], "{key} with allowlisted parent override: {vals:?}");
    }

    unsafe {
        std::env::remove_var("DISABLE_TELEMETRY");
        std::env::remove_var("DO_NOT_TRACK");
    }
}
