use relay::host;

#[test]
fn install_claude_chains_statusline() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::create_dir_all(h.join(".claude")).unwrap();
    let original = r#"{"statusLine":{"type":"command","command":"foo 'bar'"},"other":1}"#;
    std::fs::write(h.join(".claude/settings.json"), original).unwrap();
    let written = host::install(h).unwrap();
    assert!(!written.is_empty());
    let s: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(h.join(".claude/settings.json")).unwrap()).unwrap();
    assert_eq!(s["statusLine"]["command"], "relay statusline --chain 'foo '\\''bar'\\'''");
    assert_eq!(s["statusLine"]["type"], "command");
    assert_eq!(s["other"], 1);
    assert_eq!(s["hooks"]["PostToolUse"], serde_json::json!([{"matcher": "*", "hooks": [{"type": "command", "command": "relay memory"}]}]));
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(), original);
    std::fs::create_dir_all(h.join(".claude/skills/relay-run")).unwrap();
    std::fs::create_dir_all(h.join(".claude/agents")).unwrap();
    std::fs::write(h.join(".claude/agents/relay-worker.md"), "").unwrap();
    host::install(h).unwrap();
    assert!(!h.join(".claude/skills/relay-run").exists(), "old skills must be removed");
    let skill = std::fs::read_to_string(h.join(".claude/skills/relay/SKILL.md")).unwrap();
    assert!(skill.contains("name: relay") && skill.contains("subagent_type: fork"));
    assert!(!h.join(".claude/agents/relay-worker.md").exists(), "the old worker subagent must be removed");
    let after = std::fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    host::install(h).unwrap();
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json")).unwrap(), after);
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(), original);
}

#[test]
fn install_claude_without_statusline() {
    let home = tempfile::tempdir().unwrap();
    host::install(home.path()).unwrap();
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap()).unwrap();
    assert_eq!(s["statusLine"]["command"], "relay statusline");
}

#[test]
fn install_adds_the_memory_hook_beside_existing_hooks_and_an_installed_statusline() {
    let home = tempfile::tempdir().unwrap();
    let settings = home.path().join(".claude/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let before = r#"{"statusLine":{"type":"command","command":"relay statusline"},"hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"mine"}]}]}}"#;
    std::fs::write(&settings, before).unwrap();
    host::install(home.path()).unwrap();
    let s: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    let commands: Vec<_> = s["hooks"]["PostToolUse"].as_array().unwrap().iter().map(|h| h["hooks"][0]["command"].as_str().unwrap()).collect();
    assert_eq!(commands, ["mine", "relay memory"]);
    assert_eq!(s["statusLine"]["command"], "relay statusline");
    assert!(!settings.with_extension("json.bak").exists(), "settings relay already tapped are not the backup");
}

#[test]
fn skills_have_no_anchoring() {
    let s = include_str!("../skills/relay.md").to_lowercase();
    for a in ["e.g.", "for example", "such as", "like this", "hint"] {
        assert!(!s.contains(a), "{a} in the skill");
    }
}

#[test]
fn install_needs_claude_on_path_and_drops_the_agy_skill() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    let stale = home.path().join(".gemini/config/skills/relay");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&stale).unwrap();
    let install = || {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_relay")).args(["host", "install"]).env("HOME", home.path()).env("PATH", &bin).output();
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
    assert!(home.path().join(".claude/skills/relay/SKILL.md").exists() && !stale.exists());
}
