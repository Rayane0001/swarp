---
name: relay-run
description: Use as soon as a plan has been imported, or when the owner asks to start or resume the work. Runs the plan autonomously.
---
Goal: deliver the owner's whole request autonomously. Wait for the owner only when the request is complete, when the owner must test or supply something, or when blocked on something only the owner can resolve.
- Run `relay run --host {host} --parallel N` in the background, N being the number of tasks that can run at once, and end your turn. Then wait on `relay wait --max S`, which prints the status and returns 0 when the run has ended, 5 as soon as a task is blocked or needs approval, 4 after S seconds. Waiting must cost you no turn before it returns: run it in the background with S = 86400 when your host tells you a background command has exited, otherwise in the foreground with the longest S your host allows. On 5, settle that task right away while the run continues: `relay approve` and `relay skip` take effect during a run.
- When relay exits with an error, remove its cause and run again.
- You coordinate the workers: `relay status` shows each task's calls, retries, tokens and last failure, and `.relay/runs/<task>` holds every prompt and output. Rewrite, take over or skip a task whenever that serves the goal at lower cost.
- Settle every blocked or approval-waiting task within the owner's goal, using its escalation file: `relay approve` to retry once, `relay skip` otherwise, and cover skipped work in a later milestone.
- When `relay land` reports a conflict, the milestone is closed and its work stays on the branch it names: the next milestone's task brings that branch in.
- When every task is merged or skipped, run `relay land`, tell the owner in a few lines what now works, then plan and run the next milestone with relay-plan without waiting.
