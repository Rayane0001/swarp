// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! Worker isolation: a worker gets neither the dispatcher's state nor the host's configuration.
mod common;
use common::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn mitm_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap()).join(".local/share/swarp/mitm")
}

struct Seen {
    _tmp: tempfile::TempDir,
    env: HashMap<String, String>,
    host_dirs: Vec<(&'static str, PathBuf)>,
}

/// Runs `swarp work` with a fake `prov` CLI that records the environment it was given, while
/// the dispatcher's own environment carries values that must not reach it.
fn capture(prov: &str) -> Seen {
    let tmp = tempfile::tempdir().unwrap();
    let t = tmp.path();
    let host_dirs = vec![
        ("XDG_CONFIG_HOME", t.join("xdg-cfg")),
        ("XDG_CACHE_HOME", t.join("xdg-cache")),
        ("XDG_DATA_HOME", t.join("xdg-data")),
        ("TMPDIR", t.join("host-tmp")),
    ];
    let leaky_paths = [
        ".claude/bin",
        ".gemini/bin",
        ".agents/bin",
        ".antigravity/bin",
        ".swarp/bin",
    ]
    .map(|p| t.join(p));
    for d in host_dirs
        .iter()
        .map(|(_, d)| d)
        .chain(&leaky_paths)
        .chain([&t.join("bin"), &t.join("home")])
    {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::create_dir_all(t.join("xdg-cfg/swarp")).unwrap();
    let out = |name: &str| t.join(name).display().to_string();
    let resp = if prov == "claude" {
        r#"{"type":"result","is_error":false,"session_id":"s1","result":"ok","usage":{"input_tokens":1,"output_tokens":1}}"#
    } else {
        r#"{"conversation_id":"00000000-0000-4000-8000-000000000001","status":"SUCCESS","response":"ok","usage":{"input_tokens":1,"output_tokens":1}}"#
    };
    let script = format!(
        "#!/bin/sh\nenv > '{}'\nprintf '%s\\n' '{resp}'\n",
        out("env.txt"),
    );
    let cli = t.join("bin").join(prov);
    std::fs::write(&cli, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        t.join("xdg-cfg/swarp/config.toml"),
        format!(
            "env_allow = [\"PATH\", \"HOME\", \"LANG\", \"TMPDIR\", \"XDG_CONFIG_HOME\", \"XDG_CACHE_HOME\", \"XDG_DATA_HOME\", \"CLAUDECODE\", \"SWARP_SECRET_LEAK\", \"ANTHROPIC_LEAK\", \"GEMINI_LEAK\"]\n\
             [[models]]\nid = \"m1\"\nprovider = \"{prov}\"\nmodel = \"test-model\"\npool = \"p\"\n"
        ),
    )
    .unwrap();
    let path: Vec<String> = [t.join("bin")]
        .iter()
        .chain(&leaky_paths)
        .map(|p| p.display().to_string())
        .collect();
    let r = repo(t);
    let o = Command::new(bin())
        .current_dir(&r)
        .args(["work", "--model", "m1", "do it"])
        .envs(host_dirs.iter().map(|(k, v)| (*k, v.as_os_str())))
        .env("HOME", t.join("home"))
        .env("SWARP_MITM_DIR", mitm_dir())
        .env("PATH", format!("{}:/usr/bin:/bin", path.join(":")))
        .env("CLAUDECODE", "1")
        .env("SWARP_SECRET_LEAK", "1")
        .env("ANTHROPIC_LEAK", "1")
        .env("GEMINI_LEAK", "1")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "{prov}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let read = |name: &str| std::fs::read_to_string(t.join(name)).unwrap_or_default();
    let env = read("env.txt")
        .lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    Seen {
        env,
        host_dirs,
        _tmp: tmp,
    }
}

#[test]
fn worker_environment_is_isolated() {
    for prov in ["claude", "agy"] {
        let s = capture(prov);
        for key in s.env.keys() {
            assert!(
                !key.to_ascii_uppercase().starts_with("SWARP_"),
                "{prov} got {key}"
            );
            assert!(key != "CLAUDECODE", "{prov} got CLAUDECODE");
        }
        for (key, host) in &s.host_dirs {
            let val = s
                .env
                .get(*key)
                .unwrap_or_else(|| panic!("{prov} worker lacks an isolated {key}"));
            assert_ne!(Path::new(val), host, "{prov} inherited {key}");
        }
        let path = &s.env["PATH"];
        let banned: &[&str] = if prov == "claude" {
            &[".swarp", ".gemini", ".agents", ".antigravity"]
        } else {
            &[".swarp", ".claude"]
        };
        for bad in banned {
            assert!(!path.contains(bad), "{prov} PATH leaked {bad}: {path}");
        }
    }
}

fn egress_env(dir: &Path) -> HashMap<String, String> {
    let cfg = swarp::config::load(Path::new(".")).unwrap();
    swarp::proxy::env(&cfg.agy_allowed_requests, &cfg.agy_vendor_domains, dir)
        .unwrap()
        .into_iter()
        .collect()
}

/// The HTTP status of `url` through the filter; vendor hosts are intercepted, so they need the filter's CA.
fn http_code(env: &HashMap<String, String>, url: &str, vendor: bool) -> String {
    let mut c = Command::new("curl");
    c.args([
        "-s",
        "-o",
        "/dev/null",
        "-w",
        "%{http_code}",
        "--max-time",
        "30",
        "--proxy",
        &env["HTTPS_PROXY"],
        url,
    ]);
    if vendor {
        c.args(["--cacert", &env["SSL_CERT_FILE"]]);
    }
    let out = c.output().unwrap();
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn egress_filter_denies_vendor_requests_not_allowlisted() {
    let d = tempfile::tempdir().unwrap();
    let env = egress_env(d.path());
    for url in [
        "https://play.googleapis.com/log",
        "https://deviceanalytics.google.com/",
        "https://daily-cloudcode-pa.googleapis.com/v1internal:listExperiments",
        "https://lh3.googleusercontent.com/a/x",
    ] {
        let code = http_code(&env, url, true);
        assert!(
            code == "403" || code == "000",
            "{url} was not denied: {code}"
        );
    }
}

#[test]
fn egress_filter_tunnels_every_host_but_the_vendors() {
    let d = tempfile::tempdir().unwrap();
    let env = egress_env(d.path());
    for url in [
        "https://registry.npmjs.org/left-pad",
        "https://example.com/",
    ] {
        assert_eq!(
            http_code(&env, url, false),
            "200",
            "{url} not reachable through the filter"
        );
    }
}

#[test]
#[ignore = "calls the real agy CLI"]
fn real_agy_works_through_egress_filter() {
    let d = tempfile::tempdir().unwrap();
    let mut cmd = Command::new("agy");
    cmd.args([
        "-p",
        "Reply with the single word ok.",
        "--model",
        "gemini-4-hydrogen-low",
    ])
    .env_clear();
    for k in [
        "PATH",
        "HOME",
        "USER",
        "LANG",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
    ] {
        if let Ok(v) = std::env::var(k) {
            cmd.env(k, v);
        }
    }
    cmd.envs(egress_env(d.path()));
    let out = swarp::process::output_timeout(cmd, 90).unwrap().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    assert!(
        text.contains("ok"),
        "agy output: {text} / {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
