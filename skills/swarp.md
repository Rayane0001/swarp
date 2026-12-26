---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request **faster** than a single agent, with **equal or better quality** (fewest clean, surgical lines), and for **less host quota**.

Your own turns and context are the bottleneck: aim for **<= 15–25 coordinator turns total**. Never `cat` full implementation files that external workers will edit, never invent throwaway test-runner scripts, never run slow browser/e2e suites inside worker pieces, never chain slow tests after static checks with `;`, and never wait on background commands with a fixed `sleep N`. You have full authority over the repository: never stop for a question; ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under ~150 lines, or its parts cannot be written in parallel, do it alone and ignore the rest.

1. **Fast map & complete import graph (1–2 batched turns, <90 s).** In ONE shell command, run `swarp start`, `swarp quota`, read ONLY the repo instructions/map, file line counts, and `grep` imports/exports across the affected directories so you discover **every** touched and shared file (including shared UI components, helper modules, and error formatters) upfront. Do **not** `cat` full implementation files that external workers will edit themselves.
2. **One shared foundation, clean vocabulary, right-sized pieces (Turn 2–3, minute 1–2).**
   - Put shared interfaces, helper signatures, exact shared vocabulary/labels, storage-vs-display invariants, exact test selectors, and repo rules (file-size caps, out-of-scope boundaries) in `# Rules`.
   - When multiple pieces share common primitives, constants, or shared vocabulary entries, write ONE compact shared foundation file upfront in this same turn (read-only for workers) so pieces never duplicate shared entries across sibling files or diverge in wording.
   - Cut the request into cohesive, right-sized pieces (**3–7 files, ~50–200 lines each**; split oversized areas instead of dumping 12+ files into one worker):
     - **Open queue for external workers (`swarp run`)**: put all self-contained, high-volume, UI, content, or cleanly scoped pieces in the open queue with **fast checks only** (`check: true` or a <15 s targeted syntax/compile check; **NEVER** slow browser/e2e suites or cross-piece checks that block on `coord`).
     - **`for: coord` (1–2 pieces max)**: keep the 1–2 most intricate pieces (delicate parser/regex/state logic or e2e test specs) for `coord`, and write them **in parallel** while `swarp run` drains the open queue in the background!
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
   - Two pieces naming one file never run at once. Never probe tool versions or write custom throwaway scripts for `check:`. Never guess strings or labels in parallel tests: fix exact strings/selectors in `# Rules` or import shared constants directly.
3. **Launch `swarp run` in parallel with your own coding.** Run `swarp plan <<'EOF' ... EOF && swarp next coord --fork`, and in the **same turn** (or immediately after) launch workers from `swarp quota` and user orders:
   - **External pools first (zero host quota)**: whenever another subscription pool in `swarp quota` has healthy headroom and the user has not restricted providers, launch ONE background command:
     `swarp run --workers 2 --effort medium --host <your host>`
     (timeout 600000 ms; omit `--model` so the ranked router picks the fastest `100% ok` external model automatically; omit `--timeout` to keep the 300 s per-piece default; never pick a model flagged `0% ok`, slow, or older). `swarp run` caps concurrency to provider slots, enforces piece `files:` via the guard, retries once on check failure, rolls back + unclaims on failure, and prints compact per-file stats + notes when done.
   - **Code your `coord` piece immediately** while `swarp run` works in the background—never sit idle! Land your piece with `swarp next coord --fork --done 'NOTE'`.
   - **Wait cleanly without `sleep`**: once your `coord` piece is landed, if `swarp run` is still working, run `swarp landed --all` (timeout 600000 ms)—it exits the instant the last worker finishes and prints all newly landed stats. Never poll with `sleep`.
   - **Host subagents** (`subagent_type: general-purpose`, omitting `model` to inherit your tier): use 1–3 host subagents (`'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`) only when external pools are unavailable or forbidden. Never use `subagent_type: fork` after reading the repo.
4. **Surgical audit, 3-stage verification, commit.** Finish any piece that failed and returned to the queue, then follow this strict order:
   - **Stage A — Static checks + 1-turn surgical quality pass**: in ONE batched command, run typecheck, repo line-count/lint gates, and check worker output stats (`git diff --stat`, duplicate/inconsistent entries across files, suspiciously large diffs or unnecessary refactors). Inspect `git diff -- <file>` on any bloated, stateful, or failing file and fix ALL static errors, bloat, duplication, and missed edge cases in **1–2 batched edit turns** before launching any slow test. **Always gate slow tests with `&&`, never `;`.**
   - **Stage B — Fast targeted tests ONLY**: run ONLY the fast test file(s) covering the new/changed behavior, inspect any required screenshots/outputs, and iterate on those targeted specs ONLY until 100% green. **Never run a broad project/full suite before targeted tests pass.**
   - **Stage C — Full required suite ONCE, foreground**: update any required docs first, then run the required full build/test suite **exactly once, in the foreground** (timeout 600000 ms, under `nice -n 19`, never unrequested extra builds, never background + `sleep N`). Run `swarp close`, commit in the requested units, and report concisely: what works, what you decided, which models wrote what and why, and what was not verified.

**Commands.** `swarp start [--over]` · `swarp quota` · `swarp plan` (stdin) · `swarp run [--workers 2] [--model ID] [--effort medium|high] [--timeout S] [--host claude|agy|codex]` · `swarp next NAME [--fork] [--done 'NOTE']` · `swarp landed [--now] [--all] [--diff]` · `swarp close`.
