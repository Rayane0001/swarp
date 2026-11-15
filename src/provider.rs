//! Claude Code and Antigravity CLI argv builders, output parsers, and env allowlist.

use crate::config::{Config, ModelCfg, Provider};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    pub schema: &'a str,
    pub resume: Option<&'a str>,
    pub read_only: bool,
    pub guard_bin: &'a Path,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    pub structured: Option<Value>,
    pub session: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: Option<f64>,
    pub limit_hit: bool,
    pub error: Option<String>,
}

pub(crate) fn shell_quote(s: &str) -> String {
    if !s.contains('\'') {
        return format!("'{s}'");
    }
    let mut out = String::from("'");
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Builds the subprocess argv array for a worker invocation.
pub fn argv(spec: &CallSpec) -> Vec<String> {
    let effort_str = spec.effort.as_str();
    let effort_in_model = spec.model.model.contains("{effort}");
    let model_str = if effort_in_model {
        spec.model.model.replace("{effort}", effort_str)
    } else {
        spec.model.model.clone()
    };

    match spec.model.provider {
        Provider::Claude => {
            let guard_cmd = format!(
                "{} guard --format claude",
                shell_quote(&spec.guard_bin.to_string_lossy())
            );
            let settings = json!({
                "hooks": {
                    "PreToolUse": [{
                        "matcher": "*",
                        "hooks": [{
                            "type": "command",
                            "command": guard_cmd,
                        }]
                    }]
                }
            })
            .to_string();
            let tools = if spec.read_only {
                "Read,Glob,Grep"
            } else {
                "Read,Glob,Grep,Edit,Write,Bash"
            };
            let mut args = vec![
                "claude".into(),
                "-p".into(),
                spec.prompt.into(),
                "--output-format".into(),
                "json".into(),
                "--json-schema".into(),
                spec.schema.into(),
                "--model".into(),
                model_str,
            ];
            if !effort_in_model {
                args.push("--effort".into());
                args.push(effort_str.into());
            }
            args.extend([
                "--no-session-persistence".into(),
                "--strict-mcp-config".into(),
                "--mcp-config".into(),
                r#"{"mcpServers":{}}"#.into(),
                "--setting-sources".into(),
                String::new(),
                "--disable-slash-commands".into(),
                "--settings".into(),
                settings,
                "--allowedTools".into(),
                tools.into(),
            ]);
            if let Some(id) = spec.resume {
                args.push("--resume".into());
                args.push(id.into());
            }
            args
        }
        Provider::Agy => {
            let agent = if spec.read_only {
                "reader"
            } else {
                "worker"
            };
            let mut args = vec![
                "agy".into(),
                "-p".into(),
                spec.prompt.into(),
                "--agent".into(),
                agent.into(),
                "--model".into(),
                model_str,
                "--output-format".into(),
                "json".into(),
                "--json-schema".into(),
                spec.schema.into(),
                "--disable-slash-commands".into(),
            ];
            if !effort_in_model {
                args.push("--effort".into());
                args.push(effort_str.into());
            }
            if let Some(id) = spec.resume {
                args.push("--conversation".into());
                args.push(id.into());
            }
            args
        }
        Provider::Fake => {
            let mut args = vec![
                "fake".into(),
                "-p".into(),
                spec.prompt.into(),
                "--model".into(),
                model_str,
                "--output-format".into(),
                "json".into(),
                "--json-schema".into(),
                spec.schema.into(),
            ];
            if let Some(id) = spec.resume {
                args.push("--resume".into());
                args.push(id.into());
            }
            args
        }
    }
}

pub(crate) fn is_auth_error(lower: &str) -> bool {
    lower.contains("not logged in")
        || lower.contains("/login")
        || lower.contains("authentication")
        || lower.contains("unauthenticated")
}

fn parse_claude(stdout: &str) -> Parsed {
    let val: Value = match serde_json::from_str::<Value>(stdout) {
        Ok(v) => v,
        Err(e) => {
            let lower = stdout.to_ascii_lowercase();
            return Parsed {
                limit_hit: is_auth_error(&lower),
                error: Some(format!("invalid claude JSON: {e}")),
                ..Default::default()
            };
        }
    };
    let obj = match &val {
        Value::Object(_) => &val,
        Value::Array(arr) => {
            match arr
                .iter()
                .rev()
                .find(|el| el.get("type").and_then(Value::as_str) == Some("result"))
            {
                Some(v) if v.is_object() => v,
                _ => {
                    return Parsed {
                        error: Some("missing result entry in claude output".into()),
                        ..Default::default()
                    };
                }
            }
        }
        _ => {
            return Parsed {
                error: Some("unexpected claude JSON type".into()),
                ..Default::default()
            };
        }
    };

    let session = obj
        .get("session_id")
        .and_then(Value::as_str)
        .map(String::from);
    let is_error = obj.get("is_error").and_then(Value::as_bool).unwrap_or(false);
    let api_429 = obj.get("api_error_status").and_then(Value::as_u64) == Some(429);
    let result_text = obj.get("result").and_then(Value::as_str).unwrap_or("");
    let lower = result_text.to_ascii_lowercase();
    let has_limit_msg =
        lower.contains("usage limit") || lower.contains("rate limit") || is_auth_error(&lower);
    let limit_hit =
        api_429 || ((is_error || obj.get("structured_output").is_none()) && has_limit_msg);

    let structured = if !is_error && !limit_hit {
        obj.get("structured_output")
            .cloned()
            .filter(|v| !v.is_null())
            .or_else(|| parse_leading_json_object(result_text))
    } else {
        None
    };

    let input_tokens = obj
        .pointer("/usage/input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = obj
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = obj
        .pointer("/usage/cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cost_usd = obj.get("total_cost_usd").and_then(Value::as_f64);

    let error = if is_error || limit_hit {
        Some(if result_text.is_empty() {
            "claude returned an error".to_string()
        } else {
            result_text.to_string()
        })
    } else if structured.is_none() {
        Some("missing structured_output".to_string())
    } else {
        None
    };

    Parsed {
        structured,
        session,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cost_usd,
        limit_hit,
        error,
    }
}

fn parse_leading_json_object(s: &str) -> Option<Value> {
    let mut t = s.trim_start();
    if let Some(after_open) = t.strip_prefix("```") {
        let body = if let Some((lang, rest)) = after_open.split_once('\n')
            && lang
                .trim()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        {
            rest
        } else {
            after_open
        };
        t = body.trim_start();
    }
    serde_json::Deserializer::from_str(t)
        .into_iter::<Value>()
        .next()?
        .ok()
        .filter(|v| v.is_object())
}

fn parse_agy(stdout: &str) -> Parsed {
    let val: Value = match serde_json::from_str::<Value>(stdout) {
        Ok(v) if v.is_object() => v,
        Ok(_) => {
            return Parsed {
                error: Some("unexpected agy JSON type".into()),
                ..Default::default()
            };
        }
        Err(e) => {
            let lower = stdout.to_ascii_lowercase();
            return Parsed {
                limit_hit: is_auth_error(&lower),
                error: Some(format!("invalid agy JSON: {e}")),
                ..Default::default()
            };
        }
    };

    let session = val
        .get("conversation_id")
        .and_then(Value::as_str)
        .map(String::from);
    let status = val.get("status").and_then(Value::as_str);
    let is_success = status == Some("SUCCESS");
    let resp_text = val
        .get("response")
        .and_then(Value::as_str)
        .or_else(|| val.get("error").and_then(Value::as_str))
        .unwrap_or("");
    let limit_source = if resp_text.is_empty() {
        stdout.to_ascii_lowercase()
    } else {
        resp_text.to_ascii_lowercase()
    };
    let limit_hit = !is_success
        && (limit_source.contains("quota")
            || limit_source.contains("resource_exhausted")
            || limit_source.contains("rate limit")
            || is_auth_error(&limit_source));

    let structured = if is_success && !limit_hit {
        val.get("structured_output")
            .cloned()
            .filter(|v| !v.is_null())
            .or_else(|| parse_leading_json_object(resp_text))
    } else {
        None
    };

    let input_tokens = val
        .pointer("/usage/input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = val
        .pointer("/usage/output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = val
        .pointer("/usage/cache_read_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let error = if !is_success {
        Some(if resp_text.is_empty() {
            format!("agy status: {}", status.unwrap_or("unknown"))
        } else {
            resp_text.to_string()
        })
    } else if structured.is_none() {
        Some("missing structured_output".to_string())
    } else {
        None
    };

    Parsed {
        structured,
        session,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cost_usd: None,
        limit_hit,
        error,
    }
}

/// Parses provider CLI `--output-format json` stdout into structured fields, usage, and limit status.
pub fn parse(provider: Provider, stdout: &str) -> Parsed {
    match provider {
        Provider::Claude => parse_claude(stdout),
        Provider::Agy | Provider::Fake => parse_agy(stdout),
    }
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
    upper.starts_with("RELAY_")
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
        if lower == ".relay" {
            return true;
        }
        match provider {
            Provider::Claude => matches!(
                lower.as_str(),
                ".gemini" | ".agents" | ".antigravity" | ".agy"
            ),
            Provider::Agy => matches!(lower.as_str(), ".claude" | ".anthropic"),
            Provider::Fake => matches!(
                lower.as_str(),
                ".claude" | ".anthropic" | ".gemini" | ".agents" | ".antigravity" | ".agy"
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

/// Returns allowlisted environment variables (excluding secrets, orchestrator vars, and vendor vars)
/// plus mandatory non-telemetry flags that cannot be removed or overridden by config.
pub fn env(cfg: &Config) -> Vec<(String, String)> {
    env_for(cfg, Provider::Claude)
}

/// Returns sanitized worker environment variables tailored to `provider`.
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
