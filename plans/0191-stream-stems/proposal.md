# 0191 proposal: stream stem sets to disk

## Goal

`strudeland render SONG --stems voice` should export a 3 to 4 minute song with about 20 stems in
one command, and its peak memory should not grow with the song's length. A tnk song,
`imerion-band` (100 bars at 128 BPM, 187.5 s, up to 9 voice, 9 effects and 1 unlabeled stems),
fails today at every `--jobs` value with `stem audio exceeds the 512 MiB buffer limit; select a
shorter range or use fewer workers`. Its 16-bar cut fails at the default `--jobs` too.

Stem contents, `stems.json`, the file names and the directory layout stay as they are, and a
stem render that works today writes the same bytes. The only new text is a warning when the
worker count is capped, and a new refusal message.

## Cause

Stem mode joins the whole window of every channel in memory before writing a file.
`render_planned` (`crates/strudeland-render/src/pipeline_audio.rs`) builds a `join::Joiner` with
`2 * (1 + stems)` channels of `music_frames` each. `render_stems`
(`crates/strudeland-render/src/stems.rs`) then encodes each stereo pair with `wav::write_f32` and
publishes it through the set.

`stems::validate_budget` refuses the render up front when this estimate passes 512 MiB:
`(window frames + largest chunk frames * (workers + 1)) * channels * 4`, plus per-worker scratch
and one encoded WAV. For `imerion-band` the window term alone is about 1.3 GB (40 channels of
8.3 M frames). The in-flight term grows with workers and stems, which is why 16 bars fail at the
default worker count while 8 bars pass.

## Design

### The joiner writes to files in stem mode

The joiner keeps its job: it checks the chunks against the window, computes each chunk's offset,
cuts each rendered buffer to its kept range (`kept_range`, the port of `contentOf`) and refuses a
chunk that was never placed. Only where the frames go changes.

The span, offset, `kept_range` and placed-flag logic moves into a small shared layout type.
`render::render_chunks` becomes generic over a two-method trait (`channels()` and
`place_rendered(index, plan, channels)`) that the existing `Joiner` and a new `FileJoiner`
implement. `Joiner`'s public API, its `finish()` and its tests stay as they are. `lib.rs` denies
`unwrap`, `expect` and indexing, so the new code uses `get` and `?`.

`FileJoiner` takes the stem set's pending files (the mix, then each stem in layout order) and
writes each stereo pair's kept frames, interleaved, at the byte offset its frame offset gives. It
interleaves in fixed blocks of 64 KiB, as `wav::write_f32` does, so its scratch is constant. It
refuses a chunk placed twice and a chunk never placed, and it refuses a plan with a tail: stem
renders never have one (`tail_frames` is set only for presets), and the error says so instead of
writing a wrong file.

Chunks already arrive one at a time on the calling thread, in any order, and each buffer is freed
after placement. The calling thread now also does the writes, so workers wait on the hand-off
during a large write; the cost is acceptable.

Byte identity with today's files: a stem pair is always stereo, so the header is the 44-byte
non-extensible one, the data size `frames * 8` is even (no pad byte), and the RIFF size is
`36 + data`. The header code moves out of `wav::write_f32` into a function of `(frames,
sample_rate)` that returns the same `TooLarge` error, and `write_f32` calls it, so the two cannot
drift. A test writes the same joined window both ways and compares bytes.

### Pending files in the set

`RenderSet` (`crates/strudeland-project/src/project.rs`) publishes a file today by writing a
temporary file in the set directory and renaming it without replacing anything (`openat` with
`EXCL` and `renameat` with `NOREPLACE` on Linux and macOS, `create_new` and `move_noreplace` on
Windows). The new API splits that into steps:

- `RenderSet::create_pending(name, header, data_len)` creates the temporary file, writes the
  header and sets the file's length.
- `PendingFile::write_at(offset, bytes)` writes at an offset.
- `PendingFile::publish(self)` renames it to its name without replacing, with the same identity
  check as `create_file`.
- Dropping a `PendingFile` that was not published unlinks its temporary file.

`PendingFile` holds no open file between writes. A set can have up to 129 pending files
(`MAX_STEMS` is 128, plus the mix), and the default macOS soft limit is 256 open files with the
desktop app already holding dozens. So each write reopens the temporary file by name: `openat`
on the held directory handle then `write_all_at` on Linux and macOS, the canonical path and a
`seek_write` loop on Windows (which can write partially). Reopening per chunk and file is cheap
next to a chunk's render.

For this, `RenderSet` shares its directory handle: `RenderSet(Arc<ScopedDirectory>)`, and each
`PendingFile` owns its temporary name and a clone of the `Arc`.

### Reserving, publishing and discarding the set

Today `render_stems` calls `render_audio_for`, which plans and renders and returns joined
channels, and only then reserves the set. The set has to exist before the first chunk is placed,
so:

- `AudioMode::Stems` carries the `StemTarget`, and `StemTarget::reserve` becomes `pub(crate)`.
- `render_planned` reserves the set after planning, the unsupported check, the stem layout and the
  budget check, creates the pending files, and renders into a `FileJoiner`.
- `PipelineAudio` gains a stem output: the layout, the reserved set and its pending files, in a
  guard that owns them. In stem mode `RenderedAudio.channels` is empty, and its doc says so.
  `characterization.rs` builds `PipelineAudio` as a struct literal and changes with it.
- `render_stems` takes that guard and publishes in today's order: `mix.wav`, the stems in order,
  `Progress::Encoded`, then `stems.json` and `check_current`. The `Written` events now arrive as
  a burst of renames after the render. The CLI and the desktop export accept that.
- `render_stems` splits in two so tests reach it: a half that takes a planned render and a
  `&dyn ChunkRenderer`, and the real entry that plans and passes `EngineChunks`.

The guard discards the set when dropped before publishing starts, and is disarmed at the first
publish, so a failure while publishing keeps today's documented rule: the published files stay
and are reported. Discarding drops the pending files (which unlink their temporary files), then
removes the directory with `remove_dir`, never `remove_dir_all`, and ignores errors (Windows can
keep a directory pending delete for a moment). On Windows the directory handle shares read and
write but not delete, so the handle is dropped before the removal. Every failure between reserve
and the first publish goes through the guard, including `check_directory` failing inside
`StemTarget::reserve` after the directory was created.

`Project::create_render_set` reports whether it created the project's `renders/` folder (it
swallows `AlreadyExists` today). When this render created it and the set is discarded, `renders/`
is removed with `remove_dir` too, which fails harmlessly if another render's set is inside. One
narrow race is accepted: a second render that saw `renders/` exist but has not yet created its
set can fail with `NotFound` if the first removes the folder in between.

### The budget counts the chunks in flight, and caps the workers

`validate_budget` returns `(channels, workers)`. Without the window term the estimate is the
in-flight chunk buffers (`chunk_frames * (workers + 1) * channels * 4`), the per-worker scratch
and one 64 KiB interleave block. The RIFF-size check on the window (`stereo_data_size`) stays and
runs before the set is reserved. Instead of refusing a render whose worker count does not fit,
stem mode lowers the worker count to the largest that fits, never below one. `render_planned`
shadows `workers` with the result before `render_window` and the summary, so `Summary.jobs`
reports the count used, and its doc says so. A warning is pushed onto `summary.warnings` after it
is built (`render::warnings` only takes plan and engine errors): "stem render: workers capped
from N to M to stay within the 512 MiB audio buffer budget". It is printed when the cap lowers a
default count as well as an explicit `--jobs`.

A render whose single chunk does not fit with one worker is still refused. The planner chooses
chunk size, so the old advice to select a shorter range no longer applies. The new message names
the setting that helps: "one chunk of stem audio exceeds the 512 MiB buffer limit; use fewer stem
groups".

The budget stays 512 MiB per render, so three concurrent renders, as tnk's
`tools/prepare_band_song.py` runs them, stay near 1.5 GB of audio buffers.

### The summary

`encode_ms` measured `wav::write_f32` and is now close to zero; the writes count in `render_ms`.
`summary.bytes` is the sum of each file's `44 + data` bytes and the manifest, as before.

## Scope

In:

- The shared layout, the `FileJoiner` and the generic `render_chunks`, and the shared WAV header
  function in `strudeland-engine`'s `wav`.
- `RenderSet` with `Arc`, `create_pending`, `PendingFile`, the discard guard and the
  created-`renders/` flag, on Linux, macOS and Windows.
- `AudioMode::Stems` with the target, `PipelineAudio`'s stem output, `render_planned` and
  `render_stems` as above.
- `validate_budget` without the window term, with the worker cap, the warning and the new refusal
  text.
- Tests, listed in the stage documents. The old tests that pin the budget (`stems.rs`
  `budget_refuses_*`, `pipeline_audio.rs` `stems_pass_the_layout_and_respect_the_budget`, which
  also asserts joined channels) change with it.
- Docs: the render README's budget paragraph, the `stems` and joiner lines in `AGENTS.md`, the
  `join` and `lib` module docs, the `Summary.jobs` and `RenderedAudio.channels` doc comments, and
  the CLI skill: `--jobs` is a ceiling for stem renders, the new warning, and what a killed render
  leaves behind.

Out:

- Mix and preset renders. They level and encode the whole window and keep the in-memory join.
- The 128-stem limit and the 512 MiB constant.
- The engine's own memory while it renders a chunk (synth state, effect caches), which the budget
  has never counted.
- Cleaning up after a kill or a Ctrl-C (see Risks).

## Verification beyond the tests

- The repro on a copy of `imerion-band` (`--stems voice --loudness off`, default jobs and
  `--jobs 1`) finishes, with its peak resident memory measured.
- The stems of that render sum to its `mix.wav` within float rounding.
- An 8-bar stem render of the same song, made today with the installed CLI 0.1.2, is byte
  identical to the same render with the new build.

## Risks

- A render that is killed, or interrupted with Ctrl-C, now leaves the reserved directory and its
  large `.strudeland.tmp-<pid>-<n>` files, where today it leaves nothing, and a retry to the same
  path fails with "already exists". The CLI has no signal handling and the release profile aborts
  on panic, which skips `Drop`. The skill text says to delete the directory and retry. Cleaning up
  after an interrupted render is task #192.
- Disk writes now happen during the render. The temporary files are sized up front, which on APFS
  is sparse, so a full disk shows at write time and fails the render, which is then discarded.
- The set directory exists while the render runs. A second export to the same directory fails at
  once instead of at the end.
- The desktop export holds the set for the whole render, as the CLI does. Its replace policy for
  stem sets (create new) is unchanged.

## Open questions

None. The tnk side agreed to removing a partial set when a render fails and to `--jobs` being a
ceiling for stem renders.
