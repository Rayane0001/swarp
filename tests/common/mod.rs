#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(o.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A git repo with one commit on `main`, under a parent directory named "a & b".
pub fn repo(root: &Path) -> PathBuf {
    let r = root.join("a & b").join("repo");
    std::fs::create_dir_all(&r).unwrap();
    git(&r, &["init", "-q", "-b", "main"]);
    git(&r, &["config", "user.email", "t@t"]);
    git(&r, &["config", "user.name", "t"]);
    git(&r, &["config", "commit.gpgsign", "false"]);
    std::fs::write(r.join("README"), "x\n").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-qm", "init"]);
    r
}

pub fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_relay")
}

pub fn task_json(id: &str, deps: &[&str]) -> serde_json::Value {
    serde_json::json!({
        "id": id, "title": format!("title {id}"), "goal": "g", "acceptance": ["a"],
        "verify": ["test -f done.txt"], "tests": ["tests/t.sh"], "depends_on": deps,
        "kind": "code", "difficulty": "normal"
    })
}

pub fn plan_json(tasks: Vec<serde_json::Value>) -> serde_json::Value {
    serde_json::json!({ "slug": "demo", "tasks": tasks })
}
