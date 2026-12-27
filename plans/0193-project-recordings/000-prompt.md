# Project recordings in songs and exports

Read [proposal.md](proposal.md) and, for stage 2, [chromium-notes.md](chromium-notes.md). Branch:
`llm/andrew/strudeland/0193-project-recordings`. The stages run in order; each builds on the last.

1. [001-planner.md](001-planner.md)
2. [002-engine.md](002-engine.md)
3. [003-export.md](003-export.md)
4. [004-app.md](004-app.md)
5. [005-harness.md](005-harness.md)
6. [006-docs.md](006-docs.md)

## Rules for every stage

- Tests come with the code. Run targeted tests while working and the full gate once, at the end of
  the stage: `bun test`, `bun run check`, `bun run lint`, `cargo fmt --all --check`, and through
  the machine's shared cargo lock, clippy and `cargo test --workspace`.
  Log output and exit codes to a file and read the log; do not run tests again to see a result.
- Workspace-wide and release cargo runs go through `heavy_cargo.sh`. A single crate in debug may
  run directly, with at most 3 processes.
- Nothing under the user's own projects is written. The running strudeland app is not started,
  stopped or steered, and no CLI or app is installed.
- No threshold, pin or tolerance is loosened. A case that misses one stops the stage with a report.
- The guitar take never enters the repository.
- Existing jobs, goldens and audio hashes stay byte-identical unless the stage says otherwise.
- Commits are plain Conventional Commits without task numbers, stage numbers or plan paths.
- After stage 6: rebase, the full gate, `/simplify`, `/code-review high`, the docs gate, push and
  a PR. Then stop. An independent review follows, and the orchestrator merges or not.
- Before waiting for anyone, commit, then write a valid `STOP.json` in this folder (never
  committed) and send the orchestrator a message with `tell.sh`. Review pages stay local.
- Prose, comments and messages use plain words and no dashes as connectors.
