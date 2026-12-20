//! Skill, statusline and write-memory hook installation (`relay host install`).

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../skills/relay.md");
/// Skills of earlier versions, removed on install.
const OLD_SKILLS: [&str; 3] = ["relay-plan", "relay-run", "relay-status"];
/// The PostToolUse hook that shares each agent's writes with the others; a hook in the skill's frontmatter would
/// not run inside forks.
const MEMORY_HOOK: &str = "relay memory";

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

    let (mut val, raw) = if settings_path.exists() {
        let raw = std::fs::read_to_string(&settings_path)
            .with_context(|| format!("cannot read {}", settings_path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", settings_path.display()))?;
        if !parsed.is_object() {
            bail!("{} must contain a JSON object", settings_path.display());
        }
        (parsed, Some(raw))
    } else {
        (json!({}), None)
    };

    let prev_cmd = val
        .pointer("/statusLine/command")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let tapped = prev_cmd.as_deref().is_some_and(|c| c == "relay statusline" || c.starts_with("relay statusline "));
    let hooks = &mut val["hooks"]["PostToolUse"];
    if hooks.is_null() {
        *hooks = json!([]);
    }
    let hooks = hooks.as_array_mut().context("hooks.PostToolUse in the settings must be a list")?;
    let hooked = hooks.iter().any(|h| h.pointer("/hooks/0/command") == Some(&json!(MEMORY_HOOK)));
    if tapped && hooked {
        return Ok(None);
    }
    if !hooked {
        hooks.push(json!({"matcher": "*", "hooks": [{"type": "command", "command": MEMORY_HOOK}]}));
    }
    if !tapped {
        // The backup holds the settings from before relay: a later install never replaces it with relay's own.
        if let Some(raw) = raw {
            let bak_path = claude_dir.join("settings.json.bak");
            std::fs::write(&bak_path, raw.as_bytes())
                .with_context(|| format!("cannot write {}", bak_path.display()))?;
        }
        let new_cmd = match prev_cmd {
            Some(prev) => format!("relay statusline --chain {}", crate::provider::shell_quote(&prev)),
            None => "relay statusline".to_string(),
        };
        val["statusLine"] = json!({
            "type": "command",
            "command": new_cmd,
        });
    }

    let serialized = serde_json::to_string_pretty(&val)?;
    std::fs::write(&settings_path, format!("{serialized}\n"))
        .with_context(|| format!("cannot write {}", settings_path.display()))?;
    Ok(Some(settings_path))
}

/// Installs the skill, the statusline tap and the write-memory hook for Claude Code under `home`.
pub fn install(home: &Path) -> Result<Vec<PathBuf>> {
    let claude = home.join(".claude");
    for old in OLD_SKILLS {
        let _ = std::fs::remove_dir_all(claude.join("skills").join(old));
    }
    // Earlier versions also installed the skill for agy coordinators, and a worker subagent the skill no longer starts.
    let _ = std::fs::remove_dir_all(home.join(".gemini/config/skills/relay"));
    let _ = std::fs::remove_file(claude.join("agents/relay-worker.md"));
    let skill = claude.join("skills/relay/SKILL.md");
    let dir = skill.parent().expect("a file under .claude");
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    std::fs::write(&skill, SKILL).with_context(|| format!("cannot write {}", skill.display()))?;
    let mut written = vec![skill];
    written.extend(install_claude_settings(home)?);
    Ok(written)
}
