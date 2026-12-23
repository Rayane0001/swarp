// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Claude Code, Antigravity and Codex CLI argv builders, output parsers, and the worker environment.

use crate::config::{Config, ModelCfg, Provider};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Effort {
    Medium,
    High,
}

impl Effort {
    pub fn as_str(self) -> &'static str {
        match self {
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CallSpec<'a> {
    pub model: &'a ModelCfg,
    pub effort: Effort,
    pub prompt: &'a str,
    pub resume: Option<&'a str>,
    pub guard_bin: &'a Path,
    pub timeout_s: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    pub answer: Option<String>,
    pub session: Option<String>,
    /// Actual model version reported by the provider CLI (e.g. from Claude `modelUsage`), when present.
    pub resolved_model: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: Option<f64>,
    pub limit_hit: bool,
    pub error: Option<String>,
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Builds the subprocess argv for a worker call.
pub fn argv(spec: &CallSpec) -> Vec<String> {
    let effort = spec.effort.as_str();
    let effort_in_model = spec.model.model.contains("{effort}");
    let model = spec.model.model.replace("{effort}", effort);
    let mut args: Vec<String> = match spec.model.provider {
        Provider::Claude => {
            let guard = format!(
                "{} guard --format claude",
                shell_quote(&spec.guard_bin.to_string_lossy())
            );
            let settings = json!({"hooks": {"PreToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": guard}]}]}});
            vec![
                "claude".into(),
                "-p".into(),
                spec.prompt.into(),
                "--output-format".into(),
                "json".into(),
                "--model".into(),
                model,
                "--no-session-persistence".into(),
                "--strict-mcp-config".into(),
                "--mcp-config".into(),
                r#"{"mcpServers":{}}"#.into(),
                "--setting-sources".into(),
                String::new(),
                "--disable-slash-commands".into(),
                "--settings".into(),
                settings.to_string(),
                "--allowedTools".into(),
                "Read,Glob,Grep,Edit,Write,Bash".into(),
            ]
        }
        Provider::Agy => vec![
            "agy".into(),
            "-p".into(),
            spec.prompt.into(),
            "--agent".into(),
            "worker".into(),
            "--model".into(),
            model,
            "--output-format".into(),
            "json".into(),
            "--disable-slash-commands".into(),
            // agy stops itself and still prints its usage and conversation id.
            "--print-timeout".into(),
            format!("{}s", spec.timeout_s),
        ],
        // Codex runs in its own sandbox, limited to the repository, instead of under the guard; it keeps no
        // conversation, so a resume never reaches it (worker::call refuses keep and resume first).
        Provider::Codex => {
            let mut a = vec![
                "codex".into(),
                "exec".into(),
                "--json".into(),
                "--ephemeral".into(),
                "--ignore-user-config".into(),
                "--sandbox".into(),
                "workspace-write".into(),
                "-c".into(),
                "sandbox_workspace_write.network_access=true".into(),
                "-c".into(),
                format!("model_reasoning_effort=\"{effort}\""),
            ];
            if !model.is_empty() {
                a.extend(["--model".into(), model]);
            }
            a.extend(["--".into(), spec.prompt.into()]);
            a
        }
        Provider::Fake => vec![
            "fake".into(),
            "-p".into(),
            spec.prompt.into(),
            "--model".into(),
            model,
        ],
    };
    if !effort_in_model && !matches!(spec.model.provider, Provider::Fake | Provider::Codex) {
        args.extend(["--effort".into(), effort.into()]);
    }
    if let Some(id) = spec
        .resume
        .filter(|_| spec.model.provider != Provider::Codex)
    {
        let flag = if spec.model.provider == Provider::Agy {
            "--conversation"
        } else {
            "--resume"
        };
        args.extend([flag.into(), id.into()]);
    }
    args
}

pub(crate) fn is_auth_error(lower: &str) -> bool {
    lower.contains("not logged in")
        || lower.contains("/login")
        || lower.contains("authentication")
        || lower.contains("unauthenticated")
}

fn usage(v: &Value, cache_key: &str) -> (u64, u64, u64) {
    let n = |k: &str| {
        v.pointer(&format!("/usage/{k}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    (n("input_tokens"), n("output_tokens"), n(cache_key))
}

pub(crate) fn is_limit(lower: &str) -> bool {
    ["usage limit", "rate limit", "quota", "resource_exhausted"]
        .iter()
        .any(|k| lower.contains(k))
        || is_auth_error(lower)
}

/// Parses a worker CLI's `--output-format json` stdout into its answer, session, usage and limit status.
pub fn parse(provider: Provider, stdout: &str) -> Parsed {
    if provider == Provider::Codex {
        return parse_codex(stdout);
    }
    let val = match serde_json::from_str::<Value>(stdout) {
        Ok(v) => v,
        Err(e) => {
            return Parsed {
                limit_hit: is_auth_error(&stdout.to_ascii_lowercase()),
                error: Some(format!("invalid worker output: {e}")),
                ..Default::default()
            };
        }
    };
    // Claude may print an array of events: the result is the last `result` entry.
    let obj = match &val {
        Value::Array(a) => a
            .iter()
            .rev()
            .find(|e| e["type"] == "result")
            .unwrap_or(&Value::Null),
        v => v,
    };
    let (ok, status, text, session, cache_key) = match provider {
        Provider::Claude => (
            obj["is_error"] != true && obj["api_error_status"] != 429,
            &obj["subtype"],
            obj["result"].as_str(),
            obj["session_id"].as_str(),
            "cache_read_input_tokens",
        ),
        Provider::Agy | Provider::Codex | Provider::Fake => (
            obj["status"] == "SUCCESS",
            &obj["status"],
            obj["response"].as_str(),
            obj["conversation_id"].as_str(),
            "cache_read_tokens",
        ),
    };
    // On failure the last text is often just the worker's last sentence: the error field says why.
    let text = obj["error"]
        .as_str()
        .filter(|_| !ok)
        .or(text)
        .unwrap_or_default()
        .to_string();
    let (input_tokens, output_tokens, cache_read_tokens) = usage(obj, cache_key);
    let resolved_model = match provider {
        Provider::Claude => claude_resolved_model(&val, obj),
        _ => obj["model"]
            .as_str()
            .filter(|s| !s.is_empty() && !s.starts_with('<'))
            .map(String::from),
    };
    let limit_hit = !ok && is_limit(&text.to_ascii_lowercase()) || obj["api_error_status"] == 429;
    Parsed {
        answer: ok.then(|| text.clone()),
        session: session.map(String::from),
        resolved_model,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cost_usd: obj["total_cost_usd"].as_f64(),
        limit_hit,
        error: (!ok).then(|| match (status.as_str(), text.is_empty()) {
            (_, true) => "the worker returned an error".into(),
            (Some(s), false) => format!("{s}: {text}"),
            (None, false) => text,
        }),
    }
}

/// Primary concrete model ID reported by a Claude CLI result (`modelUsage`, else the last `assistant` event).
fn claude_resolved_model(val: &Value, obj: &Value) -> Option<String> {
    if let Some(map) = obj["modelUsage"].as_object() {
        let best = map
            .iter()
            .filter(|(k, _)| !k.is_empty() && !k.starts_with('<'))
            .max_by(|(k1, v1), (k2, v2)| {
                let score = |v: &Value| {
                    let cost = v["costUSD"].as_f64().unwrap_or(0.0);
                    let toks = v["inputTokens"].as_u64().unwrap_or(0)
                        + v["outputTokens"].as_u64().unwrap_or(0)
                        + v["cacheReadInputTokens"].as_u64().unwrap_or(0);
                    (cost, toks)
                };
                let (c1, t1) = score(v1);
                let (c2, t2) = score(v2);
                c1.total_cmp(&c2).then(t1.cmp(&t2)).then(k1.cmp(k2))
            })
            .map(|(k, _)| k.clone());
        if best.is_some() {
            return best;
        }
    }
    val.as_array().and_then(|arr| {
        arr.iter()
            .rev()
            .filter(|e| e["type"] == "assistant")
            .find_map(|e| e["message"]["model"].as_str())
            .filter(|s| !s.is_empty() && !s.starts_with('<'))
            .map(String::from)
    })
}

/// Parses `codex exec --json` events: the thread id, the last agent message, the usage of every turn, and why
/// the turn failed if it did. Stream errors before a completed turn may be retries, so only the last one counts.
fn parse_codex(stdout: &str) -> Parsed {
    let (mut p, mut done, mut text, mut last_error) =
        (Parsed::default(), false, String::new(), None);
    for e in stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        if let Some(m) = e["model"]
            .as_str()
            .or_else(|| e["item"]["model"].as_str())
            .filter(|s| !s.is_empty())
        {
            p.resolved_model = Some(m.into());
        }
        let n = |k: &str| e["usage"][k].as_u64().unwrap_or(0);
        match e["type"].as_str() {
            Some("thread.started") => p.session = e["thread_id"].as_str().map(String::from),
            Some("item.completed") if e["item"]["type"] == "agent_message" => {
                text = e["item"]["text"].as_str().unwrap_or_default().into();
            }
            Some("turn.completed") => {
                done = true;
                // Codex counts cached input inside input_tokens; the ledger keeps them apart, as Claude reports them.
                p.input_tokens += n("input_tokens").saturating_sub(n("cached_input_tokens"));
                p.cache_read_tokens += n("cached_input_tokens");
                p.output_tokens += n("output_tokens");
            }
            Some("turn.failed") => p.error = e["error"]["message"].as_str().map(String::from),
            Some("error") => last_error = e["message"].as_str().map(String::from),
            _ => {}
        }
    }
    if p.error.is_none() && !done {
        p.error =
            Some(last_error.unwrap_or_else(|| "the worker ended before finishing its turn".into()));
    }
    p.limit_hit = p
        .error
        .as_deref()
        .is_some_and(|e| is_limit(&e.to_ascii_lowercase()));
    p.answer = p.error.is_none().then_some(text);
    p
}

pub(crate) fn is_secret_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY")
        || upper.ends_with("_AUTH_TOKEN")
        || matches!(upper.as_str(), "GH_TOKEN" | "GITHUB_TOKEN")
}

fn is_blocked_worker_env(name: &str) -> bool {
    if is_secret_env(name) {
        return true;
    }
    let upper = name.to_ascii_uppercase();
    upper.starts_with("SWARP_")
        || matches!(
            upper.as_str(),
            "XDG_CONFIG_HOME" | "XDG_CACHE_HOME" | "XDG_DATA_HOME" | "TMPDIR"
        )
        || [
            "ANTHROPIC",
            "CLAUDE",
            "GEMINI",
            "GOOGLE_",
            "OPENAI_",
            "CODEX_",
            "AGY",
            "ANTIGRAVITY",
        ]
        .iter()
        .any(|prefix| upper.starts_with(prefix))
}

fn is_blocked_path_entry(dir: &Path, provider: Provider) -> bool {
    dir.components().any(|c| {
        let std::path::Component::Normal(seg) = c else {
            return false;
        };
        let lower = seg.to_string_lossy().to_ascii_lowercase();
        if lower == ".swarp" {
            return true;
        }
        match provider {
            Provider::Claude => matches!(
                lower.as_str(),
                ".gemini" | ".agents" | ".antigravity" | ".agy" | ".codex"
            ),
            Provider::Agy => matches!(lower.as_str(), ".claude" | ".anthropic" | ".codex"),
            Provider::Codex => matches!(
                lower.as_str(),
                ".claude" | ".anthropic" | ".gemini" | ".antigravity" | ".agy"
            ),
            Provider::Fake => matches!(
                lower.as_str(),
                ".claude"
                    | ".anthropic"
                    | ".gemini"
                    | ".agents"
                    | ".antigravity"
                    | ".agy"
                    | ".codex"
            ),
        }
    })
}

fn sanitize_path(raw: &str, provider: Provider) -> String {
    let kept: Vec<_> = std::env::split_paths(raw)
        .filter(|p| !is_blocked_path_entry(p, provider))
        .collect();
    std::env::join_paths(kept)
        .map(|os| os.to_string_lossy().into_owned())
        .unwrap_or_else(|_| raw.to_string())
}

const FORCED_ENV: [(&str, &str); 5] = [
    ("DISABLE_TELEMETRY", "1"),
    ("DISABLE_ERROR_REPORTING", "1"),
    ("DISABLE_FEEDBACK_COMMAND", "1"),
    ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
    ("DO_NOT_TRACK", "1"),
];

/// Allowlisted environment variables (no secrets, orchestrator or vendor variables) tailored to `provider`, plus
/// non-telemetry flags that configuration cannot remove or override.
pub fn env_for(cfg: &Config, provider: Provider) -> Vec<(String, String)> {
    let mut vars: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| {
            !is_blocked_worker_env(k)
                && !FORCED_ENV.iter().any(|(fk, _)| fk == k)
                && cfg.env_allow.iter().any(|allowed| allowed == k)
        })
        .map(|(k, v)| {
            if k == "PATH" {
                (k, sanitize_path(&v, provider))
            } else {
                (k, v)
            }
        })
        .collect();
    vars.extend(
        FORCED_ENV
            .iter()
            .filter(|(k, _)| {
                provider == Provider::Claude || *k != "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"
            })
            .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
    );
    vars
}
