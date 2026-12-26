// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
//! The queue of pieces a request is cut into (`.swarp/board.json`): which piece each agent writes next, whose files
//! nobody else touches meanwhile, the check that lands it and the diff its coordinator reads.

use crate::state::{Paths, now};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const HELPER: &str = include_str!("../skills/helper.md");
/// Lines shown of a failed check.
const TAIL: usize = 40;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Board {
    /// The user's messages, word for word; empty when the host keeps no transcript swarp can read.
    request: String,
    rules: String,
    pieces: Vec<Piece>,
    /// In the order they came: an agent's place is its slot.
    agents: Vec<String>,
    /// Length of `rules` each agent has already received, so subsequent claims do not repeat unchanged rules.
    #[serde(default)]
    rules_seen: BTreeMap<String, usize>,
    /// The coordinator has judged everything: helpers end.
    closed: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Piece {
    name: String,
    files: Vec<String>,
    waits: Vec<String>,
    /// The only agents that may write it; anyone when empty.
    agents: Vec<String>,
    /// Optional lock name (e.g. `pw`, `cargo`) serializing heavy checks across agents.
    #[serde(default)]
    lock: String,
    lines: u32,
    check: String,
    text: String,
    holder: Option<String>,
    claimed: i64,
    /// What the other pieces can use of it, once it has landed.
    note: Option<String>,
    seconds: i64,
    /// What it changed in `files`, until the coordinator reads it.
    diff: Option<String>,
}

impl Piece {
    fn held(&self) -> bool {
        self.holder.is_some() && self.note.is_none()
    }

    fn held_by(&self, agent: &str) -> bool {
        self.held() && self.holder.as_deref() == Some(agent)
    }

    fn shares_a_file(&self, other: &Piece) -> bool {
        self.files.iter().any(|a| {
            let clash = |b: &String| Path::new(a).starts_with(b) || Path::new(b).starts_with(a);
            other.files.iter().any(clash)
        })
    }
}

impl Board {
    fn get(&self, name: &str) -> Option<&Piece> {
        self.pieces.iter().find(|p| p.name == name)
    }

    fn landed(&self, p: &Piece) -> bool {
        p.waits
            .iter()
            .all(|w| self.get(w).is_some_and(|w| w.note.is_some()))
    }

    /// The heaviest chain of planned lines that `p` heads, itself included.
    fn chain<'a>(&'a self, p: &'a Piece) -> (u32, Vec<&'a str>) {
        let after = self.pieces.iter().filter(|q| q.waits.contains(&p.name));
        let (lines, mut names) = after.map(|q| self.chain(q)).max().unwrap_or_default();
        names.insert(0, &p.name);
        (lines + p.lines, names)
    }

    /// The piece `agent` writes next: one whose waits have landed, else one to write against interfaces still being written,
    /// and among those the one that heads the heaviest chain. A piece without files uses what it waits on: it needs it landed.
    fn next(&self, agent: &str) -> Option<usize> {
        let ready = |p: &Piece| {
            p.holder.is_none()
                && (p.agents.is_empty() || p.agents.iter().any(|a| a == agent))
                && !self.pieces.iter().any(|q| q.held() && q.shares_a_file(p))
                && (self.landed(p)
                    || !p.files.is_empty()
                        && p.waits
                            .iter()
                            .all(|w| self.get(w).is_some_and(|w| w.holder.is_some())))
        };
        (0..self.pieces.len())
            .rev()
            .filter(|&i| ready(&self.pieces[i]))
            .max_by_key(|&i| {
                let p = &self.pieces[i];
                (self.landed(p), !p.agents.is_empty(), self.chain(p).0)
            })
    }

    fn all_landed(&self) -> bool {
        !self.pieces.is_empty() && self.pieces.iter().all(|p| p.note.is_some())
    }

    /// True while at least one unclaimed piece exists that `agent` is allowed to write.
    fn has_unclaimed_for(&self, agent: &str) -> bool {
        self.pieces.iter().any(|p| {
            p.holder.is_none() && (p.agents.is_empty() || p.agents.iter().any(|a| a == agent))
        })
    }

    /// Adds the pieces of `plan`, or puts back in the queue those it names again, then says how parallel the whole is.
    fn plan(&mut self, plan: &str) -> Result<String> {
        let (rules, pieces) = parse(plan)?;
        self.rules += &rules;
        self.closed = false;
        for new in pieces {
            match self.pieces.iter_mut().find(|p| p.name == new.name) {
                Some(old) if old.note.is_some() => {
                    bail!("{} has landed: name the new piece otherwise", new.name)
                }
                Some(old) => *old = new,
                None => self.pieces.push(new),
            }
        }
        // Whatever can be put after all it waits on is no cycle.
        let mut placed: Vec<&str> = Vec::new();
        while let Some(p) = self.pieces.iter().find(|p| {
            !placed.contains(&p.name.as_str())
                && p.waits.iter().all(|w| placed.contains(&w.as_str()))
        }) {
            placed.push(&p.name);
        }
        if let Some(p) = self
            .pieces
            .iter()
            .find(|p| !placed.contains(&p.name.as_str()))
        {
            bail!(
                "{} waits on {}: an unknown piece or a cycle",
                p.name,
                p.waits.join(" ")
            );
        }
        let total: u32 = self.pieces.iter().map(|p| p.lines).sum();
        let (longest, names) = self
            .pieces
            .iter()
            .map(|p| self.chain(p))
            .max()
            .context("the plan has no PIECE")?;
        Ok(format!(
            "{} pieces, {total} lines, longest chain {longest}: {}\n",
            self.pieces.len(),
            names.join(" > ")
        ))
    }

    /// What an agent needs to write piece `i`, beside the request and the rules it was given when it came.
    fn brief(&self, i: usize, slot: usize) -> String {
        let p = &self.pieces[i];
        let mut out = format!(
            "\n# Your piece: {}\nfiles: {}\ncheck: {} (SWARP_SLOT={slot})\n{}",
            p.name,
            p.files.join(" "),
            p.check,
            p.text
        );
        for w in p.waits.iter().filter_map(|w| self.get(w)) {
            let _ = match (&w.note, &w.holder) {
                (Some(note), _) => writeln!(out, "\n## It builds on {}, landed\n{note}", w.name),
                (_, holder) => writeln!(
                    out,
                    "\n## It builds on {}, which {} is writing now: write against what its plan says\n{}",
                    w.name,
                    holder.as_deref().unwrap_or("nobody"),
                    w.text
                ),
            };
        }
        out
    }

    fn status(&self) -> String {
        let done = self.pieces.iter().filter(|p| p.note.is_some()).count();
        let mut out = format!("{done} of {} pieces landed", self.pieces.len());
        for p in self.pieces.iter().filter(|p| p.note.is_none()) {
            let _ = match &p.holder {
                Some(h) => write!(out, "; {h} {} {} s", p.name, now() - p.claimed),
                None => write!(out, "; {} waits", p.name),
            };
        }
        out + "\n"
    }
}

fn clean_path(raw: &str) -> String {
    let clean: std::path::PathBuf = Path::new(raw)
        .components()
        .filter(|c| !matches!(c, std::path::Component::CurDir))
        .collect();
    let s = clean.to_string_lossy().into_owned();
    if s.is_empty() { raw.into() } else { s }
}

/// `plan` is rules, then pieces: a `PIECE name` line, its `files:`, `waits:`, `for:`, `lines:` and `check:` lines, its text.
fn parse(plan: &str) -> Result<(String, Vec<Piece>)> {
    let (mut rules, mut pieces, mut in_header) = (String::new(), Vec::<Piece>::new(), false);
    for line in plan.lines() {
        if let Some(name) = line.strip_prefix("PIECE ") {
            pieces.push(Piece {
                name: name.trim().into(),
                ..Default::default()
            });
            in_header = true;
            continue;
        }
        let Some(p) = pieces.last_mut() else {
            rules += &format!("{line}\n");
            continue;
        };
        let words = |v: &str| v.split_whitespace().map(String::from).collect();
        if in_header {
            match line.split_once(':') {
                Some(("files", v)) => {
                    p.files = v.split_whitespace().map(clean_path).collect();
                    continue;
                }
                Some(("waits", v)) => {
                    p.waits = words(v);
                    continue;
                }
                Some(("for", v)) => {
                    p.agents = words(v);
                    continue;
                }
                Some(("lock", v)) => {
                    let name = v.trim();
                    ensure!(
                        name.is_empty()
                            || name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                        "{}: lock name must be alphanumeric, '-' or '_'",
                        p.name
                    );
                    p.lock = name.into();
                    continue;
                }
                Some(("lines", v)) => {
                    p.lines = v
                        .trim()
                        .parse()
                        .with_context(|| format!("{}: lines must be a number", p.name))?;
                    continue;
                }
                Some(("check", v)) => {
                    p.check = v.trim().into();
                    continue;
                }
                _ => in_header = false,
            }
        }
        p.text += &format!("{line}\n");
    }
    if let Some(p) = pieces.iter().find(|p| p.check.is_empty()) {
        bail!("{} has no check", p.name);
    }
    Ok((rules, pieces))
}

/// Runs `f` on the board, alone, and keeps what it changed unless it fails.
fn with<T>(p: &Paths, f: impl FnOnce(&mut Board) -> Result<T>) -> Result<T> {
    let path = p.dir.join("board.json");
    ensure!(path.exists(), "no request is open here: run `swarp start`");
    let lock = std::fs::File::create(p.dir.join("board.lock"))?;
    lock.lock()?;
    let mut board = serde_json::from_str(&std::fs::read_to_string(&path)?)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let out = f(&mut board)?;
    std::fs::write(&path, serde_json::to_string(&board)?)?;
    Ok(out)
}

/// Asks `f` once a second until it answers or `end` has come.
fn poll<T>(
    p: &Paths,
    end: Instant,
    mut f: impl FnMut(&mut Board) -> Result<Option<T>>,
) -> Result<Option<T>> {
    loop {
        let found = with(p, &mut f)?;
        if found.is_some() || Instant::now() >= end {
            return Ok(found);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Runs git on an index and objects of the board's own, which hold the files as last shown to the coordinator: the
/// user's index is never touched, and Codex's sandbox, where `.git` is read-only, can land a piece.
fn git(p: &Paths, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(&p.repo)
        .args(args)
        .env("GIT_INDEX_FILE", p.dir.join("board.index"))
        .env("GIT_OBJECT_DIRECTORY", p.dir.join("objects"))
        .output()
        .context("cannot run git")?;
    ensure!(
        out.status.success(),
        "git {}: {}",
        args[0],
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// What changed since this last showed it: in `files`, folders included, or anywhere git does not ignore.
fn unread(p: &Paths, files: Option<&[String]>) -> Result<String> {
    let before = git(p, &["write-tree"])?;
    match files {
        None => {
            git(p, &["add", "-A"])?;
        }
        Some(files) => {
            for f in files {
                let added = git(p, &["add", "-A", "--", f]);
                // A planned file that was never made is no error.
                if p.repo.join(f).exists() {
                    added?;
                }
            }
        }
    }
    let after = git(p, &["write-tree"])?;
    git(p, &["diff", "--no-ext-diff", before.trim(), after.trim()])
}

/// Opens a request: an empty board that knows what the user asked. An unfinished one is replaced only when `over`.
pub fn start(p: &Paths, request: Option<String>, over: bool) -> Result<String> {
    std::fs::create_dir_all(&p.dir)?;
    crate::state::exclude(&p.repo, ".swarp/")?;
    let board = p.dir.join("board.json");
    if !board.exists() {
        std::fs::write(&board, "{}")?;
    }
    with(p, |b| {
        ensure!(
            over || b.pieces.is_empty() || b.all_landed(),
            "an unfinished request is on the board ({}); `swarp start --over` replaces it",
            b.status().trim()
        );
        let said = match &request {
            Some(_) => "The board is open; helpers get the user's messages from it.\n",
            None => {
                "The board is open; no transcript found: put the request, word for word, in the plan's rules.\n"
            }
        };
        *b = Board {
            request: request.unwrap_or_default(),
            ..Default::default()
        };
        let own = Command::new("git")
            .arg("-C")
            .arg(&p.repo)
            .args(["rev-parse", "--path-format=absolute"])
            .args(["--git-path", "index", "--git-path", "objects"])
            .output()?;
        let own = String::from_utf8(own.stdout)?;
        let (own_index, own_objects) = own.trim().split_once('\n').context("git shows no paths")?;
        let (index, objects) = (p.dir.join("board.index"), p.dir.join("objects"));
        let _ = std::fs::remove_dir_all(&objects);
        std::fs::create_dir_all(objects.join("info"))?;
        std::fs::write(objects.join("info/alternates"), format!("{own_objects}\n"))?;
        let _ = std::fs::remove_file(&index);
        // The user's index spares git from reading every file again.
        let _ = std::fs::copy(own_index, &index);
        unread(p, None)?;
        Ok(said.into())
    })
}

pub fn plan(p: &Paths, plan: &str) -> Result<String> {
    with(p, |b| b.plan(plan))
}

/// Lets the helpers end, once every piece has landed.
pub fn close(p: &Paths) -> Result<String> {
    with(p, |b| {
        ensure!(
            b.all_landed(),
            "not everything landed: {}",
            b.status().trim()
        );
        b.closed = true;
        Ok(String::new())
    })
}

/// Options for [`next`].
#[derive(Default, Clone, Copy)]
pub struct NextOpts<'a> {
    pub done: Option<&'a str>,
    /// Omit repeating the full user request on first claim (for warm forks that already have it).
    pub fork: bool,
    /// Keep polling until `end` or `swarp close` even when no unclaimed piece remains for this agent.
    pub wait: bool,
}

/// Lands the piece `agent` holds when `done` says what it made, then claims its next one, waiting for it until `end`.
pub fn next(p: &Paths, agent: &str, done: Option<&str>, end: Instant) -> Result<String> {
    next_with(
        p,
        agent,
        NextOpts {
            done,
            fork: false,
            wait: false,
        },
        end,
    )
}

/// Lands the piece `agent` holds when `opts.done` says what it made, then claims its next one.
/// Exits immediately once pieces exist and no unclaimed piece remains that `agent` may write (unless `opts.wait`).
pub fn next_with(p: &Paths, agent: &str, opts: NextOpts<'_>, end: Instant) -> Result<String> {
    let (mut out, slot, planned) = with(p, |b| {
        let come = b.agents.iter().position(|a| a == agent);
        let mut out = String::new();
        if come.is_none() {
            b.agents.push(agent.into());
            out = if opts.fork {
                format!("{}\n", HELPER.replace("NAME", agent))
            } else {
                format!(
                    "{}\n# The user's messages\n{}\n",
                    HELPER.replace("NAME", agent),
                    b.request
                )
            };
        }
        let slot = come.unwrap_or(b.agents.len() - 1) + 1;
        Ok((out, slot, !b.pieces.is_empty()))
    })?;
    if !out.is_empty() && !planned {
        out += &format!(
            "The plan is being written. Read the repository's instructions and its map now, in one message, then run `swarp next {agent}`.\n"
        );
        return Ok(out);
    }
    if let Some(note) = opts.done {
        land(p, agent, note, slot, end)?;
    }
    let found = poll(p, end, |b| {
        let mine = b.pieces.iter().position(|q| q.held_by(agent));
        let Some(i) = mine.or_else(|| b.next(agent)) else {
            if b.closed || (b.all_landed() && (!opts.wait || Instant::now() >= end)) {
                return Ok(Some(
                    "Every piece has landed: end now, with one line on what is left undone, if anything.\n"
                        .into(),
                ));
            }
            if !opts.wait && !b.pieces.is_empty() && !b.has_unclaimed_for(agent) {
                return Ok(Some(format!(
                    "No more pieces for {agent}: end now, with one line on what is left undone, if anything.\n"
                )));
            }
            return Ok(None);
        };
        if mine.is_none() {
            b.pieces[i].holder = Some(agent.into());
            b.pieces[i].claimed = now();
        }
        let seen = b.rules_seen.get(agent).copied().unwrap_or(0);
        let rules_hdr = if !opts.fork && b.rules.len() > seen && !b.rules.trim().is_empty() {
            b.rules_seen.insert(agent.into(), b.rules.len());
            format!("# Rules\n{}", b.rules)
        } else {
            b.rules_seen.insert(agent.into(), b.rules.len());
            String::new()
        };
        Ok(Some(format!("{rules_hdr}{}", b.brief(i, slot))))
    })?;
    out += &found
        .unwrap_or_else(|| format!("Nothing to write yet: run `swarp next {agent}` again.\n"));
    Ok(out)
}

fn land(p: &Paths, agent: &str, note: &str, slot: usize, end: Instant) -> Result<i64> {
    let mine = |b: &Board| {
        let held = b.pieces.iter().position(|q| q.held_by(agent));
        held.with_context(|| format!("{agent} holds no piece: run `swarp next {agent}`"))
    };
    // Its check needs what it was written against.
    let (check, lock_name, wait_notes) = poll(p, end, |b| {
        let q = &b.pieces[mine(b)?];
        if !b.landed(q) {
            return Ok(None);
        }
        let notes: Vec<String> = q
            .waits
            .iter()
            .filter_map(|w| b.get(w))
            .filter_map(|w| {
                let n = w.note.as_deref().filter(|s| !s.trim().is_empty())?;
                Some(format!("## {}, landed\n{n}", w.name))
            })
            .collect();
        Ok(Some((q.check.clone(), q.lock.clone(), notes.join("\n"))))
    })?
    .context("a piece this one waits on has not landed yet: run the same command again")?;
    // Serialize heavy checks that share a named lock (e.g. `lock: pw`) without blocking parallel coding.
    let _check_lock = if !lock_name.is_empty() {
        let f = std::fs::File::create(p.dir.join(format!("check-{lock_name}.lock")))?;
        f.lock()?;
        Some(f)
    } else {
        None
    };
    // A check that ends in `| tail` still fails with what it pipes.
    let out = Command::new("bash")
        .args(["-o", "pipefail", "-c", &format!("exec 2>&1\n{check}")])
        .current_dir(&p.repo)
        .env("SWARP_SLOT", slot.to_string())
        .output()?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stdout);
        let lines: Vec<&str> = text.lines().collect();
        let extra = if wait_notes.is_empty() {
            String::new()
        } else {
            format!("\n\nLanded dependencies:\n{wait_notes}")
        };
        bail!(
            "the check failed ({}), the piece is still yours:\n{}{extra}",
            out.status,
            lines[lines.len().saturating_sub(TAIL)..].join("\n")
        );
    }
    with(p, |b| {
        let i = mine(b)?;
        b.pieces[i].diff = Some(unread(p, Some(&b.pieces[i].files))?);
        let secs = now() - b.pieces[i].claimed;
        b.pieces[i].seconds = secs;
        b.pieces[i].note = Some(note.into());
        Ok(secs)
    })
}

/// A piece claimed directly by `swarp work --agent NAME`.
#[derive(Debug, Clone)]
pub struct Claimed {
    pub name: String,
    pub files: Vec<String>,
    pub slot: usize,
    pub prompt: String,
}

/// Claims the next ready piece for `agent` and builds a self-contained worker prompt from the board.
/// Returns `Ok(None)` immediately when the board is closed, all pieces have landed, or no unclaimed
/// piece remains that `agent` may write (or when `end` is reached).
pub fn claim_worker(p: &Paths, agent: &str, end: Instant) -> Result<Option<Claimed>> {
    let slot = with(p, |b| {
        let pos = match b.agents.iter().position(|a| a == agent) {
            Some(i) => i,
            None => {
                b.agents.push(agent.into());
                b.agents.len() - 1
            }
        };
        Ok(pos + 1)
    })?;
    let found = poll(p, end, |b| {
        let mine = b.pieces.iter().position(|q| q.held_by(agent));
        let Some(i) = mine.or_else(|| b.next(agent)) else {
            if b.closed || b.all_landed() || (!b.pieces.is_empty() && !b.has_unclaimed_for(agent)) {
                return Ok(Some(None));
            }
            return Ok(None);
        };
        if mine.is_none() {
            b.pieces[i].holder = Some(agent.into());
            b.pieces[i].claimed = now();
        }
        let mut prompt = format!(
            "You are {agent}, an automated coding worker delivering ONE piece of a larger request in this repository.\n\
             - Follow the repository's instructions (AGENTS.md or CLAUDE.md if present) and every rule below.\n\
             - Edit ONLY the files listed under `files:` below (you may read any file in the repository).\n\
             - Never run git commit, stash, checkout, reset, or full repository test suites: swarp runs your piece's check automatically after you finish.\n\
             - Make the smallest surgical change that completely satisfies your piece: preserve existing state models, types, and abstractions; do not refactor unrelated working code or invent verbose wrapper types/unions.\n\
             - Follow the exact shared conventions, vocabulary, and helper signatures in `# Rules`; never duplicate shared helpers or entries already defined in a shared foundation file.\n\
             - Cover every user-facing path, error message, and edge case inside your piece's files—leave no partial gaps.\n\
             - Batch file reads in parallel, edit cleanly, and end with 2-4 concise lines listing what you changed or exported.\n"
        );
        if !b.request.trim().is_empty() {
            let _ = write!(prompt, "\n# The user's request\n{}\n", b.request.trim());
        }
        if !b.rules.trim().is_empty() {
            let _ = write!(prompt, "\n# Rules\n{}\n", b.rules.trim());
        }
        prompt += &b.brief(i, slot);
        Ok(Some(Some(Claimed {
            name: b.pieces[i].name.clone(),
            files: b.pieces[i].files.clone(),
            slot,
            prompt,
        })))
    })?;
    Ok(found.flatten())
}

/// Runs the held piece's check (under any declared `lock:`) and lands it on the board, returning elapsed seconds.
pub fn land_direct(p: &Paths, agent: &str, note: &str, slot: usize, end: Instant) -> Result<i64> {
    land(p, agent, note, slot, end)
}

/// Releases the piece currently held by `agent` back to the queue, removing `agent` from any `for:` restriction
/// so the coordinator or another helper can immediately pick it up.
pub fn unclaim(p: &Paths, agent: &str) -> Result<Option<String>> {
    with(p, |b| {
        let Some(q) = b.pieces.iter_mut().find(|q| q.held_by(agent)) else {
            return Ok(None);
        };
        q.holder = None;
        q.claimed = 0;
        q.agents.retain(|a| a != agent);
        Ok(Some(q.name.clone()))
    })
}

/// Pre-edit snapshot of a piece's declared `files:` for atomic rollback on worker failure without touching
/// any other agent's files in the working tree.
pub struct Snapshot {
    roots: Vec<PathBuf>,
    before: BTreeMap<PathBuf, Vec<u8>>,
}

impl Snapshot {
    pub fn capture(repo: &Path, files: &[String]) -> Result<Self> {
        let mut roots = Vec::new();
        let mut before = BTreeMap::new();
        for f in files {
            let path = repo.join(f);
            roots.push(path.clone());
            collect_files(&path, &mut before)?;
        }
        Ok(Self { roots, before })
    }

    pub fn restore(&self) -> Result<()> {
        for root in &self.roots {
            remove_extra(root, &self.before)?;
        }
        for (path, bytes) in &self.before {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, bytes)?;
        }
        Ok(())
    }
}

fn collect_files(path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.is_file() {
        out.insert(path.to_path_buf(), std::fs::read(path)?);
    } else if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            collect_files(&entry?.path(), out)?;
        }
    }
    Ok(())
}

fn remove_extra(path: &Path, keep: &BTreeMap<PathBuf, Vec<u8>>) -> Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if meta.is_file() || meta.file_type().is_symlink() {
        if !keep.contains_key(path) {
            let _ = std::fs::remove_file(path);
        }
    } else if meta.is_dir() {
        for entry in std::fs::read_dir(path)? {
            remove_extra(&entry?.path(), keep)?;
        }
        // Prune newly created empty directories whose descendants were all extra.
        if !keep.keys().any(|k| k.starts_with(path)) {
            let _ = std::fs::remove_dir(path);
        }
    }
    Ok(())
}

/// Formats a unified git diff into compact per-file `(+ins -del, N lines)` stats so the coordinator sees
/// every touched file, change size, and current file length without dumping thousands of diff lines into context.
fn compact_diff(repo: &Path, diff: &str) -> String {
    let mut files: Vec<(String, usize, usize)> = Vec::new();
    for line in diff.lines() {
        if let Some(rest) = line.strip_prefix("diff --git a/") {
            if let Some((_, b)) = rest.split_once(" b/") {
                files.push((b.to_string(), 0, 0));
            }
        } else if let Some(last) = files.last_mut() {
            if line.starts_with('+') && !line.starts_with("+++") {
                last.1 += 1;
            } else if line.starts_with('-') && !line.starts_with("---") {
                last.2 += 1;
            }
        }
    }
    let mut out = String::new();
    for (file, ins, del) in files {
        let lines = std::fs::read_to_string(repo.join(&file))
            .map(|s| s.lines().count())
            .ok();
        match lines {
            Some(n) => {
                let _ = writeln!(out, "  {file} (+{ins} -{del}, {n} lines)");
            }
            None => {
                let _ = writeln!(out, "  {file} (+{ins} -{del}, deleted)");
            }
        }
    }
    out
}

/// The pieces that landed since the last call, each with its note and full diff, waiting for one until `end`;
/// once all have, also whatever else changed since the request began.
pub fn landed(p: &Paths, end: Instant) -> Result<String> {
    landed_with(p, end, true)
}

/// Like [`landed`], emitting compact per-file stats (and line counts) when `full_diff` is false.
pub fn landed_with(p: &Paths, end: Instant, full_diff: bool) -> Result<String> {
    landed_mode(p, end, full_diff, false)
}

/// Waits until no piece is still held by an active worker (all running workers have finished), then emits
/// all newly landed pieces and current board status in one output—eliminating `sleep` polling.
pub fn landed_all(p: &Paths, end: Instant, full_diff: bool) -> Result<String> {
    landed_mode(p, end, full_diff, true)
}

fn landed_mode(p: &Paths, end: Instant, full_diff: bool, wait_all: bool) -> Result<String> {
    let news = poll(p, end, |b| {
        ensure!(!b.pieces.is_empty(), "the board has no plan");
        if wait_all && b.pieces.iter().any(Piece::held) {
            return Ok(None);
        }
        let mut out = String::new();
        for q in &mut b.pieces {
            if let (Some(diff), Some(by), Some(note)) = (q.diff.take(), &q.holder, &q.note) {
                let body = if full_diff {
                    diff
                } else {
                    compact_diff(&p.repo, &diff)
                };
                out += &format!("# {} by {by}, {} s\n{note}\n{body}\n", q.name, q.seconds);
            }
        }
        if b.all_landed() {
            let rest = unread(p, None)?;
            if !rest.is_empty() {
                let body = if full_diff {
                    rest
                } else {
                    compact_diff(&p.repo, &rest)
                };
                out += &format!("# Changed outside the pieces that landed\n{body}\n");
            }
        } else if !wait_all && out.is_empty() {
            return Ok(None);
        }
        Ok(Some(out + &b.status()))
    })?;
    match news {
        Some(news) => Ok(news),
        None => with(p, |b| Ok(b.status())),
    }
}
