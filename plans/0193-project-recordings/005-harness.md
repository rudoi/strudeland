# 5. Corpus and the real song

## Implementation

1. `corpus.ts`: a `usesRecordings` flag that matches `recording:` in the song. `usesSamples` means
   a `samples(` call in a song without `recording:`. Existing fixtures keep their values.
2. Fixtures, all `rust: supported`: `recording-shots` (one-shots, stereo, speed, reverse, 48 kHz,
   sends, stems) and `recording-long` (the long take across a seam at 7/8 and 148 BPM), with the
   seam, twin, stems and mix gates that fit. The `samples` fixture stays unsupported.
3. `rust-engine.ts`, `host-planner.ts`, `batch-render.ts`, `superdough-renderer.ts` and `check.ts`
   pass the recordings on every path.
4. Goldens for the two new fixtures with `render:check --update-goldens`; no other golden changes.
   Engine references with `engine:refs --write`.

## Validation

`render:check` on superdough, then `--engine rust` with `--planner page`, `host` and `batch`, and
`host:parity` in all three forms. A known defect (placement switched off) in `mutations.ts` that
the seam gate must catch on `recording-long`, if stage 2 showed the gate can see it.

## The real song

1. Copy the user's project to `target/acceptance/` in this worktree, without
   its renders, and change the copy of `songs/my-song.js` to the new line.
2. Render one pass of all 112 bars with decay, with the worktree's own build of the CLI:
   `strudeland render songs/my-song.js --preset one-shot --loops 1 --bit-depth 24`.
   Note the time it takes, since long takes lengthen every chunk. Compare with
   `renders/my-song-full.wav` after matching the level: guitar at bars 25, 73 and 89, the
   short release between the last two entries, no retrigger in the outro.
3. Render the `intro-loop` preset and check the loop seam.
4. Move the copy to another folder and render again: the bytes must be the same.
5. Put the numbers and a local listening page in `.evidence/`, which is not committed.

## Commit

`test(render): cover project recordings in the corpus`
