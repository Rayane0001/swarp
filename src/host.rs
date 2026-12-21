// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Skill, statusline and write-memory hook installation (`swarp host install`).

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const SKILL: &str = include_str!("../skills/swarp.md");
/// The PostToolUse hook that shares each agent's writes with the others; a hook in the skill's frontmatter would
/// not run inside forks.
const MEMORY_HOOK: &str = "swarp memory";

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Host {
    Claude,
    Agy,
    Codex,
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
    let tapped = prev_cmd
        .as_deref()
        .is_some_and(|c| c == "swarp statusline" || c.starts_with("swarp statusline "));
    let hooks = &mut val["hooks"]["PostToolUse"];
    if hooks.is_null() {
        *hooks = json!([]);
    }
    let hooks = hooks
        .as_array_mut()
        .context("hooks.PostToolUse in the settings must be a list")?;
    let hooked = hooks
        .iter()
        .any(|h| h.pointer("/hooks/0/command") == Some(&json!(MEMORY_HOOK)));
    if tapped && hooked {
        return Ok(None);
    }
    if !hooked {
        hooks.push(json!({"matcher": "*", "hooks": [{"type": "command", "command": MEMORY_HOOK}]}));
    }
    if !tapped {
        // The backup holds the settings from before swarp: a later install never replaces it with swarp's own.
        if let Some(raw) = raw {
            let bak_path = claude_dir.join("settings.json.bak");
            std::fs::write(&bak_path, raw.as_bytes())
                .with_context(|| format!("cannot write {}", bak_path.display()))?;
        }
        let new_cmd = match prev_cmd {
            Some(prev) => format!(
                "swarp statusline --chain {}",
                crate::provider::shell_quote(&prev)
            ),
            None => "swarp statusline".to_string(),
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

/// Each coordinator CLI and the folder under home it reads skills from; Codex and OpenCode share `.agents/skills`.
const SKILL_DIRS: [(&str, &str); 4] = [
    ("claude", ".claude/skills"),
    ("agy", ".gemini/config/skills"),
    ("codex", ".agents/skills"),
    ("opencode", ".agents/skills"),
];

/// Installs the skill under `home` for every coordinator CLI that `found` reports, and for Claude Code also the
/// statusline tap and the write-memory hook.
pub fn install(home: &Path, found: impl Fn(&str) -> bool) -> Result<Vec<PathBuf>> {
    let mut written: Vec<PathBuf> = Vec::new();
    for (bin, dir) in SKILL_DIRS.into_iter().filter(|(bin, _)| found(bin)) {
        let skill = home.join(dir).join("swarp/SKILL.md");
        if written.contains(&skill) {
            continue;
        }
        let parent = skill.parent().expect("a file in a folder");
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
        std::fs::write(&skill, SKILL)
            .with_context(|| format!("cannot write {}", skill.display()))?;
        written.push(skill);
        if bin == "claude" {
            written.extend(install_claude_settings(home)?);
        }
    }
    anyhow::ensure!(
        !written.is_empty(),
        "no coordinator on PATH: install claude, codex, agy or opencode"
    );
    Ok(written)
}
