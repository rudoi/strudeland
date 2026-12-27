/**
 * Seams inside a recording, compared sample by sample. The seam gate compares levels in bands, and
 * a take that moved by part of a frame keeps its levels, so it cannot see a wrong placement. Here
 * chunk k rendered past its content end (`tail`) and the first bars of chunk k+1 (`head`) must be
 * the same samples. A seam that shows nothing (no take across it, silence, no overlap) fails with
 * the reason: it never counts as a pass. `render:check` adds the result to the seam gate of the
 * fixtures that list `seamTakes`; `recording-seams.probe.ts` prints it. Pure.
 */

import { ampToDb, firstNonFinite, peak } from '../dsp';
import type { RenderEvent } from '../schedule';
import { roundDb, roundSec, type GateResult } from './types';

// The two limits are here and not in thresholds.ts, because that file is part of the headless
// host's bundle inputs: an edit there needs `bun run host:build`.

/** The largest difference of a sample over the largest sample, in dB. Evidence:
 *  plans/0193-project-recordings/seam-measurement.md. Placed on whole frames, the seams of both
 *  songs measured there were equal or at most -199.4 dB; without it the 7/8 song gave -11.1 to
 *  -37.2 dB. */
export const RECORDING_SEAM_FAIL_DB = -120;
/** The peak (linear, -60 dBFS) below which a side counts as silent. The quietest second of the
 *  corpus recording `long-take` peaks above 0.1. */
export const RECORDING_SEAM_MIN_PEAK = 1e-3;

/** The largest sample of any channel. */
const peakOf = (channels: Float32Array[]): number => Math.max(0, ...channels.map(peak));

/** The largest difference between `a` and `b` over the largest sample of `a`, in dB: -Infinity
 *  when no sample differs. Throws RangeError unless both have the same shape. */
export function differenceDb(a: Float32Array[], b: Float32Array[]): number {
  if (a.length !== b.length || a.some((x, c) => x.length !== b[c]!.length)) {
    throw new RangeError('the two sides have different shapes');
  }
  const largest = peakOf(a.map((x, c) => x.map((v, i) => v - b[c]![i]!)));
  return largest === 0 ? -Infinity : ampToDb(largest / peakOf(a), 0);
}

/** The takes that started before `sec` and still sound there. */
export const takesAcross = (takes: readonly RenderEvent[], sec: number): RenderEvent[] =>
  takes.filter((e) => e.gain > 0 && e.tSec < sec && e.tSec + e.durSec > sec);

export interface RecordingSeamInput {
  /** The bars after the seam as the earlier chunk goes on (`overlapOf`). */
  tail: Float32Array[];
  /** The same bars in the chunk that starts at the seam (`headOf`). */
  head: Float32Array[];
  /** Layout seconds of the seam. */
  seamSec: number;
  /** The schedule's events that play a recording. */
  takes: readonly RenderEvent[];
  /** The bars the two chunks are rendered from, their lookback included. */
  beginBars: readonly [before: number, after: number];
}

/** The verdict of one seam: `pass` only when a take sounds across it and both sides agree.
 *  `measurements.judged` is false when the seam could not show a fault. */
export function recordingSeam(input: RecordingSeamInput): GateResult {
  const { tail, head, seamSec, takes, beginBars } = input;
  const across = takesAcross(takes, seamSec);
  const frames = [...tail, ...head].map((x) => x.length);
  const unjudged: string[] = [];
  if (tail.length === 0 || head.length === 0 || frames.includes(0)) {
    unjudged.push('the chunks do not overlap');
  } else if (tail.length !== head.length || new Set(frames).size > 1) {
    unjudged.push('the two sides have different shapes');
  } else if (firstNonFinite([...tail, ...head]).count > 0) {
    unjudged.push('a side has samples that are not finite');
  } else {
    for (const [name, side] of [
      ['before', tail],
      ['after', head],
    ] as const) {
      if (peakOf(side) < RECORDING_SEAM_MIN_PEAK) {
        unjudged.push(`the chunk ${name} the seam is silent there`);
      }
    }
  }
  if (across.length === 0) unjudged.push('no take sounds across it');
  if (beginBars[0] === beginBars[1]) {
    unjudged.push(`both chunks are rendered from bar ${beginBars[0]}, so a take cannot move`);
  }

  const judged = unjudged.length === 0;
  const db = judged ? differenceDb(tail, head) : null;
  const at = `recording seam at ${seamSec.toFixed(2)}s`;
  const reasons = unjudged.map((why) => `${at} not judged: ${why}`);
  if (db !== null && !(db <= RECORDING_SEAM_FAIL_DB)) {
    reasons.push(`${at}: the two sides differ by ${roundDb(db)} dB (> ${RECORDING_SEAM_FAIL_DB})`);
  }
  return {
    gate: 'seam',
    verdict: reasons.length === 0 ? 'pass' : 'fail',
    measurements: {
      seamSec: roundSec(seamSec),
      judged,
      takes: across.length,
      equal: db === null ? null : db === -Infinity,
      // Finite, as every measurement: null when the sides are equal or were not compared.
      differenceDb: db === null || db === -Infinity ? null : roundDb(db),
    },
    reasons,
    warnings: [],
  };
}
