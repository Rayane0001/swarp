<p align="center">
  <img src="docs/hero.svg" width="100%" alt="swarp: multi-provider coding-agent orchestrator, sandboxing runtime, and empirical benchmark study">
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-257de0" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/rust-1.89%2B-257de0" alt="Rust 1.89 or later">
  <img src="https://img.shields.io/badge/tests-80%20passing-1f883d" alt="80 Rust tests passing">
  <img src="https://img.shields.io/badge/benchmarks-123%20blind--judged%20runs-257de0" alt="123 blind-judged runs">
</p>

**swarp** is a Rust orchestration and sandboxing runtime for running multiple coding agents in parallel across subscriptions—paired with a **123-run blind-judged empirical study** measuring when multi-agent coding actually beats a single well-prompted agent (and when it does not).

It installs into Claude Code, Codex, Antigravity (`agy`), and OpenCode, coordinating a host agent with isolated external workers over a file-locked DAG task board.

## Key Research Findings

Measured against a strong solo baseline (`tuned`: identical rules, minimal diffs, targeted tests) on real multi-file repository tasks with a blind Opus judge ([full study](docs/research.md)):

- **Same-subscription forks lose on cost (`1.3×–5.2×`).** Transcript telemetry across 64 local Claude Code subagent forks revealed an **88% turn-1 KV-cache miss rate** (`50k–248k` cold cache writes per helper), while sequential verification (builds, e2e suites) caps wall-time gains via Amdahl's law.
- **Cross-subscription offloading wins on large parallelizable tasks.** Offloading self-contained UI/module pieces to isolated external workers (`swarp run`) while the host coordinator writes intricate logic and tests in parallel delivered **`0.96×` wall time**, **`0.81×` Claude cost (`-27%` 5h quota)** on a ~2,100-line full-stack task, and **`+0.9` blind correctness** (`7.5` vs `6.6 / 10`), with **10/10 external pieces passing first try**.
- **Clear operating threshold.** Under ~800 lines, a single tuned agent is cheaper; above ~1,000 lines—or when stretching a rate-limited subscription across providers—cross-subscription orchestration pays off.

## Benchmark

<p align="center"><img src="docs/benchmark.svg" width="100%" alt="Same-pool forks vs cross-subscription offloading against tuned solo"></p>

Pooled results for current `swarp` (`v7`, cross-subscription `swarp run` + hybrid coordinator overlap) against `solo` (`tuned`) on the same coordinator model, same starting commits, isolated runs on one machine, and blind Opus scoring. Rebuilt directly from [`bench/results.jsonl`](bench/results.jsonl) via `python3 bench/bench.py report`:

<!-- bench report -->
| | time [95%] | quota [95%] | checks pass | correctness /10 | quality /10 | cases | runs |
|---|---|---|---|---|---|---|---|
| solo | 1.00 | 1.00 | 100% | 6.6 | 7.2 | 2 | 2 |
| swarp | 0.96 [0.96, 0.97] | 0.98 [0.81, 1.20] | 100% | 7.5 | 7.0 | 2 | 2 |
<!-- /bench report -->

| Task | Arm | Wall time | Claude cost | Tests | Correctness /10 | Quality /10 | External pieces |
|---|---|---:|---:|:---:|---:|---:|:---:|
| `app-a-i18n` (~2,100 lines) | `solo` (`tuned`) | 33.2 min | $3.97 | pass | 6.3 *(5)* | 6.7 *(6)* | — |
| `app-a-i18n` (~2,100 lines) | **`swarp` (`v7`)** | **32.3 min (-3%)** | **$3.20 (-19%)** | **pass** | **7.0 *(7)*** | **7.0 *(7)*** | **7/7 ok (54–97 s)** |
| `app-a-backend` (~450 lines) | `solo` (`tuned`) | 22.1 min | $1.28 | pass | 7.0 | 8.0 | — |
| `app-a-backend` (~450 lines) | **`swarp` (`v7`)** | **21.1 min (-4%)** | $1.53 | **pass** | **8.0 (+1)** | 7.0 | **3/3 ok (28–41 s)** |
| `app-a-backend` *(earlier same-pool)* | `queue` | 37.1 min | $6.70 | pass | 8.5 | 7.0 | 0 |

*(Private repositories, prompts, and raw judge notes are omitted from [`bench/results.jsonl`](bench/results.jsonl). Parenthesized scores denote the direct side-by-side judgment. See [`docs/research.md`](docs/research.md) for the earlier 5-task Fable series and full `v2 → v7` iteration trace.)*

## Systems Engineering Highlights

~5,000 lines of Rust + ~2,650 lines of integration tests (`cargo clippy --all-targets -- -D warnings` clean). Full design and threat model in [`docs/architecture.md`](docs/architecture.md):

- **In-process selective TLS MITM egress proxy** ([`src/proxy.rs`](src/proxy.rs)): `hudsucker` + `tokio` + persistent local CA (`0600`). Terminates TLS only on configured vendor domains and enforces a host/path allowlist while tunneling non-vendor HTTPS traffic untouched.
- **Symlink-safe filesystem scope guard** ([`src/guard/`](src/guard/mod.rs)): `PreToolUse` hook blocking host config / `.swarp/` reads and restricting write tools to a piece's declared `files:` list via ancestor canonicalization (preventing traversal and symlink escapes even for not-yet-created files).
- **File-locked DAG task board & atomic rollback** ([`src/board.rs`](src/board.rs)): Acyclic plan validation, critical-path scheduling, non-overlapping file claims, named check locks (`lock:`), private git diff index (`.swarp/board.index` + `objects/info/alternates`—never touches the user's git index), and per-piece `Snapshot` capture/restore on worker failure without disturbing sibling work.
- **Zero-hardcoding live quota & telemetry router** ([`src/quota.rs`](src/quota.rs), [`src/router.rs`](src/router.rs)): Discovers live provider catalogs and quota windows dynamically (enforced by a CI non-regression test banning hardcoded model names/versions), demotes superseded or `0% ok` models immediately, and ranks healthy candidates by headroom and rolling median latency.
- **Process-group & environment isolation** ([`src/worker.rs`](src/worker.rs), [`src/process.rs`](src/process.rs)): Cleared environment (secrets never inherited), per-call isolated `XDG_*`/`TMPDIR` dirs, file-locked concurrency slots (`AGY_SLOTS`), and Unix process-group (`setsid`/`killpg`) timeout reaping.
- **Reproducible blind benchmark harness** ([`bench/bench.py`](bench/bench.py), [`bench/report.py`](bench/report.py)): Isolated copy-on-write workspaces, sequential load-gated execution, automated quota-floor guard, blind multi-arm judging, and 2,000-draw bootstrap confidence intervals.

## Supported Providers

| Provider | Coordinator | Helpers | Headless worker (`swarp run` / `swarp work`) | Isolation |
|---|---|---|---|---|
| **Claude Code** | yes | subagents | yes | env scrub + `PreToolUse` guard |
| **Antigravity (`agy`)** | yes | subagents / external workers | yes | env scrub + scope guard + TLS egress proxy |
| **Codex** | yes | subagents | yes | Codex workspace sandbox |
| **OpenCode** | yes | subagents | — | — |

## Quick Start

Requires Rust 1.89+ and at least one signed-in coding CLI (`claude`, `codex`, `agy`, or `opencode`).

```sh
git clone https://github.com/Rayane0001/swarp && cd swarp
cargo install --path . --locked
swarp host install   # installs the skill for each CLI on PATH + Claude Code statusline tap
```

Ask your coding agent for a large multi-file change and add **"use swarp"**. By default, `swarp` keeps the coordinator on your host subscription and offloads self-contained pieces to the fastest healthy external pool (`swarp quota` shows all live pools and model records). Say `"only Claude"` or name specific models to restrict routing.

## CLI Reference

```sh
swarp start [--over]    # open a board seeded with the user's request from the host transcript
swarp plan < PLAN       # validate DAG, add pieces, and print critical-path chain
swarp run [--workers 2] [--model ID] [--effort medium|high] [--timeout S] [--host claude|agy|codex]
                        # drain open pieces in parallel across isolated external workers + print compact stats
swarp next AGENT [--fork] [--done NOTE]
                        # run a piece's check, land it, and claim the next ready piece
swarp landed [--now] [--all] [--diff]
                        # wait cleanly for workers (--all) and emit compact (+ins -del, N lines) stats
swarp close             # mark the board finished
swarp work [OPTIONS] [PROMPT]
                        # run a single isolated worker (or --agent NAME board loop with 1-shot retry + rollback)
swarp quota             # live quota per subscription pool + rolling per-model pass rate & median latency
swarp usage [SESSION]   # per-model worker spend and Claude Code per-agent token/cache breakdown
swarp doctor            # verify worker execution through the TLS egress filter
```

## Verification

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
python3 bench/test_report.py
python3 bench/bench.py report
```

## License and Credit

MIT License — Rayane Rousseau. Copies or substantial derivatives retain the copyright notice in [LICENSE](LICENSE). Third-party design inspirations are credited in [NOTICE](NOTICE).
