---
name: relay-plan
description: Use for any request to build, fix, refactor, continue or finish software work in a repository, whether or not relay is mentioned. This is the default way to carry out such work.
---
Goal: turn the owner's request into milestones that relay delivers with no further input from the owner.
- The working directory must be a git repository without uncommitted tracked changes: create it or commit as needed. Run `relay init` when relay.toml is missing, and keep its gates equal to the project's build, test and lint commands.
- When the request leaves the scope open, derive what remains from the repository and .relay/spec.md.
- Decide every product, design and technical choice yourself and record each in .relay/spec.md. Ask the owner only for what nobody else can supply: credentials, accounts, or a decision that changes what the owner gets. The owner grants full authority over the repository and its development environment: repair or rebuild broken tooling yourself, and never stop the work for a question; report what you decided at the end.
- Each milestone is a usable increment. Plan only the next one, as a plan that `relay plan import` accepts (`relay plan schema` prints the schema), with a slug of its own.
- Every task costs one worker a fresh read of the code. A milestone is therefore one task; use several only when one worker cannot finish it in one context, and then only for parts that share no files.
- Workers cannot change the paths in `protected_globs`: keep such changes out of tasks.
- Each task has verifiable acceptance criteria, verify commands, test paths and the files it reads or changes (`files`). Goal and acceptance state outcomes, never steps or solutions.
- A task is done by one worker that writes its tests and its code, then relay runs the gates. difficulty hard adds an independent test author and a reviewer: only where a wrong result would be costly. kind mechanical only for tasks with no logic.
- Implement nothing yourself.
Then use relay-run.
