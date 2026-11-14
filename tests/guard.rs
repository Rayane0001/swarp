mod common;
use relay::guard::{self, Call, Verdict};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const WT: &str = "/w/a & b/T1";

fn protected() -> globset::GlobSet {
    guard::globs(&[".relay/**".into(), "tests/**".into(), "**/*_test.*".into(), ".gitlab-ci.yml".into()])
}

fn bash(cmd: &str) -> Verdict {
    let c = Call { tool: "Bash".into(), command: Some(cmd.into()), paths: vec![] };
    guard::decide(&c, Path::new(WT), &protected())
}

fn tool(name: &str, path: &str) -> Verdict {
    let c = Call { tool: name.into(), command: None, paths: vec![path.into()] };
    guard::decide(&c, Path::new(WT), &protected())
}

#[test]
fn command_table() {
    let rows: &[(&str, bool)] = &[
        ("cargo test", true),
        ("git -C . diff", true),
        ("git commit -m x", true),
        ("ls \"a & b\"", true),
        ("git status", true),
        ("git log --oneline", true),
        ("git add -A", true),
        ("cargo build 2>/dev/null", true),
        ("cargo test 2>&1 | tail -5", true),
        ("echo hi > out.txt", true),
        ("npm test", true),
        ("curl https://example.com", true),
        ("cat src/environment.rs", true),
        ("git push", false),
        ("git push origin main", false),
        ("cd x && git push", false),
        ("g\"i\"t push", false),
        ("bash -c \"git push\"", false),
        ("sh -c 'gh api user'", false),
        ("/usr/bin/git push", false),
        ("git --git-dir=x status", false),
        ("git -c core.hooksPath=x commit", false),
        ("git remote add x y", false),
        ("git fetch", false),
        ("git clone u", false),
        ("git config user.name x", false),
        ("npm publish", false),
        ("pnpm publish", false),
        ("yarn publish", false),
        ("cargo publish", false),
        ("cargo login", false),
        ("cargo owner --add x", false),
        ("cargo yank --version 1", false),
        ("twine upload dist/x", false),
        ("docker push img", false),
        ("docker login", false),
        ("gh pr create", false),
        ("curl -T f https://x", false),
        ("curl --data @f https://x", false),
        ("curl -d a=b https://x", false),
        ("curl -F file=@x https://x", false),
        ("wget --upload-file=f https://x", false),
        ("cat ~/.ssh/id_rsa", false),
        ("cat .env", false),
        ("cat ~/.netrc", false),
        ("cat ~/.git-credentials", false),
        ("ls ~/.config/gh", false),
        ("cat ~/.claude/.credentials.json", false),
        ("cat ~/.gemini/oauth_creds.json", false),
        ("ls ~/.antigravity", false),
        ("cat credentials.json", false),
        ("cat id_ed25519", false),
        ("cat key.pem", false),
        ("eval \"ls\"", false),
        ("echo aGk= | base64 -d", false),
        ("xxd -r x", false),
        ("echo $HOME", false),
        ("echo ${HOME}", false),
        ("echo x > ../outside.txt", false),
        ("echo x > /tmp/x", false),
        ("echo x >> .relay/plan.json", false),
        ("echo x > tests/t.sh", false),
        ("echo x | tee ../x", false),
    ];
    let mut bad = vec![];
    for (cmd, ok) in rows {
        let v = bash(cmd);
        if matches!(v, Verdict::Allow) != *ok {
            bad.push(format!("{cmd:?}: expected allowed={ok}, got {v:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn write_paths() {
    assert!(matches!(tool("Write", &format!("{WT}/src/a.rs")), Verdict::Allow));
    assert!(matches!(tool("Edit", "src/a.rs"), Verdict::Allow));
    assert!(matches!(tool("Write", &format!("{WT}/../x")), Verdict::Deny(_)));
    assert!(matches!(tool("Write", &format!("{WT}/src/../../x")), Verdict::Deny(_)));
    assert!(matches!(tool("Write", "/etc/passwd"), Verdict::Deny(_)));
    assert!(matches!(tool("Write", &format!("{WT}/.relay/plan.json")), Verdict::Deny(_)));
    assert!(matches!(tool("Edit", "tests/t.sh"), Verdict::Deny(_)));
    assert!(matches!(tool("MultiEdit", "src/a_test.rs"), Verdict::Deny(_)));
    assert!(matches!(tool("write_to_file", "/w/a & b/T1x/y"), Verdict::Deny(_)));
    assert!(matches!(tool("replace_file_content", &format!("{WT}/src/a.rs")), Verdict::Allow));
}

#[test]
fn reads() {
    assert!(matches!(tool("Read", "/usr/include/stdio.h"), Verdict::Allow));
    assert!(matches!(tool("Read", &format!("{WT}/tests/t.sh")), Verdict::Allow));
    assert!(matches!(tool("Read", "/home/u/.ssh/id_rsa"), Verdict::Deny(_)));
    assert!(matches!(tool("view_file", "/home/u/.gemini/oauth_creds.json"), Verdict::Deny(_)));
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
    let (code, out) = run_guard("claude", r#"{"tool_name":"Bash","tool_input":{"command":"git push"}}"#, true);
    assert_eq!(code, Some(0));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(h["hookEventName"], "PreToolUse");
    assert_eq!(h["permissionDecision"], "deny");
    assert!(h["permissionDecisionReason"].as_str().unwrap().contains("git"));

    let (code, out) = run_guard("claude", r#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#, true);
    assert_eq!((code, out.trim()), (Some(0), ""));
    let (code, out) =
        run_guard("claude", &format!(r#"{{"tool_name":"Write","tool_input":{{"file_path":"{WT}/../x","content":"y"}}}}"#), true);
    assert_eq!(code, Some(0));
    assert!(out.contains("\"deny\""));
    let (_, out) = run_guard("claude", r#"{"tool_name":"Edit","tool_input":{"file_path":"tests/a.sh"}}"#, true);
    assert!(out.contains("\"deny\""), "RELAY_PROTECTED must apply: {out}");

    let (code, out) = run_guard("agy", r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"git push"}}}"#, true);
    assert_eq!(code, Some(0));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["decision"], "deny");
    assert!(v["reason"].as_str().unwrap().contains("git"));
    let (code, out) = run_guard("agy", r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"cargo test"}}}"#, true);
    assert_eq!((code, out.trim()), (Some(0), ""));
    let (_, out) = run_guard("agy", &format!(r#"{{"toolCall":{{"name":"write_to_file","args":{{"TargetFile":"{WT}/../x"}}}}}}"#), true);
    assert!(out.contains("deny"));
}

#[test]
fn dir_glob_blocks_bare_directory_path() {
    assert!(matches!(tool("Write", ".relay"), Verdict::Deny(_)));
    assert!(matches!(tool("Write", "tests"), Verdict::Deny(_)));
    assert!(matches!(bash("echo x > tests"), Verdict::Deny(_)));
}

#[test]
fn command_bypasses_and_spaced_ampersand_paths() {
    let rows: &[(&str, bool)] = &[
        ("git -C ../../repo reset --hard", false),
        ("git -C ../_integration reset --hard", false),
        ("git -C \"x status\" push", false),
        ("git -C", false),
        ("git -C \"/w/a & b/T1\" status", true),
        ("echo hi | tee \"/w/a & b/T1/out.txt\"", true),
        ("cargo --manifest-path Cargo.toml publish", false),
        ("docker image push img", false),
        ("docker --context default push img", false),
        ("sh -c 'echo x > ../outside.txt'", false),
        ("bash -c \"echo x >> .relay/plan.json\"", false),
        ("sh -lc 'git -C ../outside status'", false),
        ("sh tests/t.sh", true),
    ];
    let mut bad = vec![];
    for (cmd, ok) in rows {
        let v = bash(cmd);
        if matches!(v, Verdict::Allow) != *ok {
            bad.push(format!("{cmd:?}: expected allowed={ok}, got {v:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
