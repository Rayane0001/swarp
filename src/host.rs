//! Coordinator skill, worker subagent and statusline installation (`relay host install`).

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../skills/relay.md");
const WORKER: &str = include_str!("../skills/worker.md");
/// Skills of earlier versions, removed on install.
const OLD_SKILLS: [&str; 3] = ["relay-plan", "relay-run", "relay-status"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Host {
    Claude,
    Agy,
}

/// True when `bin` is an executable file in a `PATH` directory.
pub fn on_path(bin: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(bin);
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
        {
            #[cfg(unix)]
            if meta.permissions().mode() & 0o111 != 0 {
                return true;
            }
            #[cfg(not(unix))]
            return true;
        }
    }
    false
}

fn install_claude_settings(home: &Path) -> Result<Option<PathBuf>> {
    let claude_dir = home.join(".claude");
    std::fs::create_dir_all(&claude_dir)
        .with_context(|| format!("cannot create {}", claude_dir.display()))?;
    let settings_path = claude_dir.join("settings.json");

    let mut val = if settings_path.exists() {
        let raw = std::fs::read_to_string(&settings_path)
            .with_context(|| format!("cannot read {}", settings_path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", settings_path.display()))?;
        if !parsed.is_object() {
            bail!("{} must contain a JSON object", settings_path.display());
        }

        if let Some(cmd) = parsed
            .pointer("/statusLine/command")
            .and_then(Value::as_str)
            && (cmd == "relay statusline" || cmd.starts_with("relay statusline "))
        {
            return Ok(None);
        }

        let bak_path = claude_dir.join("settings.json.bak");
        std::fs::write(&bak_path, raw.as_bytes())
            .with_context(|| format!("cannot write {}", bak_path.display()))?;
        parsed
    } else {
        json!({})
    };

    let prev_cmd = val
        .pointer("/statusLine/command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let new_cmd = match prev_cmd {
        Some(prev) => format!("relay statusline --chain {}", crate::provider::shell_quote(&prev)),
        None => "relay statusline".to_string(),
    };

    val["statusLine"] = json!({
        "type": "command",
        "command": new_cmd,
    });

    let serialized = serde_json::to_string_pretty(&val)?;
    std::fs::write(&settings_path, format!("{serialized}\n"))
        .with_context(|| format!("cannot write {}", settings_path.display()))?;
    Ok(Some(settings_path))
}

/// Installs the coordinator skill, the worker subagent and the statusline tap for Claude Code under `home`.
pub fn install(home: &Path) -> Result<Vec<PathBuf>> {
    let claude = home.join(".claude");
    for old in OLD_SKILLS {
        let _ = std::fs::remove_dir_all(claude.join("skills").join(old));
    }
    // Earlier versions also installed the skill for agy coordinators.
    let _ = std::fs::remove_dir_all(home.join(".gemini/config/skills/relay"));
    let mut written = Vec::new();
    for (path, text) in [(claude.join("skills/relay/SKILL.md"), SKILL), (claude.join("agents/relay-worker.md"), WORKER)] {
        let dir = path.parent().expect("a file under .claude");
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))?;
        written.push(path);
    }
    written.extend(install_claude_settings(home)?);
    Ok(written)
}
