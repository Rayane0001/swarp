//! `check`: the one command a worker runs to learn whether its work passes, answered in a few lines.
//! The worker's `PATH` holds a copy of this binary under that name, next to the commands file it reads.

use crate::gates;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const NAME: &str = "check";

fn commands_file(exe: &Path) -> PathBuf {
    exe.with_file_name("check.json")
}

/// Puts `check` and its commands in `dir`, returning `dir` for the worker's `PATH`.
pub fn install(src: &Path, dir: &Path, cmds: &[String], timeout_s: u64) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let exe = dir.join(NAME);
    std::fs::copy(src, &exe)?;
    std::fs::write(commands_file(&exe), serde_json::json!({ "cmds": cmds, "timeout": timeout_s }).to_string())?;
    Ok(dir.to_path_buf())
}

/// True when this process was started as `check`.
pub fn invoked() -> Option<PathBuf> {
    std::env::current_exe().ok().filter(|e| e.file_name().is_some_and(|n| n == NAME))
}

pub fn run(exe: &Path) -> ExitCode {
    let spec: Option<serde_json::Value> =
        std::fs::read_to_string(commands_file(exe)).ok().and_then(|s| serde_json::from_str(&s).ok());
    let Some(spec) = spec else {
        eprintln!("check is not available");
        return ExitCode::FAILURE;
    };
    let cmds: Vec<String> = spec["cmds"].as_array().into_iter().flatten().filter_map(|c| c.as_str().map(String::from)).collect();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let res = gates::run(&cwd, &cmds, spec["timeout"].as_u64().unwrap_or(1800));
    if res.ok {
        println!("ok");
        ExitCode::SUCCESS
    } else {
        println!("{}", res.excerpt);
        ExitCode::FAILURE
    }
}
