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
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(), original);
    std::fs::create_dir_all(h.join(".claude/skills/relay-run")).unwrap();
    host::install(h).unwrap();
    assert!(!h.join(".claude/skills/relay-run").exists(), "old skills must be removed");
    let skill = std::fs::read_to_string(h.join(".claude/skills/relay/SKILL.md")).unwrap();
    assert!(skill.contains("name: relay") && skill.contains("relay-worker"));
    let worker = std::fs::read_to_string(h.join(".claude/agents/relay-worker.md")).unwrap();
    assert!(worker.contains("name: relay-worker") && worker.contains("disallowedTools: Agent"));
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
fn skills_have_no_anchoring() {
    for file in ["relay.md", "worker.md"] {
        let s = std::fs::read_to_string(format!("{}/skills/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap().to_lowercase();
        for a in ["e.g.", "for example", "such as", "like this", "hint"] {
            assert!(!s.contains(a), "{a} in {file}");
        }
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
    assert!(home.path().join(".claude/agents/relay-worker.md").exists() && !stale.exists());
}
