//! Plan model, validation, dependency readiness, persistence, and JSON schema.

use crate::state::Paths;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Todo,
    Tests,
    Impl,
    Gates,
    Review,
    NeedsApproval,
    Merged,
    Blocked,
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Code,
    Mechanical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    #[default]
    Normal,
    Hard,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Runtime {
    pub status: Status,
    pub attempts: u32,
    pub disputes: u32,
    pub review_rounds: u32,
    pub arbiter_used: bool,
    pub approved: bool,
    /// The worker's own tests were already checked against the code from before the task.
    pub proof_checked: bool,
    pub test_family: Option<String>,
    pub impl_family: Option<String>,
    pub last_call: Option<(String, String)>,
    pub feedback: Option<String>,
    /// Test author's summary, handed to the implementer.
    pub notes: Option<String>,
    /// What the worker learned about files, stored in the project notes when the task merges.
    pub learned: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub acceptance: Vec<String>,
    pub verify: Vec<String>,
    #[serde(default)]
    pub tests: Vec<String>,
    /// Paths the task reads or changes; workers start there instead of surveying the repository.
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub difficulty: Difficulty,
    #[serde(default)]
    pub rt: Runtime,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub slug: String,
    pub tasks: Vec<Task>,
}

fn valid_slug(slug: &str) -> bool {
    let b = slug.as_bytes();
    (1..=41).contains(&b.len())
        && matches!(b[0], b'a'..=b'z' | b'0'..=b'9')
        && b[1..]
            .iter()
            .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// Task ids become branch names and path components.
fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (1..=41).contains(&b.len())
        && b[0].is_ascii_alphanumeric()
        && b[1..].iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

pub fn validate(p: &Plan) -> std::result::Result<(), Vec<String>> {
    let mut errs = Vec::new();
    if !valid_slug(&p.slug) {
        errs.push(format!(
            "invalid slug {:?}: must match ^[a-z0-9][a-z0-9-]{{0,40}}$",
            p.slug
        ));
    }
    if p.tasks.is_empty() {
        errs.push("plan must contain at least one task".to_string());
    }

    let mut by_id: HashMap<&str, &Task> = HashMap::new();
    for t in &p.tasks {
        if !valid_id(&t.id) {
            errs.push(format!("invalid task id {:?}: must match ^[A-Za-z0-9][A-Za-z0-9_-]{{0,40}}$", t.id));
            continue;
        }
        if by_id.insert(t.id.as_str(), t).is_some() {
            errs.push(format!("task {}: duplicate id", t.id));
        }
        if t.title.trim().is_empty() {
            errs.push(format!("task {}: title must not be empty", t.id));
        }
        if t.goal.trim().is_empty() {
            errs.push(format!("task {}: goal must not be empty", t.id));
        }
        if t.verify.is_empty() {
            errs.push(format!("task {}: verify must not be empty", t.id));
        }
        for cmd in &t.verify {
            if cmd.trim().is_empty() {
                errs.push(format!("task {}: verify entries must not be empty", t.id));
            }
        }
        if t.kind == Kind::Code && t.tests.is_empty() {
            errs.push(format!("task {}: code task must specify tests", t.id));
        }
        for pat in &t.tests {
            if pat.trim().is_empty() {
                errs.push(format!("task {}: test path must not be empty", t.id));
            } else if pat.starts_with('/')
                || pat.starts_with('\\')
                || !std::path::Path::new(pat).is_relative()
                || pat.split(['/', '\\']).any(|seg| matches!(seg, "." | ".."))
            {
                errs.push(format!(
                    "task {}: test path {pat:?} must be relative without '.' or '..'",
                    t.id
                ));
            } else if let Err(e) = globset::GlobBuilder::new(pat).literal_separator(true).build() {
                errs.push(format!("task {}: invalid test glob {pat:?}: {e}", t.id));
            }
        }
    }

    for t in &p.tasks {
        if t.id.trim().is_empty() {
            continue;
        }
        for dep in &t.depends_on {
            if dep == &t.id {
                errs.push(format!("task {}: cannot depend on itself", t.id));
            } else if !by_id.contains_key(dep.as_str()) {
                errs.push(format!("task {}: unknown dependency {dep}", t.id));
            }
        }
    }

    // 3-color DFS for cycle detection.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Mark {
        Visiting,
        Visited,
    }
    let mut marks: HashMap<&str, Mark> = HashMap::new();
    let mut stack: Vec<&str> = Vec::new();

    fn dfs<'a>(
        id: &'a str,
        by_id: &HashMap<&'a str, &'a Task>,
        marks: &mut HashMap<&'a str, Mark>,
        stack: &mut Vec<&'a str>,
        errs: &mut Vec<String>,
    ) {
        marks.insert(id, Mark::Visiting);
        stack.push(id);
        if let Some(task) = by_id.get(id) {
            for dep in &task.depends_on {
                let d = dep.as_str();
                if d == id || !by_id.contains_key(d) {
                    continue;
                }
                match marks.get(d).copied() {
                    Some(Mark::Visiting) => {
                        let start = stack.iter().position(|&x| x == d).unwrap_or(0);
                        let cycle = stack[start..].join(" -> ");
                        errs.push(format!("dependency cycle: {cycle} -> {d}"));
                    }
                    Some(Mark::Visited) => {}
                    None => dfs(d, by_id, marks, stack, errs),
                }
            }
        }
        stack.pop();
        marks.insert(id, Mark::Visited);
    }

    for t in &p.tasks {
        let id = t.id.as_str();
        if !id.trim().is_empty() && !marks.contains_key(id) {
            dfs(id, &by_id, &mut marks, &mut stack, &mut errs);
        }
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

pub fn ready(p: &Plan) -> Vec<&Task> {
    let merged: HashSet<&str> = p
        .tasks
        .iter()
        .filter(|t| t.rt.status == Status::Merged)
        .map(|t| t.id.as_str())
        .collect();
    p.tasks
        .iter()
        .filter(|t| {
            (matches!(
                t.rt.status,
                Status::Todo | Status::Tests | Status::Impl | Status::Gates | Status::Review
            ) || (t.rt.status == Status::NeedsApproval && t.rt.approved))
                && t.depends_on.iter().all(|d| merged.contains(d.as_str()))
        })
        .collect()
}

pub fn load(paths: &Paths) -> Result<Plan> {
    let path = paths.dir.join("plan.json");
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&raw).with_context(|| format!("invalid JSON in {}", path.display()))
}

pub fn save(paths: &Paths, p: &Plan) -> Result<()> {
    std::fs::create_dir_all(&paths.dir)
        .with_context(|| format!("cannot create {}", paths.dir.display()))?;
    let tmp = paths.dir.join("plan.json.tmp");
    let dest = paths.dir.join("plan.json");
    let json = serde_json::to_string_pretty(p).context("failed to serialize plan")?;
    std::fs::write(&tmp, format!("{json}\n"))
        .with_context(|| format!("cannot write {}", tmp.display()))?;
    std::fs::rename(&tmp, &dest)
        .with_context(|| format!("cannot rename {} to {}", tmp.display(), dest.display()))?;
    Ok(())
}

pub fn schema() -> serde_json::Value {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Plan",
        "type": "object",
        "additionalProperties": false,
        "required": ["slug", "tasks"],
        "properties": {
            "slug": {
                "type": "string",
                "pattern": "^[a-z0-9][a-z0-9-]{0,40}$"
            },
            "tasks": {
                "type": "array",
                "minItems": 1,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["id", "title", "goal", "acceptance", "verify"],
                    "properties": {
                        "id": { "type": "string", "pattern": "^[A-Za-z0-9][A-Za-z0-9_-]{0,40}$" },
                        "title": { "type": "string", "minLength": 1 },
                        "goal": { "type": "string", "minLength": 1 },
                        "acceptance": {
                            "type": "array",
                            "items": { "type": "string" }
                        },
                        "verify": {
                            "type": "array",
                            "minItems": 1,
                            "items": { "type": "string" }
                        },
                        "files": {
                            "type": "array",
                            "items": { "type": "string" },
                            "default": []
                        },
                        "tests": {
                            "type": "array",
                            "items": { "type": "string" },
                            "default": []
                        },
                        "depends_on": {
                            "type": "array",
                            "items": { "type": "string" },
                            "default": []
                        },
                        "kind": {
                            "type": "string",
                            "enum": ["code", "mechanical"],
                            "default": "code"
                        },
                        "difficulty": {
                            "type": "string",
                            "enum": ["normal", "hard"],
                            "default": "normal"
                        }
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_defaults_and_casing() {
        let minimal = serde_json::json!({
            "slug": "my-plan",
            "tasks": [{
                "id": "T1",
                "title": "t",
                "goal": "g",
                "acceptance": ["a"],
                "verify": ["true"]
            }]
        });
        let p: Plan = serde_json::from_value(minimal).unwrap();
        let t = &p.tasks[0];
        assert!(t.tests.is_empty());
        assert!(t.depends_on.is_empty());
        assert_eq!(t.kind, Kind::Code);
        assert_eq!(t.difficulty, Difficulty::Normal);
        assert_eq!(t.rt.status, Status::Todo);

        let status_json = serde_json::to_value(Status::NeedsApproval).unwrap();
        assert_eq!(status_json, serde_json::json!("needs_approval"));
        assert_eq!(serde_json::to_value(Kind::Mechanical).unwrap(), "mechanical");
        assert_eq!(serde_json::to_value(Difficulty::Hard).unwrap(), "hard");
    }
}
