use clap::{Parser, Subcommand};
use relay::config::{Config, Provider};
use relay::host::Host;
use relay::provider::Effort;
use relay::state::Paths;
use std::collections::BTreeMap;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "relay", version, about = "Run headless coding workers on the subscriptions with quota left.")]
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
    /// A total, then tokens and time spent by `relay work` workers in this repository, per model, then its last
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
    /// PostToolUse hook for Claude Code: tells an agent the lines the other agents of its session changed.
    Memory,
    /// Coordinator setup.
    Host {
        #[command(subcommand)]
        cmd: HostCmd,
    },
}

#[derive(Subcommand)]
enum HostCmd {
    /// Install the skill, the statusline tap and the shared memory of writes for Claude Code.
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
            if !a.model.as_ref().is_some_and(|id| cfg.models.iter().any(|m| &m.id == id)) {
                relay::quota::add_agy_models(&mut cfg);
            }
            work(&p, &cfg, a)
        }),
        Cmd::Forget { session } => repo().map(|(p, cfg)| {
            relay::worker::forget(&cfg, &p, &session);
            ExitCode::SUCCESS
        }),
        Cmd::Usage { session } => repo().and_then(|(p, cfg)| {
            let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
            let quota = relay::quota::cache_dir();
            let (total, lines) = relay::transcript::report(&cfg, &home.join(".claude/projects"), &p.repo, quota.as_deref(), session.as_deref())?;
            let work = if session.is_none() { usage(&p) } else { ["total".into(), String::new()] };
            print!("{}  {total}\n{}{lines}", work[0], work[1]);
            Ok(ExitCode::SUCCESS)
        }),
        Cmd::Quota => repo().map(|(_, mut cfg)| {
            relay::quota::add_agy_models(&mut cfg);
            print!("{}", relay::quota::format_view(&relay::quota::read_all(&cfg)));
            for m in &cfg.models {
                println!("model {}  [{}]", m.id, m.pool);
            }
            ExitCode::SUCCESS
        }),
        Cmd::Doctor => repo().map(|(_, cfg)| {
            let (report, ok) = relay::quota::doctor(&cfg);
            print!("{report}");
            ExitCode::from(u8::from(!ok))
        }),
        Cmd::Guard { format } => Ok(ExitCode::from(relay::guard::run(format) as u8)),
        Cmd::Statusline { chain } => {
            statusline(chain.as_deref());
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Memory => memory(),
        Cmd::Host { cmd: HostCmd::Install } => host_install(),
    };
    res.unwrap_or_else(|e| {
        eprintln!("{e:#}");
        ExitCode::from(2)
    })
}

fn repo() -> anyhow::Result<(Paths, Config)> {
    let p = relay::state::paths(&std::env::current_dir()?)?;
    let cfg = relay::config::load(&p.repo)?;
    Ok((p, cfg))
}

fn work(p: &Paths, cfg: &Config, a: WorkArgs) -> anyhow::Result<ExitCode> {
    let prompt = match a.prompt {
        Some(s) => s,
        None => std::io::read_to_string(std::io::stdin())?,
    };
    anyhow::ensure!(!prompt.trim().is_empty(), "empty prompt");
    let past: Vec<_> = match a.resume.as_deref() {
        Some(sid) => relay::worker::ledger_rows(p).into_iter().filter(|r| r["session"] == sid).collect(),
        None => Vec::new(),
    };
    // Each turn re-reads the whole conversation: past this, a fresh worker with a full prompt costs less.
    let reread: u64 = past.iter().filter_map(|r| r["cache_read_tokens"].as_u64()).sum();
    anyhow::ensure!(
        reread < cfg.resume_max_reread,
        "refusing to resume: each turn re-reads the whole conversation, and this one has re-read {reread} tokens, past the limit of {} (resume_max_reread); start a fresh worker with a full prompt",
        cfg.resume_max_reread
    );
    // A resumed conversation stays on the model that holds it.
    let model = a.model.or_else(|| past.last()?["model_id"].as_str().map(String::from));
    let host_pool = match a.host {
        Host::Claude => "claude",
        Host::Agy => cfg.models.iter().find(|m| m.provider == Provider::Agy).map_or("agy", |m| m.pool.as_str()),
    };
    let open = relay::router::candidates(cfg, &relay::quota::read_all(cfg), host_pool, relay::state::now());
    anyhow::ensure!(!open.is_empty(), "no model has quota left (relay quota shows the resets)");
    let candidates = match &model {
        Some(id) => {
            let i = cfg.models.iter().position(|m| &m.id == id).ok_or_else(|| anyhow::anyhow!("unknown model {id}"))?;
            // A worker started on a nearly empty pool dies mid-task and wastes everything it spent.
            anyhow::ensure!(open.contains(&i), "{id} is nearly out of quota (relay quota shows the reset)");
            vec![i]
        }
        None => open,
    };
    let timeout = a.timeout.unwrap_or(cfg.worker_timeout_s);
    for (n, &i) in candidates.iter().enumerate() {
        let o = relay::worker::call(cfg, p, i, a.effort, &prompt, a.resume.as_deref(), a.keep || a.resume.is_some(), timeout);
        if o.parsed.limit_hit && n + 1 < candidates.len() {
            eprintln!("{} is out of quota, trying the next model", cfg.models[i].id);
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
        println!(
            "\n[{} · {session} · {} in · {} out · {} cache · {:.0} s]",
            cfg.models[i].id, pr.input_tokens, pr.output_tokens, pr.cache_read_tokens, o.seconds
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

/// The total of the `relay work` calls of this repository, then one line per model.
fn usage(p: &Paths) -> [String; 2] {
    let mut per: BTreeMap<String, [u64; 6]> = BTreeMap::new();
    for r in relay::worker::ledger_rows(p) {
        let e = per.entry(r["model_id"].as_str().unwrap_or("?").to_string()).or_default();
        let n = |k: &str| r[k].as_u64().unwrap_or(0);
        let add = [1, u64::from(!r["failed"].is_null()), n("input_tokens"), n("output_tokens"), n("cache_read_tokens"), r["seconds"].as_f64().unwrap_or(0.0) as u64];
        for (a, b) in e.iter_mut().zip(add) {
            *a += b;
        }
    }
    let line = |m: &str, [c, f, i, o, k, s]: [u64; 6]| format!("{m}  {c} calls ({f} failed)  {i} in  {o} out  {k} cache  {s} s");
    let total = per.values().fold([0; 6], |t, v| std::array::from_fn(|n| t[n] + v[n]));
    [line("total", total), per.iter().map(|(m, v)| line(m, *v) + "\n").collect()]
}

fn statusline(chain: Option<&str>) {
    use std::io::{Read, Write};
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    relay::quota::record_claude_statusline(&input);
    if let Some(cmd) = chain
        && let Ok(mut child) = std::process::Command::new("sh").args(["-c", cmd]).stdin(std::process::Stdio::piped()).spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&input);
        }
        let _ = child.wait();
    }
    if let Some(advice) = relay::quota::clear_advice(&input) {
        println!("{advice}");
    }
}

fn memory() -> anyhow::Result<ExitCode> {
    let dir = relay::quota::cache_dir().ok_or_else(|| anyhow::anyhow!("cannot determine the cache directory"))?;
    if let Some(told) = relay::memory::hook(&dir.join("memory"), &std::io::read_to_string(std::io::stdin())?)? {
        println!("{told}");
    }
    Ok(ExitCode::SUCCESS)
}

fn host_install() -> anyhow::Result<ExitCode> {
    let home = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    anyhow::ensure!(relay::host::on_path("claude"), "claude not found on PATH");
    for path in relay::host::install(&home)? {
        println!("{}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}
