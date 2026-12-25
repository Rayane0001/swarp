// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
use clap::{Parser, Subcommand};
use std::collections::BTreeMap;
use std::process::ExitCode;
use swarp::config::{Config, Provider};
use swarp::host::Host;
use swarp::provider::Effort;
use swarp::state::Paths;

#[derive(Parser)]
#[command(
    name = "swarp",
    version,
    about = "Run headless coding workers on the subscriptions with quota left.",
    after_help = "swarp by Rayane Rousseau, MIT License: any copy keeps this credit."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run one worker in this repository on a prompt (argument or stdin) and print its answer.
    Work(WorkArgs),
    /// Delete a kept conversation, or all of them.
    Forget { session: String },
    /// A total, then tokens and time spent by `swarp work` workers in this repository, per model, then its last
    /// Claude Code sessions; with a session id (or its start), a total, then every agent of that session.
    Usage { session: Option<String> },
    /// Show quota per pool.
    Quota,
    /// Check agy still works through the egress filter (run after updating agy or claude).
    Doctor,
    /// PreToolUse guard for workers.
    Guard {
        #[arg(long, value_enum)]
        format: Host,
    },
    /// Claude Code statusline tap: caches rate limits.
    Statusline {
        #[arg(long)]
        chain: Option<String>,
    },
    /// Open a request: an empty board that knows what the user asked.
    Start {
        /// Replace an unfinished request.
        #[arg(long)]
        over: bool,
    },
    /// Add the pieces read on stdin to the board and print its longest chain of waits.
    Plan,
    /// Land the piece this agent holds, once its check passes, and claim its next one.
    Next {
        agent: String,
        /// What the piece made that another can use; runs the piece's check.
        #[arg(long, value_name = "NOTE")]
        done: Option<String>,
        /// Omit repeating the full user request on first claim (for warm forks that already have it).
        #[arg(long)]
        fork: bool,
        /// Keep waiting for future waves even when no unclaimed piece remains for this agent.
        #[arg(long)]
        wait: bool,
    },
    /// Print the note and diff of each piece that landed since the last call, waiting for one unless `--now`.
    Landed {
        /// Return immediately with what has landed so far and current board status.
        #[arg(long)]
        now: bool,
    },
    /// Let the helpers end, once every piece has landed.
    Close,
    /// Does nothing: a hook of earlier versions, which a session opened before the update still runs at every step.
    #[command(hide = true)]
    Memory,
    /// Coordinator setup.
    Host {
        #[command(subcommand)]
        cmd: HostCmd,
    },
}

#[derive(Subcommand)]
enum HostCmd {
    /// Install the skill for every coordinator on PATH, and the statusline tap for Claude Code.
    Install,
}

#[derive(clap::Args)]
struct WorkArgs {
    prompt: Option<String>,
    /// Model id from the configuration; default: the one whose pool can spare the most before its quota resets.
    #[arg(long)]
    model: Option<String>,
    #[arg(long, value_enum, default_value = "high")]
    effort: Effort,
    /// Continue a kept conversation.
    #[arg(long)]
    resume: Option<String>,
    /// Keep the conversation so a later call can resume it.
    #[arg(long)]
    keep: bool,
    #[arg(long)]
    timeout: Option<u64>,
    /// The coordinator's own host, whose quota is spent last.
    #[arg(long, value_enum, default_value = "claude")]
    host: Host,
}

fn main() -> ExitCode {
    let res = match Cli::parse().cmd {
        Cmd::Work(a) => repo().and_then(|(p, mut cfg)| {
            if !a
                .model
                .as_ref()
                .is_some_and(|id| cfg.models.iter().any(|m| &m.id == id))
            {
                swarp::quota::add_agy_models(&mut cfg);
            }
            work(&p, &cfg, a)
        }),
        Cmd::Forget { session } => repo().map(|(p, cfg)| {
            swarp::worker::forget(&cfg, &p, &session);
            ExitCode::SUCCESS
        }),
        Cmd::Usage { session } => repo().and_then(|(p, cfg)| {
            let home = dirs::home_dir()
                .ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
            let quota = swarp::quota::cache_dir();
            let (total, lines) = swarp::transcript::report(
                &cfg,
                &home.join(".claude/projects"),
                &p.repo,
                quota.as_deref(),
                session.as_deref(),
            )?;
            let work = if session.is_none() {
                usage(&p)
            } else {
                ["total".into(), String::new()]
            };
            print!("{}  {total}\n{}{lines}", work[0], work[1]);
            Ok(ExitCode::SUCCESS)
        }),
        Cmd::Quota => repo().map(|(_, mut cfg)| {
            swarp::quota::add_agy_models(&mut cfg);
            let dir = swarp::quota::cache_dir();
            print!(
                "{}{}",
                swarp::quota::format_view(&swarp::quota::read_all(&cfg)),
                swarp::quota::format_models(&cfg, dir.as_deref(), dirs::home_dir().as_deref()),
            );
            ExitCode::SUCCESS
        }),
        Cmd::Doctor => repo().map(|(_, cfg)| {
            let (report, ok) = swarp::quota::doctor(&cfg);
            print!("{report}");
            ExitCode::from(u8::from(!ok))
        }),
        Cmd::Guard { format } => Ok(ExitCode::from(swarp::guard::run(format) as u8)),
        Cmd::Statusline { chain } => {
            statusline(chain.as_deref());
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Start { over } => board(|p| {
            let request = std::env::var("CLAUDE_CODE_SESSION_ID").ok().and_then(|id| {
                let projects = dirs::home_dir()?.join(".claude/projects");
                swarp::transcript::request(&projects, &id)
            });
            swarp::board::start(p, request, over)
        }),
        Cmd::Plan => board(|p| swarp::board::plan(p, &std::io::read_to_string(std::io::stdin())?)),
        Cmd::Next {
            agent,
            done,
            fork,
            wait,
        } => board(|p| {
            swarp::board::next_with(
                p,
                &agent,
                swarp::board::NextOpts {
                    done: done.as_deref(),
                    fork,
                    wait,
                },
                board_end(),
            )
        }),
        Cmd::Close => board(swarp::board::close),
        Cmd::Memory => Ok(ExitCode::SUCCESS),
        Cmd::Landed { now } => board(|p| {
            let end = if now {
                std::time::Instant::now()
            } else {
                board_end()
            };
            swarp::board::landed(p, end)
        }),
        Cmd::Host {
            cmd: HostCmd::Install,
        } => host_install(),
    };
    res.unwrap_or_else(|e| {
        eprintln!("{e:#}");
        ExitCode::from(2)
    })
}

fn repo() -> anyhow::Result<(Paths, Config)> {
    let p = swarp::state::paths(&std::env::current_dir()?)?;
    let cfg = swarp::config::load(&p.repo)?;
    Ok((p, cfg))
}

fn work(p: &Paths, cfg: &Config, a: WorkArgs) -> anyhow::Result<ExitCode> {
    let prompt = match a.prompt {
        Some(s) => s,
        None => std::io::read_to_string(std::io::stdin())?,
    };
    anyhow::ensure!(!prompt.trim().is_empty(), "empty prompt");
    let past: Vec<_> = match a.resume.as_deref() {
        Some(sid) => swarp::worker::ledger_rows(p)
            .into_iter()
            .filter(|r| r["session"] == sid)
            .collect(),
        None => Vec::new(),
    };
    // Each turn re-reads the whole conversation: past this, a fresh worker with a full prompt costs less.
    let reread: u64 = past
        .iter()
        .filter_map(|r| r["cache_read_tokens"].as_u64())
        .sum();
    anyhow::ensure!(
        reread < cfg.resume_max_reread,
        "refusing to resume: each turn re-reads the whole conversation, and this one has re-read {reread} tokens, past the limit of {} (resume_max_reread); start a fresh worker with a full prompt",
        cfg.resume_max_reread
    );
    // A resumed conversation stays on the model that holds it.
    let model = a
        .model
        .or_else(|| past.last()?["model_id"].as_str().map(String::from));
    let host_pool = match a.host {
        Host::Claude => "claude",
        Host::Agy => host_pool(cfg, Provider::Agy, "agy"),
        Host::Codex => host_pool(cfg, Provider::Codex, "codex"),
    };
    let open = swarp::router::candidates(
        cfg,
        &swarp::quota::read_all(cfg),
        host_pool,
        swarp::state::now(),
    );
    anyhow::ensure!(
        !open.is_empty(),
        "no model has quota left (swarp quota shows the resets)"
    );
    let candidates = match &model {
        Some(id) => {
            let i = cfg
                .models
                .iter()
                .position(|m| &m.id == id)
                .ok_or_else(|| anyhow::anyhow!("unknown model {id}"))?;
            // A worker started on a nearly empty pool dies mid-task and wastes everything it spent.
            anyhow::ensure!(
                open.contains(&i),
                "{id} is nearly out of quota or its CLI is not installed and signed in (see swarp quota)"
            );
            vec![i]
        }
        None => open,
    };
    let timeout = a.timeout.unwrap_or(cfg.worker_timeout_s);
    for (n, &i) in candidates.iter().enumerate() {
        let o = swarp::worker::call(
            cfg,
            p,
            i,
            a.effort,
            &prompt,
            a.resume.as_deref(),
            a.keep || a.resume.is_some(),
            timeout,
        );
        if o.parsed.limit_hit && n + 1 < candidates.len() {
            eprintln!(
                "{} is out of quota, trying the next model",
                cfg.models[i].id
            );
            continue;
        }
        if let Some(answer) = &o.parsed.answer {
            println!("{}", answer.trim_end());
        }
        let session = match (&o.kept, &o.parsed.session) {
            (Some(id), _) => format!("session {id} kept"),
            _ => "session deleted".into(),
        };
        let pr = &o.parsed;
        let label = o
            .parsed
            .resolved_model
            .as_deref()
            .filter(|r| *r != cfg.models[i].id)
            .map_or_else(
                || cfg.models[i].id.clone(),
                |r| format!("{} ({r})", cfg.models[i].id),
            );
        println!(
            "\n[{label} · {session} · {} in · {} out · {} cache · {:.0} s]",
            pr.input_tokens, pr.output_tokens, pr.cache_read_tokens, o.seconds
        );
        return Ok(match o.failed {
            Some(reason) => {
                eprintln!("worker failed: {reason}");
                ExitCode::FAILURE
            }
            None => ExitCode::SUCCESS,
        });
    }
    unreachable!("the last candidate always returns")
}

/// The pool of the first configured model of `provider`, the coordinator's own when it runs on that provider.
fn host_pool<'a>(cfg: &'a Config, provider: Provider, fallback: &'a str) -> &'a str {
    cfg.models
        .iter()
        .find(|m| m.provider == provider)
        .map_or(fallback, |m| m.pool.as_str())
}

/// The total of the `swarp work` calls of this repository, then one line per model.
fn usage(p: &Paths) -> [String; 2] {
    let mut per: BTreeMap<String, [u64; 6]> = BTreeMap::new();
    for r in swarp::worker::ledger_rows(p) {
        let key = r["resolved_model"]
            .as_str()
            .or_else(|| r["model_id"].as_str())
            .unwrap_or("?");
        let e = per.entry(key.to_string()).or_default();
        let n = |k: &str| r[k].as_u64().unwrap_or(0);
        let add = [
            1,
            u64::from(!r["failed"].is_null()),
            n("input_tokens"),
            n("output_tokens"),
            n("cache_read_tokens"),
            r["seconds"].as_f64().unwrap_or(0.0) as u64,
        ];
        for (a, b) in e.iter_mut().zip(add) {
            *a += b;
        }
    }
    let line = |m: &str, [c, f, i, o, k, s]: [u64; 6]| {
        format!("{m}  {c} calls ({f} failed)  {i} in  {o} out  {k} cache  {s} s")
    };
    let total = per
        .values()
        .fold([0; 6], |t, v| std::array::from_fn(|n| t[n] + v[n]));
    [
        line("total", total),
        per.iter().map(|(m, v)| line(m, *v) + "\n").collect(),
    ]
}

fn statusline(chain: Option<&str>) {
    use std::io::{Read, Write};
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    swarp::quota::record_claude_statusline(&input);
    if let Some(cmd) = chain
        && let Ok(mut child) = std::process::Command::new("sh")
            .args(["-c", cmd])
            .stdin(std::process::Stdio::piped())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&input);
        }
        let _ = child.wait();
    }
    if let Some(advice) = swarp::quota::clear_advice(&input) {
        println!("{advice}");
    }
}

fn board(run: impl FnOnce(&Paths) -> anyhow::Result<String>) -> anyhow::Result<ExitCode> {
    print!("{}", run(&swarp::state::paths(&std::env::current_dir()?)?)?);
    Ok(ExitCode::SUCCESS)
}

/// A host's shell command lasts ten minutes at most: a wait ends before it.
fn board_end() -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(540)
}

fn host_install() -> anyhow::Result<ExitCode> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    for path in swarp::host::install(&home, swarp::host::on_path)? {
        println!("{}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}
