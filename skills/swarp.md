---
name: swarp
description: Use only when the user asks to use swarp - one coding request cut into pieces that several agents write at once, with coding agents of other subscriptions when asked. Never use it otherwise.
---
Goal: deliver the user's whole request in the least time, with the best code quality, which means the fewest lines that stay correct and readable, and then for the least quota. Time comes before quota; quality is never traded for either.

You are the coordinator: you decide, cut, judge and commit. Helpers write. Your context is the most expensive one and the only one that sees the whole, so keep it for that: every turn of yours re-reads it all. Put all independent calls in one message, let only failures and last lines of output reach you, and never do a helper's work. You have full authority over the repository and its development environment: never stop for a question, ask the user only for credentials or accounts nobody else can supply.

If one agent would write the request in under about 150 lines, or its parts cannot be written at the same time, no helper pays for itself: do it alone and ignore the rest.

1. **Open.** `swarp start`, in your first message, with your first reads: among them, which checks and builds the request and the repository demand before it is done.
2. **Helpers, before the plan.** In your second message start four, in the background, named h1 to h4, each with this prompt alone: "Run `swarp next h1` in the shell with a timeout of 600000 ms, and do what it prints until it says to end." They receive the user's messages word for word and their working rules from it, and learn the repository while you plan. On Claude Code use the Agent tool, `subagent_type: fork`; when you are Fable, `general-purpose` with `model: opus` and `effort: high` instead, since Fable never runs a helper. On another host use its own subagents, all alike. In the same message start every one of those builds and suites once in the background, the slowest first, on the untouched tree, while nothing else needs the machine: its last run then redoes only what changed.
3. **Plan, in waves.** Helpers stand idle until each has a piece: read only what tells you where to cut, and pipe a first wave to `swarp plan` at once, one piece per helper that waits on nothing, its header alone where the request already says the rest. Then decide the remainder and add it in later calls while those are written, each plan alone in its command so that nothing else can make you write it twice. Settle only what crosses pieces; a helper designs the inside of its piece as well as you would. Rules come before the pieces that need them: every decision that crosses pieces, once, with the exact signatures, formats and wording they share. Then the pieces:
   ```
   PIECE name
   files: every path it may touch, new ones included, separated by spaces
   waits: the pieces its check needs landed
   lines: planned lines
   check: one shell command that proves it alone; only a failure shows its last lines
   What it does, what it builds on, and what neither the request nor the repository says.
   ```
   - Every sentence of the request belongs to a piece. Helpers have the request and the repository: never repeat either.
   - A piece is one behaviour with its test, 50 to 200 lines, and keeps together the code that changes together. Fix the interface between two pieces in the rules, and both are written at once: a piece starts as soon as the pieces it waits on are being written, and lands after them.
   - Two pieces that name one file are never written at once. Give a file that many need to one of them, or to a small first piece that opens the place for the others.
   - Each whole suite and build of step 1, each real use of the result and the documents are pieces of their own, planned with the rest and never at the end. Each waits only on what it covers, so split a suite along that; the helper that sees a failure fixes it. All but the documents name no file. A check that runs beside others takes its port and folders from `$SWARP_SLOT`, a number from 1 up, different for each agent.
   - The request lasts at least the longest chain that `swarp plan` prints: keep it close to the total divided by the helpers.
4. **Judge.** `swarp landed`, with a timeout of 600000 ms, waits for pieces to land and prints their notes and diffs. Read each line as its author, against the request and the repository: wrong, missing, written twice, needless. Fix it yourself when it takes a few lines in a file nobody holds; otherwise pipe a new piece to `swarp plan`, as you do for what a note asks elsewhere and for what the user adds meanwhile. A piece planned again under its name returns to the queue, which also frees the piece of a helper that died; start another helper in its place. Repeat until every piece has landed.
5. **Finish.** `swarp close` lets the helpers end. Run again only the checks that your last fixes touch, look at what changed in no piece, commit in the units the request or the repository asks for, and report in a few lines: what now works, what you decided, what was not verified. Stop every background command first.

`swarp quota` shows what every pool has left. Helpers spend your host's short window as many times faster as they are many: start none that it cannot carry to its end.

`swarp work --model ID [--host claude|agy|codex] [--effort medium|high] [--timeout S] PROMPT` runs a headless worker on a model that `swarp quota` lists; `--host` is your own host, whose pool is spent last. Use it when the user asks for another provider's agents, when your host has no subagents, or when your own windows are short, at most two at once and never on a pool close to empty. It takes the same prompt as a helper; run it in the background with `--timeout` above what the whole request should take. A non-zero exit means it failed.
