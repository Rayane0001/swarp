<p align="center">
  <img src="docs/hero.svg" width="100%" alt="swarp: a coordinator agent whose arms reach four forks of itself, a shared board and another provider's agent">
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-257de0" alt="MIT License"></a>
  <img src="https://img.shields.io/badge/rust-1.89%2B-257de0" alt="Rust 1.89 or later">
  <img src="https://img.shields.io/badge/works%20with-Claude%20Code%20%C2%B7%20Codex%20%C2%B7%20Antigravity%20%C2%B7%20OpenCode-257de0" alt="Works with Claude Code, Codex, Antigravity and OpenCode">
</p>

**swarp** is a skill for coding agents that writes one coding request with several agents at once. On hard,
multi-part requests it delivered in **three quarters of the time** of a single agent, with checks passing as often and
a blind judge scoring the code about the same. It installs into Claude Code, Codex, Antigravity and OpenCode, and hands
pieces to the agents of your other subscriptions.

## Highlights

- **Helpers start before the plan.** They learn your repository while the coordinator decides where to cut.
- **A queue, not a conversation.** `swarp next` hands each agent the piece that heads the longest chain of work left, keeps
  its files from everyone else, runs its check and lands it only when that passes. Agents spend no tokens on keeping a board.
- **Written at once, even when dependent.** A piece is written against the interface its plan fixes, while the piece it
  builds on is still being written, and lands after it.
- **Little briefing.** Helpers receive your messages word for word from the transcript, so no agent writes them again.
- **Reviewed like your own code.** `swarp landed` gives the coordinator the exact diff of each piece as it lands, then
  whatever else changed. It judges, sends back, and commits.
- **The right model for each piece.** Unless you name one, the coordinator chooses among every subscription you are signed
  in to, by difficulty, place in the plan, quota left, fit and record. Your code then goes to the providers it picks: say
  "only Claude", or name the ones you want, to limit it.

## How it works

1. The coordinator opens a board and starts its helpers, which read your request and the repository's instructions.
2. It writes the plan: the decisions that cross pieces, then the pieces, each with its files, its waits and its check.
3. Each helper writes its piece, lands it and gets the next. Whole suites and builds are pieces too, so they run at once.
4. The coordinator reads every diff as it lands, plans fixes as new pieces, commits and reports.

## Works with

| | coordinator | helpers | headless worker (`swarp work`) |
|---|---|---|---|
| Claude Code | yes | forks, or Opus and Sonnet subagents | yes |
| Codex | yes | its own subagents | yes, in Codex's workspace sandbox |
| Antigravity (`agy`) | yes | its own subagents, or `swarp work` workers | yes, behind the egress filter |
| OpenCode | yes | its own subagents | no |

`swarp host install` puts the skill where each coordinator found on your PATH reads it. Claude Code is the
coordinator that has been used and measured; the skill has not yet been run on the other three, nor has a Codex worker
on a live account. Reports are welcome.

Headless workers get an environment without your secrets and keep no conversation unless asked. A guard hook keeps
Claude Code and Antigravity workers out of your agents' configuration, and a TLS egress filter limits what Antigravity
workers send to Google to the requests they need. Codex workers run in Codex's sandbox instead, which limits where they
write, not what they read.

## Benchmark

<p align="center"><img src="docs/benchmark.svg" width="100%" alt="Time 0.75 times solo, quota 1.27 times solo, with 95% ranges"></p>

swarp against one agent working alone (solo) under the same working rules: the same model (a Fable 5.2
coordinator, helpers on Opus 5.5), the same request, the same starting commit, one run at a time on the same machine.
A separate judge scores both diffs blind. Time and quota are ratios to solo.

<!-- bench report -->
| | time [95%] | quota [95%] | checks pass | correctness /10 | quality /10 | cases | runs |
|---|---|---|---|---|---|---|---|
| solo | 1.00 | 1.00 | 100% | 7.4 | 7.4 | 5 | 5 |
| swarp | 0.75 [0.57, 0.94] | 1.27 [1.15, 1.39] | 100% | 7.8 | 7.2 | 5 | 5 |
<!-- /bench report -->

The five cases are real requests, word for word: four parts of a tutoring app's feature brief (desktop and phone, 15 to
45 minutes each for solo) and swarp's own backlog as one hour-long request. The requests come from private
repositories and are not published, nor are the judge's notes on them; `python3 bench/bench.py report` rebuilds the table from `bench/results.jsonl`.

**Trade-offs, stated plainly:** speed costs about a quarter more quota; the hour-long backlog, which is mostly one
thread of work, gained nothing; five cases with one run each leave wide ranges.

## Quick start

Needs Rust 1.89 or later and at least one signed-in coordinator: Claude Code, Codex, Antigravity (`agy`) or OpenCode.

```sh
git clone https://github.com/Rayane0001/swarp && cd swarp
cargo install --path . --locked
swarp host install   # the skill for each coordinator on PATH; for Claude Code also a statusline tap
```

Then ask your coding agent for your change and add "use swarp". Name another provider's model ("give the tests to
Codex") to put part of the work there. Codex follows its default model unless set in `~/.config/swarp/config.toml`;
agy models are found automatically.

## Commands

```sh
swarp start             # what the skill runs: open a request,
swarp plan < PLAN       #   cut it into pieces,
swarp next AGENT        #   land the piece an agent holds (--done NOTE) and hand it the next,
swarp landed            #   read what landed,
swarp close             #   let the helpers end
swarp work [--host claude|agy|codex] [--model ID] [--effort medium|high] [--keep] [--resume SESSION] [--timeout S] PROMPT
swarp forget <SESSION|all>
swarp usage [SESSION]   # a total, then worker spend and the last Claude Code sessions here; with a session, each agent
swarp quota             # what every subscription has left
swarp statusline        # statusline tap (installed): records quota and usage, advises /clear after 2 compactions
swarp doctor            # run after any agy or claude update
```

## License and credit

MIT, by Rayane Rousseau. Use, change and share swarp freely; any copy or substantial part of it, rewritten or
translated included, keeps the copyright notice in [LICENSE](LICENSE) and credits the author. Ideas borrowed from other
projects are credited in [NOTICE](NOTICE).
