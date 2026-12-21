// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Subprocess execution with process-group timeouts.

use std::io::{self, Read, Write};
use std::process::{Command, Output, Stdio};
use std::time::Duration;
use wait_timeout::ChildExt;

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
