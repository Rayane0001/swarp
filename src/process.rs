//! Subprocess execution with process-group timeouts, and the detached launch used for agy workers.

use std::io::{self, Read, Write};
use std::path::Path;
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

/// Runs `cmd` so that no ancestor of the spawned program is this process: a launcher forks a session-leading
/// wrapper that is reparented to the init process, and the wrapper runs `cmd`. Completion and exit code travel
/// through files in `ctl`; output travels through the inherited pipes. Kills the whole session on timeout.
#[cfg(unix)]
pub fn run_detached(
    cmd: Command,
    stdin_data: Option<&[u8]>,
    secs: u64,
    ctl: &Path,
) -> io::Result<Option<Output>> {
    use std::os::unix::process::ExitStatusExt;
    const SCRIPT: &str = r#"p=$1; s=$2; shift 2; echo $$ >"$p"; "$@"; c=$?; echo $c >"$s.t"; mv "$s.t" "$s""#;

    let pid_file = ctl.join("p");
    let status_file = ctl.join("s");
    let mut launcher = Command::new("setsid");
    launcher.arg("-f").arg("sh").arg("-c").arg(SCRIPT).arg("sh");
    launcher.arg(&pid_file).arg(&status_file);
    launcher.arg(cmd.get_program()).args(cmd.get_args());
    if let Some(dir) = cmd.get_current_dir() {
        launcher.current_dir(dir);
    }
    launcher.env_clear();
    for (k, v) in cmd.get_envs() {
        if let Some(v) = v {
            launcher.env(k, v);
        }
    }
    launcher.stdin(if stdin_data.is_some() { Stdio::piped() } else { Stdio::null() });
    launcher.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = launcher.spawn()?;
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
    let launched = child.wait()?;
    if !launched.success() {
        return Err(io::Error::other("detached launch failed"));
    }

    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    let code = loop {
        if let Ok(raw) = std::fs::read_to_string(&status_file) {
            break raw.trim().parse::<i32>().ok();
        }
        if std::time::Instant::now() >= deadline {
            if let Ok(raw) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = raw.trim().parse::<u32>()
            {
                kill_process_group(pid);
            }
            return Ok(None);
        }
        let wrapper_gone = std::fs::read_to_string(&pid_file)
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok())
            .is_some_and(|pid| {
                Path::new("/proc/self").exists() && !Path::new(&format!("/proc/{pid}")).exists()
            });
        if wrapper_gone && !status_file.exists() {
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    let stdout = stdout_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = stderr_handle.and_then(|h| h.join().ok()).unwrap_or_default();
    Ok(Some(Output {
        status: std::process::ExitStatus::from_raw(code.unwrap_or(1) << 8),
        stdout,
        stderr,
    }))
}

/// Runs `cmd` with null stdin, returning `None` if it exceeds `secs` seconds.
pub fn output_timeout(cmd: Command, secs: u64) -> io::Result<Option<Output>> {
    run_timeout(cmd, None, secs)
}
