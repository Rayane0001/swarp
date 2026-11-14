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
    let _ = &cli.cmd;
    eprintln!("not implemented");
    ExitCode::from(1)
}
