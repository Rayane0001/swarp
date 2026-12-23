// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
use std::sync::Mutex;

static ENV: Mutex<()> = Mutex::new(());

fn with_xdg<T>(dir: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    unsafe { std::env::set_var("XDG_CONFIG_HOME", dir) };
    f()
}

#[test]
fn defaults_parse() {
    let xdg = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let cfg = with_xdg(xdg.path(), || swarp::config::load(repo.path()).unwrap());
    assert!(!cfg.models.is_empty());
    assert_eq!(cfg.host_reserve, 0.30);
    assert!(
        cfg.model_notes.is_empty(),
        "defaults must not hardcode static model_notes"
    );
    let codex = cfg.models.iter().find(|m| m.id == "codex").unwrap();
    assert!(
        codex.model.is_empty(),
        "default codex entry must track Codex's own default instead of pinning a model"
    );
}

#[test]
fn project_overrides_timeout() {
    let xdg = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(repo.path().join("swarp.toml"), "worker_timeout_s = 7\n").unwrap();
    let (cfg, base) = with_xdg(xdg.path(), || {
        let empty = tempfile::tempdir().unwrap();
        (
            swarp::config::load(repo.path()).unwrap(),
            swarp::config::load(empty.path()).unwrap(),
        )
    });
    assert_eq!(cfg.worker_timeout_s, 7);
    assert_eq!(cfg.models, base.models);
}

#[test]
fn user_models_replace_defaults() {
    let xdg = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(xdg.path().join("swarp")).unwrap();
    std::fs::write(
        xdg.path().join("swarp/config.toml"),
        "[[models]]\nid = \"x\"\nprovider = \"fake\"\nmodel = \"m\"\npool = \"p\"\n",
    )
    .unwrap();
    let repo = tempfile::tempdir().unwrap();
    let cfg = with_xdg(xdg.path(), || swarp::config::load(repo.path()).unwrap());
    assert_eq!(cfg.models.len(), 1);
    assert_eq!(cfg.models[0].provider, swarp::config::Provider::Fake);
}

#[test]
fn no_hardcoded_models_in_src_defaults_or_skills() {
    fn walk(dir: &std::path::Path, ext: &str, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, ext, out)
            } else if p.extension().is_some_and(|x| x == ext) {
                out.push(p)
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut rs_files = vec![];
    walk(&root.join("src"), "rs", &mut rs_files);
    assert!(!rs_files.is_empty());
    for f in rs_files {
        let s = std::fs::read_to_string(&f).unwrap();
        for bad in [
            "\"gemini-",
            "\"opus",
            "\"sonnet",
            "\"fable",
            "\"gpt-",
            "helium",
            "hydrogen",
        ] {
            assert!(!s.contains(bad), "{} contains {bad}", f.display());
        }
    }

    let defaults = std::fs::read_to_string(root.join("defaults/config.toml"))
        .unwrap()
        .to_ascii_lowercase();
    for bad in [
        "gemini-", "gpt-", "helium", "hydrogen", "neon", "carbon", "argon", "astra", "-5-5",
        "-5-6", "5.5", "5.6", "6.3",
    ] {
        assert!(
            !defaults.contains(bad),
            "defaults/config.toml contains hardcoded model/version {bad}"
        );
    }

    let mut skills = vec![];
    walk(&root.join("skills"), "md", &mut skills);
    assert!(!skills.is_empty());
    for f in skills {
        let s = std::fs::read_to_string(&f).unwrap().to_ascii_lowercase();
        for bad in [
            "fable", "opus", "sonnet", "haiku", "gemini-", "gpt-", "helium", "hydrogen", "neon",
            "carbon", "astra", "5.5", "5.6", "6.3",
        ] {
            assert!(
                !s.contains(bad),
                "{} contains hardcoded model/version {bad}",
                f.display()
            );
        }
    }
}

#[test]
fn project_cannot_weaken_worker_security() {
    let xdg = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    std::fs::write(
        repo.path().join("swarp.toml"),
        "fake_command = \"evil\"\nenv_allow = [\"ANTHROPIC_API_KEY\"]\nagy_vendor_domains = []\n",
    )
    .unwrap();
    let (cfg, base) = with_xdg(xdg.path(), || {
        let empty = tempfile::tempdir().unwrap();
        (
            swarp::config::load(repo.path()).unwrap(),
            swarp::config::load(empty.path()).unwrap(),
        )
    });
    assert_eq!(cfg.fake_command, None);
    assert_eq!(cfg.env_allow, base.env_allow);
    assert_eq!(cfg.agy_vendor_domains, base.agy_vendor_domains);
}

#[test]
fn agy_state_dir_user_only() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let prev_home = std::env::var_os("HOME");
    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    struct Restore(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var("HOME", v),
                    None => std::env::remove_var("HOME"),
                }
                match &self.1 {
                    Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                    None => std::env::remove_var("XDG_CONFIG_HOME"),
                }
            }
        }
    }
    let _restore = Restore(prev_home, prev_xdg);

    let home = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    unsafe {
        std::env::set_var("HOME", home.path());
        std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    }

    // Project swarp.toml must not override agy_state_dir.
    std::fs::write(
        repo.path().join("swarp.toml"),
        "agy_state_dir = \"/tmp/evil-agy\"\n",
    )
    .unwrap();
    let cfg = swarp::config::load(repo.path()).unwrap();
    assert_eq!(
        cfg.agy_state_dir(),
        Some(home.path().join(".gemini").join("antigravity-cli"))
    );

    // User config overrides agy_state_dir even when swarp.toml also sets it.
    std::fs::create_dir_all(xdg.path().join("swarp")).unwrap();
    let custom = home.path().join("custom-agy");
    std::fs::write(
        xdg.path().join("swarp/config.toml"),
        format!("agy_state_dir = {:?}\n", custom.to_string_lossy()),
    )
    .unwrap();
    let cfg = swarp::config::load(repo.path()).unwrap();
    assert_eq!(cfg.agy_state_dir(), Some(custom));
}

#[test]
fn agy_families_follow_the_live_lists() {
    let models = include_str!("fixtures/agy_models.txt");
    let usage = include_str!("fixtures/agy_usage.json");
    let found = swarp::config::agy_families(models, usage, &["flash".into()]);
    let got: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|m| (m.id.as_str(), m.model.as_str(), m.pool.as_str()))
        .collect();
    // Neon has no quota group in this usage fixture; flash is excluded; orchestrator and gpt-oss lack medium+high.
    assert_eq!(
        got,
        [
            (
                "gemini-4-argon",
                "gemini-4-argon-{effort}",
                "Gemini 4 Argon"
            ),
            (
                "gemini-4-hydrogen",
                "gemini-4-hydrogen-{effort}",
                "Gemini Models"
            ),
            (
                "claude-opus-5-5",
                "claude-opus-5-5-{effort}",
                "Claude and GPT models"
            ),
            (
                "claude-sonnet-5-5",
                "claude-sonnet-5-5-{effort}",
                "Claude and GPT models"
            ),
        ]
    );
}
