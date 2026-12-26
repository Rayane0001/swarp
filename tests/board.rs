// Copyright (c) 2026 Rayane Rousseau. SPDX-License-Identifier: MIT
mod common;

use std::time::Instant;
use swarp::board;
use swarp::state::{Paths, paths};

const PLAN: &str = "Dates are ISO.
PIECE small
files: small.txt
lines: 10
check: true
A small one.
PIECE core
files: core.txt shared
lines: 50
check: grep two core.txt | tail -5
fn core() -> u8
PIECE ui
files: ui.txt
waits: core
lines: 40
check: test -f core.txt
The page.
PIECE shared
files: shared/a.txt
lines: 20
check: true
PIECE suite
waits: core ui small shared
lines: 0
check: echo run >> suite.log
";

/// A repository with an open request.
fn open(root: &std::path::Path) -> Paths {
    let p = paths(&common::repo(root)).unwrap();
    std::fs::write(p.repo.join("mine.txt"), "the user's own\n").unwrap();
    board::start(&p, Some("Add the page, word for word".into()), false).unwrap();
    p
}

fn next(p: &Paths, agent: &str, done: Option<&str>) -> String {
    board::next(p, agent, done, Instant::now()).unwrap()
}

#[test]
fn agents_come_before_the_plan_and_learn_the_request_word_for_word() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    let told = next(&p, "h1", None);
    assert!(told.contains("Add the page, word for word") && told.contains("You are h1"));
    assert!(told.contains("The plan is being written"));
    board::plan(&p, PLAN).unwrap();
    assert!(!next(&p, "h1", None).contains("word for word"), "told once");
    let late = next(&p, "h2", None);
    assert!(late.contains("word for word") && late.contains("Your piece"));
}

#[test]
fn pieces_go_by_the_heaviest_chain_and_never_share_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    let said = board::plan(&p, PLAN).unwrap();
    assert_eq!(
        said,
        "5 pieces, 120 lines, longest chain 90: core > ui > suite\n"
    );
    let core = next(&p, "h1", None);
    assert!(core.contains("Your piece: core") && core.contains("Dates are ISO."));
    // `shared/a.txt` is inside a folder that `core` holds.
    assert!(next(&p, "h2", None).contains("Your piece: small"));
    let ui = next(&p, "h3", None);
    assert!(ui.contains("Your piece: ui") && ui.contains("fn core() -> u8"));
    assert!(ui.contains("which h1 is writing now") && ui.contains("SWARP_SLOT=3"));
    assert!(next(&p, "h4", None).contains("Nothing to write yet"));
    // Written against `core`, `ui` cannot land before it.
    let early = board::next(&p, "h3", Some("page"), Instant::now()).unwrap_err();
    assert!(early.to_string().contains("has not landed yet"));
    let failed = board::next(&p, "h1", Some("core()"), Instant::now()).unwrap_err();
    assert!(failed.to_string().contains("still yours"));
    std::fs::write(p.repo.join("core.txt"), "two\n").unwrap();
    let shared = next(&p, "h1", Some("core() in core.txt"));
    assert!(
        shared.contains("Your piece: shared") && !shared.contains("Dates are ISO."),
        "unchanged rules must not repeat on subsequent claims: {shared}"
    );
    assert!(next(&p, "h1", Some("a")).contains("Nothing to write yet"));
}

#[test]
fn the_coordinator_reads_each_landed_diff_once_and_the_strays_at_the_end() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    board::plan(
        &p,
        "PIECE a\nfiles: README new.txt\ncheck: true\nPIECE b\nfiles: README\nwaits: a\ncheck: true\n",
    )
    .unwrap();
    next(&p, "h1", None);
    std::fs::write(p.repo.join("README"), "a was here\n").unwrap();
    std::fs::write(p.repo.join("new.txt"), "new\n").unwrap();
    std::fs::write(p.repo.join("stray.txt"), "?\n").unwrap();
    assert!(next(&p, "h1", Some("a's note")).contains("It builds on a, landed\na's note"));
    std::fs::write(p.repo.join("README"), "then b\n").unwrap();
    let read = board::landed(&p, Instant::now()).unwrap();
    assert!(read.contains("a's note") && read.contains("+a was here") && read.contains("+new"));
    assert!(!read.contains("then b"), "b still holds the file: {read}");
    assert!(read.contains("1 of 2 pieces landed; h1 b"));
    assert!(board::close(&p).unwrap_err().to_string().contains("h1 b"));
    let soon = Instant::now() + std::time::Duration::from_secs(20);
    std::thread::scope(|s| {
        let h1 = s.spawn(|| board::next(&p, "h1", Some("b's note"), soon).unwrap());
        while board::close(&p).is_err() {}
        assert!(h1.join().unwrap().contains("end now"));
    });
    let read = board::landed(&p, Instant::now()).unwrap();
    assert!(read.contains("-a was here\n+then b") && !read.contains("a's note"));
    let rest = read.split("# Changed outside").nth(1).unwrap();
    assert!(rest.contains("stray.txt") && !rest.contains("then b") && !rest.contains("mine.txt"));
    assert!(read.ends_with("2 of 2 pieces landed\n"), "{read}");
    assert!(!board::landed(&p, Instant::now()).unwrap().contains("stray"));
    assert_eq!(
        common::git(&p.repo, &["diff", "--cached", "--name-only"]),
        "",
        "the user's index is untouched"
    );
}

#[test]
fn a_piece_without_files_waits_until_what_it_runs_has_landed() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    let plan = "PIECE a\nfiles: a\ncheck: true\nPIECE run\nwaits: a\ncheck: true\n";
    board::plan(&p, plan).unwrap();
    next(&p, "h1", None);
    assert!(next(&p, "h2", None).contains("Nothing to write yet"));
    assert!(next(&p, "h1", Some("a")).contains("Your piece: run"));
}

#[test]
fn a_plan_that_cannot_run_is_refused_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    let refused = |plan: &str| board::plan(&p, plan).unwrap_err().to_string();
    assert!(refused("PIECE a\nfiles: a\n").contains("a has no check"));
    assert!(refused("PIECE a\nwaits: ghost\ncheck: true\n").contains("a waits on ghost"));
    let cycle = "PIECE a\nwaits: b\ncheck: true\nPIECE b\nwaits: a\ncheck: true\n";
    assert!(refused(cycle).contains("a cycle"));
    assert!(refused("only rules\n").contains("no PIECE"));
    let kept = board::landed(&p, Instant::now()).unwrap_err().to_string();
    assert!(kept.contains("no plan"));
}

#[test]
fn a_piece_planned_again_returns_to_the_queue_and_an_open_request_is_not_lost() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    board::plan(&p, "PIECE a\nfiles: a\ncheck: true\nold\n").unwrap();
    next(&p, "h1", None);
    let again = board::start(&p, None, false).unwrap_err().to_string();
    assert!(again.contains("unfinished request") && again.contains("--over"));
    board::plan(&p, "PIECE a\nfiles: a\ncheck: true\nnew\n").unwrap();
    assert!(board::next(&p, "h1", Some("late"), Instant::now()).is_err());
    assert!(next(&p, "h2", None).contains("new"));
    next(&p, "h2", Some("done"));
    let over = board::plan(&p, "PIECE a\nfiles: a\ncheck: true\n").unwrap_err();
    assert!(over.to_string().contains("has landed"));
    let start = board::start(&p, None, false).unwrap();
    assert!(start.contains("no transcript found"));
}

#[test]
fn landing_a_piece_writes_nothing_in_the_git_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = common::repo(tmp.path());
    let before = common::git(&repo, &["count-objects"]);
    let p = paths(&repo).unwrap();
    board::start(&p, None, false).unwrap();
    board::plan(&p, "PIECE a\nfiles: a\ncheck: true\n").unwrap();
    next(&p, "h1", None);
    std::fs::write(p.repo.join("a"), "made in a sandbox\n").unwrap();
    next(&p, "h1", Some("a"));
    let read = board::landed(&p, Instant::now()).unwrap();
    assert!(read.contains("+made in a sandbox"));
    assert_eq!(common::git(&repo, &["count-objects"]), before);
}

#[test]
fn a_piece_kept_for_an_agent_goes_to_no_other() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    let plan = "PIECE hard\nfiles: a\nfor: strong other\nlines: 40\ncheck: true\nPIECE easy\nfiles: b\nlines: 120\ncheck: true\n";
    board::plan(&p, plan).unwrap();
    assert!(next(&p, "light", None).contains("Your piece: easy"));
    // Once no unclaimed piece remains that `light` may write, it exits immediately instead of idling.
    assert!(next(&p, "light", Some("b")).contains("No more pieces for light: end now"));
    // Even when an open piece has more lines, a specialist claims its reserved piece first.
    let tmp2 = tempfile::tempdir().unwrap();
    let p2 = open(tmp2.path());
    board::plan(&p2, plan).unwrap();
    assert!(next(&p2, "strong", None).contains("Your piece: hard"));
}

#[test]
fn fork_flag_omits_request_lock_serializes_checks_and_landed_now_does_not_block() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    let plan = "\
PIECE a
files: a.txt
lock: pw
lines: 20
check: echo a >> lock.log
PIECE b
files: b.txt
lock: pw
lines: 20
check: echo b >> lock.log
";
    board::plan(&p, plan).unwrap();
    let a = board::next_with(
        &p,
        "coord",
        board::NextOpts {
            done: None,
            fork: true,
            wait: false,
        },
        Instant::now(),
    )
    .unwrap();
    assert!(a.contains("Your piece: a") && !a.contains("Add the page, word for word"));
    assert!(next(&p, "h1", None).contains("Your piece: b"));
    // Neither piece has landed yet: `landed` with `Instant::now()` returns status immediately.
    let status = board::landed(&p, Instant::now()).unwrap();
    assert!(status.contains("0 of 2 pieces landed; coord a") && status.contains("h1 b"));
    // Invalid lock names (e.g. path traversal) are refused by plan.
    let bad = board::plan(&p, "PIECE c\nfiles: c\nlock: ../x\ncheck: true\n")
        .unwrap_err()
        .to_string();
    assert!(bad.contains("lock name"));
    std::fs::write(p.repo.join("a.txt"), "1\n").unwrap();
    let done = board::next_with(
        &p,
        "coord",
        board::NextOpts {
            done: Some("done a"),
            fork: true,
            wait: false,
        },
        Instant::now(),
    )
    .unwrap();
    // `b` is already held by `h1`, so `coord` exits immediately instead of waiting for `b`.
    assert!(done.contains("No more pieces for coord: end now"), "{done}");
    assert!(p.dir.join("check-pw.lock").exists());
}

#[test]
fn body_colons_normalized_paths_gitignore_and_failed_check_wait_notes() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    std::fs::write(p.repo.join(".gitignore"), "*.pyc\n").unwrap();
    let plan = "\
PIECE a
files: ./sub/x.txt sub
lines: 20
check: true
Body begins here.
lines: not-a-number
for: nobody
check: false
PIECE b
files: sub/x.txt
waits: a
for: h2
lines: 10
check: grep expected sub/x.txt
Wait on a.
";
    board::plan(&p, plan).unwrap();
    let a = next(&p, "h1", None);
    assert!(
        a.contains("lines: not-a-number") && a.contains("check: false"),
        "body lines after header must stay in text: {a}"
    );
    // `./sub/x.txt` and `sub/x.txt` collide, so h2 cannot start b while h1 holds a.
    assert!(next(&p, "h2", None).contains("Nothing to write yet"));
    std::fs::create_dir_all(p.repo.join("sub")).unwrap();
    std::fs::write(p.repo.join("sub/x.txt"), "actual\n").unwrap();
    std::fs::write(p.repo.join("sub/junk.pyc"), "ignored\n").unwrap();
    next(&p, "h1", Some("exported foo() instead of bar()"));
    let landed = board::landed(&p, Instant::now()).unwrap();
    assert!(
        landed.contains("+actual") && !landed.contains("junk.pyc"),
        "gitignored files must stay out of landed diff: {landed}"
    );
    assert!(next(&p, "h2", None).contains("Your piece: b"));
    let err = board::next(&p, "h2", Some("b"), Instant::now())
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("exported foo() instead of bar()"),
        "check failure must show landed dependency notes: {err}"
    );
}

#[test]
fn worker_claim_land_unclaim_and_snapshot_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let p = open(tmp.path());
    std::fs::write(p.repo.join("keep.txt"), "untouched\n").unwrap();
    std::fs::write(p.repo.join("a.txt"), "orig\n").unwrap();
    let plan = "\
PIECE a
files: a.txt sub
for: agy1
lines: 30
check: grep ok a.txt
Do a.
";
    board::plan(&p, plan).unwrap();
    let claimed = board::claim_worker(&p, "agy1", Instant::now())
        .unwrap()
        .expect("agy1 claims a");
    assert_eq!(claimed.name, "a");
    assert_eq!(claimed.files, ["a.txt", "sub"]);
    assert!(
        claimed.prompt.contains("Add the page, word for word") && claimed.prompt.contains("Do a.")
    );

    // Capture snapshot, mutate piece files + create new dir/file + touch unrelated sibling.
    let snap = board::Snapshot::capture(&p.repo, &claimed.files).unwrap();
    std::fs::write(p.repo.join("a.txt"), "bad\n").unwrap();
    std::fs::create_dir_all(p.repo.join("sub/nested")).unwrap();
    std::fs::write(p.repo.join("sub/nested/extra.txt"), "temp\n").unwrap();
    std::fs::write(p.repo.join("keep.txt"), "sibling\n").unwrap();
    assert!(board::land_direct(&p, "agy1", "bad", claimed.slot, Instant::now()).is_err());

    // Rollback + unclaim restores ONLY piece files and frees piece for any other agent.
    snap.restore().unwrap();
    assert_eq!(
        std::fs::read_to_string(p.repo.join("a.txt")).unwrap(),
        "orig\n"
    );
    assert!(
        !p.repo.join("sub").exists(),
        "newly created dir must be pruned"
    );
    assert_eq!(
        std::fs::read_to_string(p.repo.join("keep.txt")).unwrap(),
        "sibling\n",
        "sibling file outside piece must stay untouched"
    );
    assert_eq!(board::unclaim(&p, "agy1").unwrap().as_deref(), Some("a"));

    // Another agent can now claim `a` even though it originally had `for: agy1`.
    let other = board::claim_worker(&p, "h1", Instant::now())
        .unwrap()
        .expect("h1 claims unclaimed a");
    assert_eq!(other.name, "a");
    std::fs::write(p.repo.join("a.txt"), "ok\n").unwrap();
    board::land_direct(&p, "h1", "fixed", other.slot, Instant::now()).unwrap();
    assert!(
        board::claim_worker(&p, "h1", Instant::now())
            .unwrap()
            .is_none()
    );
}

#[test]
fn landed_all_waits_until_every_held_piece_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let p = open(dir.path());
    let plan = "\
PIECE a
files: a.txt
lines: 5
check: true
Do a.

PIECE b
files: b.txt
lines: 5
check: true
Do b.
";
    board::plan(&p, plan).unwrap();
    let ca = board::claim_worker(&p, "w1", Instant::now())
        .unwrap()
        .unwrap();
    let cb = board::claim_worker(&p, "w2", Instant::now())
        .unwrap()
        .unwrap();
    std::fs::write(p.repo.join("a.txt"), "one\n").unwrap();
    board::land_direct(&p, "w1", "a done", ca.slot, Instant::now()).unwrap();

    // With b still held, landed_all with an immediate deadline returns only status and preserves a's unread diff.
    let pending = board::landed_all(&p, Instant::now(), false).unwrap();
    assert!(
        pending.contains("1 of 2 pieces landed") && !pending.contains("# a by"),
        "{pending}"
    );

    // Once b lands, landed_all emits both newly landed pieces in compact format.
    std::fs::write(p.repo.join("b.txt"), "two\n").unwrap();
    board::land_direct(&p, "w2", "b done", cb.slot, Instant::now()).unwrap();
    let done = board::landed_all(&p, Instant::now(), false).unwrap();
    assert!(
        done.contains("# a by w1")
            && done.contains("# b by w2")
            && done.contains("a.txt (+1 -0, 1 lines)")
            && done.contains("b.txt (+1 -0, 1 lines)")
            && done.contains("2 of 2 pieces landed"),
        "{done}"
    );
}
