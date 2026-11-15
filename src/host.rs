//! Repository initialization (`relay init`) and host skill/statusline installation (`relay host install`).

use crate::scheduler::Host;
use crate::state;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const SKILLS: [(&str, &str); 3] = [
    ("relay-plan", include_str!("../skills/relay-plan.md")),
    ("relay-run", include_str!("../skills/relay-run.md")),
    ("relay-status", include_str!("../skills/relay-status.md")),
];

fn detect_pm(repo: &Path) -> &'static str {
    if repo.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if repo.join("yarn.lock").is_file() {
        "yarn"
    } else {
        "npm"
    }
}

fn detect_gates(repo: &Path) -> Result<Vec<String>> {
    let mut gates = Vec::new();
    if repo.join("Cargo.toml").is_file() {
        gates.extend([
            "cargo build".to_string(),
            "cargo test".to_string(),
            "cargo clippy -- -D warnings".to_string(),
        ]);
    }

    let pkg_path = repo.join("package.json");
    if pkg_path.is_file() {
        let raw = std::fs::read_to_string(&pkg_path)
            .with_context(|| format!("cannot read {}", pkg_path.display()))?;
        let val: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", pkg_path.display()))?;
        if let Some(scripts) = val.get("scripts").and_then(Value::as_object) {
            let pm = detect_pm(repo);
            for script in ["build", "test", "lint", "typecheck"] {
                if scripts.contains_key(script) {
                    gates.push(format!("{pm} run {script}"));
                }
            }
        }
    }

    if repo.join("pyproject.toml").is_file() {
        gates.push("pytest -q".to_string());
    }

    if repo.join("go.mod").is_file() {
        gates.push("go build ./...".to_string());
        gates.push("go test ./...".to_string());
    }

    Ok(gates)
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

/// Detects project gates and writes `<repo>/relay.toml` if absent, returning a summary.
pub fn init(start: &Path) -> Result<String> {
    let paths = state::paths(start)?;
    let repo = &paths.repo;
    let relay_toml = repo.join("relay.toml");

    let mut lines = Vec::new();
    if relay_toml.exists() {
        lines.push("kept existing relay.toml".to_string());
    } else {
        let gates = detect_gates(repo)?;
        let mut table = toml::Table::new();
        table.insert(
            "gates".to_string(),
            toml::Value::Array(gates.iter().cloned().map(toml::Value::String).collect()),
        );
        let content = toml::to_string_pretty(&table).context("failed to serialize relay.toml")?;
        std::fs::write(&relay_toml, content)
            .with_context(|| format!("cannot write {}", relay_toml.display()))?;
        if gates.is_empty() {
            lines.push("wrote relay.toml (no gates detected)".to_string());
        } else {
            lines.push(format!("wrote relay.toml (gates: {})", gates.join(", ")));
        }
    }

    for bin in ["claude", "agy"] {
        if !on_path(bin) {
            lines.push(format!("warning: {bin} not found on PATH"));
        }
    }

    if let Ok(cfg) = crate::config::load(repo) {
        let families: HashSet<&str> = cfg.models.iter().map(|m| m.family.as_str()).collect();
        if families.len() <= 1 {
            lines.push("warning: only one model family enabled".to_string());
        }
    }

    Ok(lines.join("\n"))
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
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
        Some(prev) => format!("relay statusline --chain {}", shell_quote(&prev)),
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

/// Installs host skills (and statusline hook for Claude) under `home`.
pub fn install(host: Host, home: &Path) -> Result<Vec<PathBuf>> {
    let (host_str, skills_root) = match host {
        Host::Claude => ("claude", home.join(".claude").join("skills")),
        Host::Agy => ("agy", home.join(".gemini").join("config").join("skills")),
    };

    let mut written = Vec::new();
    for (name, template) in SKILLS {
        let dir = skills_root.join(name);
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("cannot create {}", dir.display()))?;
        let path = dir.join("SKILL.md");
        let rendered = template.replace("{host}", host_str);
        std::fs::write(&path, rendered)
            .with_context(|| format!("cannot write {}", path.display()))?;
        written.push(path);
    }

    if host == Host::Claude
        && let Some(settings_path) = install_claude_settings(home)?
    {
        written.push(settings_path);
    }

    Ok(written)
}
