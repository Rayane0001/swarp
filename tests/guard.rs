// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
mod common;
use std::io::Write;
use std::process::{Command, Stdio};
use swarp::guard::{self, Call, Verdict};

fn allowed(tool: &str, command: Option<&str>, path: Option<&str>) -> bool {
    let c = Call {
        tool: tool.into(),
        command: command.map(String::from),
        paths: path.into_iter().map(String::from).collect(),
    };
    guard::decide(&c) == Verdict::Allow
}

#[test]
fn developers_commands_and_files_are_allowed() {
    for cmd in [
        "git push origin main",
        "git fetch",
        "gh pr create",
        "npm publish",
        "curl -d a=b https://x",
        "cat .env",
        "cat ~/.ssh/config",
        "echo $HOME",
        "python -c 'print(1)'",
        "eval ls",
        "echo x > ../x",
        "sh -c 'cargo test'",
    ] {
        assert!(allowed("Bash", Some(cmd), None), "{cmd} denied");
    }
    for path in [
        "src/a.rs",
        "tests/t.sh",
        "swarp.toml",
        "/tmp/out.txt",
        "AGENTS.md",
        "/home/u/projects/swarp/src/main.rs",
    ] {
        assert!(allowed("Write", None, Some(path)), "{path} denied");
    }
}

#[test]
fn host_and_orchestration_state_is_out_of_reach() {
    for cmd in [
        "cat ~/.claude/.credentials.json",
        "ls ~/.gemini/antigravity-cli",
        "cat .swarp/ledger.jsonl",
        "cat .agents/hooks.json",
        "cat ~/.config/swarp/config.toml",
        "cat ~/.cache/swarp/model-record.json",
        "cat ~/.cache/swarp/resolved-models.json",
    ] {
        assert!(!allowed("Bash", Some(cmd), None), "{cmd} allowed");
        assert!(!allowed("run_command", Some(cmd), None), "{cmd} allowed");
    }
    assert!(!allowed("Read", None, Some("/home/u/.claude.json")));
    assert!(!allowed(
        "view_file",
        None,
        Some("/home/u/.GEMINI/oauth_creds.json")
    ));
}

fn run_guard(format: &str, stdin: &str) -> (Option<i32>, String) {
    let mut ch = Command::new(common::bin())
        .args(["guard", "--format", format])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    ch.stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let o = ch.wait_with_output().unwrap();
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stdout).to_string(),
    )
}

fn agy_denies(out: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(out).unwrap()["decision"] == "deny"
}

#[test]
fn unreadable_payloads_fail_closed() {
    assert_eq!(run_guard("claude", "not json").0, Some(2));
    let (code, out) = run_guard("agy", "not json");
    assert_eq!(code, Some(0));
    assert!(agy_denies(&out));
}

#[test]
fn formats_round_trip() {
    let (code, out) = run_guard(
        "claude",
        r#"{"tool_name":"Bash","tool_input":{"command":"cat ~/.claude.json"}}"#,
    );
    assert_eq!(code, Some(0));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let h = &v["hookSpecificOutput"];
    assert_eq!(
        (
            h["hookEventName"].as_str(),
            h["permissionDecision"].as_str()
        ),
        (Some("PreToolUse"), Some("deny"))
    );
    let (code, out) = run_guard(
        "claude",
        r#"{"tool_name":"Bash","tool_input":{"command":"cargo test"}}"#,
    );
    assert_eq!((code, out.trim()), (Some(0), ""));
    let (_, out) = run_guard(
        "agy",
        r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"cat ~/.claude.json"}}}"#,
    );
    assert!(agy_denies(&out));
    let (code, out) = run_guard(
        "agy",
        r#"{"toolCall":{"name":"run_command","args":{"CommandLine":"git push"}}}"#,
    );
    assert_eq!((code, out.trim()), (Some(0), ""));
    let (_, out) = run_guard(
        "agy",
        r#"{"toolCall":{"name":"write_to_file","args":{"TargetFile":".agents/hooks.json"}}}"#,
    );
    assert!(agy_denies(&out));
}

#[test]
fn piece_scope_restricts_writes_but_allows_reads_and_symlinks() {
    let tmp = tempfile::tempdir().unwrap();
    let real_repo = tmp.path().join("real");
    std::fs::create_dir_all(real_repo.join("src/lib/fr")).unwrap();
    std::fs::create_dir_all(real_repo.join("src/lib/fr2")).unwrap();
    let link_repo = tmp.path().join("link");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real_repo, &link_repo).unwrap();

    let scope = guard::Scope {
        repo_root: real_repo.clone(),
        allowed_files: vec!["src/a.ts".into(), "src/lib/fr".into()],
    };
    let check = |tool: &str, path: &str| {
        guard::decide_with_scope(
            &Call {
                tool: tool.into(),
                command: None,
                paths: vec![path.into()],
            },
            Some(&scope),
        )
    };
    assert_eq!(check("edit_file", "src/a.ts"), Verdict::Allow);
    assert_eq!(check("write_file", "src/lib/fr/new.ts"), Verdict::Allow);
    #[cfg(unix)]
    assert_eq!(
        check(
            "write_file",
            &link_repo.join("src/lib/fr/new.ts").to_string_lossy()
        ),
        Verdict::Allow,
        "symlinked repo root must match canonical root"
    );
    // Sibling prefix (`fr2` vs `fr`), other repo files, and paths outside repo are denied for writes.
    assert!(matches!(
        check("write_file", "src/lib/fr2/x.ts"),
        Verdict::Deny(_)
    ));
    assert!(matches!(check("Edit", "src/b.ts"), Verdict::Deny(_)));
    assert!(matches!(check("Write", "../outside.txt"), Verdict::Deny(_)));
    // Reads outside piece files remain allowed.
    assert_eq!(check("read_file", "src/b.ts"), Verdict::Allow);
    assert_eq!(check("Read", "AGENTS.md"), Verdict::Allow);
}
