mod common;
use common::*;
use relay::host;
use relay::scheduler::Host;

fn gates(dir: &std::path::Path) -> Vec<String> {
    let t: toml::Table = std::fs::read_to_string(dir.join("relay.toml")).unwrap().parse().unwrap();
    t["gates"].as_array().unwrap().iter().map(|g| g.as_str().unwrap().to_string()).collect()
}

#[test]
fn init_detects_cargo() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    std::fs::write(r.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
    let summary = host::init(&r).unwrap();
    assert!(!summary.is_empty());
    assert_eq!(gates(&r), ["cargo build", "cargo test", "cargo clippy -- -D warnings"]);
}

#[test]
fn init_detects_pnpm() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    std::fs::write(r.join("package.json"), r#"{"scripts":{"dev":"x","lint":"x","test":"x","build":"x"}}"#).unwrap();
    std::fs::write(r.join("pnpm-lock.yaml"), "").unwrap();
    host::init(&r).unwrap();
    assert_eq!(gates(&r), ["pnpm run build", "pnpm run test", "pnpm run lint"]);
}

#[test]
fn init_detects_python_and_go() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    std::fs::write(r.join("pyproject.toml"), "").unwrap();
    std::fs::write(r.join("go.mod"), "module x\n").unwrap();
    host::init(&r).unwrap();
    assert_eq!(gates(&r), ["pytest -q", "go build ./...", "go test ./..."]);
}

#[test]
fn init_keeps_existing() {
    let tmp = tempfile::tempdir().unwrap();
    let r = repo(tmp.path());
    std::fs::write(r.join("Cargo.toml"), "").unwrap();
    std::fs::write(r.join("relay.toml"), "gates = [\"x\"]\n").unwrap();
    host::init(&r).unwrap();
    assert_eq!(std::fs::read_to_string(r.join("relay.toml")).unwrap(), "gates = [\"x\"]\n");
}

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
    for name in ["plan", "run", "status"] {
        let skill = std::fs::read_to_string(h.join(format!(".claude/skills/relay-{name}/SKILL.md"))).unwrap();
        assert!(skill.contains(&format!("name: relay-{name}")) && !skill.contains("{host}"));
    }
    let run = std::fs::read_to_string(h.join(".claude/skills/relay-run/SKILL.md")).unwrap();
    assert!(run.contains("relay run --host claude"));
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
    assert_eq!(written.len(), 3);
    for name in ["plan", "run", "status"] {
        assert!(
            home.path().join(format!(".gemini/config/skills/relay-{name}/SKILL.md")).is_file(),
            "missing relay-{name} under .gemini/config/skills"
        );
    }
    let run = std::fs::read_to_string(home.path().join(".gemini/config/skills/relay-run/SKILL.md")).unwrap();
    assert!(run.contains("relay run --host agy"));
    assert!(!home.path().join(".claude").exists());
    assert!(!home.path().join(".agents").exists());
}

#[test]
fn skills_have_no_anchoring() {
    for f in ["relay-plan", "relay-run", "relay-status"] {
        let s = std::fs::read_to_string(format!("{}/skills/{f}.md", env!("CARGO_MANIFEST_DIR"))).unwrap().to_lowercase();
        for a in ["e.g.", "for example", "such as", "like this", "hint"] {
            assert!(!s.contains(a), "{a} in {f}");
        }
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
    assert!(home.path().join(".gemini/config/skills/relay-run/SKILL.md").exists());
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
