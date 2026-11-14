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
    Install {
        #[arg(value_enum)]
        host: HostArg,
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
    let cli = Cli::parse();
    match cli.cmd {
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
        _ => {
            eprintln!("not implemented");
            ExitCode::from(1)
        }
    }
}

fn import_plan(file: &std::path::Path) -> Result<(), Vec<String>> {
    let cwd = std::env::current_dir().map_err(|e| vec![e.to_string()])?;
    let paths = relay::state::paths(&cwd).map_err(|e| vec![format!("{e:#}")])?;
    let raw = std::fs::read_to_string(file)
        .map_err(|e| vec![format!("cannot read {}: {e}", file.display())])?;
    let plan: relay::plan::Plan =
        serde_json::from_str(&raw).map_err(|e| vec![format!("invalid plan JSON: {e}")])?;
    relay::plan::validate(&plan)?;
    let _lock = relay::state::lock(&paths).map_err(|e| vec![format!("{e:#}")])?;
    relay::plan::save(&paths, &plan).map_err(|e| vec![format!("{e:#}")])?;
    ensure_git_exclude(&paths.repo).map_err(|e| vec![format!("{e:#}")])?;
    Ok(())
}

fn ensure_git_exclude(repo: &std::path::Path) -> anyhow::Result<()> {
    use anyhow::Context;
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .context("failed to run git rev-parse --git-common-dir")?;
    anyhow::ensure!(
        out.status.success(),
        "git rev-parse --git-common-dir failed"
    );
    let raw = String::from_utf8_lossy(&out.stdout);
    let raw = raw.trim_end_matches(['\r', '\n']);
    let common_dir = {
        let p = std::path::Path::new(raw);
        if p.is_relative() { repo.join(p) } else { p.to_path_buf() }
    };
    let exclude_path = common_dir.join("info").join("exclude");
    if let Some(parent) = exclude_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create {}", parent.display()))?;
    }
    let existing = match std::fs::read_to_string(&exclude_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(e).with_context(|| format!("cannot read {}", exclude_path.display()));
        }
    };
    if !existing.lines().any(|l| l.trim() == ".relay/") {
        let mut updated = existing;
        if !updated.is_empty() && !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(".relay/\n");
        std::fs::write(&exclude_path, updated)
            .with_context(|| format!("cannot write {}", exclude_path.display()))?;
    }
    Ok(())
}
