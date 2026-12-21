# Stream stem sets to disk: implementation entry point

Read [proposal.md](proposal.md) first. It is binding: every decision in it is made.

Branch: `llm/andrew/strudeland/0191-stream-stems`, off `main`.

The stages run in order, each as one commit, because each uses the API the one before it adds.
After a stage, run only that stage's targeted tests and `cargo fmt --all`. The full gate runs
once at the end.

| Stage | Document | Commit |
|---|---|---|
| 1 | [001-wav-header.md](001-wav-header.md) | `refactor(engine): share the stereo float WAV header writer` |
| 2 | [002-pending-files.md](002-pending-files.md) | `feat(project): pending files and discard for render sets` |
| 3 | [003-file-joiner.md](003-file-joiner.md) | `feat(render): a joiner that writes stem files as chunks finish` |
| 4 | [004-pipeline.md](004-pipeline.md) | `fix(render): stream stem sets to disk and cap workers to the budget` |
| 5 | [005-docs.md](005-docs.md) | `docs(render): stem export memory and failure behavior` |

Rules for every stage:

- New logic ships with tests in the same commit: the happy path, the edge cases and the error
  paths. Extend existing modules and helpers instead of forking parallel ones.
- `strudeland-render`'s `lib.rs` denies `unwrap`, `expect` and indexing outside tests: use `get`
  and `?`. The release profile aborts on panic.
- Commit messages and source code carry no plan or task identifiers, and no plan paths.
- Code that touches the filesystem works on Linux, macOS and Windows. The macOS and Linux code
  uses `rustix` on a held directory handle, and Windows uses the canonical path. CI runs all
  three, and only macOS can be tried locally, so write the Windows paths with care and keep them
  as small as possible.
- The running Strudeland app must not be quit, restarted or replaced. Nothing in this work
  installs a CLI.
- Never loosen a threshold, a pinned test or a golden to absorb a defect. A stem render that
  works today must write the same bytes after this change: the tests compare bytes.
