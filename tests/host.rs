use relay::host;
use relay::host::Host;

#[test]
fn install_claude_chains_statusline() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    std::fs::create_dir_all(h.join(".claude")).unwrap();
    let original = r#"{"statusLine":{"type":"command","command":"foo 'bar'"},"other":1}"#;
    std::fs::write(h.join(".claude/settings.json"), original).unwrap();
    let written = host::install(Host::Claude, h).unwrap();
    assert!(!written.is_empty());
    let s: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(h.join(".claude/settings.json")).unwrap()).unwrap();
    assert_eq!(s["statusLine"]["command"], "relay statusline --chain 'foo '\\''bar'\\'''");
    assert_eq!(s["statusLine"]["type"], "command");
    assert_eq!(s["other"], 1);
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(), original);
    std::fs::create_dir_all(h.join(".claude/skills/relay-run")).unwrap();
    host::install(Host::Claude, h).unwrap();
    assert!(!h.join(".claude/skills/relay-run").exists(), "old skills must be removed");
    let skill = std::fs::read_to_string(h.join(".claude/skills/relay/SKILL.md")).unwrap();
    assert!(skill.contains("name: relay") && skill.contains("relay work --host claude") && !skill.contains("{host}"));
    let after = std::fs::read_to_string(h.join(".claude/settings.json")).unwrap();
    host::install(Host::Claude, h).unwrap();
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json")).unwrap(), after);
    assert_eq!(std::fs::read_to_string(h.join(".claude/settings.json.bak")).unwrap(), original);
}

#[test]
fn install_claude_without_statusline() {
    let home = tempfile::tempdir().unwrap();
    host::install(Host::Claude, home.path()).unwrap();
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap()).unwrap();
    assert_eq!(s["statusLine"]["command"], "relay statusline");
}

#[test]
fn install_agy_writes_skills() {
    let home = tempfile::tempdir().unwrap();
    let written = host::install(Host::Agy, home.path()).unwrap();
    assert_eq!(written.len(), 1);
    let skill = std::fs::read_to_string(home.path().join(".gemini/config/skills/relay/SKILL.md")).unwrap();
    assert!(skill.contains("relay work --host agy"));
    assert!(!home.path().join(".claude").exists());
    assert!(!home.path().join(".agents").exists());
}

#[test]
fn skills_have_no_anchoring() {
    let s = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/skills/relay.md")).unwrap().to_lowercase();
    for a in ["e.g.", "for example", "such as", "like this", "hint"] {
        assert!(!s.contains(a), "{a} in the skill");
    }
}

#[test]
fn install_without_host_covers_every_host_on_path() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("agy");
    std::fs::write(&fake, "#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(["host", "install"])
        .env("HOME", home.path())
        .env("PATH", &bin)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(home.path().join(".gemini/config/skills/relay/SKILL.md").exists());
    assert!(!home.path().join(".claude").exists());

    let empty = tempfile::tempdir().unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_relay"))
        .args(["host", "install"])
        .env("HOME", empty.path())
        .env("PATH", empty.path())
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
}
