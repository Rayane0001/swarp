//! What workers learned about the code, kept for the next worker while the file it describes is unchanged.

use crate::{git, state::Paths};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

const MAX_NOTE_CHARS: usize = 300;
const MAX_TOTAL_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    path: String,
    note: String,
    /// Blob of `path` when the note was written.
    blob: String,
}

fn file(p: &Paths) -> std::path::PathBuf {
    p.dir.join("notes.json")
}

fn load(p: &Paths) -> Vec<Note> {
    std::fs::read_to_string(file(p)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Stores `new` notes, each tied to the blob `tree` holds for its path; a path keeps its latest note only.
pub fn record(p: &Paths, tree: &Path, new: &[(String, String)]) -> Result<()> {
    if new.is_empty() {
        return Ok(());
    }
    let mut all = load(p);
    for (path, note) in new {
        all.retain(|n| &n.path != path);
        if let Some(blob) = git::blob(tree, path) {
            all.push(Note { path: path.clone(), note: note.chars().take(MAX_NOTE_CHARS).collect(), blob });
        }
    }
    std::fs::create_dir_all(&p.dir).with_context(|| format!("cannot create {}", p.dir.display()))?;
    std::fs::write(file(p), serde_json::to_string_pretty(&all)?).context("cannot write notes")
}

/// Notes about files under `files` that are unchanged in `tree`, newest first, within the size cap.
pub fn known(p: &Paths, tree: &Path, files: &[String]) -> String {
    let mut out = String::new();
    for n in load(p).iter().rev() {
        let under = files.iter().any(|f| n.path == *f || n.path.starts_with(&format!("{}/", f.trim_end_matches('/'))));
        if !under || git::blob(tree, &n.path).as_deref() != Some(&n.blob) {
            continue;
        }
        let line = format!("- {}: {}\n", n.path, n.note);
        if out.len() + line.len() > MAX_TOTAL_BYTES {
            break;
        }
        out.push_str(&line);
    }
    out
}
