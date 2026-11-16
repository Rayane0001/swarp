use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::{Component, Path, PathBuf};

const RESTRICTED_SUBSTRS: &[&str] = &[
    ".config/relay",
    ".cache/relay",
    ".local/share/relay",
    "/relay/config.toml",
    ".config/claude",
    ".config/anthropic",
    ".config/gemini",
    ".config/antigravity",
    ".config/agy",
    ".config/google",
    ".cache/claude",
    ".cache/anthropic",
    ".cache/gemini",
    ".cache/antigravity",
    ".cache/agy",
    ".local/share/claude",
    ".local/share/anthropic",
    ".local/share/gemini",
    ".local/share/antigravity",
    ".local/share/agy",
];

fn try_globs(patterns: &[String]) -> Result<GlobSet, globset::Error> {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        let trimmed = pat.trim_end_matches('/');
        if pat.ends_with('/') && !trimmed.is_empty() {
            builder.add(
                GlobBuilder::new(&format!("{trimmed}/**"))
                    .literal_separator(true)
                    .build()?,
            );
            builder.add(GlobBuilder::new(trimmed).literal_separator(true).build()?);
        } else {
            builder.add(GlobBuilder::new(pat).literal_separator(true).build()?);
            if let Some(prefix) = trimmed.strip_suffix("/**")
                && !prefix.is_empty()
            {
                builder.add(GlobBuilder::new(prefix).literal_separator(true).build()?);
            }
        }
    }
    builder.build()
}

/// Compiles path-relative glob patterns with literal `/` separators.
pub fn globs(patterns: &[String]) -> GlobSet {
    try_globs(patterns).expect("valid glob patterns")
}

/// Compiles trimmed, non-empty protected path patterns into a `GlobSet`.
pub(super) fn compile_protected<'a>(
    patterns: impl IntoIterator<Item = &'a str>,
) -> Result<GlobSet, String> {
    let list: Vec<String> = patterns
        .into_iter()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    try_globs(&list).map_err(|e| format!("invalid protected paths: {e}"))
}

/// Normalizes `.` and `..` components without touching the filesystem.
pub(super) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

/// Resolves `candidate` against `base` (when relative) and lexically normalizes the result.
pub(super) fn resolve_against(candidate: &Path, base: &Path) -> PathBuf {
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base.join(candidate)
    };
    lexical_normalize(&joined)
}

pub(super) fn is_command_tool(tool: &str) -> bool {
    matches!(tool.to_ascii_lowercase().as_str(), "bash" | "run_command")
}

pub(super) fn is_write_tool(tool: &str) -> bool {
    if is_command_tool(tool) {
        return false;
    }
    let lower = tool.to_ascii_lowercase();
    [
        "write", "edit", "replace", "delete", "move", "remove", "create", "rename", "patch",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

pub(super) fn contains_credential(s: &str) -> bool {
    let norm = s.replace('\\', "/").to_ascii_lowercase();
    const SUBSTRS: &[&str] = &[
        ".ssh/",
        ".git-credentials",
        ".netrc",
        ".config/gh",
        ".claude/.credentials",
        ".gemini/",
        ".antigravity",
        "credentials.json",
        "id_rsa",
        "id_ed25519",
    ];
    if SUBSTRS.iter().any(|p| norm.contains(p)) {
        return true;
    }
    for tok in norm.split(|c: char| {
        c.is_ascii_whitespace()
            || matches!(
                c,
                ';' | '&' | '|' | '(' | ')' | '{' | '}' | '`' | '>' | '<' | '=' | ':' | ',' | '"' | '\''
            )
    }) {
        if tok.is_empty() {
            continue;
        }
        if tok.ends_with(".pem") {
            return true;
        }
        if tok
            .split('/')
            .any(|comp| comp == ".env" || comp.starts_with(".env.") || comp == ".ssh" || comp == ".gemini")
        {
            return true;
        }
    }
    false
}

fn has_restricted_component(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => matches!(
            s.to_string_lossy().to_ascii_lowercase().as_str(),
            ".relay"
                | ".relay-wt"
                | ".worktrees"
                | ".agents"
                | ".claude"
                | ".claude.json"
                | ".claudeignore"
                | ".gemini"
                | ".geminiignore"
                | ".antigravity"
                | ".agy"
                | ".git"
                | "claude.md"
                | "claude.local.md"
                | "agents.md"
                | "gemini.md"
        ),
        _ => false,
    })
}

pub(super) fn is_restricted_path(raw: &str, worktree: &Path) -> bool {
    let trimmed = raw.trim().trim_start_matches(['<', '>']);
    if trimmed.is_empty() {
        return false;
    }
    let norm_s = trimmed.replace('\\', "/");
    let lower = norm_s.to_ascii_lowercase();
    if lower == "/proc" || lower.starts_with("/proc/") {
        return true;
    }
    if lower.ends_with("/claude-usage.json")
        || lower.ends_with("/agy-usage.json")
        || RESTRICTED_SUBSTRS.iter().any(|p| lower.contains(p))
    {
        return true;
    }
    if norm_s == "relay.toml" || norm_s.ends_with("/relay.toml") {
        return true;
    }
    if !lower.starts_with("http://")
        && !lower.starts_with("https://")
        && let Some((_, after)) = norm_s.split_once(':')
        && !after.is_empty()
        && is_restricted_path(after, worktree)
    {
        return true;
    }

    if norm_s == "~" || norm_s.starts_with("~/") {
        return true;
    }
    let norm_wt = lexical_normalize(worktree);
    let candidate = Path::new(&norm_s);
    let resolved = resolve_against(candidate, &norm_wt);
    if let Ok(rel) = resolved.strip_prefix(&norm_wt) {
        return rel == Path::new("relay.toml") || has_restricted_component(rel);
    }

    if let Some(home) = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        let norm_home = lexical_normalize(&home);
        if resolved == norm_home
            || resolved == norm_home.join(".config")
            || resolved == norm_home.join(".cache")
            || resolved == norm_home.join(".local")
            || resolved == norm_home.join(".local").join("share")
        {
            return true;
        }
    }

    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return true;
    }
    if let Some(wt_parent) = norm_wt.parent()
        && resolved.starts_with(wt_parent)
    {
        return true;
    }
    has_restricted_component(candidate) || has_restricted_component(&resolved)
}

pub(super) fn check_write_target(raw: &str, worktree: &Path, protected: &GlobSet) -> Result<(), String> {
    if raw.is_empty() {
        return Err("empty write target".into());
    }
    if raw == "~" || raw.starts_with("~/") {
        return Err(format!("write target {raw:?} is outside worktree"));
    }
    let norm_wt = lexical_normalize(worktree);
    let resolved = resolve_against(Path::new(raw), &norm_wt);
    if resolved == Path::new("/dev/null") {
        return Ok(());
    }
    let Ok(rel) = resolved.strip_prefix(&norm_wt) else {
        return Err(format!("write target {raw:?} is outside worktree"));
    };
    if protected.is_match(rel) {
        return Err(format!("write target {raw:?} matches protected path"));
    }
    Ok(())
}
