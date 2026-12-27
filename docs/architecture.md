# Architecture

`swarp` is a ~5,000-line Rust binary (backed by ~2,650 lines of integration tests) that separates **task planning** (done by the host coding agent) from **deterministic scheduling, sandboxing, quota routing, and rollback** (enforced in Rust).

```mermaid
flowchart LR
    U["User request"] --> C["Host Coordinator<br/>(Claude / Codex / Agy / OpenCode)"]
    C -->|"swarp plan"| B["DAG Task Board<br/>.swarp/board.json + board.lock"]
    C -->|"swarp run"| R["Quota & Telemetry Router<br/>src/router.rs · src/quota.rs"]
    R --> W1["Worker w1<br/>(isolated env + slot lock)"]
    R --> W2["Worker w2<br/>(isolated env + slot lock)"]
    W1 --> G["PreToolUse Scope Guard<br/>src/guard/"]
    W1 --> P["Selective TLS MITM Proxy<br/>src/proxy.rs (hudsucker)"]
    W2 --> G
    W2 --> P
    W1 -->|"check pass → land<br/>fail → Snapshot::restore"| B
    W2 -->|"check pass → land<br/>fail → Snapshot::restore"| B
    B -->|"swarp landed --all"| C
```

## Module Map

| Module | Lines | Responsibility |
|---|---:|---|
| [`src/board.rs`](../src/board.rs) | ~800 | File-locked DAG task queue (`board.json` + `board.lock`). Validates acyclicity, schedules pieces by critical-path chain weight, prevents overlapping file claims, serializes heavy checks via named locks (`lock:`), isolates git diffing in `.swarp/board.index` + `objects/info/alternates`, and provides atomic per-piece `Snapshot` capture/restore on worker failure. |
| [`src/quota.rs`](../src/quota.rs) | ~860 | Live multi-provider quota discovery and model catalog resolution. Reads Claude statusline tap caches, Antigravity CLI model/usage outputs, and rolling per-model performance records (`model-record.json`) with zero hardcoded model versions. |
| [`src/main.rs`](../src/main.rs) | ~685 | CLI surface (`start`, `plan`, `run`, `work`, `next`, `landed`, `close`, `quota`, `usage`, `doctor`, `guard`, `statusline`, `host install`), multi-threaded `swarp run` worker pool capped to provider slot limits, 1-shot `--resume` retry on check failure, and atomic rollback + unclaim on failure. |
| [`src/worker.rs`](../src/worker.rs) | ~430 | Headless worker execution: stripped environment (allowlist only), isolated per-call `XDG_*`/`TMPDIR` dirs, thread-safe `.agents/` hook setup, per-repo file-locked provider slot semaphore (`AGY_SLOTS`), ledger accounting, and ephemeral conversation cleanup. |
| [`src/provider.rs`](../src/provider.rs) | ~430 | Uniform adapter layer across Claude Code, Antigravity (`agy`), Codex, and a deterministic `fake` provider used by integration tests: argv construction, JSON/JSONL output parsing, rate-limit detection, and resolved model extraction. |
| [`src/transcript.rs`](../src/transcript.rs) | ~375 | Parses Claude Code JSONL transcripts to forward user messages verbatim to the board and compute per-agent token, cache-read, cache-write, and dollar usage breakdowns (`swarp usage`). |
| [`src/proxy.rs`](../src/proxy.rs) | ~225 | In-process HTTPS MITM egress proxy (`hudsucker` + `tokio` + `rcgen` persistent local CA). Selectively TLS-terminates vendor domains and forwards only allowlisted host/path pairs; tunnels all other traffic untouched so builds and package managers work normally. |
| [`src/guard/`](../src/guard/mod.rs) | ~325 | `PreToolUse` hook blocking access to host agent configs and `.swarp/` state, and enforcing piece-level write allowlists (`SWARP_REPO_ROOT` + `SWARP_ALLOWED_FILES`) with symlink-safe ancestor canonicalization for non-existent target files. |
| [`src/router.rs`](../src/router.rs) | ~200 | Ranks eligible models across pools by avoiding host-pool exhaustion (`host_reserve`), demoting superseded versions and `0% ok` models immediately, and preferring faster passing models by rolling median latency. |
| [`src/state.rs`](../src/state.rs) | ~225 | Repository root discovery, `.git/info/exclude` management (never polluting `.gitignore`), and RFC-3339 timestamps. |
| [`src/host.rs`](../src/host.rs) | ~140 | Coordinator installation (`swarp host install`): deploys the skill to detected hosts on `PATH` and chains the Claude Code statusline tap without overwriting existing user statuslines. |
| [`src/process.rs`](../src/process.rs) | ~100 | Unix process-group (`setsid` + `killpg`) timeout enforcement so timed-out workers and their child processes never leak as orphans. |

## Isolation & Security Boundaries

| Threat | Defense | Tested In |
|---|---|---|
| Worker reads API keys or host credentials | Environment cleared (`env_clear`), only explicit `env_allow` keys forwarded; project `swarp.toml` cannot weaken `env_allow`, `agy_vendor_domains`, `agy_state_dir`, or `fake_command`. | `tests/isolation.rs`, `tests/config.rs` |
| Worker edits files outside its assigned piece | `swarp guard` parses tool file paths and enforces `Scope` via symlink-safe ancestor canonicalization; rejects writes outside declared `files:` while keeping reads repo-wide. | `tests/guard.rs` |
| Worker corrupts sibling work on failure | `Snapshot::capture` snapshots piece paths before execution; check or runtime failure restores exact pre-edit bytes, prunes newly created files/dirs, and unclaims the piece without touching sibling files. | `tests/board.rs` |
| Worker mutates user's git staging area | Board diffs run against a private `GIT_INDEX_FILE` + `GIT_OBJECT_DIRECTORY` using `objects/info/alternates` inside `.swarp/`. | `tests/board.rs` |
| External worker sends unapproved vendor requests | `src/proxy.rs` terminates TLS for configured vendor domains via a `0600` local CA and rejects non-allowlisted endpoints; verified end-to-end by `swarp doctor`. | `tests/isolation.rs` |
| Runaway subprocesses hang a worker slot | Process-group execution + bounded per-piece timeout (`300 s` default) reaps the entire process tree. | `tests/worker.rs` |
| Hardcoded model versions drift silently | Live discovery from CLI catalogs + non-regression test (`no_hardcoded_models_in_src_defaults_or_skills`) fails CI if any model name/version enters `src/`, `defaults/`, or `skills/`. | `tests/config.rs` |
