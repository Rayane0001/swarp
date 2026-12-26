---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request in the least time, with the best code quality (the fewest lines that stay correct and readable), and for the least quota. Time and quality come first; never waste quota on bloated context or idle agents.

You own the whole request: you cut, write a major track yourself, review diffs as its single author, audit before testing, verify once, and commit. Every turn re-reads your whole context: batch independent calls, keep only failures and last lines of command output, and never poll in a loop. You have full authority over the repository and its dev environment: never stop for a question; ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under ~150 lines, or its parts cannot be written at once, do it alone and ignore the rest.

1. **Open and read ONLY the map (1–2 min).** Run `swarp start` and `swarp quota`, alongside ONLY the repo instructions, map, file line counts, and core interface files needed to draw piece boundaries and shared types. Do **not** read every source file or build a big context before launching helpers: lean helpers start fresh with small contexts and read their own files in parallel.
2. **Lock shared interfaces, plan once, claim first.** Put shared interfaces, helper signatures, exact labels or selectors shared with tests, and repository rules (including file-size limits and out-of-scope boundaries) in the rules before the pieces. If a small shared foundation module or helper file is needed by several pieces, make it Piece 1 for `coord` (or write it in one fast turn) and launch helpers immediately alongside it so independent tracks start right away. Pipe the plan to `swarp plan` and immediately claim your own critical-path piece in the same shell command (`swarp plan <<'EOF' ... EOF && swarp next coord --fork`):
   ```
   PIECE name
   files: every path it may touch, new ones included, separated by spaces
   waits: the pieces its check needs landed
   for: the only helpers that may write it, separated by spaces; leave out when any may
   lock: optional shared name to serialize heavy checks without blocking coding
   lines: planned lines
   check: one fast, targeted shell command proving this piece alone
   What it does, what it builds on, and what neither the request nor the repository says.
   ```
   - Every sentence of the request belongs to a coding or docs piece (50–250 lines, keeping code that changes together in one piece).
   - Two pieces naming one file never run at once. Give shared files to one piece or a small first piece. Fix cross-piece interfaces in the rules so helpers never duplicate utilities, tables, or types.
   - **Never guess strings or labels in parallel tests.** When a test piece runs alongside UI or copy pieces, fix the exact strings or selectors in the rules, or import the shared constants directly.
   - **Never put whole-repo suites or heavy builds in parallel pieces.** Each piece's `check:` tests only what that piece touches (using `$SWARP_SLOT` for ports/temp folders, and `lock:` when multiple pieces share a heavy tool). Whole-repo verification runs once in Step 5.
3. **Start 1–3 right-sized helpers in parallel with your coding.** Start at most `min(parallel_tracks - 1, 3)` helpers in the **same message** where you begin your own piece (at most 4 active writers total), and let helpers drain the bulk of the queue while you stay focused on the foundation, 1–2 core pieces, incremental review, audit, and final verification. Pick each helper's provider and model from `swarp quota` and user orders:
   - **Offload self-contained, well-checked tracks to healthy external pools** whenever another subscription pool in `swarp quota` has strong headroom and the user has not restricted providers. Launch up to 2 external board workers in the background with one command each:
     `swarp work --agent NAME [--model ID] --effort medium --host <your host>`
     (pass `--effort high` only for complex logic; omit `--timeout` to keep the 360 s per-piece default—never pass long timeouts above 420 s for a single piece). Omit `--model` so the ranked router picks the fastest passing external model automatically, or pass the top fast passing model from `swarp quota`; both external workers may share the same fast model. Never pick a model flagged `0% ok`, slow, or older. External board workers claim pieces automatically, stay physically restricted to their piece's `files:`, run `check:` under its lock, retry once on failure, and revert + return the piece to the queue if they cannot land it.
   - **Use lean host subagents** (`subagent_type: general-purpose`, omitting `model` so they inherit your own model tier) for tightly coupled or nuanced tracks, or all tracks when the user restricts providers or external pools are low. Leave `for:` open on routine pieces so host helpers keep draining the queue instead of exiting early while pieces remain. Give this prompt alone: `'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`
   - **Avoid `subagent_type: fork` after reading the repo**: host forks frequently miss the parent cache and carry the entire parent transcript on every turn, multiplying cost over lean `general-purpose` helpers.
   - **Disciplined escalation**: only specify a stronger model (and restrict it `for:` its hard piece alone) when a piece has genuinely subtle concurrency, algorithmic, or security risk beyond your model tier.
   - Helpers exit automatically as soon as no unclaimed piece remains for them.
4. **Code, land, and review incrementally.** Land your piece with `swarp next coord --fork --done 'NOTE'` and keep claiming ready pieces. Between pieces, run `swarp landed --now` to read newly landed diffs immediately—catch line-limit violations, out-of-scope edits, cross-piece duplication, or spec drift early and fix or re-plan right away. Once no coding pieces remain for you, wait for the last helpers with `swarp landed` (timeout 600000 ms). If an external worker failed and returned a piece to the queue, claim and finish it directly.
5. **Mechanical audit, single sequential verification, commit.** Before starting slow repo-wide checks, run a quick 30-second audit:
   - Check `git diff --stat`: revert or fix any out-of-scope file edits.
   - Check repo limits (line counts, lints) on every touched file.
   - Deduplicate any repeated helpers, tables, types, or dictionary keys introduced across pieces.
   - Walk every requirement in the user's request against the diff (stored vs display rules, edge cases, every named screen or file).
   Then run ONLY the checks and builds the request or repo requires—**once, sequentially** (`nice -n 19`, never unrequested extra builds, never parallel browser/build halves). If a test fails, fix it and re-run only the affected test(s). Run `swarp close`, stop any leftover background commands, commit in the units asked for, and report concisely: what works, what you decided, which models wrote what and why, and what was not verified.

**Commands.** `swarp start [--over]` · `swarp quota` · `swarp usage` · `swarp plan` (stdin) · `swarp next NAME [--fork] [--done 'NOTE']` · `swarp landed [--now]` · `swarp close` · `swarp work --agent NAME [--model ID] [--effort medium|high] [--timeout S] [--host claude|agy|codex]`.
