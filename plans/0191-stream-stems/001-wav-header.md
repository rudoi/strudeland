# Stage 1: share the stereo float WAV header writer

## Goal

`wav::write_f32` builds its header inline from the channel vectors. The new file joiner needs
the same header from only a frame count and a sample rate, so the two cannot drift.

## Prerequisites

None.

## Implementation

In `crates/strudeland-engine/src/wav.rs`:

- Add a public function that returns the header bytes for `channels` float channels of `frames`
  frames at `sample_rate`: `RIFF` size, `fmt ` chunk (the 40-byte extensible form above two
  channels, 16-byte below), `data` chunk and its size. It returns the same `WavError` values
  `write_f32` returns today, including `TooLarge` through `data_size`, and `TooManyChannels`.
- Make `write_f32` call it instead of building the header inline. The sample bytes it writes do
  not change.
- Add a function that gives the total file size for the same arguments (header length plus data
  size), for the callers that preallocate and sum bytes.

## Validation

- A test in `wav.rs` writes several shapes with `write_f32` (stereo, mono, six channels, zero
  frames) and checks that the file starts with exactly the new function's bytes and has the
  length the size function gives.
- A test for `TooLarge` and `TooManyChannels` through the new function.
- `cargo test -p strudeland-engine wav`. The committed engine vectors and refs must not change:
  run `bun run engine:vectors` and `bun run engine:refs` in check mode and confirm they report no
  difference.

## Commit message

`refactor(engine): share the stereo float WAV header writer`
