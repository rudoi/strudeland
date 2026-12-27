/**
 * The parts of `recording-seams.probe.ts` that need no browser: its arguments, the chunks of a song
 * cut at chosen seams, and which events of a schedule play a recording. Pure.
 */

import { parseArgs } from 'node:util';
import { planChunks, type ChunkPlan } from '../../src/lib/render/chunks';
import { SAMPLE_RATE, type SegmentLayout } from '../../src/lib/render/contract';
import type { EngineJob } from '../../src/lib/render/engine-job';
import { lookbackBars } from '../../src/lib/render/lookback';
import type { RenderEvent } from '../../src/lib/render/schedule';
import { SEAM_OVERLAP_BARS } from '../../src/lib/render/thresholds';
import type { RenderTiming } from '../../src/lib/render/timing';
import { recordingOf } from '../../src/lib/strudel/recordings';

export const SEAMS_USAGE = `usage: recording-seams.probe.ts --engine-bin BIN
         [--song FILE --recordings DIR [--from N] [--to N] [--layout linear|clip]
          [--chunk-bars N | --seams N,N,...] [--lookback-sec N]]

  --engine-bin BIN    the strudeland-engine binary
  --song FILE         a song file; without it, the two built-in songs are measured
  --recordings DIR    the folder of the recordings the song names
  --from N, --to N    the bars to render, 0-based, --to exclusive (default: the whole song)
  --layout L          linear (default) or clip
  --chunk-bars N      a seam every N bars; default: the chunks the planner makes
  --seams N,N,...     a seam at the start of each of these bars
  --lookback-sec N    seconds rendered before each chunk; default: what the song needs

exit codes: 0 every seam was judged and passes, 1 a seam fails or could not be judged, or there is
no seam, 2 bad arguments`;

export interface SongArgs {
  file: string;
  recordings: string;
  fromBar: number;
  /** Absent: the end of the song. */
  toBar?: number;
  layout: SegmentLayout;
  chunkBars?: number;
  seams?: number[];
  lookbackSec?: number;
}

export interface SeamArgs {
  engineBin: string;
  /** Absent: the built-in songs. */
  song?: SongArgs;
}

const OPTIONS = {
  'engine-bin': { type: 'string' },
  song: { type: 'string' },
  recordings: { type: 'string' },
  from: { type: 'string' },
  to: { type: 'string' },
  layout: { type: 'string' },
  'chunk-bars': { type: 'string' },
  seams: { type: 'string' },
  'lookback-sec': { type: 'string' },
} as const;

function integer(flag: string, text: string, min: number): number {
  const n = /^\d+$/.test(text) ? Number(text) : NaN;
  if (!(n >= min)) throw new Error(`--${flag}: '${text}' is not a whole number from ${min} up`);
  return n;
}

/** The arguments, or an Error that says what is wrong with them. */
export function parseSeamArgs(argv: string[]): SeamArgs {
  const { values } = parseArgs({ args: argv, options: OPTIONS, strict: true });
  const engineBin = values['engine-bin'];
  if (!engineBin) throw new Error('--engine-bin is required');
  const { song: file, recordings, layout = 'linear' } = values;
  if (!file) {
    const extra = Object.keys(values).filter((k) => k !== 'engine-bin');
    if (extra.length > 0) throw new Error(`--${extra[0]} needs --song`);
    return { engineBin };
  }
  if (!recordings) throw new Error('--song needs --recordings');
  if (layout !== 'linear' && layout !== 'clip') {
    throw new Error(`--layout must be linear or clip, got '${layout}'`);
  }
  const chunkBars = values['chunk-bars'];
  if (chunkBars !== undefined && values.seams !== undefined) {
    throw new Error('--chunk-bars and --seams exclude each other');
  }
  const song: SongArgs = {
    file,
    recordings,
    layout,
    fromBar: integer('from', values.from ?? '0', 0),
  };
  if (values.to !== undefined) song.toBar = integer('to', values.to, song.fromBar + 1);
  if (chunkBars !== undefined) song.chunkBars = integer('chunk-bars', chunkBars, 1);
  if (values.seams !== undefined) {
    song.seams = values.seams.split(',').map((s) => integer('seams', s.trim(), song.fromBar + 1));
  }
  const lookback = values['lookback-sec'];
  if (lookback !== undefined) {
    song.lookbackSec = lookback.trim() === '' ? NaN : Number(lookback);
    if (!(song.lookbackSec >= 0 && song.lookbackSec < Infinity)) {
      throw new Error(`--lookback-sec: '${lookback}' is not a number of seconds`);
    }
  }
  return { engineBin, song };
}

/** The bars at which `--chunk-bars` cuts [fromBar, toBar). */
export function evenSeams(fromBar: number, toBar: number, chunkBars: number): number[] {
  const seams: number[] = [];
  for (let bar = fromBar + chunkBars; bar < toBar; bar += chunkBars) seams.push(bar);
  return seams;
}

export interface CutInput {
  fromBar: number;
  toBar: number;
  /** Ascending bars inside (fromBar, toBar). */
  seams: readonly number[];
  lookbackSec: number;
  cps: number;
  timing?: RenderTiming;
}

/** The chunks of a window cut exactly at `seams`, each with the lookback and the overlap bar the
 *  planner would give it. Throws when a seam lies outside the window or out of order. */
export function plansAtSeams(input: CutInput): ChunkPlan[] {
  const { fromBar, toBar, seams, lookbackSec, cps, timing } = input;
  const edges = [fromBar, ...seams, toBar];
  if (edges.some((bar, i) => i > 0 && bar <= edges[i - 1]!)) {
    throw new Error(`seams ${seams.join(', ')}: not ascending bars inside ${fromBar} to ${toBar}`);
  }
  const barSec = timing?.minBarSec ?? 1 / cps;
  return edges.slice(1).map((end, index) => {
    const start = edges[index]!;
    const [plan] = planChunks({
      fromBar: start,
      toBar: end,
      chunkBars: end - start,
      lookbackBars: lookbackBars(lookbackSec, barSec),
      barSec,
      ...(timing ? { timing, lookbackSec } : {}),
    });
    const after = edges[index + 2] ?? end;
    return { ...plan!, index, overlapBars: Math.min(SEAM_OVERLAP_BARS, after - end) };
  });
}

/** The events of a schedule whose hap plays a recording. `job` is the job planned with them. */
export function recordingEvents(
  job: Pick<EngineJob, 'pauses' | 'values' | 'samples'>,
  events: readonly RenderEvent[],
): RenderEvent[] {
  const declared = { banks: new Map(Object.entries(job.samples ?? {})), infos: {} };
  return job.pauses
    .flatMap((p) => p.haps)
    .filter((h) => recordingOf(job.values[h.v], declared) !== null)
    .map((h) => events[h.event]!);
}

/** Whether both chunks start at the same fraction of a frame. A take then lands on the same frames
 *  in both even when its placement is wrong, so equal sides say nothing about the placement. */
export function sameFrameFraction(
  beginBars: readonly [number, number],
  cps: number,
  timing?: RenderTiming,
): boolean {
  if (timing) return true; // a chunk of a mixed-meter song starts on a whole frame (`frameAt`)
  const [a, b] = beginBars.map((bar) => (bar / cps) * SAMPLE_RATE) as [number, number];
  const apart = Math.abs(a - b) % 1;
  return Math.min(apart, 1 - apart) < 1e-4;
}
