# Stage 3: a joiner that writes stem files as chunks finish

## Goal

`render::render_chunks` can place chunks into either the in-memory `Joiner` or a `FileJoiner`
that writes each stereo pair into a pending file. This is the proposal's "The joiner writes to
files in stem mode".

## Prerequisites

Stages 1 and 2.

## Implementation

In `crates/strudeland-render/src/join.rs` and `render.rs`:

- Factor the span, offset, `kept_range`, channel-count and frame-count checks, and the placed
  flags out of `Joiner` into a shared layout type that both joiners use. `Joiner`'s public API,
  `finish()` and behavior stay exactly as they are: `tests/joiner_identity.rs`,
  `tests/joiner_vectors.rs` and the tests in `render.rs` must pass unchanged.
- Add a small trait with `channels()` and `place_rendered(index, plan, channels)`. `Joiner`
  implements it. `render_chunks` takes `&mut impl` that trait in place of `&mut Joiner`.
- Add `FileJoiner`. It is built from the window, the chunk plans, `music_frames` and one
  `PendingFile` per stereo pair, in the order mix then stems. Its constructor runs the same
  window and chunk checks as `Joiner::new` and refuses a non-zero tail with a message that says
  stem renders have none. `place_rendered` cuts the kept range as `Joiner` does, then for each
  pair interleaves the kept frames in blocks of 64 KiB and writes each block with
  `PendingFile::write_at` at the right offset. It refuses a chunk placed twice. Its `finish()`
  returns the pending files in order and errors when a chunk was never placed.
- Map I/O errors to `RenderError` with the file name in the message, as `render_stems` does
  today for writes.
- The 64 KiB block size is a named constant that stage 4's budget uses.

## Validation

- A test builds the same synthetic chunks, places them in several orders (forward, reverse,
  shuffled) into a `Joiner` and into a `FileJoiner` over a real temporary directory, and checks
  that each published file is byte for byte what `wav::write_f32` writes for the in-memory
  window's pair.
- Tests for the refusals: a chunk placed twice, a chunk never placed, a wrong channel count, a
  short channel, a non-zero tail, a chunk outside the window.
- A test with a chunk larger than one 64 KiB block, to cover the block loop and its offsets.
- `cargo test -p strudeland-render` for the joiner and render tests.

## Commit message

`feat(render): a joiner that writes stem files as chunks finish`
