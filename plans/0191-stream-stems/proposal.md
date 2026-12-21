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
cuts each rendered buffer to its kept range (`kept_range`, the port of `contentOf`), copies the
planned tail of the last chunk, and refuses a chunk placed twice or never. Only where the frames
go changes. The joiner gets two stores behind one placement path:

- in memory, as today, for mix renders and presets;
- a set of stereo WAV files for stem mode, one per pair (the mix, then each stem in layout order).

Chunks already arrive one at a time on the calling thread in `render::render_chunks`, in any
order, and each buffer is freed after placement. The file store writes each pair's kept frames,
interleaved, at the byte offset the frame offset gives. Each file's header is written first, from
the planned frame count, so the finished file is byte for byte what `wav::write_f32` writes today.
The header code moves into a function `write_f32` shares, so the two cannot drift.

Reverb and delay tails across a chunk boundary need nothing here. Each chunk renders its own
lookback, and the joiner concatenates kept ranges without overlap. Stems and mix come from the
same placements as today, so the stems still sum to `mix.wav`.

### Files in the set are written under temporary names

`RenderSet` (`crates/strudeland-project/src/project.rs`) publishes a file today by writing a
temporary file in the set directory and renaming it without replacing anything (`openat` with
`EXCL` and `renameat` with `NOREPLACE` on Linux and macOS, `create_new` and `move_noreplace` on
Windows). The streaming file splits that into two steps: create the temporary file, write and
seek into it for the length of the render, then publish it with the same no-replace rename. A
pending file that is dropped without being published removes its temporary file.

Publishing order and progress events stay as they are: `mix.wav`, the stems in order,
`Progress::Encoded`, then `stems.json`. So the CLI's output and the desktop export dialog see the
same sequence.

### The set is reserved after planning, and removed if the render fails

Today the set directory is reserved after rendering. It now has to exist before the first chunk
is placed, so it is reserved after planning, the unsupported check, the stem layout and the
budget check, just before the workers start.

If rendering fails after that point, the set is discarded: the pending temporary files are
removed and the directory is removed. If this render created the project's `renders/` folder and
it is still empty, it is removed too. The visible result of a failed render is unchanged: nothing
is left behind. A failure while publishing keeps today's documented rule: the files already
published stay, are reported, and the user retries with a new directory.

### The budget counts the chunks in flight, and caps the workers

Without the window term the estimate is the in-flight chunk buffers, the per-worker scratch and
one pair's interleave buffer. Instead of refusing a render whose worker count does not fit,
stem mode lowers the worker count to the largest that fits, so `--jobs` and the default become a
ceiling for stem renders. The summary's `jobs` reports the count used, and a warning says the
workers were capped to stay within the budget. A render whose single chunk does not fit with one
worker is still refused, with a message that names the cause.

The budget stays 512 MiB per render, so three concurrent renders, as tnk's
`tools/prepare_band_song.py` runs them, stay near 1.5 GB of audio buffers.

## Scope

In:

- The file store for the joiner, and the shared WAV header writer in `strudeland-engine`'s `wav`.
- The pending file and set discard in `strudeland-project`'s `RenderSet`, on Linux, macOS and
  Windows.
- `render_planned` and `render_stems` reserving the set before rendering and publishing it after.
- `validate_budget` without the window term, with the worker cap, the warning and the new refusal
  text.
- Tests: the file store against `write_f32` over the in-memory join, with chunks in several
  orders and a tail; a stem render through a fake chunk renderer, byte-compared with today's path;
  a failed render leaving no set and no new `renders/`; the pending file's publish, refusal of an
  existing name and cleanup on drop; the worker cap and the refusal.
- Docs: the render README's budget paragraph, the stems lines in `AGENTS.md`, and the CLI skill
  only if its text about failures or limits changes.

Out:

- Mix and preset renders. They level and encode the whole window and keep the in-memory join.
- The 128-stem limit and the 512 MiB constant.
- The engine's own memory while it renders a chunk (synth state, effect caches), which the budget
  has never counted.

## Verification beyond the tests

- The repro on a copy of `imerion-band` (`--stems voice --loudness off`, default jobs and
  `--jobs 1`) finishes, with its peak resident memory measured.
- The stems of that render sum to its `mix.wav` within float rounding.
- An 8-bar stem render of the same song, made today with the installed CLI 0.1.2, is byte
  identical to the same render with the new build.

## Risks

- Disk writes now happen during the render. A full disk fails the render, which is then
  discarded. Before, it failed while publishing.
- The set directory exists while the render runs. A second export to the same directory fails at
  once instead of at the end.
- The desktop export holds the set for the whole render, as the CLI does. Its replace policy for
  stem sets (create new) is unchanged.

## Open questions

None. The tnk side agreed to removing a partial set when a render fails and to `--jobs` being a
ceiling for stem renders.
