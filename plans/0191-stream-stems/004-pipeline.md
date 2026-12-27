# Stage 4: stream stem sets in the pipeline and cap workers to the budget

## Goal

A stem render writes its files while it renders, within a budget that counts only chunks in
flight. This is the proposal's "Reserving, publishing and discarding the set", "The budget
counts the chunks in flight, and caps the workers" and "The summary".

## Prerequisites

Stages 1 to 3.

## Implementation

In `crates/strudeland-render/src/lib.rs`, `pipeline_audio.rs`, `stems.rs`, `summary.rs`, and the
callers the compiler finds (`characterization.rs`, `bench.rs`, `export/`, `testing.rs`):

- `StemTarget::reserve` becomes `pub(crate)` and returns the set and whether `renders/` was
  created. `AudioMode::Stems` carries the target.
- `validate_budget(stem_count, frames, chunks, workers)` returns `(channels, workers)`: the
  estimate is the in-flight chunk buffers, the per-worker scratch and one 64 KiB interleave
  block, with no window term. It keeps the 128-stem refusal and the RIFF size check on the
  window. It lowers `workers` to the largest count that fits, never below one, and refuses when
  one worker does not fit with the message "one chunk of stem audio exceeds the 512 MiB buffer
  limit; use fewer stem groups".
- In `render_planned`, in stem mode: after planning, the unsupported check, the layout and the
  budget check, shadow `workers` with the capped count, reserve the set, create the pending files
  (header from stage 1's function, `data_len` from the frame count), render into a `FileJoiner`
  and return a stem output on `PipelineAudio`: the layout and a guard that owns the set, the
  pending files and the created-`renders/` flag. `RenderedAudio.channels` is empty in stem mode,
  and its doc comment says so.
- The guard discards on drop: it drops the pending files, calls `RenderSet::discard`, and removes
  an empty `renders/` when the flag says this render created it. It is disarmed when publishing
  starts. Every `?` between reserving and the first publish, including a failure inside
  `reserve` after the directory exists, goes through it.
- Push the worker-cap warning onto `summary.warnings` after the summary is built: "stem render:
  workers capped from N to M to stay within the 512 MiB audio buffer budget". It appears whether
  the count was the default or from `--jobs`. `Summary.jobs` reports the capped count; update its
  doc.
- Split `stems::render_stems` into a half that takes a `PlannedRender` and a `&dyn
  ChunkRenderer` (so tests inject `Ramp`) and the real entry, which plans and passes
  `EngineChunks`. Publishing keeps today's order and events: `mix.wav`, each stem, `Encoded`,
  then `stems.json` and `check_current`, with `PendingFile::publish`. `summary.bytes` is the sum
  of each file's total size (stage 1's size function) and the manifest. `encode_ms` stays 0.0 or
  close to it.
- Update the old tests that pin the budget and joined channels: `stems.rs`
  `budget_refuses_*` and `pipeline_audio.rs` `stems_pass_the_layout_and_respect_the_budget`.

## Validation

- A stem render through `Ramp` publishes `mix.wav`, `stem-001.wav` and `stems.json` whose bytes
  equal what the current in-memory path writes for the same chunks (compute the expected bytes
  with `Joiner` and `wav::write_f32` in the test).
- A render whose second chunk fails leaves no set directory, no temporary file and, in a
  project without `renders/`, no `renders/` folder.
- A failure while publishing leaves the already published files and reports them, as
  `tests/stems.rs` expects today. Add to the existing moved-directory test that no temporary
  file remains in `moved/`.
- The worker cap: with a tiny budget stub or a large chunk and many stems, `workers` drops, the
  summary reports it and carries the warning; a chunk that cannot fit with one worker is refused
  with the new text, before anything is reserved.
- The CLI's `a_failed_render_leaves_no_renders_folder` still passes, and add a stem version of
  it through the injected renderer.
- Mix and preset renders are unchanged: `cargo test -p strudeland-render` including
  `characterization` and the goldens in `tests/golden/finish.json` pass without a rewrite.
- `cargo test -p strudeland-cli` and `cargo test -p strudeland-app` (the app's export tests).

## Commit message

`fix(render): stream stem sets to disk and cap workers to the budget`
