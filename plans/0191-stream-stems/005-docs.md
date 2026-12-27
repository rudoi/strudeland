# Stage 5: documentation

## Goal

Every document that states the old behavior says the new one.

## Prerequisites

Stages 1 to 4.

## Implementation

- `crates/strudeland-render/README.md`: the budget paragraph (around the 128-stem and 512 MiB
  sentence). Say that stem files are written while the render runs, the budget counts the chunks
  in flight, `--jobs` is a ceiling and the worker warning, and that a failed render removes its
  set.
- `AGENTS.md`: the `stems` and joiner mentions in the render pipeline bullet, and the layout line
  for `join`.
- `crates/strudeland-render/src/join.rs` and `lib.rs` module docs: the joiner is no longer always
  "allocated once" in memory.
- `crates/strudeland-cli/skill/SKILL.md`: the stem section (`--jobs` is a ceiling for stem
  renders and what the warning means, a failed render leaves nothing, and a render that is killed
  leaves the directory and its temporary files, so delete the directory before retrying) and the
  `--jobs` description for stems. A test checks that every flag is mentioned, so keep every flag.
- Read the stem text in `crates/strudeland-cli/src` (`--help`) and the app's export dialog copy
  for any mention of memory or workers, and update it if found.

## Validation

- `cargo test -p strudeland-cli` (the skill and help checks) and `bun run lint` if any TS or
  Svelte copy changed.
- Run `/humanizer` over every prose change.

## Commit message

`docs(render): stem export memory and failure behavior`
