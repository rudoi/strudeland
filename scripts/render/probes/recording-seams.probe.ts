/**
 * Seams inside a long recording. Two songs play the corpus recording `long-take` (6 s, longer than
 * a bar) from off the bar grid: one at 7/8 and 148 BPM, one whose meter changes. Each is rendered
 * whole and in the chunks the planner makes, by superdough in Chromium and by the Rust engine, and
 * the audio of the two chunks at every seam is compared.
 *
 *   bun scripts/render/probes/recording-seams.probe.ts --engine-bin <strudeland-engine>
 *
 * Per seam it prints, in dB below the level of the audio there:
 * - `overlap`: the bar after the seam as the chunk before it goes on, against the same bar in the
 *   chunk that starts there (the two sides of the seam);
 * - `whole`: the chunk that starts there against the render without seams.
 *
 * Both are the largest difference of a sample over the largest sample, and the seam gate's worst
 * band deficit follows. It needs a current render page (`bun run render:build`).
 */

import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  chunkRequest,
  contentOf,
  headOf,
  overlapOf,
  renderChunkPlans,
} from '../../../src/lib/render/chunks';
import type { RenderRequest, RenderResult } from '../../../src/lib/render/contract';
import { seamConsistency } from '../../../src/lib/render/gates/seam';
import { SEAM_FAIL_DB, SEAM_TOLERANCE_DB } from '../../../src/lib/render/thresholds';
import { layoutSegments, renderTiming } from '../../../src/lib/render/timing';
import { decodeWav } from '../../../src/lib/render/wav';
import { CORPUS_RECORDINGS, corpusRecordings } from '../corpus-recordings';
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

const flag = process.argv.indexOf('--engine-bin');
const bin = flag < 0 ? undefined : process.argv[flag + 1];
if (!bin) {
  console.error('usage: recording-seams.probe.ts --engine-bin <strudeland-engine>');
  process.exit(2);
}

const peak = (xs: Float32Array[]) =>
  xs.reduce((m, x) => x.reduce((n, v) => Math.max(n, Math.abs(v)), m), 0);

/** The largest difference between `a` and `b` over the largest sample of `a`, in dB. */
function differenceDb(a: Float32Array[], b: Float32Array[]): number {
  if (a.length !== b.length || a.some((x, c) => x.length !== b[c]!.length)) {
    throw new Error('the two sides of a seam have different lengths');
  }
  return 20 * Math.log10(peak(a.map((x, c) => x.map((v, i) => v - b[c]![i]!))) / peak(a));
}

const db = (x: number) => (x === -Infinity ? 'equal' : `${x.toFixed(1)} dB`);

const superdough = new SuperdoughRenderer();
const dir = mkdtempSync(join(tmpdir(), 'recording-seams-'));
let jobs = 0;

/** The engine's render of the job the render page plans; its frames are the superdough render's. */
async function engineRender(req: RenderRequest, like: RenderResult): Promise<RenderResult> {
  const { text } = await superdough.job(req);
  const stem = join(dir, String(jobs++));
  writeFileSync(`${stem}.json`, text);
  const args = ['--job', `${stem}.json`, '--out', `${stem}.wav`, '--recordings', CORPUS_RECORDINGS];
  const run = Bun.spawnSync([bin!, 'render', ...args]);
  if (run.exitCode !== 0) throw new Error(`${run.stdout}${run.stderr}`);
  return { ...like, channels: decodeWav(new Uint8Array(readFileSync(`${stem}.wav`))).channels };
}

let failed = false;
try {
  for (const song of SONGS) {
    const base: RenderRequest = {
      code: song.code,
      layout: 'linear',
      fromBar: 0,
      toBar: BARS,
      overlapBars: 0,
      lookbackSec: 0,
      mode: 'mix',
      sampleRate: 44100,
      recordings: corpusRecordings(),
    };
    const { cps, events, structure } = await superdough.schedule(base);
    const timing = renderTiming(structure, layoutSegments(base.layout, structure), cps);
    const plans = renderChunkPlans({ fromBar: 0, toBar: BARS, events, cps, timing });
    console.log(`${song.name}: ${events.length} takes, ${plans.length} chunks`);
    const renders: Record<string, RenderResult[]> = { superdough: [], engine: [] };
    for (const req of [base, ...plans.map((p) => chunkRequest(base, p))]) {
      const result = await superdough.render(req);
      if (!result.ok) throw new Error(JSON.stringify(result.errors));
      renders.superdough!.push(result);
      renders.engine!.push(await engineRender(req, result));
    }
    for (const [name, [whole, ...chunks]] of Object.entries(renders)) {
      const song = contentOf(whole!);
      let at = 0;
      for (const [k, chunk] of chunks.entries()) {
        const content = contentOf(chunk);
        const same = song.map((x) => x.subarray(at, at + content[0]!.length));
        const start = at;
        at += content[0]!.length;
        if (k === 0) continue;
        const bar = plans[k]!.contentStartBar;
        const sec = start / 44100;
        const inside = events.some((e) => e.tSec < sec && e.tSec + e.durSec > sec);
        const tail = overlapOf(chunks[k - 1]!);
        const head = headOf(chunk, plans[k - 1]!.overlapBars, timing);
        const gate = seamConsistency(tail, head, 44100, sec, { toleranceDb: SEAM_TOLERANCE_DB });
        failed ||= gate.worstDeficitDb > SEAM_FAIL_DB;
        console.log(
          `  ${name.padEnd(10)} bar ${String(bar).padStart(2)} (${sec.toFixed(3)} s, ` +
            `${inside ? 'inside a take' : 'between takes'}): ` +
            `overlap ${db(differenceDb(tail, head))}, whole ${db(differenceDb(same, content))}, ` +
            `gate ${gate.worstDeficitDb} dB over ${gate.windows} windows`,
        );
      }
    }
  }
} finally {
  await superdough.dispose();
  rmSync(dir, { recursive: true, force: true });
}
console.log(`the seam gate (${SEAM_FAIL_DB} dB) ${failed ? 'fails' : 'passes'}`);
