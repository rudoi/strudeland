# Seams inside a long recording

Measured on 2026-12-26 at commit 29df136c with Chromium 156.0.8078.4 (macOS, Apple Silicon).

With the frame placement on, the two chunks at every measured seam agree: four of the five seams are
equal sample for sample and the fifth differs by -218 dB. With the placement off, the 7/8 song
differs by up to -11 dB. superdough and the Rust engine give the same numbers in every row.

## What was measured

Both songs have 32 bars at 148 BPM and play `long-take` (6 s) with `s('take').slow(5).late(0.37)`,
so the takes start off the bar grid and every seam lies inside one.

- 7/8: one meter throughout, 7 takes, 4 chunks.
- Mixed meter: 7/8, then 4/4 from bar 4, 5/8 from bar 11 and 7/8 from bar 19; 8 takes, 3 chunks.

Each song is rendered whole and in the chunks the planner makes, by superdough in Chromium and by
the engine from the same jobs. Two comparisons are made at each seam:

- Overlap: the bar after the seam as the earlier chunk goes on, against the same bar in the chunk
  that starts there. These are the two sides of the seam.
- Whole: the chunk that starts at the seam, against the render without seams.

Each number is the largest difference of a sample over the largest sample of the first side, in dB.
"Equal" means that no sample differs. Bars count from 0.

## Placement on (the committed code)

| Song | Seam | superdough overlap | superdough whole | engine overlap | engine whole |
|---|---|---|---|---|---|
| 7/8 | bar 8, 11.351 s | equal | equal | equal | equal |
| 7/8 | bar 16, 22.703 s | equal | equal | equal | equal |
| 7/8 | bar 24, 34.054 s | equal | -199.4 | equal | -199.4 |
| Mixed | bar 11, 16.622 s | equal | -199.4 | equal | -199.4 |
| Mixed | bar 22, 29.392 s | -218.0 | -199.4 | -218.0 | -199.4 |

The differences near -200 dB were not traced to their source.

## Placement off (a scratch copy)

| Song | Seam | superdough overlap | superdough whole | engine overlap | engine whole |
|---|---|---|---|---|---|
| 7/8 | bar 8, 11.351 s | -37.2 | -37.1 | -37.2 | -37.1 |
| 7/8 | bar 16, 22.703 s | -11.1 | -11.1 | -11.1 | -11.1 |
| 7/8 | bar 24, 34.054 s | -13.4 | -21.6 | -13.4 | -21.6 |
| Mixed | bar 11, 16.622 s | equal | -163.2 | equal | -163.2 |
| Mixed | bar 22, 29.392 s | -138.7 | -139.0 | -138.7 | -139.0 |

## Two limits of this measurement

The mixed-meter song shows that its seams are clean, but it cannot show the fault. In a mixed-meter
song `windowPlan` starts every chunk on a whole frame of the song's clock (`frameAt`), so a take has
the same fraction of a frame in every chunk even without the placement. The take across bar 11
starts at frame 704855.0676 in the first chunk and at 302591.0676 in the second. With one meter the
buffer starts at `c0 / cps`, which is not rounded, and the fraction moves: the take across bar 16
starts at 774044.3919 in one chunk and at 273449.7973 in the next.

The seam gate does not see the fault either. Its limit is 3 dB, and its worst deficit was 0 dB at
every seam with the placement on and 0.07 dB with it off. It compares levels in bands, and a take
that moves by a frame keeps its levels. A check that is meant to catch a wrong placement has to
compare samples, as this probe does.

## How to repeat it

With the placement on, from the repository root:

```sh
bun run render:build
cargo build --release -p strudeland-engine
bun scripts/render/probes/recording-seams.probe.ts --engine-bin target/release/strudeland-engine
```

With it off, in a copy outside the repository. `$REPO` is the repository and `$COPY` an empty folder:

```sh
cd "$REPO"
rsync -a src render scripts vendor vite.render.config.ts tsconfig.json package.json bunfig.toml "$COPY/"
mkdir -p "$COPY/tests/render" "$COPY/crates/strudeland-project"
rsync -a tests/helpers "$COPY/tests/"
rsync -a tests/render/corpus tests/render/corpus.json tests/render/goldens "$COPY/tests/render/"
cp crates/strudeland-project/instrument-controls.json "$COPY/crates/strudeland-project/"
ln -s "$REPO/node_modules" "$COPY/node_modules"
```

In the copy's `src/lib/render/plan.ts`, change `if (!isRecording) return time;` in `chunkHapTiming`
to `return time;`. Then:

```sh
cd "$COPY"
bun run render:build
bun scripts/render/probes/recording-seams.probe.ts \
  --engine-bin "$REPO/target/release/strudeland-engine"
```

## The check in `render:check`

`recording-long` (7/8, 148 BPM, 20 bars, 3 chunks) has a seam inside a take at bars 8 and 16. The
seam gate compares the two sides sample by sample there and fails above -120 dB.

| Placement | Bar 8 | Bar 16 | `render:check recording-long` |
|---|---|---|---|
| on whole frames | equal | equal | passes on superdough and on the Rust engine with all three planners |
| old | -37.2 dB | -11.1 dB | exit 1 on superdough and on the Rust engine (`--planner page`) |

The old placement was run in the copy described above. The probe exits 1 there as well, with 0 of 6
seams passing in the 7/8 song.

## The real song

Measured on a copy of the project with the song changed to `recording:`. The seams were put in the
middle of the takes, at bars 32, 80 and 96 counted from 0. Superdough and the Rust engine gave the
same numbers. "Dry" is the take without effects, "guitar" the whole guitar part with room, filters
and delay.

| Version | Placement | Bar 32 | Bar 80 | Bar 96 |
|---|---|---|---|---|
| dry | on whole frames | equal | equal | equal |
| dry | old | -19.0 dB | -19.0 dB | -21.2 dB |
| guitar | on whole frames | -72.2 dB | -72.2 dB | -67.3 dB |
| guitar | old | -19.1 dB | -19.1 dB | -21.3 dB |

The rest in the guitar part comes mostly from its delay. Measured one at a time at bar 32, the
filters are equal, the room is at -133 dB and the delay of 23 ms at -59 dB. A delay of 20 ms, which
is a whole number of frames, is equal. Blink keeps the read position of a delay in `f32`, so the
fraction it reads with depends on where the line is in its buffer. The engine does the same.

The full mix cannot be judged by samples: without the guitar its two sides already differ by about
-3 dB, because its synths and noise are not placed on whole frames. By level, the seam at bar 80 is
up to 3.24 dB apart in one band. Without the guitar and with the same early start it is 2.89 dB.

### The export

One-shot of all 112 bars, 165.9 s, 24 bit. It took 27 s: 1.1 s to plan and 25.6 s to render.

- The dry guitar, exported alone, starts on the expected frame at bars 25, 73 and 89 (counted from
  1) with the song's gain of .615. It differs from the WAV by -96 dB. That fits Blink's 16-bit
  decoding, which scales positive samples by 1/32767 and negative ones by 1/32768.
- At bar 89 the take from bar 73 is gone after 12 ms, the release the song sets.
- Nothing of the dry guitar sounds in bars 1 to 24, 43 to 72 and 107 to 112.
- The export from a moved copy with another folder name has the same bytes.
- `renders/my-song-full.wav` was made before the last change to the song, and its high
  band differs by up to 13 dB in the bars without guitar. `renders/my-song-master.wav` was
  made after it. Against that file the mean level of every section is within 0.5 dB in each of five
  bands, and the largest difference in a single bar is 1.6 dB. The two bars of decay differ by up
  to 5.1 dB in the lowest band.
- Intro loop: the loop is 96 bars long, and the step from its last sample to its first (0.007) is
  smaller than the usual step between two samples there (0.011).
