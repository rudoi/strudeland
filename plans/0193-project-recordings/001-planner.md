# 1. Planner, host and render page

## Goal

A song with `samples({ take: 'recording:stem' })` plans to the same job in the host and on the
render page, and superdough renders it offline. The Rust engine still refuses the sound.

## Implementation

1. `crates/strudeland-project/src/recordings.rs`: `Project::recording_snapshot()` returns
   `RecordingSnapshot { root, entries: BTreeMap<String, Result<RecordingHeader, String>> }`.
   `RecordingHeader` has frames, sample_rate, channels, size and modified time. Use the listing
   rules of `recordings()`. `read_wav_header` does not check the format tag, so the snapshot
   checks it: 16 or 24-bit integer or 32-bit float PCM, plain or extensible, one or two channels.
   Anything else is an `Err` with the reason in words.
2. `src/lib/strudel/recordings.ts`, with no Strudel, DOM or Tauri import:
   - `RecordingInfo = { frames, sampleRate, channels } | { error }` and
     `RecordingInfos = Record<string, RecordingInfo>`.
   - `parseSampleMap(map, infos | null)` returns the recording banks, the remaining map for the
     original `samples`, or throws one of the proposal's messages. A bank is a list of stems or a
     map from note to stems. Names are lowercased and whitespace becomes `_`, as `registerSound`
     does. A pattern where a string is expected gives the single-quotes message. The string form
     `samples('recording:x')` is refused with a message that shows the map form.
   - The built-in names a recording cannot take: the engine's `SourceKind::NAMES`, a leading
     `wt_`, and `-`, `~`, `_`. A test compares the list with the engine's `controls --json` data
     or its committed copy.
   - `decodedFrames(frames, sampleRate)`: `Math.trunc(frames / (sampleRate / 44100))`, and
     `frames` unchanged at 44100.
   - `resolveSample(value, bank)`: the stem, index and transpose of `getCommonSampleInfo`
     (`superdough/util.mjs`), written again because the host bundle may not import superdough. A
     test runs both over the same values: `n` wrap, `note`, `freq`, note maps, `bank` prefix.
   - `sliceSeconds(value, bank, infos)`: rate `|speed| * 2 ** (transpose / 12)`, times the buffer
     duration for `unit: 'c'`, rounded with `Math.fround`, then `(end - begin) * duration / rate`.
     0 for `speed` 0 and for a negative slice. Confirm the order against `getSampleBuffer`.
3. Request: optional `recordings: RecordingInfos` beside `instruments` in `RenderPlanRequest` (TS
   and `crates/strudeland-host/src/request.rs`), in `RenderPlanInput`, in the single-chunk request
   and in `StartArgs`. Absent means no project.
4. Scope: a factory `recordingScope(source, original)` gives the wrapped `samples`, `getDuration`
   and `getDur`. In the host it goes after the stubs in `evalScope`, not into `shims` (a test in
   `tests/host-scope.test.ts` derives the stub list from them). On the render page it goes after
   `webaudio`. `src/lib/strudel/prebake.ts` takes the source as an argument and imports no
   recording API.
5. Job: `samples` in `engine-job.ts` (`JOB_FIELDS`, not required, shape validated) and in `job.rs`
   (`#[serde(default)]`, the same validation). Only names the job's haps play, in sorted order.
6. `schedule.ts` `toEvent`: `durSec` as the proposal says, also through `exportTimingEvent`.
7. Placement, in `timing.ts` or `plan.ts`, for haps whose sound is a recording:
   - constant meter: `(ceil(onset * F - 1e-6) - (round(fromBar * F) - windowStartFrame)) / sr`
     with `F = sr / cps`
   - mixed meter: `(ceil(phaseSec * sr - 1e-6) - frameAt(c0)) / sr`
   `planEngineJob` and `offline.ts` call the same function. `phaseSec`, `cycle` and `duration` do
   not change. A property test over tempos, meters, chunk starts and lookbacks checks that the
   absolute frame is the same in every chunk, that no start is negative, and that
   `ceil(t * sr)` in Blink's rounding gives that frame back.
8. Test recordings from `scripts/render/make-samples.ts` in `tests/render/corpus/recordings/`:
   `stereo-float` (1 s, 44.1 kHz, 32-bit float), `mono-48k` (1 s, 16-bit), `stereo-24` (0.5 s) and
   `long-take` (6 s, mono, 16-bit, with steady high partials so a small time shift shows). A test
   compares the committed bytes. `chromium.ts` serves them under `/recordings/`.

## Validation

- Tests for every message, for the snapshot (bad format, three channels, symlink, no folder) and
  for each function above.
- `bun run host:build`, then `bun run engine:refs --write`: only provenance hashes may change.
- `bun run host:parity` and `bun run host:parity --batch` pass, and a recording song in a bun test
  gives byte-equal job text on both sides.

## Commits

- `feat(project): snapshot a project's recordings`
- `feat(render): plan songs that name project recordings`
