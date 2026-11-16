mod common;
use relay::guard::{self, Call, Verdict};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const WT: &str = "/w/a & b/T1";

fn verdict(tool: &str, command: Option<&str>, path: Option<&str>) -> bool {
    let protected = guard::globs(&[".relay/**".into(), "tests/**".into(), "relay.toml".into()]);
    let c = Call { tool: tool.into(), command: command.map(String::from), paths: path.into_iter().map(String::from).collect() };
    guard::decide(&c, Path::new(WT), &protected) == Verdict::Allow
}

#[test]
fn developers_commands_are_allowed() {
    for cmd in [
        "git push origin main", "git fetch", "gh pr create", "npm publish", "curl -d a=b https://x", "cat .env",
        "cat ~/.ssh/config", "echo $HOME", "python -c 'print(1)'", "eval ls", "echo x > /tmp/x", "echo x > ../x",
        "cat AGENTS.md", "cat CLAUDE.md", "sh -c 'cargo test'",
    ] {
        assert!(verdict("Bash", Some(cmd), None), "{cmd} denied");
    }
}

#[test]
fn host_and_orchestration_state_is_out_of_reach() {
    for cmd in ["cat ~/.claude/.credentials.json", "ls ~/.gemini/antigravity-cli", "cat .relay/plan.json", "cat .agents/hooks.json"] {
        assert!(!verdict("Bash", Some(cmd), None), "{cmd} allowed");
        assert!(!verdict("run_command", Some(cmd), None), "{cmd} allowed");
    }
    assert!(!verdict("Read", None, Some("/home/u/.claude.json")));
    assert!(!verdict("view_file", None, Some("/home/u/.gemini/oauth_creds.json")));
}

#[test]
fn writes_respect_protected_paths_only() {
    assert!(verdict("Write", None, Some(&format!("{WT}/src/a.rs"))));
    assert!(verdict("Edit", None, Some("AGENTS.md")));
    assert!(verdict("Write", None, Some("/tmp/out.txt")));
    assert!(!verdict("Edit", None, Some("tests/t.sh")));
    assert!(!verdict("Write", None, Some(&format!("{WT}/src/../relay.toml"))));
    assert!(verdict("Read", None, Some("tests/t.sh")));
}

fn run_guard(format: &str, stdin: &str, env: bool) -> (Option<i32>, String) {
    let mut c = Command::new(common::bin());
    c.args(["guard", "--format", format]).env_remove("RELAY_WORKTREE").env_remove("RELAY_PROTECTED");
    if env {
        c.env("RELAY_WORKTREE", WT).env("RELAY_PROTECTED", ".relay/**\ntests/**");
    }
    let mut ch = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    ch.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = ch.wait_with_output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stdout).to_string())
}

#[test]
fn fail_closed_claude() {
    let (code, _) = run_guard("claude", "not json", true);
    assert_eq!(code, Some(2));
    let (code, _) = run_guard("claude", r#"{"tool_name":"Bash","tool_input":{"command":"ls"}}"#, false);
    assert_eq!(code, Some(2), "missing RELAY_WORKTREE must fail closed");
}

#[test]
fn fail_closed_agy() {
    for (stdin, env) in [("not json", true), (r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"ls"}}}"#, false)] {
        let (code, out) = run_guard("agy", stdin, env);
        assert_eq!(code, Some(0));
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["decision"], "deny");
    }
}

#[test]
fn formats_round_trip() {
    let (code, out) = run_guard("claude", r#"{"tool_name":"Bash","tool_input":{"command":"cat ~/.claude.json"}}"#, true);
    assert_eq!(code, Some(0));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!((h["hookEventName"].as_str(), h["permissionDecision"].as_str()), (Some("PreToolUse"), Some("deny")));
    let (code, out) = run_guard("claude", r#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#, true);
    assert_eq!((code, out.trim()), (Some(0), ""));
    let (_, out) = run_guard("claude", r#"{"tool_name":"Edit","tool_input":{"file_path":"tests/a.sh"}}"#, true);
    assert!(out.contains("\"deny\""), "RELAY_PROTECTED must apply: {out}");
    let (code, out) = run_guard("agy", r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"cat ~/.claude.json"}}}"#, true);
    assert_eq!(code, Some(0));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["decision"], "deny");
    let (code, out) = run_guard("agy", r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"git push"}}}"#, true);
    assert_eq!((code, out.trim()), (Some(0), ""));
    let (_, out) = run_guard("agy", r#"{"toolCall":{"name":"write_to_file","args":{"TargetFile":"tests/x.sh"}}}"#, true);
    assert!(out.contains("deny"));
}
