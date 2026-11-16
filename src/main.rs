use clap::{Parser, Subcommand};
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "relay", version, about = "Run an approved plan through quota-routed headless workers.")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write relay.toml with detected gates.
    Init,
    /// Import or describe a plan.
    Plan {
        #[command(subcommand)]
        cmd: PlanCmd,
    },
    /// Print the next step as JSON.
    Next,
    /// Run the imported plan.
    Run {
        #[arg(long)]
        parallel: Option<usize>,
        #[arg(long, value_enum, default_value = "claude")]
        host: HostArg,
    },
    /// Show progress.
    Status,
    /// Show quota per pool.
    Quota,
    /// Check agy still works through the egress filter (run after updating agy or claude).
    Doctor,
    /// Show the efficiency report.
    Report,
    /// PreToolUse guard for workers.
    Guard {
        #[arg(long, value_enum)]
        format: GuardFormat,
    },
    /// Claude Code statusline tap: caches rate limits.
    Statusline {
        #[arg(long)]
        chain: Option<String>,
    },
    /// Record a hand-made baseline.
    Baseline {
        #[arg(value_enum)]
        edge: Edge,
        label: String,
        #[arg(long)]
        tasks: Option<u32>,
    },
    /// Unblock a task or approve its dependency change.
    Approve { task: String },
    /// Skip a task.
    Skip { task: String },
    /// Merge a finished plan into the current branch and clean up its worktrees.
    Land,
    /// Wait for the run to end (exit 0), a task to need attention (exit 5) or --max seconds (exit 4); prints status.
    Wait {
        #[arg(long, default_value_t = 540)]
        max: u64,
    },
    /// Install skills for a host.
    Host {
        #[command(subcommand)]
        cmd: HostCmd,
    },
}

#[derive(Subcommand)]
enum PlanCmd {
    Import { file: std::path::PathBuf },
    Schema,
}

#[derive(Subcommand)]
enum HostCmd {
    /// Install for one host, or for every host found on PATH.
    Install {
        #[arg(value_enum)]
        host: Option<HostArg>,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum HostArg {
    Claude,
    Agy,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum GuardFormat {
    Claude,
    Agy,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Edge {
    Begin,
    End,
}

fn main() -> ExitCode {
    if let Some(exe) = relay::check::invoked() {
        return relay::check::run(&exe);
    }
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Init => run_init(),
        Cmd::Plan { cmd: PlanCmd::Schema } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&relay::plan::schema()).expect("schema is valid JSON")
            );
            ExitCode::SUCCESS
        }
        Cmd::Plan { cmd: PlanCmd::Import { file } } => match import_plan(&file) {
            Ok(()) => ExitCode::SUCCESS,
            Err(errs) => {
                for e in errs {
                    eprintln!("{e}");
                }
                ExitCode::from(2)
            }
        },
        Cmd::Next => run_next(),
        Cmd::Run { parallel, host } => run_scheduler(parallel, host),
        Cmd::Status => run_status(),
        Cmd::Report => run_report(),
        Cmd::Baseline { edge, label, tasks } => run_baseline(edge, &label, tasks),
        Cmd::Approve { task } => run_control(|cwd| relay::scheduler::approve(cwd, &task)),
        Cmd::Skip { task } => run_control(|cwd| relay::scheduler::skip(cwd, &task)),
        Cmd::Land => run_land(),
        Cmd::Wait { max } => run_wait(max),
        Cmd::Quota => run_quota(false),
        Cmd::Doctor => run_quota(true),
        Cmd::Guard { format } => {
            let fmt = match format {
                GuardFormat::Claude => "claude",
                GuardFormat::Agy => "agy",
            };
            ExitCode::from(relay::guard::run(fmt) as u8)
        }
        Cmd::Statusline { chain } => {
            run_statusline(chain.as_deref());
            ExitCode::SUCCESS
        }
        Cmd::Host {
            cmd: HostCmd::Install { host },
        } => run_host_install(host),
    }
}

fn current_dir() -> Result<std::path::PathBuf, ExitCode> {
    std::env::current_dir().map_err(|e| {
        eprintln!("{e}");
        ExitCode::from(2)
    })
}

fn to_host(host: HostArg) -> relay::scheduler::Host {
    match host {
        HostArg::Claude => relay::scheduler::Host::Claude,
        HostArg::Agy => relay::scheduler::Host::Agy,
    }
}

fn run_init() -> ExitCode {
    let cwd = match current_dir() {
        Ok(d) => d,
        Err(code) => return code,
    };
    match relay::host::init(&cwd) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(e) => usage_err(&e),
    }
}

fn run_status() -> ExitCode {
    let cwd = match current_dir() {
        Ok(d) => d,
        Err(code) => return code,
    };
    let paths = match relay::state::paths(&cwd) {
        Ok(p) => p,
        Err(e) => return usage_err(&e),
    };
    let cfg = match relay::config::load(&paths.repo) {
        Ok(c) => c,
        Err(e) => return usage_err(&e),
    };
    let view = relay::quota::read_all(&cfg, &paths);
    print!("{}", relay::report::status(&paths, &view));
    ExitCode::SUCCESS
}

fn run_report() -> ExitCode {
    let cwd = match current_dir() {
        Ok(d) => d,
        Err(code) => return code,
    };
    let paths = match relay::state::paths(&cwd) {
        Ok(p) => p,
        Err(e) => return usage_err(&e),
    };
    print!("{}", relay::report::report(&paths));
    ExitCode::SUCCESS
}

fn run_baseline(edge: Edge, label: &str, tasks: Option<u32>) -> ExitCode {
    let cwd = match current_dir() {
        Ok(d) => d,
        Err(code) => return code,
    };
    let paths = match relay::state::paths(&cwd) {
        Ok(p) => p,
        Err(e) => return usage_err(&e),
    };
    let cfg = match relay::config::load(&paths.repo) {
        Ok(c) => c,
        Err(e) => return usage_err(&e),
    };
    let view = relay::quota::read_all(&cfg, &paths);
    let begin = matches!(edge, Edge::Begin);
    match relay::report::baseline(&paths, label, begin, tasks, &view) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => usage_err(&e),
    }
}

fn run_land() -> ExitCode {
    let cwd = match current_dir() {
        Ok(d) => d,
        Err(code) => return code,
    };
    match relay::scheduler::land(&cwd) {
        Ok(msg) => {
            println!("{msg}");
            ExitCode::SUCCESS
        }
        Err(e) => usage_err(&e),
    }
}

fn run_wait(max: u64) -> ExitCode {
    let cwd = match current_dir() {
        Ok(d) => d,
        Err(code) => return code,
    };
    match relay::scheduler::wait(&cwd, max) {
        Ok(code) => {
            let status = run_status();
            if status != ExitCode::SUCCESS { status } else { ExitCode::from(code) }
        }
        Err(e) => usage_err(&e),
    }
}

fn run_host_install(host: Option<HostArg>) -> ExitCode {
    let hosts: Vec<HostArg> = match host {
        Some(h) => vec![h],
        None => [(HostArg::Claude, "claude"), (HostArg::Agy, "agy")]
            .into_iter()
            .filter(|(_, bin)| relay::host::on_path(bin))
            .map(|(h, _)| h)
            .collect(),
    };
    if hosts.is_empty() {
        eprintln!("neither claude nor agy found on PATH");
        return ExitCode::from(2);
    }
    for h in hosts {
        let code = run_host_install_one(h);
        if code != ExitCode::SUCCESS {
            return code;
        }
    }
    ExitCode::SUCCESS
}

fn run_host_install_one(host: HostArg) -> ExitCode {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(dirs::home_dir);
    let Some(home) = home else {
        eprintln!("cannot determine home directory");
        return ExitCode::from(2);
    };
    match relay::host::install(to_host(host), &home) {
        Ok(paths) => {
            for p in paths {
                println!("{}", p.display());
            }
            ExitCode::SUCCESS
        }
        Err(e) => usage_err(&e),
    }
}

fn usage_err(e: &anyhow::Error) -> ExitCode {
    let msg = format!("{e:#}")
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    eprintln!("{msg}");
    ExitCode::from(2)
}

fn run_next() -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match relay::scheduler::next(&cwd) {
        Ok(val) => {
            println!("{}", serde_json::to_string(&val).expect("valid JSON"));
            ExitCode::SUCCESS
        }
        Err(e) => usage_err(&e),
    }
}

fn run_scheduler(parallel: Option<usize>, host: HostArg) -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let n = match parallel {
        Some(n) => n,
        None => {
            let paths = match relay::state::paths(&cwd) {
                Ok(p) => p,
                Err(e) => return usage_err(&e),
            };
            match relay::config::load(&paths.repo) {
                Ok(cfg) => cfg.parallel,
                Err(e) => return usage_err(&e),
            }
        }
    };
    let host = match host {
        HostArg::Claude => relay::scheduler::Host::Claude,
        HostArg::Agy => relay::scheduler::Host::Agy,
    };
    match relay::scheduler::run(&cwd, n, host) {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => usage_err(&e),
    }
}

fn run_control(f: impl FnOnce(&std::path::Path) -> anyhow::Result<()>) -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match f(&cwd) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => usage_err(&e),
    }
}

fn run_quota(doctor: bool) -> ExitCode {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let paths = match relay::state::paths(&cwd) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e:#}");
            return ExitCode::from(2);
        }
    };
    let cfg = match relay::config::load(&paths.repo) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e:#}");
            return ExitCode::from(2);
        }
    };
    if doctor {
        let (report, ok) = relay::quota::doctor(&cfg);
        print!("{report}");
        return ExitCode::from(u8::from(!ok));
    }
    let view = relay::quota::read_all(&cfg, &paths);
    print!("{}", relay::quota::format_view(&view));
    ExitCode::SUCCESS
}

fn run_statusline(chain: Option<&str>) {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};

    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    relay::quota::record_claude_statusline(&input);

    if let Some(cmd) = chain
        && let Ok(mut child) = Command::new("sh")
            .args(["-c", cmd])
            .stdin(Stdio::piped())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&input);
        }
        let _ = child.wait();
    }
}

fn import_plan(file: &std::path::Path) -> Result<(), Vec<String>> {
    let cwd = std::env::current_dir().map_err(|e| vec![e.to_string()])?;
    let paths = relay::state::paths(&cwd).map_err(|e| vec![format!("{e:#}")])?;
    let raw = std::fs::read_to_string(file)
        .map_err(|e| vec![format!("cannot read {}: {e}", file.display())])?;
    let mut plan: relay::plan::Plan =
        serde_json::from_str(&raw).map_err(|e| vec![format!("invalid plan JSON: {e}")])?;
    for t in &mut plan.tasks {
        t.rt = relay::plan::Runtime::default();
    }
    relay::plan::validate(&plan)?;
    let _lock = relay::state::lock(&paths).map_err(|e| vec![format!("{e:#}")])?;
    if let Ok(current) = relay::plan::load(&paths)
        && current.slug != plan.slug
        && relay::git::has_integration(&paths)
    {
        return Err(vec![format!(
            "plan {} is not landed: finish or skip its tasks, then run `relay land`",
            current.slug
        )]);
    }
    relay::plan::save(&paths, &plan).map_err(|e| vec![format!("{e:#}")])?;
    relay::state::exclude(&paths.repo, ".relay/").map_err(|e| vec![format!("{e:#}")])?;
    Ok(())
}
