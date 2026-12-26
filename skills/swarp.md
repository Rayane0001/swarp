---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request **faster** than a single agent, with **equal or better quality** (fewest clean, readable lines), and for **less host quota**.

Your own turns and context are the bottleneck: aim for **<= 12–16 coordinator turns total**. Never read implementation files that external workers will edit, never invent throwaway test-runner scripts, never run slow browser/e2e suites inside worker pieces, and never sit idle waiting on workers when you can code in parallel. You have full authority over the repository: never stop for a question; ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under ~150 lines, or its parts cannot be written in parallel, do it alone and ignore the rest.

1. **Map & interfaces ONLY (1–2 batched turns max).** In ONE shell command, run `swarp start`, `swarp quota`, and read ONLY the repo instructions/map, file line counts, and exported signatures (`grep -n '^export \|^import '`) needed to cut the plan—batch every lookup together instead of small sequential grep turns. Do **not** `cat` full implementation files that external workers will edit themselves.
2. **Split by strength, plan once, and overlap `coord` with `swarp run` (Turn 2–3, minute 1–2).** Put shared interfaces, helper signatures, exact labels/selectors shared with tests, and repo rules (file-size limits, out-of-scope boundaries) in the rules before the pieces. If several pieces need one tiny shared foundation file (under ~50 lines), write it in this same turn. Cut the request into 3–8 cohesive pieces (50–250 lines):
   - **Open queue for external workers (`swarp run`)**: put all self-contained, high-volume, mechanical, or cleanly scoped pieces (UI screens, translations, data tables, independent modules) in the open queue with **fast checks only** (`check: true` or a <15 s targeted syntax/compile check; **NEVER** slow browser/e2e suites or cross-piece checks that block on `coord`).
   - **`for: coord` (1–2 pieces max)**: keep the 1 central/nuanced piece (complex logic, delicate regex/state, or the e2e test spec) for `coord`, and write it **in parallel** while `swarp run` drains the open queue in the background!
   ```
   PIECE name
   files: every path it may touch, new ones included, separated by spaces
   waits: the pieces its check needs landed
   for: optional agent restriction; omit on open pieces so workers drain the queue
   lock: optional shared name to serialize heavy checks without blocking coding
   lines: planned lines
   check: one fast existing command (or `true` when verified once in Step 4)
   What it does, what it builds on, and what neither the request nor the repository says.
   ```
   - Two pieces naming one file never run at once. Never probe tool versions or write custom throwaway scripts for `check:`. Never guess strings or labels in parallel tests: fix exact strings/selectors in the rules or import shared constants directly.
3. **Launch `swarp run` in parallel with your own coding.** Run `swarp plan <<'EOF' ... EOF && swarp next coord --fork`, and in the **same turn** (or immediately after) launch workers from `swarp quota` and user orders:
   - **External pools first (zero host quota)**: whenever another subscription pool in `swarp quota` has healthy headroom and the user has not restricted providers, launch ONE background command:
     `swarp run --workers 2 --effort medium --host <your host>`
     (timeout 600000 ms; omit `--model` so the ranked router picks the fastest `100% ok` external model automatically, or pass the top fast passing model from `swarp quota`; omit `--timeout` to keep the 300 s per-piece default; never pick a model flagged `0% ok`, slow, or older). `swarp run` drains all open pieces in parallel, enforces piece `files:` via the guard, retries once on check failure, rolls back + unclaims on failure, and prints compact per-file stats + notes when done.
   - **Code your `coord` piece immediately** while `swarp run` works in the background—never sit idle! Land your piece with `swarp next coord --fork --done 'NOTE'`.
   - **Host subagents** (`subagent_type: general-purpose`, omitting `model` to inherit your tier): use 1–3 host subagents (`'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`) when external pools are unavailable or forbidden, or add at most 1 alongside `swarp run` on very large tasks (>= 6 parallel pieces). Never use `subagent_type: fork` after reading the repo. Only specify a stronger model (with `for:`) for genuinely subtle concurrency, algorithmic, or security risk.
4. **One batched audit, one sequential verification, commit.** Once both your piece and `swarp run` finish (finish any piece that failed and returned to the queue, if any), inspect the compact `(+ins -del, N lines)` stats—only run `git diff -- <file>` on files that look oversize, out-of-scope, or fail checks. Run ONE batched shell command for the mechanical audit and required checks (`git diff --stat`, repo line-count/lint checks, typecheck, and ONLY the builds/tests the request or repo asks for—**once, sequentially**, under `nice -n 19`, never unrequested extra builds). Walk every requirement of the request, fix any gaps or test failures in 1–2 turns (re-running only the failed test(s)), run `swarp close`, commit in the requested units, and report concisely: what works, what you decided, which models wrote what and why, and what was not verified.

**Commands.** `swarp start [--over]` · `swarp quota` · `swarp plan` (stdin) · `swarp run [--workers 2] [--model ID] [--effort medium|high] [--timeout S] [--host claude|agy|codex]` · `swarp next NAME [--fork] [--done 'NOTE']` · `swarp landed [--now] [--diff]` · `swarp close`.
