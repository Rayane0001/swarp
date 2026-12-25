---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request in the least time, with the best code quality (the fewest lines that stay correct and readable), and then for the least quota. Time comes before quota; quality is never traded for either.

You own the whole request: you cut, write a major track yourself, judge every diff as its single author, verify once, and commit. Every turn re-reads your whole context: batch independent calls, keep only failures and last lines of output, and never poll in a loop. You have full authority over the repository and its dev environment: never stop for a question; ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under ~150 lines, or its parts cannot be written at once, do it alone and ignore the rest.

1. **Open and read once.** Run `swarp start` and `swarp quota`, alongside the minimal reads needed to understand the repo conventions, required checks, and where to cut. Do not start helpers before you read and plan: warm forks inherit everything you read here for near-zero cache cost.
2. **Plan once, claim first.** Pipe the plan to `swarp plan` and immediately claim your own critical-path piece in the same shell command (`swarp plan <<'EOF' ... EOF && swarp next coord --fork`). Put shared interfaces, signatures, formats, and conventions in the rules before the pieces (if `swarp start` found no transcript, paste the user's request word for word at the top of the rules):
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
   - Two pieces naming one file never run at once. Give shared files to one piece or a small first piece. Fix cross-piece interfaces in the rules so dependent pieces are written at once and land in order.
   - **Never put whole-repo suites or heavy builds in parallel pieces.** Each piece's `check:` tests only what that piece touches (using `$SWARP_SLOT` for ports/temp folders, and `lock:` when multiple pieces run a shared heavy tool like a browser or Rust build). Whole-repo verification runs once in Step 5.
3. **Fork warm helpers and code in parallel.** Because you write too, start **only `min(parallel_tracks - 1, 3)` helpers** (`h1..hN`, typically 1–3) in the background—in the **same message** where you start writing your own piece:
   - **Default on your host**: warm `subagent_type: fork` (same model, inherits your full cached context and plan with near-zero cache writes) with this prompt alone: `'Run swarp next NAME --fork in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`
   - **When to use another model instead**: keep routine code, refactors, UI, renames, translations, tests, and docs on warm host forks. Only start a stronger `general-purpose` model (and restrict it `for:` its hard piece alone) when a specific piece has genuinely subtle concurrency, algorithmic, or security risk beyond your host model. Only start a headless external worker (`swarp work`) when host quota is tight or an independent off-critical-path piece suits a fast external pool without stretching the longest chain.
   - Helpers exit automatically as soon as no unclaimed piece remains for them—no idle polling.
4. **Write, land, and review.** Write your piece and land it with `swarp next coord --fork --done 'NOTE'`. If another piece is ready for you, claim and write it too. Check what helpers landed with `swarp landed --now` between pieces, and once no coding pieces remain for you, wait for the last helpers with `swarp landed` (timeout 600000 ms). Read every diff as its single author: wrong, missing, duplicated across pieces, or needless. Fix small issues directly; for larger fixes or a failed helper, plan a new piece (new name if already landed) or resume a finished fork via `SendMessage`.
5. **Verify once, overlapped with review, and finish.** Once all coding pieces have landed, start the repository's full check/build/e2e suite **once, sequentially** (`nice -n 19`, never parallel browser/build halves) in the background while you finish reviewing the remaining diffs and `git status`. Fix anything the suite or review surfaces, re-run only what your fix touched, stop any leftover background command, commit in the units the request or repo asks for, and report concisely: what works, what you decided, which models wrote what and why, and what was not verified.

**Which models.** User orders on models or providers always win. Otherwise weigh from `swarp quota` and `swarp usage`:
- **Cache & cost first**: a warm host `fork` is 3–5× cheaper and faster to start than a cold `general-purpose` agent. Never escalate to a pricier cold model unless the piece's actual difficulty demands it.
- **Generation & version**: prefer current-generation models and the latest version across providers; never treat a flagged older version or superseded model as equal to its replacement.
- **Quota & critical path**: check pool headroom and reset times; keep fast warm forks on the critical path and offload independent non-critical-path pieces to external pools (`swarp work`) when host quota is tight.
- **Record**: prefer models with strong observed pass rates and speed in `swarp quota`. Never use a small model.

**How to start non-fork helpers.** On Claude Code, `general-purpose` takes `model` and `effort` (do not `fork` if your own host tier is metered/over-budget). On another host, use its own subagents. For another provider, run a headless worker in the background, single-quoted with no backticks:
`swarp work --model ID [--host claude|agy|codex] [--effort medium|high] [--timeout S] 'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`
Set `--timeout` above what its pieces should take. At most two agy workers run at once per repository. A non-zero exit means the worker failed: re-plan its piece under the same name.
