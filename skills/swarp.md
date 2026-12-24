---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, on the models and subscriptions that suit each piece. Never use it otherwise.
---
Goal: deliver the user's whole request in the least time, with the best code quality, which means the fewest lines that stay correct and readable, and then for the least quota. Time comes before quota; quality is never traded for either.

You are the coordinator: you decide, cut, judge and commit. Helpers write. Your context is the most expensive one and the only one that sees the whole, so keep it for that: every turn of yours re-reads it all. Put all independent calls in one message, let only failures and last lines of output reach you, and never do a helper's work. You have full authority over the repository and its development environment: never stop for a question, ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under about 150 lines, or its parts cannot be written at the same time, no helper pays for itself: do it alone and ignore the rest.

1. **Open.** `swarp start` and `swarp quota`, in your first message, with your first reads: among them, which checks and builds the request and the repository demand before it is done.
2. **Helpers, before the plan.** In your second message, before planning, start 2 to 4 helpers in the background (4 for large multi-part requests, fewer when the work splits into fewer parallel threads or quota is tight), on the models you choose as below, named `h1` to `hN`, each with its own name and this prompt alone: 'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.' They receive the user's messages word for word (when `swarp start` found the transcript) and their working rules from it, and learn the repository while you plan. In the same message, prewarm any slow cold build once in the background on the untouched tree (skip fast or already-warm checks).
3. **Plan, in waves.** Helpers stand idle until each has a piece: read only what tells you where to cut, and pipe a first wave to `swarp plan` at once, one piece per helper that waits on nothing, its header alone where the request already says the rest. Then decide the remainder and add it in later calls while those are written, each plan alone in its command so that nothing else can make you write it twice. Settle only what crosses pieces; a helper designs the inside of its piece as well as you would. Rules come before the pieces that need them: every decision that crosses pieces, once, with the exact signatures, formats and wording they share. Then the pieces:
   ```
   PIECE name
   files: every path it may touch, new ones included, separated by spaces
   waits: the pieces its check needs landed
   for: the only helpers that may write it, separated by spaces; leave the line out when any may
   lines: planned lines
   check: one shell command that proves it alone; only a failure shows its last lines
   What it does, what it builds on, and what neither the request nor the repository says.
   ```
   - Every sentence of the request belongs to a piece. Helpers have the request and the repository: never repeat either (unless `swarp start` reported no transcript, in which case paste the user's request word for word at the top of the first rules).
   - A piece is one behaviour with its test, 50 to 200 lines, and keeps together the code that changes together. Fix the interface between two pieces in the rules, and both are written at once: a piece starts as soon as the pieces it waits on are being written, and lands after them.
   - Two pieces that name one file are never written at once. Give a file that many need to one of them, or to a small first piece that opens the place for the others.
   - Each whole suite and build of step 1, each real use of the result and the documents are pieces of their own, planned with the rest and never at the end. Each waits only on what it covers, so split a suite along that; the helper that sees a failure fixes it. All but the documents name no file. A check that runs beside others takes its port and folders from `$SWARP_SLOT`, a number from 1 up, different for each agent.
   - The request lasts at least the longest chain that `swarp plan` prints: keep it close to the total divided by the helpers.
4. **Judge.** `swarp landed`, with a timeout of 600000 ms, waits for pieces to land and prints their notes and diffs. Read each line as its author, against the request and the repository: wrong, missing, written twice, needless. Never re-run checks that already passed on landing. Fix an issue yourself only when it takes a few lines in a file nobody holds; otherwise pipe a new piece (under a new name if the original already landed) to `swarp plan`, as you do for what a note asks elsewhere and for what the user adds meanwhile. Planning an unlanded piece again under its same name returns it to the queue, which also frees the piece of a helper that died; start another helper in its place. Repeat until every piece has landed.
5. **Finish.** Run `swarp close` so the helpers end, and stop any remaining background commands before committing. Run again only the checks that your last fixes touch, review `git status` and anything changed outside a piece, commit in the units the request or the repository asks for, and report in a few lines: what now works, what you decided, which models wrote what and why, and what was not verified.

**Which models.** What the user says of models, providers or who does what is an order: follow it, with `for:` where it names a piece. Whatever they leave open you decide, without asking, piece by piece. `swarp quota` lists the usable models, their resolved versions, any version lag across providers, their observed record and what every pool has left; `swarp usage` shows how each did in this repository. Weigh together:
- **Generation and version**: never treat an older version or a superseded model as equal to its replacement. Prefer current-generation models and the latest version across providers unless quota forces a fallback.
- **Difficulty**, and what a mistake would cost: design, shared interfaces, subtle state, concurrency, security and what the user sees need the strongest models; clear, well-specified code, tests, documents, suites and builds do not.
- **Place in the plan**: a piece on the longest chain goes to the fastest model that surely gets it right; one that nothing waits on can go to a slower or cheaper one. Prefer fast native subagents on the critical path; use external `swarp work` workers when their pool relieves host quota or matches the piece without stretching the longest chain.
- **Quota**: what each pool has left against what its pieces will take, how soon it resets, since what is left then is lost, and what the user needs of it afterwards. Helpers spend a pool as many times faster as they are many: never one that would run dry before the request ends.
- **Fit**: the language and the kind of work, the size of what must be read, and the tools, network, accounts and files the piece needs and the model's sandbox allows.
- **Record**: what it landed here at first try, and its observed record in `swarp quota`. After a piece you had to send back, the next of that kind goes to another.
- **Overhead**: a helper already running knows the repository, a new one must learn it. One without a piece to its measure is not worth starting.

Quality decides first, then time, then quota: a piece written twice costs more than any model saves. Never use a small model. Before the plan, start the mix that the request calls for; once you know the pieces, keep the hard ones `for:` those able to write them, and start another model when a piece calls for one you lack. Set the effort by the same measure. Say in your report which models wrote what, and why.

**How to start them.** Your host's own subagents start fastest. On Claude Code use the Agent tool: `subagent_type: fork` for a copy of you, or `general-purpose` with the `model` and `effort` you chose; do not fork a host model whose tier is metered or too costly for helper pieces. On another host, use its own subagents. Every other model runs as a headless worker, in the background, single-quoted with no backticks:
`swarp work --model ID [--host claude|agy|codex] [--effort medium|high] [--timeout S] 'Run swarp next NAME in the shell with a timeout of 600000 ms, and do what it prints until it says to end.'`
`--host` is your own host. Set `--timeout` above what the whole request should take. At most two agy workers run at once in a repository. A non-zero exit means the worker failed: plan its piece again.
