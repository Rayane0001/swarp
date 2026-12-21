// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
use swarp::host;

#[test]
fn install_claude_chains_statusline() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::create_dir_all(h.join(".claude")).unwrap();
    let original = r#"{"statusLine":{"type":"command","command":"foo 'bar'"},"other":1}"#;
    std::fs::write(h.join(".claude/settings.json"), original).unwrap();
    let written = host::install(h, |b| b == "claude").unwrap();
    assert!(!written.is_empty());
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(h.join(".claude/settings.json")).unwrap())
            .unwrap();
    assert_eq!(
        s["statusLine"]["command"],
        "swarp statusline --chain 'foo '\\''bar'\\'''"
    );
    assert_eq!(s["statusLine"]["type"], "command");
    assert_eq!(s["other"], 1);
    assert_eq!(
        s["hooks"]["PostToolUse"],
        serde_json::json!([{"matcher": "*", "hooks": [{"type": "command", "command": "swarp memory"}]}])
    );
    assert_eq!(
        std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(),
        original
    );
    host::install(h, |b| b == "claude").unwrap();
    let skill = std::fs::read_to_string(h.join(".claude/skills/swarp/SKILL.md")).unwrap();
    assert!(skill.contains("name: swarp") && skill.contains("subagent_type: fork"));
    let after = std::fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    host::install(h, |b| b == "claude").unwrap();
    assert_eq!(
        std::fs::read_to_string(h.join(".claude/settings.json")).unwrap(),
        after
    );
    assert_eq!(
        std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(),
        original
    );
}

#[test]
fn install_claude_without_statusline() {
    let home = tempfile::tempdir().unwrap();
    host::install(home.path(), |b| b == "claude").unwrap();
    let s: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(s["statusLine"]["command"], "swarp statusline");
}

#[test]
fn install_adds_the_memory_hook_beside_existing_hooks_and_an_installed_statusline() {
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join(".claude/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let before = r#"{"statusLine":{"type":"command","command":"swarp statusline"},"hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"mine"}]}]}}"#;
    std::fs::write(&settings, before).unwrap();
    host::install(home.path(), |b| b == "claude").unwrap();
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    let commands: Vec<_> = s["hooks"]["PostToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["hooks"][0]["command"].as_str().unwrap())
        .collect();
    assert_eq!(commands, ["mine", "swarp memory"]);
    assert_eq!(s["statusLine"]["command"], "swarp statusline");
    assert!(
        !settings.with_extension("json.bak").exists(),
        "settings swarp already tapped are not the backup"
    );
}

#[test]
fn skills_have_no_anchoring() {
    let s = include_str!("../skills/swarp.md").to_lowercase();
    for a in ["e.g.", "for example", "such as", "like this", "hint"] {
        assert!(!s.contains(a), "{a} in the skill");
    }
}

#[test]
fn install_needs_a_coordinator_on_path() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let install = || {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_swarp"))
            .args(["host", "install"])
            .env("HOME", home.path())
            .env("PATH", &bin)
            .output();
        o.unwrap().status.code()
    };
    assert_eq!(install(), Some(2));
    assert!(!home.path().join(".claude").exists());
    let fake = bin.join("claude");
    std::fs::write(&fake, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(install(), Some(0));
    assert!(home.path().join(".claude/skills/swarp/SKILL.md").exists());
}

#[test]
fn install_puts_the_skill_where_each_coordinator_reads_it() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let written = host::install(h, |b| b == "codex" || b == "opencode" || b == "agy").unwrap();
    assert_eq!(
        written,
        [
            h.join(".gemini/config/skills/swarp/SKILL.md"),
            h.join(".agents/skills/swarp/SKILL.md")
        ]
    );
    assert!(
        !h.join(".claude").exists(),
        "Claude Code settings only change when claude is installed"
    );
}

#[test]
fn help_credits_the_author() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_swarp"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("swarp by Rayane Rousseau, MIT License"));
}
