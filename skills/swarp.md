---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request **faster** than a single agent, with **equal or better quality** (fewest clean, readable lines), and for **less host quota**.

Your own turns and context are the bottleneck: aim for **<= 10–15 coordinator turns total**. Never read implementation files that external workers will edit, never invent throwaway test-runner scripts, and never waste 5 turns before dispatching workers. You have full authority over the repository: never stop for a question; ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under ~150 lines, or its parts cannot be written in parallel, do it alone and ignore the rest.

1. **Map & interfaces ONLY (1 batched turn).** In ONE shell command, run `swarp start`, `swarp quota`, and read ONLY the repo instructions/map, file line counts, and all exported signatures (`grep -n '^export \|^import '`) needed to cut the plan—batch every lookup into this one turn instead of 5 small grep turns. Do **not** `cat` full implementation files that workers will read and edit themselves.
2. **Plan & run in ONE command (Turn 2, minute 1).** Put shared interfaces, helper signatures, exact labels/selectors shared with tests, and repo rules (file-size limits, out-of-scope boundaries) in the rules before the pieces. If several pieces depend on one tiny shared foundation file (under ~50 lines), write it in this same turn. Then chain `swarp plan <<'EOF' ... EOF && swarp run --workers 2 --effort medium --host <your host>` in **ONE foreground shell command** (timeout 600000 ms) whenever external pools have headroom and all coding pieces are on the board—no separate launch turn, no background log reading:
   ```
   PIECE name
   files: every path it may touch, new ones included, separated by spaces
   waits: the pieces its check needs landed
   for: optional agent restriction; leave out on routine pieces so all workers drain the queue
   lock: optional shared name to serialize heavy checks without blocking coding
   lines: planned lines
   check: one existing fast repo command (or `true` when verified together in Step 4)
   What it does, what it builds on, and what neither the request nor the repository says.
   ```
   - Every sentence of the request belongs to a piece (50–250 lines; 3–8 cohesive pieces total). Two pieces naming one file never run at once.
   - **Never probe tool versions or write custom throwaway scripts for `check:`.** Use an existing fast repo command (`lock: check` when shared) or `check: true` and verify once in Step 4.
   - **Never put whole-repo suites or heavy builds in parallel pieces.**
   - **Never guess strings or labels in parallel tests**: fix exact strings/selectors in the rules or import shared constants directly.
3. **Worker routing from `swarp quota` and user orders.**
   - **External pools first (zero host quota — fastest path)**: whenever another subscription pool in `swarp quota` has healthy headroom and the user has not restricted providers, let `swarp run --workers 2 --effort medium --host <your host>` drain all parallelizable pieces in parallel (chain directly with `&&` after `swarp plan` in the foreground when you take 0 pieces, or run in the background only when you also write 1 piece yourself). Omit `--model` so the ranked router picks the fastest `100% ok` external model automatically (or pass the top fast passing model from `swarp quota`); omit `--timeout` to keep the 300 s per-piece default; never pick a model flagged `0% ok`, slow, or older. `swarp run` enforces piece `files:` via the guard, runs `check:` under its lock, retries once on check failure, rolls back + unclaims on failure, and prints compact per-file stats + notes when done.
   - **Optional lean host subagent** (`subagent_type: general-purpose`, omitting `model` to inherit your tier): add **at most 1** alongside `swarp run` only when >= 5 parallel pieces exist or one piece is too nuanced for external workers (or 1–3 host subagents when external pools are unavailable or forbidden). Give this prompt alone: `'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`
   - **Never use `subagent_type: fork` after reading the repo**: host forks frequently miss the parent cache and multiply cost.
   - **Disciplined escalation**: only pass a stronger model (and restrict it `for:` its hard piece alone) when a piece has genuinely subtle concurrency, algorithmic, or security risk beyond your model tier.
4. **One batched audit, one sequential verification, commit.** Once `swarp run` finishes (finish any piece that failed and returned to the queue, if any), inspect the compact `(+ins -del, N lines)` stats it printed—only run `git diff -- <file>` on files that look oversize, out-of-scope, or fail checks. Run ONE batched shell command for the mechanical audit and required checks (`git diff --stat`, repo line-count/lint checks, typecheck, and ONLY the builds/tests the request or repo asks for—**once, sequentially**, under `nice -n 19`, never unrequested extra builds). Walk every requirement of the request, fix any gaps or test failures in 1–2 turns (re-running only the failed test(s)), run `swarp close`, commit in the requested units, and report concisely: what works, what you decided, which models wrote what and why, and what was not verified.

**Commands.** `swarp start [--over]` · `swarp quota` · `swarp plan` (stdin) · `swarp run [--workers 2] [--model ID] [--effort medium|high] [--timeout S] [--host claude|agy|codex]` · `swarp next NAME [--fork] [--done 'NOTE']` · `swarp landed [--now] [--diff]` · `swarp close`.
