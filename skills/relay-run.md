---
name: relay-run
description: Use as soon as a plan has been imported, or when the owner asks to start or resume the work. Runs the plan autonomously.
---
Goal: deliver the owner's whole request autonomously. Wait for the owner only when the request is complete, when the owner must test or supply something, or when blocked on something only the owner can resolve.
- Run `relay run --host {host} --parallel N` in the background, N being the number of tasks that can run at once, and end your turn. If your host does not resume you when that command exits, call `relay wait` in the foreground until it exits 0. Then run `relay status`.
- Never read worker output, diffs or .relay/runs.
- When relay exits with an error, remove its cause and run again.
- Settle every task left blocked or waiting for approval, within the owner's goal, using its escalation file: `relay approve` to accept a dependency change or retry once, `relay skip` otherwise, and cover skipped work in a later milestone.
- When every task is merged or skipped, run `relay land`, tell the owner in a few lines what now works, then plan and run the next milestone with relay-plan without waiting.
