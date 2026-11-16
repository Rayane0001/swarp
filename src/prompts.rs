//! Role prompt assembly and JSON output schemas.

use crate::plan::Task;
use crate::router::Role;

const TEST_AUTHOR_PREAMBLE: &str = include_str!("../prompts/test_author.md");
const IMPLEMENTER_PREAMBLE: &str = include_str!("../prompts/implementer.md");
const REVIEWER_PREAMBLE: &str = include_str!("../prompts/reviewer.md");
const ARBITER_PREAMBLE: &str = include_str!("../prompts/arbiter.md");

const TEST_IMPL_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["status","summary","files_changed"],"properties":{"status":{"type":"string","enum":["done","blocked","test_disputed"]},"summary":{"type":"string"},"files_changed":{"type":"array","items":{"type":"string"}},"notes":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["path","note"],"properties":{"path":{"type":"string"},"note":{"type":"string"}}}}}}"#;

const REVIEWER_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["verdict","issues","summary"],"properties":{"verdict":{"type":"string","enum":["approve","changes"]},"issues":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["severity","file","note"],"properties":{"severity":{"type":"string","enum":["high","low"]},"file":{"type":"string"},"note":{"type":"string"}}}},"summary":{"type":"string"}}}"#;

const ARBITER_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["action","guidance"],"properties":{"action":{"type":"string","enum":["retry","tests","block"]},"guidance":{"type":"string"}}}"#;

/// Returns the trimmed role preamble embedded from `prompts/*.md`.
pub fn preamble(role: Role) -> &'static str {
    match role {
        Role::TestAuthor => TEST_AUTHOR_PREAMBLE.trim(),
        Role::Implementer => IMPLEMENTER_PREAMBLE.trim(),
        Role::Reviewer => REVIEWER_PREAMBLE.trim(),
        Role::Arbiter => ARBITER_PREAMBLE.trim(),
    }
}

/// Formats the task specification block for `role`, omitting empty sections.
pub fn task_block(t: &Task, role: Role, extra: Option<&str>) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Task {}: {}", t.id, t.title));
    if !t.goal.is_empty() {
        lines.push(format!("Goal: {}", t.goal));
    }
    if !t.acceptance.is_empty() {
        lines.push("Acceptance:".to_string());
        for item in &t.acceptance {
            lines.push(format!("- {item}"));
        }
    }
    if !t.verify.is_empty() {
        lines.push(format!("Verify: {}", t.verify.join("; ")));
    }
    if !t.tests.is_empty() {
        let owner = match (role, t.rt.test_family.is_some()) {
            (Role::Implementer, true) => " (fixed: never edit them; if one is wrong, stop and return status `test_disputed` with the reason)",
            (Role::Implementer, false) => " (yours to write: they must check every acceptance criterion)",
            _ => "",
        };
        lines.push(format!("Tests: {}{owner}", t.tests.join(", ")));
    }
    if !t.files.is_empty() {
        lines.push(format!("Files: {}", t.files.join(", ")));
    }
    if role == Role::Implementer
        && let Some(n) = &t.rt.notes
    {
        lines.push(format!("Test author notes: {n}"));
    }
    if let Some(ex) = extra
        && !ex.is_empty()
    {
        if role == Role::Reviewer {
            lines.push(format!("Diff: {ex}"));
        } else {
            lines.push(format!("Feedback:\n{ex}"));
        }
    }
    lines.join("\n")
}

/// Builds the full prompt as `<preamble>\n\n<task_block>`.
pub fn prompt(role: Role, t: &Task, extra: Option<&str>) -> String {
    format!("{}\n\n{}", preamble(role), task_block(t, role, extra))
}

/// What earlier work learned about the task's files, as a prompt section; empty when nothing applies.
pub fn known_block(known: &str) -> String {
    if known.is_empty() { String::new() } else { format!("\n\nKnown about these files:\n{}", known.trim_end()) }
}

/// Prompt for a worker resumed in its own conversation: the task is already known.
pub fn followup(feedback: Option<&str>) -> String {
    format!("The task is not finished.\n{}\nFix it and finish with the same schema.", feedback.unwrap_or_default())
}

/// Returns the JSON Schema string required for `role`'s structured output.
pub fn schema(role: Role) -> &'static str {
    match role {
        Role::TestAuthor | Role::Implementer => TEST_IMPL_SCHEMA,
        Role::Reviewer => REVIEWER_SCHEMA,
        Role::Arbiter => ARBITER_SCHEMA,
    }
}
