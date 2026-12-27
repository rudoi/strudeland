# 3. CLI and Export Audio

## Goal

`strudeland render` and the Export Audio dialog render songs with recordings: mixes, stems and all
loop presets.

## Implementation

1. `RenderOptions` gets `recordings: Option<RecordingSnapshot>`. `plan.rs` turns it into the
   request field. It follows the instrument snapshot: `strudeland-cli/src/run.rs` (from
   `Project::find`, `None` outside a project), `src-tauri/src/export_audio.rs` (the open project),
   `Prepared::run`, `options.rs`, `plan.rs`, `RenderPlanRequest`, `src/host/main.ts`. Other
   constructors pass `None`: both `bench.rs`, `src-tauri/src/instruments.rs`, the tests.
2. `pipeline_audio.rs`: after `take_jobs` and before the stem set is reserved, collect the stems
   the jobs name, check size and time against the snapshot, read with `read_recording_bytes`,
   decode once into a `SampleBank`. `ChunkRenderer::render` gets the bank; the loop preset's repeat
   pass shares it. Messages: `recording 'x' changed while rendering, render again` and
   `recording 'x' cannot be read: <reason>`.
3. The `strudeland-render` harness binary gets `--recordings DIR`, because its songs are not in a
   project. `strudeland-host`'s `query` and `plan-render` use only what the request holds.

## Tests

In temporary projects with generated WAVs: the export contains the recording; it still does after
the project folder moved; a missing file fails with the message and writes no file and no stem set;
a changed file does the same; two projects with the same stem each play their own; a song outside a
project gets its message; `take:0` and `take:1` share one instrument stem; an `intro-loop` export
sums cleanly at the seam. CLI exit codes stay 1 for a failed render.

## Commit

`feat(render): export songs that use project recordings`
