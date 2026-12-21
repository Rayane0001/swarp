// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
use serde_json::{Value, json};

const SESSION: &str = "11111111-2222-4333-8444-555555555555";

/// One step of `agent` (the main agent when `None`) through the hook; returns what it is told.
fn step(dir: &std::path::Path, agent: Option<&str>, tool: Value) -> Option<String> {
    let mut input = json!({"session_id": SESSION, "cwd": "/work/repo", "tool_input": tool["tool_input"], "tool_response": tool["tool_response"]});
    if let Some(id) = agent {
        input["agent_id"] = id.into();
        input["agent_type"] = "fork".into();
    }
    let out = swarp::memory::hook(dir, &input.to_string()).unwrap()?;
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    Some(
        out["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .to_string(),
    )
}

fn edit(file: &str, start: u64, lines: &[&str]) -> Value {
    json!({"tool_input": {"file_path": file}, "tool_response": {"structuredPatch": [{"newStart": start, "lines": lines}]}})
}

#[test]
fn an_agent_learns_once_the_lines_the_others_changed_since_its_last_step() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    let read =
        json!({"tool_input": {"file_path": "/work/repo/a.rs"}, "tool_response": {"type": "text"}});
    assert_eq!(
        step(
            d,
            None,
            edit("/work/repo/a.rs", 1, &[" one", "-two", "+TWO", " three"])
        ),
        None
    );
    assert_eq!(
        step(d, Some("f1234567890"), read.clone()),
        None,
        "a new agent starts from now"
    );
    assert_eq!(
        step(d, None, edit("/work/repo/a.rs", 7, &[" x", " y", "+z"])),
        None,
        "its own writes are no news"
    );
    let created = json!({"tool_input": {"file_path": "/elsewhere/b.rs"}, "tool_response": {"structuredPatch": [], "content": "1\n2\n"}});
    assert_eq!(step(d, None, created), None);
    assert_eq!(
        step(
            d,
            Some("f1234567890"),
            edit("/work/repo/c.rs", 3, &["-old", "+new"])
        )
        .unwrap(),
        "Lines other agents changed since your last step:\nThe main agent changed:\na.rs:9\n+z\nThe main agent changed:\n/elsewhere/b.rs: new file of 2 lines\n"
    );
    assert_eq!(
        step(d, Some("f1234567890"), read.clone()),
        None,
        "told once"
    );
    assert_eq!(
        step(d, None, read).unwrap(),
        "Lines other agents changed since your last step:\nAgent fork f1234567 changed:\nc.rs:3\n-old\n+new\n"
    );
}

#[test]
fn a_long_write_is_cut_and_a_hook_input_without_session_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let lines: Vec<String> = (0..50).map(|i| format!("+{i}")).collect();
    step(
        tmp.path(),
        Some("a1"),
        json!({"tool_input": {}, "tool_response": {}}),
    );
    step(
        tmp.path(),
        None,
        edit(
            "/f",
            1,
            &lines.iter().map(String::as_str).collect::<Vec<_>>(),
        ),
    );
    let told = step(
        tmp.path(),
        Some("a1"),
        json!({"tool_input": {}, "tool_response": {}}),
    )
    .unwrap();
    assert!(told.ends_with("+38\n… 11 more lines\n"), "{told}");
    assert!(swarp::memory::hook(tmp.path(), r#"{"session_id":"../x"}"#).is_err());
    assert!(swarp::memory::hook(tmp.path(), "").is_err());
}
