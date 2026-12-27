# 2. The engine plays recordings

## Goal

`strudeland-engine render --job J --recordings DIR` plays recordings as Chromium does, and a long
take has no seam. Stages 3 to 5 do not start until the seam measurement passes.

## Implementation

0. Planner fix first: a recording that follows its hap (`clip`, `loop` or `release` set) counts in
   `RenderEvent.durSec` for `Number(hap.duration)`, which includes `clip` and `duration`, in plain
   renders as in preset exports. Today `eventSources` passes only the written length, so a take
   with `clip(4)` would lose its end at a seam. Synths keep the written length here, so no existing
   plan changes; their case is a task of its own. The references go stale with this edit and are
   regenerated once, at the end of this stage.
1. `src/resample.rs`, port of `media/base/sinc_resampler.cc` with the block structure, the types
   and the NEON lane order in the notes. `src/sample.rs`: WAV parsing and Chromium's scaling,
   `SampleBuffer { channels: Vec<Arc<[f32]>>, frames }` and `SampleBank` from stem to buffer. Both
   carry the Chromium licence header.
2. `src/buffer_source.rs`: the full `RenderFromBuffer` port with rate and detune as k-rate params,
   loop points, offset, stop, reverse by a reversed copy as `reverseBuffer` does, and one or two
   channels. `NoiseSource` becomes a thin use of it. Its vectors and all references stay as they
   are.
3. `SourceKind::Sample`. `SourceKind::of` gets the job's sample names; its callers are
   `capability.rs` (`signature_with`), `voice.rs` (`Voice::build`) and `modulate.rs`. The node plan
   has no `SynthGain`, no FM and no `pw_lfo`, and has `vib` when set. `render_core` holds the bank.
   `live.rs` passes no names, so live playback keeps skipping recordings with its warning.
4. Voice rules: ADSR from `[0.001, 0.001, 1, 0.01]`, linear; the source starts at `t + nudge` and
   everything else at `t`; the source's own hold end is `t + slice` when `clip`, `loop` and
   `release` are all null, else the hap's end. `params.duration` stays the hap's for filters,
   modulators, `FX` and `FXrelease`. `speed` 0 plays nothing. `loop` follows JS truthiness, so
   `loop(0)` does not loop but does switch the hold end to the hap. `legato` is
   Strudel's other name for `clip` and arrives as `clip`; a planner test holds that.
5. Refusals for sample sounds only, by key name: `cut`, `stretch` (already refused) and the
   modulator targets that noise also refuses. `begin`, `end`, `speed`, `unit`, `loop`,
   `loopBegin`, `loopEnd` and `nudge` stay ignored for synths. `controls.md` and its class test
   describe both cases.
6. `render` and `render_with_stems` take a `&SampleBank`. A stem missing from the bank is a job
   error. The binary gets `--recordings DIR`; `signatures` needs only the job.

## Micro cases

In `tests/render/engine-micro/`, at the usual threshold of -140 dB: `sample-plain`,
`sample-stereo-pan`, `sample-speed`, `sample-reverse`, `sample-begin-end`, `sample-loop-points`,
`sample-loop-false-clip`, `sample-note-map`, `sample-vib`, `sample-penv`, `sample-unit-c`,
`sample-nudge`, `sample-48k`, `sample-16bit`, `sample-24bit`, `sample-float`, `sample-filter-env` (slice shorter than the hap),
`sample-sends` (gain, delay and room on an own orbit), `sample-duck` and `sample-bus`.
The decoder is also compared with Chromium's decoded buffer directly, so a miss in `sample-48k`
points at the resampler or the source.

## Seam measurement

One song at 7/8 and 148 BPM with `long-take` crossing a chunk seam and starting off the bar grid:
render it whole and in chunks, on superdough and on the engine, and compare the audio on both
sides of each seam. Run it again with the placement of stage 1 switched off, to show that the
measurement can see the fault. Write both results to `seam-measurement.md` in this folder and tell
the orchestrator. If the seam gate's limits are missed with the placement on, stop and find the
cause.

## Validation

Micro cases and references pass, noise vectors are unchanged, `never_panics.rs` covers sample
jobs, `live_equals_offline.rs` still passes, and `tests/licence.rs` knows the new files.

## Commits

- `feat(engine): decode and resample WAV recordings`
- `refactor(engine): share one buffer source`
- `feat(engine): play recordings`
