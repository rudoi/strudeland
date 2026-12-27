# 0193 proposal: songs load project recordings by name

## Goal

A song names a recording of its own project, and the same line works in the desktop app, in the
app's Export Audio dialog and in `strudeland render`. A missing recording stops the evaluation
with a message that names it.

`songs/my-song.js` in the user's own project does this today through
`window.__TAURI_INTERNALS__` and an absolute path. It plays in the app, and the CLI stops with
`eval: window is not defined`.

## What the code does today

Both halves of the task are needed.

- The headless host has no way to reach a recording. Its `samples` is a stub that resolves and
  does nothing (`src/host/prebake.ts`), and `getDuration` returns `undefined`.
- The Rust engine has no sample source. `SourceKind` (`crates/strudeland-engine/src/chain.rs`)
  lists oscillators, noise, supersaw, pulse, `one` and `bus`, and `signature_with`
  (`capability.rs`) refuses every other sound. With the loader fixed, the CLI would still refuse
  the song with `s=... first at bar 25`.
- `begin`, `end`, `speed`, `loop`, `loopBegin`, `loopEnd`, `cut`, `nudge` and `unit` are on the
  engine's allowlist as "ignored", because synths ignore them. For a sample they must play or be
  refused.
- The planner takes a voice's length from the hap (`src/lib/render/lookback.ts`). Without `clip`,
  `loop` or `release`, superdough plays a sample for the length of its slice instead. The planner
  has to know the length of the recording, or a chunk that starts in the middle of a take loses it.
- `noise.rs` already ports the part of Blink's `AudioBufferSourceNode` that loops a mono buffer at
  rate 1. The sample source extends that port.

## The name

### Chosen: a `recording:` address in `samples(...)`

```js
samples({ guitar: 'recording:my-guitar' })
const take = s('guitar').slow(16).loop(0).clip(1.05)
```

`recording:` is followed by the stem that `strudeland memo list` prints: the file name in
`recordings/` without `.wav`. The song picks the short sound name.

- It is the Strudel call for loading sounds, and the transpiler already puts `await` in front of
  `samples(...)`, so the take is loaded before the first downbeat.
- The rest of the sampler works unchanged: several takes under one name
  (`{ take: ['recording:a', 'recording:b'] }` with `s('take:1')`), a map by note, `getDuration`,
  `loopAt`, `chop`.
- Stems contain dashes and may contain spaces, which mini-notation splits. The short name avoids
  that.
- The address needs single quotes, like the strings in `meta`: double quotes turn it into a
  pattern. The error for that case says so.

### Not chosen: a `recording('...')` function

```js
const take = recording('my-guitar').slow(16).loop(0).clip(1.05)
```

It is shorter for a single take and needs no sound name. It is also a new word only strudeland
knows, it needs its own preload step because the transpiler awaits only `samples`, and several
takes under one name or a map by note would need more syntax later. It would also make file
names into sound names, and the sampler rewrites capitals and spaces in those. It could be added
on top of the chosen form at any time.

## Scope

In:

- `recording:` in `samples(...)`, in the app (live on superdough), the Export Audio dialog, the
  CLI, mixes, stems and all loop presets.
- In the Rust engine, for sounds that come from recordings: one-shot and loop (`loop`,
  `loopBegin`, `loopEnd`), `begin`, `end`, `speed` (negative plays backwards), `unit('c')` (which
  `loopAt` uses), `note`/`n`, `nudge`, `clip`/`legato`, the amp envelope with the sampler's own
  defaults, vibrato and pitch envelope, and everything after the source that the engine already
  has: gain, pan, filters, effects, delay, room, orbits, buses, ducking.
- Mono and stereo WAV, 16 and 24-bit integer and 32-bit float, at any sample rate. More than two
  channels is refused with a message.

Out, staying in #18, whose description lists them: sample banks from the net or by URL,
soundfonts, sample impulse responses (`ir`), `stretch`, wavetables (`wt_`), and `cut` groups. The
engine refuses these by name. `cut` on a recording is refused too, instead of being ignored.

Out, as follow-up #194: songs with `meta.engine: 'rust'` playing recordings live. That needs a
new command to hand audio to the engine thread. Until then the app reports the sound as skipped,
as it does today. There is no fallback, so such a song needs `meta.engine: 'superdough'` to hear
its recordings. The real song uses the default engine, which is superdough.

Out: starting a voice memo at its bar 1 from the memo's timing file. `begin` can do it by hand.

## Design

### Snapshot from the project crate

`strudeland-project` gets a recording snapshot: the project root and, per valid stem in
`recordings/`, either the header (frames, sample rate, channels, size, modification time) or the
reason it cannot be read. It reads no audio. The CLI finds the project with `Project::find(song)`,
as it does for instruments; the app uses the open project. The plan request carries the headers
without the root, size and time. The field is absent when the song is in no project and empty when
the project has no recordings, because the two have different messages.

Everything is keyed by stem and resolved against the project of that render, so moving the project
changes nothing, and two projects with the same stem cannot see each other's file.

### Evaluation

A pure module, `src/lib/strudel/recordings.ts`, reads the map given to `samples`, separates
`recording:` addresses from ordinary URLs, checks them against what the project has and produces
the messages. The app, the render page and the host wrap `samples` and `getDuration` with it, so
they refuse the same songs with the same words. Ordinary URLs go to the original function. One
sound cannot mix the two, and a recording cannot take the name of a built-in sound.

- Host and render page: the wrapper answers from the snapshot in the request.
- App: the wrapper asks for `recording_list` and `recording_read` inside `samples()`, decodes and
  waits. Declared sounds are registered only when the evaluate succeeds, just before the new
  pattern is set. A failed evaluate therefore leaves the playing song's sounds alone. Recording
  sounds that the new code does not declare are dropped, so a song that works in the app also
  works in the CLI. The cache key is project root, stem, size and modification time.

Messages, as evaluation errors:

(`x` is the stem, `name` stands for the song's own sound name.)

- `recording 'x' not found: this project has no recordings/x.wav`
- `recording 'x' cannot be read: <reason>`
- `recording 'x': this song is not in a project, so it has no recordings folder`
- `recording: use single quotes, samples({ name: 'recording:x' })`
- `recording: name the sound, samples({ name: 'recording:x' })`, for `samples('recording:x')`
- `recording: 'sine' is a built-in sound, choose another name`
- `recording: 'name' mixes recordings and URLs, use two names`

### Job

The engine job gets an optional `samples` field, name to stems (a list, or a map by note), with
only the names that job plays, sorted. The schema number stays 2 and jobs without recordings keep
their exact bytes, so the committed references change only in their provenance hash. Jobs carry no
audio and no paths.

### Length and position of a take

The hap's `duration` in the job stays the hap's. Superdough's sampler shortens or lengthens only
its own envelope and stop time; filter envelopes, modulators and effects keep following the hap.

The planner's `RenderEvent.durSec`, which only lookback, export decay and chunk choice read,
becomes the slice length when `clip`, `loop` and `release` are all absent. With entries in `FX` it
is the longer of slice and hap, because those effects live until the hap ends.

In a song with a constant meter, each chunk rounds its own origin, so the same take can start up to
1.78 frames apart in two chunks at 7/8 and 148 BPM (simulated over 120 bars). The planner places
recordings, and only recordings, on the first frame at or after their time counted from the start
of the song. The simulation then gives a difference of 0 for five tempo and meter pairs and no
start before frame 0. Rounding to the nearest frame can put a start at -1. The offline superdough
render uses the same placement, so its seams are judged on the same terms.

### Engine

- A decoder turns WAV bytes into planar `f32` at 44.1 kHz with Chromium's scaling and its 32-tap
  sinc resampler, so the result matches `decodeAudioData`. [chromium-notes.md](chromium-notes.md)
  has the rules to port. The files get the Chromium licence header that `tests/licence.rs` checks.
- A buffer source ports the rest of `RenderFromBuffer`: any rate, detune, loop points, start
  offset, end of buffer, one or two channels. The noise source moves onto it, and its committed
  vectors must not change.
- `SourceKind::Sample` with the sampler's rules from `sampler.mjs`: linear envelope with defaults
  0.001, 0.001, 1, 0.01, no 0.3 synth gain, its own hold end from the slice when none of `clip`,
  `loop` and `release` is set, and note 36 as the original pitch.
- `render` takes the decoded recordings beside the job. Workers share one copy.

The render crate loads only the stems the jobs name, once per export, after planning and before a
stem set is reserved. If the size or time of a file changed since the snapshot the render stops
with a message and writes nothing. Instrument stems group by the song's short sound name.

### Harness

The render page and `render:check` get a recordings directory for the corpus; the engine binary
gets `--recordings DIR`. `render:check --engine rust` can then compare the engine with superdough
on the same generated WAVs, and `host:parity` compares the plans.

## Checks

Generated by `scripts/render/make-samples.ts`, never the guitar take: a stereo 44.1 kHz float WAV,
a mono 48 kHz 16-bit WAV, a stereo 24-bit WAV and a 6 s mono take for the seams.

- Micro cases against Chromium, at the usual -140 dB threshold: plain playback, `speed`, reverse,
  `begin`/`end`, loop points, pitch, vibrato, stereo through `pan`, 48 kHz input. If a case cannot
  reach it I stop and report the cause; no threshold is loosened.
- Two corpus fixtures, one with one-shots and one with a long take across a chunk seam, through
  the seam, twin and mix gates on superdough and on the engine in all three planner modes.
- Rust tests in temporary projects: the export contains the recording, still does after the
  project moved, a missing file writes nothing, two projects with the same stem each play their
  own.
- App tests with fakes: preload before start, an edited take, a project switch, every message.
- The real song: the project copied to `target/` in this worktree and the copy migrated. One pass
  of 112 bars plus decay, compared with `renders/my-song-full.wav` after matching the
  level: guitar present at bars 25, 73 and 89, the short release between the last two entries, no
  retrigger in the outro. Then an `intro-loop` export with a check of the loop seam. Nothing under
  the user's own projects is written.

## Stages

1. [001-planner.md](001-planner.md): project snapshot, the `recording:` module, host and render
   page, lengths, frame placement, job field, test recordings.
2. [002-engine.md](002-engine.md): decoder, buffer source, sample voices, refusals, micro cases,
   then the seam measurement.
3. [003-export.md](003-export.md): render crate, CLI and Export Audio.
4. [004-app.md](004-app.md): live playback in the app.
5. [005-harness.md](005-harness.md): corpus fixtures, goldens, the check on the copied song.
6. [006-docs.md](006-docs.md): docs and the note on #18.

This touches well over 20 files. Fracture is skipped, since the six stage files split it the same
way.

## Risks

- Seams inside a long take. The placement above removes the known cause on paper. Stage 2 measures
  it on audio before anything is built on top, and the long-take fixture keeps checking it.
- The live app decodes at the audio device's rate, often 48 kHz, and exports run at 44.1 kHz. The
  engine is compared with superdough offline at 44.1 kHz.
- Export time grows with long takes, because every chunk renders at least one take's length of
  history. For this song that is about 23 s of take plus the room.
- The planner edits make every engine reference stale, so `engine:refs --write` rewrites them all.
  The audio hashes in the diff must stay the same.
- Superdough never frees a decoded buffer, so each edited version of a take stays in the app's
  memory until a reload: about 9 MB for 24 s of stereo.

## Decisions

- Approved by the orchestrator: the scope, the engine part, the six stages, live playback on
  `meta.engine: 'rust'` as #194, and `cut` staying in #18.
- The name is `samples({ name: 'recording:stem' })`, settled in refine: it already preloads and
  takes lists and note maps, and refine found no reason against it.
