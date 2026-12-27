# strudeland-render

The render pipeline: a song file to finished audio without the app or a browser. It plans the song
with the headless host (`strudeland-host`), renders the chunks with the engine
(`strudeland-engine`), joins them, sets the loudness and encodes WAV, MP3, Ogg Vorbis or Opus.

## Pipeline and modules

`strudeland_render::render(code, &RenderOptions, progress)` runs the whole thing; `render_audio`
stops after the join and `finish` levels and encodes a joined buffer.
Callers pass the project's validated pins in `RenderOptions.instruments`. All chunks, loop
passes and stems share this snapshot. Standalone sources use an empty snapshot.

`RenderOptions.recordings` holds the project's recordings the same way (`recordings`): the planner
gets their WAV headers, and only the recordings a planned job names are read and decoded. A file
that changed between the snapshot and that read fails the render, and so does one that is cut off
or has samples that are not finite numbers. Once the recordings are decoded, before the first chunk
renders, a change on disk no longer matters. What they take decoded is known from the headers, and
more than 512 MiB (`stems::AUDIO_BUDGET_BYTES`) is refused before anything is read. A folder that
cannot be read fails only songs that name a recording. A hap of a recording that the engine refuses
or that breaks off fails the render by name; such a hap of another sound is a warning. The harness
binary takes the folder as `--recordings DIR`, and neither its `--out` nor its `--info` can be the
song or a file of that folder.

1. **Plan** (`plan`): `Host::plan_render` evaluates the song once and plans every chunk's engine
   job (the length request is the song's clip, a section, the first N bars or an explicit window).
   Material the engine cannot play (samples, zzfx, sbd, bytebeat, kabelsalat) is refused here, with
   the list `s=... keys=... first at bar N`, before anything is rendered.
2. **Render** (`render`): the chunk jobs render in parallel on a scoped worker pool, one engine per
   worker (`--jobs`, default `min(cores, 4)`).
3. **Join** (`join`): each chunk's content is cut at the planner's `windowStartFrame` and
   `contentFrames` (its lookback head and overlap tail dropped), the contents are concatenated
   sample-exactly (a port of `assembleWindow`; `render:vectors` checks it), and the joiner checks
   that they add up to the plan's `musicFrames`. It recomputes no frame count. The
   window is allocated up front and each chunk is copied in as it finishes and then freed, so the
   render holds the window and the chunks in flight, not every chunk at once. A stem render joins
   into the set's files instead (`FileJoiner`) and holds only the chunks in flight.
4. **Level** (`level/`): `loudness` (BS.1770-4 integrated loudness, a port of
   `src/lib/render/loudness.ts`), `true_peak` (4x oversampling with the Annex 2 filter),
   `limiter` (a true-peak lookahead limiter, exponential release of 50 ms); `prepare` checks and
   measures the input and works out one static gain to the target, `Prepared::level` applies it
   and limits at a ceiling (the Limited strategy prepares once and levels per pass).
5. **Finish** (`finish`): the one finishing loop. Every file cut (`splice` makes the loop
   splice and its cuts) is leveled, encoded, decoded again and corrected under one of two leveling
   strategies (see [Finishing and the lossy correction loop](#finishing-and-the-lossy-correction-loop)).
   **Encode** (`encode/`): `wav`, `mp3`, `ogg`, `opus`, `verify` (the decoders) and
   `EncodeRequest`, which carries the explicit MP3 flush. `output` resolves the default path and writes atomically; `summary` is what a
   render reports (progress events and the JSON summary); `options` the request and its defaults;
   `bench` the timings behind `strudeland-render bench`.

`strudeland render` (in `strudeland-cli`) is this library behind a command. The
`strudeland-render` binary (`render`, `bench`) is the harness's: `render:check --planner batch`
renders each fixture's main window through it, and it is not a `strudeland` subcommand.

## Defaults

| | |
|---|---|
| Loudness | on: -23 LUFS integrated, -1 dBTP true-peak ceiling (EBU R128; `--lufs`, `--true-peak`; `--loudness off` returns the engine output bit for bit). The harness binary defaults to off |
| `wav` | 24-bit PCM with TPDF dither (`--bit-depth 16|24|32f`; 32-bit float is written undithered) |
| `mp3` | CBR 320 kbps; `--mp3-mode vbr` is V0, `--quality 0..9` picks V`N` |
| `ogg` | Vorbis quality 6 (`--quality -1..10`) |
| `opus` | 160 kbps (`--quality` is kbps, 6 to 510); the audio is resampled from 44.1 to 48 kHz |
| Planning timeout | 120 s in the CLI, none in the library |

Without a preset, the render ends at the requested musical boundary.

## Stem sets

Use `strudeland render song.js --stems orbit|voice|instrument`, or select **Stems** in Export
Audio. The usual standard render ranges apply. The default project directory name includes
the song and range, with a `-stems` suffix. The CLI's `--out` takes a new directory path.
Every file is stereo, 44.1 kHz, 32-bit float WAV. The export applies no mastering or
normalization, so samples can exceed integer full scale.

Use `mix.wav` as a reference. At unity gain the numbered stems reproduce it within
floating-point rounding. Orbit stems include their effects. Voice groups use `.label(...)`
and share an unlabeled group when the label is empty or absent. Instrument groups use the
sound name the Rust engine resolves. Both have a shared-effects stem per orbit. That stem
contains the difference between the processed orbit and its direct signal, so a shared
filter can put negative contributions in it. A bus reader's sound belongs to the reader's
group. The catalog includes lookback events, so a group can have a silent file.

`stems.json` identifies the files and records the window, frame count, and sample rate. The
export creates the new directory first and writes each file under a temporary name
(`.strudeland.tmp-*`) while the chunks render. The window is never held in memory. A failure
before publishing starts removes the directory and, when this render created it, an empty
`renders/` folder. After that, `mix.wav` and the stems are published in order and the manifest
last. If a publish fails, already-published files are reported and remain in the chosen
directory. A render that is killed or interrupted cannot clean up and leaves the directory with
its large temporary files, so delete the directory before you retry. An existing destination
is refused.

A set is limited to 128 stems. The audio buffer budget is 512 MiB and counts the chunks in
flight: one per worker, one for the file writer, each as large as the largest chunk, plus each
worker's scratch space and one interleave block. Decoded recordings, about 21 MB per stereo minute
and twice that when a job plays one backwards, are shared by all workers and come out of the same
budget. `--jobs` is a ceiling for a stem render. When
the budget cannot hold that many workers, the render lowers the count (never below one) and adds
the warning `stem render: workers capped from N to M to stay within the 512 MiB audio buffer
budget`. When one chunk cannot fit with a single worker, the render is refused with `one chunk
of stem audio exceeds the 512 MiB buffer limit; use fewer stem groups`. Fewer stem groups lower
the memory a chunk needs.

## Game audio presets

Use `strudeland render song.js --preset PRESET`. The loop presets use the inclusive
`meta.loop` section range or the section marked `loop: true`. They follow any `meta.meterChanges`
inside the loop and exclude the authored ending. Each loop export includes a first pass through the body
and a repeat region of the same length. The one-shot accepts the usual `--section`, `--length`
or `--loops` options.

| Preset | Output |
| --- | --- |
| `intro-loop` | Always two files. Play `<name>-intro.<ext>` once for any intro and the first pass. Then play `<name>-loop.<ext>`, whose repeat marker starts at frame zero. |
| `tagged-loop` | One file with any intro, the first pass and the marked repeat region. Start at frame zero and loop from the marker through EOF. |
| `folded-loop` | One file that starts at the first bar of the loop with fresh effect state. Start at frame zero to hear the first pass, then loop from the marker through EOF. |
| `one-shot` | One file that includes the requested arrangement and then lets triggered notes and effects decay. Trailing zero frames after the requested arrangement are trimmed. |

Intro effects carry into the first pass for `intro-loop` and `tagged-loop`. The repeat region
uses the loop body alone, with its release and effect decay folded back into it. The last
frames of the first pass blend into the corresponding frames of the repeat to match the boundary
waveform even with long tails. In a split export, the game controls the handoff and the opening
has no loop marker. Use WAV for sample-exact playback. A click already present in the source
or imposed by the player or codec can still be audible. MP3 exports warn because playback can
expose encoder delay and padding.

For example, `strudeland render song.js --preset intro-loop --out music.wav` writes
`music-intro.wav` and `music-loop.wav`. Assets are encoded before either is written. Each
write is atomic. If the second write fails, the CLI reports the completed path and the
failed path so the same command can be retried.

WAV uses an embedded forward `smpl` loop. Ogg Vorbis and Opus use `LOOPSTART` and
`LOOPLENGTH` comments, and MP3 stores those names in ID3. The CLI reports the decoded frame
range, sample rate and Godot `loop_offset` in seconds. Opus loop metadata uses 48 kHz.
In Godot, use the WAV metadata detection option for WAV, or enable Loop and enter the
reported offset for Ogg Vorbis or MP3.
[Godot audio import settings](https://docs.godotengine.org/en/4.5/tutorials/assets_pipeline/importing_audio_samples.html)

The loop presets share one static gain across the opening and repeat, capped for the true peak
at the handoff and repeat wrap as well as within the audio. A lossy overshoot is corrected as
described in [Finishing and the lossy correction loop](#finishing-and-the-lossy-correction-loop).
`--loudness off` bypasses gain and correction.

### Post-roll bound

The planner (`exportDecay` and `exportFilterTailSec` in `src/lib/render/`) bounds the tail a
preset renders after the arrangement. It budgets the release, filter ringing (capped at 30 s,
the engine's biquad tail time), reverb at 1.5 times the roomsize (the IR length), and a delay's
first tap plus its repeats down to −60 dB (one render quantum per repeat, feedback at most 0.98,
delay time at most 1 s).

- **The delay cut is intended.** Echoes below −60 dB are dropped from one-shots and are not
  folded into loops. Going to −90 dB would add about 50 % post-roll to delayed songs. Measured
  against the −60 dB floor, a gain-1 sawtooth through `delay(1)` keeps 2.4 dB of margin at
  feedback 0.98 and 0.99 (time 0.1), 1.5 dB at time 1.5 with feedback 0.9, and 8.3 dB at 0.5
  with 0.5.
- Filter rings are budgeted to about e^−19, below 24-bit resolution.
- **Known difference: the DJ filter.** The planner gives `djf` a flat 0.5 s, and the engine's
  SVF state decays more slowly when its cutoff is low (djf near 0, or just above 0.5). Measured
  with a gain-1 sawtooth (`note(36).s("sawtooth").gain(1)`; before the bound it peaks at
  −11.1 dBFS through djf 0.53/0.55 and at −72.1/−54.1 dBFS through 0.03/0.05), the output after
  the bound peaks at −76.9 dBFS at djf 0.03 and 0.53, staying above −90.3 dBFS for about
  4.57 s, and at −76.3 dBFS at 0.05 and 0.55, for about 0.44 s. At this source level the tail
  needs about 5.1 s and 0.94 s. A sine (`s("sine").note(60).gain(1)`) ends at −90.7 dBFS after
  the bound at all four values. Exports keep the 0.5 s.
  - At djf 0.03 the tail is cut when the 0.5 s allowance ends, still near its peak: about
    5 dB below it for the sawtooth (−72.1 to −76.9 dBFS) and 10 dB for the sine (−81.1 to
    −90.7 dBFS). The leftover scales 1:1 with the source level, so a loud source leaves an
    audible cut of its sub-10 Hz content. The test pins this relative drop instead of an
    absolute floor.
- `tests/decay_bound.rs` pins the bound's constants to the engine's (`strudeland_engine::decay`,
  12 parity cases read back from host one-shot plans, within one frame, the compressor's
  pre-delay included) and renders 44 one-shots, one or more per control family (the filter
  envelopes and built-in LFOs, `FXrelease` and the compressor among them), 5 s past the bound.
  The floors are judged on the raw engine output, before leveling; a one-shot export is later
  leveled to −23 LUFS, which moves the leftover with it.

  | Cases | Floor after the bound | Must sound before it |
  |---|---|---|
  | most families | 1/32768 (−90.3 dBFS) | 10 dB above the floor |
  | delay | −60 dB under the case's peak (margins 2.4 dB at feedback 0.98/0.99, 1.5 dB at time 1.5, 8.3 dB at 0.5/0.5) | above −40 dBFS |
  | djf 0.05, 0.53, 0.55 | −70 dBFS (sawtooth), −84.5 dBFS (sine), about 6 dB above the leftover | 10 dB above the floor |
  | djf 0.03 | at least 4.0 dB (sawtooth) and 9.0 dB (sine) under the case's peak | above −100 dBFS |

  Delay and reverb cases must also ring past the dry voice's own budget (above −60 dB under its
  peak) and plan a longer tail than it. The floors are never loosened to absorb a defect.

## Loudness and true peak

Integrated loudness is BS.1770-4 with the two gates, checked against the TypeScript implementation
within 1e-6 LU and against the EBU Tech 3341 loudness cases. True peak is the ITU-R BS.1770-4
Annex 2 filter (48 taps in four phases of 12). The coefficient table was verified against the ITU
PDF, and the tests check the true-peak cases 15 to 23 of EBU Tech 3341 within its +0.2/-0.4 dB
tolerance, at 44.1 and 48 kHz.

Silence (or less than 400 ms, or below the -70 LUFS gate) has no integrated loudness: no gain is
applied and the render warns.

### Finishing and the lossy correction loop

A lossy encoder can push the decoded true peak above the ceiling. Every render finishes through
one loop (`finish`) with one of two leveling strategies. With loudness on, each encoded file is
decoded again (`symphonia` for MP3 and Vorbis, libopus for Opus) and its true peak measured over
the whole stream. When it is over the ceiling, the strategy corrects by the overshoot plus 0.1 dB
and the input is encoded again:

- **Limited** (plain renders and one-shots): the static gain to the target, then the true-peak
  limiter. The limiter's ceiling is lowered and the gain is unchanged, so the loudness target
  holds. Lowering the gain instead would not help a song the limiter already holds at the ceiling.
- **Repeat-safe static** (loop presets): one static gain shared by the files, capped for the
  handoff and wrap, with no limiter. The worst decoded overshoot lowers the shared gain, and
  every file is re-encoded.

Both strategies correct at most twice; a peak still over the ceiling after two corrections is a
warning, not an error. With loudness off the decoded peak is reported and never corrected. The
summary's `limiterCeilingDbtp` is the ceiling of the final pass; a loop preset reports it as
`null`.

Plain renders end the LAME stream without the gap flush. One-shots and loop files use the gap
flush, so a gapless decoder recovers the whole span. A check of plain-render MP3 tails is pending.

## Encoders

| Format | Crates | Defaults |
|---|---|---|
| `wav` | own 16/24-bit PCM writer (deterministic TPDF dither); the engine's `write_f32` for 32-bit float | 24-bit |
| `mp3` | `mp3lame-encoder` + `mp3lame-sys` (vendored LAME 4.0) | CBR 320 kbps; VBR V0 to V9 |
| `ogg` | `vorbis_rs` (vendored aoTuV libvorbis and libogg) | quality 6 |
| `opus` | `opus` + `opusic-sys` (vendored libopus), `rubato` (44.1 to 48 kHz), `ogg` (hand-written Ogg Opus muxing) | 160 kbps |

## Determinism

Every format is byte-reproducible for the same song, `meta.seed`, options and crate versions: the
engine renders are deterministic, the chunk joiner is sample-exact whatever the worker count, the
WAV dither generators are seeded per channel, and the Ogg and Opus stream serials are fixed. An
encoder crate bump can change the bytes (and so tests that pin them).

`tests/golden/finish.json` pins finished bytes, summaries, warnings and progress for every
finishing path. It is judged on the reference platform (macOS aarch64) and refreshed only after an
encoder crate bump, with `STRUDELAND_WRITE_FINISH_GOLDEN=1 cargo test -p strudeland-render
characterization`. `.prettierignore` keeps prettier off it.

## Building

The C encoders build with the crate: a C compiler for LAME and libvorbis, and `cmake` (3.x or
newer) for libopus. `cargo build -p strudeland-render` works from a clean target once both are
installed (on macOS, `brew install cmake` and the Xcode command line tools). The first build of
`strudeland-host`, which this crate depends on, also downloads a prebuilt V8 (about 40 MB).

The vectors under `tests/vectors/` come from the TypeScript implementations and are written only by
`bun run render:vectors --write`.

## Licences

The crate is AGPL-3.0-or-later. The encoder and decoder libraries it links carry their own
licences, kept verbatim in the crate root (`tests/licence.rs` checks that each is present and
covers a crate in the dependency tree):

| File | Covers |
|---|---|
| `LICENSE-lame` | `mp3lame-encoder`, `mp3lame-sys`, LAME 4.0 (LGPL) |
| `LICENSE-vorbis` | `vorbis_rs`, `aotuv_lancer_vorbis_sys`, `ogg_next_sys` (BSD-3-Clause), aoTuV/Lancer libvorbis, libogg |
| `LICENSE-opus` | `opusic-sys`, libopus (BSD-3-Clause) |
| `LICENSE-opus-rs` | `opus` (MIT or Apache-2.0) |
| `LICENSE-ogg-rs` | `ogg` (BSD-3-Clause) |
| `LICENSE-symphonia` | the `symphonia` crates (MPL-2.0, used unmodified) |
| `LICENSE-rubato` | `rubato`, `realfft`, `audioadapter`, `audioadapter-buffers`, `audioadapter-sample` (MIT or Apache-2.0) |

LAME (LGPL) is statically linked into an AGPL-3.0 binary. The complete corresponding source of the
binary is public and the build instructions above let anyone rebuild and relink it against a
modified LAME, which satisfies the LGPL's relinking requirement; the notices are kept.
