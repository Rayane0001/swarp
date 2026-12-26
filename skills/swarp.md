---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request faster than a single agent, with equal or better code quality (fewest clean, readable lines), and for equal or less host quota.

Your own context is the most expensive resource in the run: every turn re-reads all of it. Stay lean (aim for <= 20 coordinator turns): read only the map, lock shared interfaces, offload the bulk of parallel pieces to external pool workers and lean helpers, review compact stats instead of dumping giant diffs, run one batched audit, verify once, and commit. Never poll in a loop and never stop for a question; ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under ~150 lines, or its parts cannot be written in parallel, do it alone and ignore the rest.

1. **Open and read ONLY the map (1 turn).** Run `swarp start`, `swarp quota`, and read ONLY the repo instructions, map, file line counts, and core interface files needed to draw piece boundaries and shared types. Never read all target implementation files upfront: workers start fresh with small contexts and read their own files in parallel.
2. **Lock shared interfaces and plan once (1 turn).** Put shared interfaces, helper signatures, exact labels or selectors shared with tests, and repository rules (file-size limits, out-of-scope boundaries) in the rules before the pieces. If several pieces depend on one tiny shared foundation file, write it in this turn (or make it Piece 1 for `coord`) so parallel tracks can start immediately. Pipe the plan to `swarp plan` and claim at most 1 critical-path piece for yourself (`swarp plan <<'EOF' ... EOF && swarp next coord --fork`):
   ```
   PIECE name
   files: every path it may touch, new ones included, separated by spaces
   waits: the pieces its check needs landed
   for: optional agent restriction; leave out on routine pieces so all workers drain the queue
   lock: optional shared name to serialize heavy checks without blocking coding
   lines: planned lines
   check: one fast, targeted shell command proving this piece alone
   What it does, what it builds on, and what neither the request nor the repository says.
   ```
   - Every sentence of the request belongs to a piece (50–250 lines; 3–8 cohesive pieces total).
   - Two pieces naming one file never run at once. Fix cross-piece interfaces in the rules so workers never duplicate utilities, tables, or types.
   - **Never guess strings or labels in parallel tests.** Fix exact strings or selectors in the rules, or import shared constants directly.
   - **Never put whole-repo suites or heavy builds in parallel pieces.** Each piece's `check:` tests only what that piece touches (using `$SWARP_SLOT` and `lock:` for shared heavy tools). Whole-repo verification runs once in Step 5.
3. **Offload parallel tracks immediately (same turn as your piece).** Pick workers from `swarp quota` and user orders:
   - **External pools first (zero host quota)**: whenever another subscription pool in `swarp quota` has healthy headroom and the user has not restricted providers, launch **2 background external board workers**:
     `swarp work --agent g1 --effort medium --host <your host>` and `swarp work --agent g2 --effort medium --host <your host>`
     Omit `--model` so the ranked router picks the fastest `100% ok` external model automatically (or pass the top fast passing model from `swarp quota`; both workers may share the same fast model). Never pick a model flagged `0% ok`, slow, or older. Omit `--timeout` to keep the 300 s per-piece default (never pass timeouts above 360 s for a single piece). External workers claim pieces automatically, stay physically restricted to their piece's `files:`, run `check:` under its lock, retry once on failure, and revert + return the piece to the queue on failure.
   - **Lean host subagents** (`subagent_type: general-purpose`, omitting `model` so they inherit your model tier): add **at most 1** host helper alongside external workers when there are >= 4 parallel pieces or one tightly coupled/nuanced track (or 1–3 host helpers when external pools are unavailable or forbidden). Leave `for:` open on routine pieces so helpers drain the queue instead of exiting early. Give this prompt alone: `'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`
   - **Never use `subagent_type: fork` after reading the repo**: host forks frequently miss the parent cache and drag full parent history on every turn.
   - **Disciplined escalation**: only pass a stronger model (and restrict it `for:` its hard piece alone) when a piece has genuinely subtle concurrency, algorithmic, or security risk beyond your model tier.
4. **Land your piece, let workers drain the queue, review compactly.** Finish and land your 1 piece (`swarp next coord --fork --done 'NOTE'`). Let your running external workers and helper drain the rest of the queue instead of absorbing 5+ routine pieces into your own expensive context; only claim another piece if all workers are busy on the final pieces or one failed and returned a piece to the queue. Wait with `swarp landed` (timeout 600000 ms), which returns compact notes, per-file `(+ins -del, N lines)` stats, and any out-of-piece edits—run `git diff -- <file>` ONLY on files that look suspicious, oversize, or fail checks (or pass `swarp landed --diff` only when needed).
5. **One batched audit, one sequential verification, commit.** Once all pieces land, run ONE batched shell command for the mechanical audit: `git diff --stat` (revert any out-of-scope edits), repo line-count/lint checks, cross-piece duplicate check, and typecheck. Walk every requirement of the user's request against the result and fix any gaps in 1–2 turns. Then run ONLY the checks and builds the request or repo requires—**once, sequentially** (`nice -n 19`, never unrequested extra builds, never parallel heavy suites). If a test fails, fix and re-run only the affected test(s). Run `swarp close`, stop any leftover background commands, commit in the requested units, and report concisely: what works, what you decided, which models wrote what and why, and what was not verified.

**Commands.** `swarp start [--over]` · `swarp quota` · `swarp usage` · `swarp plan` (stdin) · `swarp next NAME [--fork] [--done 'NOTE']` · `swarp landed [--now] [--diff]` · `swarp close` · `swarp work --agent NAME [--model ID] [--effort medium|high] [--timeout S] [--host claude|agy|codex]`.
