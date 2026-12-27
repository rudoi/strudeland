/**
 * Seams inside a recording. Without `--song`, two songs play the corpus recording `long-take` (6 s,
 * longer than a bar) from off the bar grid: one at 7/8 and 148 BPM, one whose meter changes. With
 * it, any song file and the folder of its recordings. A song is rendered whole and in chunks, by
 * superdough in Chromium and by the Rust engine, and the audio of the two chunks at every seam is
 * compared sample by sample, with the rules `render:check` uses (`gates/recording-seam.ts`).
 *
 *   bun scripts/render/probes/recording-seams.probe.ts --engine-bin <strudeland-engine> \
 *     [--song <file> --recordings <dir> [--from N] [--to N] [--chunk-bars N | --seams N,N] ...]
 *
 * Per seam it prints whether a take is sounding there and, in dB below the level of the audio there:
 * - `overlap`: the bar after the seam as the chunk before it goes on, against the same bar in the
 *   chunk that starts there (the two sides of the seam);
 * - `whole`: the chunk that starts there against the render without seams.
 *
 * Both are the largest difference of a sample over the largest sample. The seam gate's worst band
 * deficit follows, then the verdict on the overlap: `pass`, `FAIL`, or `NOT JUDGED` with the reason,
 * which counts as a failure. A sound that differs between chunks for another reason, such as the
 * end of a long reverb, counts too: measure such a song with the recordings alone. Pins of the
 * instrument library are not passed on. It needs a current render page (`bun run render:build`).
 */

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, join, resolve } from 'node:path';
import { errorMessage } from '../../../src/lib/errors';
import { readSongHeader } from '../../../src/lib/project/song-header';
import {
  chunkRequest,
  contentOf,
  headOf,
  overlapOf,
  renderChunkPlans,
} from '../../../src/lib/render/chunks';
import type { RenderRequest, RenderResult } from '../../../src/lib/render/contract';
import {
  differenceDb,
  RECORDING_SEAM_FAIL_DB,
  recordingSeam,
  takesAcross,
} from '../../../src/lib/render/gates/recording-seam';
import { seamConsistency } from '../../../src/lib/render/gates/seam';
import { lookbackSeconds } from '../../../src/lib/render/lookback';
import { SEAM_TOLERANCE_DB } from '../../../src/lib/render/thresholds';
import { layoutSegments, renderTiming } from '../../../src/lib/render/timing';
import { decodeWav } from '../../../src/lib/render/wav';
import { CORPUS_RECORDINGS, folderRecordings } from '../corpus-recordings';
import {
  evenSeams,
  parseSeamArgs,
  plansAtSeams,
  recordingEvents,
  sameFrameFraction,
  SEAMS_USAGE,
  type SeamArgs,
  type SongArgs,
} from '../recording-seams';
import { SuperdoughRenderer } from '../superdough-renderer';

const PART = `s('take').slow(5).late(0.37)`;
const SONGS = [
  {
    name: '7/8 at 148 BPM',
    code: `const meta = { bpm: 148, meter: '7/8', sections: [{ name: 'a', bars: 32 }] };
samples({ take: 'recording:long-take' });
$: ${PART}`,
  },
  {
    name: 'mixed meter at 148 BPM',
    code: `const meta = { bpm: 148, meter: '7/8', sections: [{ name: 'a', bars: 32 }],
  meterChanges: [{ bar: 4, meter: '4/4' }, { bar: 11, meter: '5/8' }, { bar: 19, meter: '7/8' }] };
samples({ take: 'recording:long-take' });
$: song(meta, { a: ${PART} })`,
  },
];
const BARS = 32;

interface Song extends Omit<SongArgs, 'file' | 'recordings' | 'toBar'> {
  name: string;
  code: string;
  toBar: number;
}

/** The song file of the arguments; the end of its form when `--to` is absent. */
function songFile(args: SongArgs): Song {
  const code = readFileSync(args.file, 'utf8');
  const { totalBars, clipBars } = readSongHeader(code).structure;
  const toBar = args.toBar ?? (args.layout === 'clip' ? clipBars : totalBars);
  if (toBar <= args.fromBar) throw new Error('the song has no bars there: give --from and --to');
  return { ...args, name: basename(args.file), code, toBar };
}

let args: SeamArgs;
let songs: Song[];
try {
  args = parseSeamArgs(process.argv.slice(2));
  songs = args.song
    ? [songFile(args.song)]
    : SONGS.map((song) => ({ ...song, layout: 'linear', fromBar: 0, toBar: BARS }));
} catch (e) {
  console.error(`${errorMessage(e)}\n\n${SEAMS_USAGE}`);
  process.exit(2);
}
const { engineBin } = args;
const folder = args.song ? resolve(args.song.recordings) : CORPUS_RECORDINGS;

const db = (x: number) => (x === -Infinity ? 'equal' : `${x.toFixed(1)} dB`);

const superdough = new SuperdoughRenderer(folder);
const dir = mkdtempSync(join(tmpdir(), 'recording-seams-'));
let jobs = 0;

/** The engine's render of the job the render page plans; its frames are the superdough render's. */
async function engineRender(req: RenderRequest, like: RenderResult): Promise<RenderResult> {
  const { text } = await superdough.job(req);
  const stem = join(dir, String(jobs++));
  writeFileSync(`${stem}.json`, text);
  const files = ['--job', `${stem}.json`, '--out', `${stem}.wav`, '--recordings', folder];
  const run = Bun.spawnSync([engineBin, 'render', ...files]);
  if (run.exitCode !== 0) throw new Error(`${run.stdout}${run.stderr}`);
  return { ...like, channels: decodeWav(new Uint8Array(readFileSync(`${stem}.wav`))).channels };
}

/** Renders `song` whole and in chunks, prints its seams and returns how many were judged and
 *  passed, and how many there are. */
async function measure(song: Song): Promise<{ passed: number; seams: number }> {
  const { fromBar, toBar, layout } = song;
  const base: RenderRequest = {
    code: song.code,
    layout,
    fromBar,
    toBar,
    overlapBars: 0,
    lookbackSec: 0,
    mode: 'mix',
    sampleRate: 44100,
    recordings: folderRecordings(folder),
  };
  const { info, job } = await superdough.job({ ...base, fromBar: 0 });
  if (info.errors.length > 0) throw new Error(JSON.stringify(info.errors));
  const { cps, events, structure } = info;
  const takes = recordingEvents(job, events);
  const timing = renderTiming(structure, layoutSegments(layout, structure), cps);
  const lookbackSec = song.lookbackSec ?? lookbackSeconds(events);
  const seams =
    song.seams ?? (song.chunkBars ? evenSeams(fromBar, toBar, song.chunkBars) : undefined);
  const window = { fromBar, toBar, cps, timing, lookbackSec };
  const plans = seams
    ? plansAtSeams({ ...window, seams })
    : renderChunkPlans({ ...window, events });
  console.log(
    `${song.name}: bars ${fromBar} to ${toBar}, ${takes.length} takes, ${plans.length} chunks, ` +
      `lookback ${lookbackSec.toFixed(1)} s`,
  );

  // The whole render starts where the first chunk does, so takes from before `fromBar` sound in it.
  const whole = { ...base, lookbackSec: plans[0]!.lookbackSec };
  const renders: Record<string, RenderResult[]> = { superdough: [], engine: [] };
  for (const req of [whole, ...plans.map((p) => chunkRequest(base, p))]) {
    const result = await superdough.render(req);
    if (!result.ok) throw new Error(JSON.stringify(result.errors));
    renders.superdough!.push(result);
    renders.engine!.push(await engineRender(req, result));
  }

  let passed = 0;
  for (const [name, [whole, ...chunks]] of Object.entries(renders)) {
    const all = contentOf(whole!);
    let at = 0;
    for (const [k, chunk] of chunks.entries()) {
      const content = contentOf(chunk);
      const same = all.map((x) => x.subarray(at, at + content[0]!.length));
      at += content[0]!.length;
      if (k === 0) continue;
      const [before, after] = [plans[k - 1]!, plans[k]!];
      const bar = after.contentStartBar;
      const sec = timing ? timing.secondsAt(bar) : bar / cps;
      const tail = overlapOf(chunks[k - 1]!);
      const head = headOf(chunk, before.overlapBars, timing);
      const beginBars = [before.winBeginBar, after.winBeginBar] as const;
      const result = recordingSeam({ tail, head, seamSec: sec, takes, beginBars });
      const gate = seamConsistency(tail, head, 44100, sec, { toleranceDb: SEAM_TOLERANCE_DB });
      const { judged, equal, differenceDb: overlap } = result.measurements;
      const ok = result.verdict === 'pass';
      if (ok) passed++;
      const sounding = takesAcross(takes, sec).length;
      console.log(
        `  ${name.padEnd(10)} bar ${String(bar).padStart(3)} (${sec.toFixed(3)} s, ` +
          `${sounding > 0 ? `${sounding} sounding` : 'NO TAKE SOUNDING'}): ` +
          `overlap ${judged ? db(equal ? -Infinity : (overlap as number)) : 'none'}, ` +
          `whole ${db(differenceDb(same, content))}, ` +
          `gate ${gate.worstDeficitDb} dB over ${gate.windows} windows, ` +
          (ok ? 'pass' : judged ? 'FAIL' : 'NOT JUDGED'),
      );
      for (const reason of result.reasons) console.log(`    ${reason}`);
      if (sameFrameFraction(beginBars, cps, timing)) {
        console.log(
          '    both chunks start at the same fraction of a frame: a wrong placement would not show',
        );
      }
    }
  }
  return { passed, seams: (plans.length - 1) * Object.keys(renders).length };
}

let failed = false;
try {
  for (const song of songs) {
    const { passed, seams } = await measure(song);
    failed ||= seams === 0 || passed < seams;
    console.log(
      seams === 0
        ? '  no seam: nothing was compared (try --chunk-bars or --seams)'
        : `  ${passed} of ${seams} seams pass (at most ${RECORDING_SEAM_FAIL_DB} dB)`,
    );
  }
} finally {
  await superdough.dispose();
  rmSync(dir, { recursive: true, force: true });
}
if (failed) process.exitCode = 1;
