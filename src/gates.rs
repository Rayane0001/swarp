//! Shell gate runner and subprocess execution with process-group timeouts.

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

const MAX_EXCERPT_LINES: usize = 60;
const MAX_EXCERPT_BYTES: usize = 6000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateResult {
    pub ok: bool,
    pub excerpt: String,
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn kill_process_group(_pid: u32) {}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    })
}

/// Runs `cmd` in its own process group with optional stdin data, killing the whole process group on timeout.
pub(crate) fn run_timeout(
    mut cmd: Command,
    stdin_data: Option<&[u8]>,
    secs: u64,
) -> io::Result<Option<Output>> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let pid = child.id();

    let stdout_handle = child.stdout.take().map(spawn_reader);
    let stderr_handle = child.stderr.take().map(spawn_reader);
    let stdin_handle = if let Some(data) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        let owned = data.to_vec();
        Some(std::thread::spawn(move || {
            let _ = stdin.write_all(&owned);
        }))
    } else {
        None
    };

    match child.wait_timeout(Duration::from_secs(secs)) {
        Ok(Some(status)) => {
            if let Some(h) = stdin_handle {
                let _ = h.join();
            }
            let stdout = stdout_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            let stderr = stderr_handle
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            Ok(Some(Output {
                status,
                stdout,
                stderr,
            }))
        }
        Ok(None) => {
            kill_process_group(pid);
            let _ = child.kill();
            let _ = child.wait();
            Ok(None)
        }
        Err(e) => {
            kill_process_group(pid);
            let _ = child.kill();
            let _ = child.wait();
            Err(e)
        }
    }
}

/// Runs `cmd` with null stdin, returning `None` if it exceeds `secs` seconds.
pub fn output_timeout(cmd: Command, secs: u64) -> io::Result<Option<Output>> {
    run_timeout(cmd, None, secs)
}

fn truncate_to_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn format_excerpt(cmd: &str, code: i32, stdout: &[u8], stderr: &[u8]) -> String {
    let header = format!("$ {cmd} (exit {code})\n");
    let mut body = String::from_utf8_lossy(stdout).into_owned();
    let err = String::from_utf8_lossy(stderr);
    if !err.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str(&err);
    }

    let lines: Vec<&str> = body.lines().collect();
    let tail = if lines.len() > MAX_EXCERPT_LINES {
        lines[lines.len() - MAX_EXCERPT_LINES..].join("\n")
    } else {
        lines.join("\n")
    };

    if tail.is_empty() {
        return truncate_to_bytes(&header, MAX_EXCERPT_BYTES).to_string();
    }
    if header.len() >= MAX_EXCERPT_BYTES {
        return truncate_to_bytes(&header, MAX_EXCERPT_BYTES).to_string();
    }
    let budget = MAX_EXCERPT_BYTES - header.len();
    if tail.len() <= budget {
        format!("{header}{tail}")
    } else {
        let mut start = tail.len() - budget;
        while !tail.is_char_boundary(start) {
            start += 1;
        }
        format!("{header}{}", &tail[start..])
    }
}

/// Runs each shell command via `sh -c <cmd>` in `dir`, stopping at the first failure or timeout.
pub fn run(dir: &Path, cmds: &[String], timeout_s: u64) -> GateResult {
    for cmd_str in cmds {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", cmd_str]).current_dir(dir);
        for (k, _) in std::env::vars_os() {
            if crate::provider::is_secret_env(&k.to_string_lossy()) {
                cmd.env_remove(&k);
            }
        }
        match output_timeout(cmd, timeout_s) {
            Ok(Some(out)) if out.status.success() => {}
            Ok(Some(out)) => {
                let code = out.status.code().unwrap_or(-1);
                return GateResult {
                    ok: false,
                    excerpt: format_excerpt(cmd_str, code, &out.stdout, &out.stderr),
                };
            }
            Ok(None) => {
                return GateResult {
                    ok: false,
                    excerpt: format!("$ {cmd_str} (timeout after {timeout_s}s)"),
                };
            }
            Err(e) => {
                return GateResult {
                    ok: false,
                    excerpt: format!("$ {cmd_str} (error: {e})"),
                };
            }
        }
    }
    GateResult {
        ok: true,
        excerpt: String::new(),
    }
}
