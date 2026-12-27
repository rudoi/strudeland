import { describe, expect, test } from 'bun:test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { corpusRecordings, folderRecordings } from '../scripts/render/corpus-recordings';
import {
  evenSeams,
  parseSeamArgs,
  plansAtSeams,
  recordingEvents,
  sameFrameFraction,
} from '../scripts/render/recording-seams';
import { renderChunkPlans } from '../src/lib/render/chunks';
import type { EngineJob } from '../src/lib/render/engine-job';
import {
  differenceDb,
  recordingSeam,
  takesAcross,
  type RecordingSeamInput,
} from '../src/lib/render/gates/recording-seam';
import { RECORDING_SEAM_FAIL_DB } from '../src/lib/render/thresholds';
import { layoutSegments, renderTiming } from '../src/lib/render/timing';
import { encodeWav } from '../src/lib/render/wav';
import { buildStructure } from '../src/lib/strudel/structure';
import { ev } from './helpers/render-events';

// ---- the comparison

const FRAMES = 44100;
/** A 220 Hz tone that starts `shift` frames late, as both channels. */
const tone = (shift = 0, amp = 0.5): Float32Array[] => {
  const x = Float32Array.from(
    { length: FRAMES },
    (_, i) => amp * Math.sin((2 * Math.PI * 220 * (i - shift)) / 44100),
  );
  return [x, x.slice()];
};
const silence = () => [new Float32Array(FRAMES), new Float32Array(FRAMES)];
const TAKE = ev({ s: 'take', tSec: 9, durSec: 3 });

const seam = (over: Partial<RecordingSeamInput> = {}) =>
  recordingSeam({
    tail: tone(),
    head: tone(),
    seamSec: 10,
    takes: [TAKE],
    beginBars: [0, 3],
    ...over,
  });

/** A seam that could not show a fault: a failure, marked as not judged, for `why` alone. */
const expectUnjudged = (over: Partial<RecordingSeamInput>, why: string) => {
  const result = seam(over);
  expect(result.verdict).toBe('fail');
  expect(result.reasons).toEqual([`recording seam at 10.00s not judged: ${why}`]);
  expect(result.measurements).toMatchObject({ judged: false, differenceDb: null, equal: null });
};

describe('recordingSeam', () => {
  test('equal sides pass', () => {
    expect(seam()).toEqual({
      gate: 'seam',
      verdict: 'pass',
      measurements: { seamSec: 10, judged: true, takes: 1, equal: true, differenceDb: null },
      reasons: [],
      warnings: [],
    });
  });

  test('a take moved by part of a frame fails', () => {
    for (const shift of [0.5, 0.1, 0.001]) {
      const result = seam({ head: tone(shift) });
      expect(result.verdict).toBe('fail');
      expect(result.measurements).toMatchObject({ judged: true, equal: false });
      expect(result.reasons).toEqual([
        expect.stringMatching(/^recording seam at 10\.00s: the two sides differ by -\d+/),
      ]);
    }
  });

  test('the limit: a difference below it passes, one above it fails', () => {
    const off = (db: number) => {
      const head = [Float32Array.of(1, 0), Float32Array.of(0, 0)];
      const tail = [Float32Array.of(1, 10 ** (db / 20)), Float32Array.of(0, 0)];
      return seam({ tail, head });
    };
    expect(off(RECORDING_SEAM_FAIL_DB - 1)).toMatchObject({
      verdict: 'pass',
      measurements: { equal: false, differenceDb: -121 },
    });
    expect(off(RECORDING_SEAM_FAIL_DB + 1).verdict).toBe('fail');
  });

  test('a difference in one channel is seen', () => {
    expect(seam({ head: [tone()[0]!, tone(0.5)[1]!] }).verdict).toBe('fail');
  });

  test('silence fails', () => {
    const before = 'the chunk before the seam is silent there';
    const after = 'the chunk after the seam is silent there';
    expectUnjudged({ tail: silence() }, before);
    expectUnjudged({ head: silence() }, after);
    expectUnjudged({ head: tone(0, 0.0005) }, after);
    expect(seam({ tail: silence(), head: silence() }).reasons).toHaveLength(2);
  });

  test('a missing overlap fails', () => {
    const none = [new Float32Array(0), new Float32Array(0)];
    expectUnjudged({ tail: none, head: none }, 'the chunks do not overlap');
    expectUnjudged({ tail: [], head: [] }, 'the chunks do not overlap');
  });

  test('sides of different shapes and samples that are not finite fail', () => {
    const shapes = 'the two sides have different shapes';
    expectUnjudged({ head: tone().map((x) => x.subarray(1)) }, shapes);
    expectUnjudged({ head: [tone()[0]!] }, shapes);
    const broken = tone();
    broken[1]![7] = NaN;
    expectUnjudged({ head: broken }, 'a side has samples that are not finite');
  });

  test('a seam between takes fails, and so do chunks rendered from the same bar', () => {
    const none = 'no take sounds across it';
    expectUnjudged({ takes: [] }, none);
    expectUnjudged({ takes: [ev({ tSec: 10, durSec: 3 }), ev({ tSec: 8, durSec: 2 })] }, none);
    expectUnjudged({ takes: [{ ...TAKE, gain: 0 }] }, none);
    expectUnjudged(
      { beginBars: [0, 0] },
      'both chunks are rendered from bar 0, so a take cannot move',
    );
  });
});

test('differenceDb: over the largest sample of the first side, and only for equal shapes', () => {
  const a = [Float32Array.of(0.5, -1)];
  expect(differenceDb(a, a)).toBe(-Infinity);
  expect(differenceDb(a, [Float32Array.of(0.5, -0.75)])).toBeCloseTo(-12.04, 2);
  expect(() => differenceDb(a, [Float32Array.of(1)])).toThrow(RangeError);
  expect(() => differenceDb(a, [])).toThrow(RangeError);
});

test('takesAcross: the takes that sound on both sides of a time', () => {
  expect(takesAcross([TAKE, ev({ tSec: 11 })], 10)).toEqual([TAKE]);
});

// ---- the probe's arguments and chunks

describe('parseSeamArgs', () => {
  const song = ['--engine-bin', 'e', '--song', 's.js', '--recordings', 'r'];
  const refused = (...args: string[]) => expect(() => parseSeamArgs(args));

  test('without a song: the built-in songs', () => {
    expect(parseSeamArgs(['--engine-bin', 'e'])).toEqual({ engineBin: 'e' });
    refused().toThrow('--engine-bin is required');
    refused('--engine-bin', 'e', '--seams', '4').toThrow('--seams needs --song');
  });

  test('a song file, its recordings and the chunk settings', () => {
    const base = { file: 's.js', recordings: 'r', layout: 'linear', fromBar: 0 } as const;
    expect(parseSeamArgs(song)).toEqual({ engineBin: 'e', song: base });
    expect(
      parseSeamArgs([
        ...song,
        ...['--from', '4', '--to', '40', '--layout', 'clip', '--seams', '12, 20'],
        ...['--lookback-sec', '2.5'],
      ]).song,
    ).toEqual({
      ...base,
      fromBar: 4,
      toBar: 40,
      layout: 'clip',
      seams: [12, 20],
      lookbackSec: 2.5,
    });
    expect(parseSeamArgs([...song, '--chunk-bars', '6']).song?.chunkBars).toBe(6);
  });

  test('bad arguments are refused', () => {
    refused('--engine-bin', 'e', '--song', 's.js').toThrow('--song needs --recordings');
    refused(...song, '--layout', 'x').toThrow('--layout must be linear or clip');
    refused(...song, '--chunk-bars', '0').toThrow('--chunk-bars');
    refused(...song, '--chunk-bars', '4', '--seams', '4').toThrow('exclude each other');
    refused(...song, '--from', '4', '--to', '4').toThrow('--to');
    refused(...song, '--from', '4', '--seams', '4').toThrow('--seams');
    refused(...song, '--lookback-sec', 'x').toThrow('--lookback-sec');
    refused(...song, '--nope').toThrow();
  });
});

describe('plansAtSeams', () => {
  const cps = 148 / 60 / 3.5;

  test('cut where the planner cuts, they are the plans of the planner', () => {
    const events = [ev({ s: 'take', tSec: 0.5, durSec: 6 })];
    const window = { fromBar: 0, toBar: 32, cps };
    const planned = renderChunkPlans({ ...window, events, lookbackSec: 6.5 });
    const seams = planned.slice(1).map((p) => p.contentStartBar);
    expect(seams).toEqual([8, 16, 24]);
    expect(plansAtSeams({ ...window, seams, lookbackSec: 6.5 })).toEqual(planned);
  });

  test('the same in a song whose meter changes', () => {
    const structure = buildStructure({
      bpm: 148,
      meter: '7/8',
      sections: [{ name: 'a', bars: 32 }],
      meterChanges: [{ bar: 4, meter: '4/4' }],
    });
    const timing = renderTiming(structure, layoutSegments('linear', structure), structure.cps);
    const window = { fromBar: 0, toBar: 32, cps: structure.cps, timing, lookbackSec: 6.5 };
    const planned = renderChunkPlans({ ...window, events: [] });
    const seams = planned.slice(1).map((p) => p.contentStartBar);
    expect(seams.length).toBeGreaterThan(0);
    expect(plansAtSeams({ ...window, seams })).toEqual(planned);
  });

  test('uneven seams each get their lookback, and every chunk but the last an overlap', () => {
    const plans = plansAtSeams({ fromBar: 4, toBar: 20, seams: [5, 17], lookbackSec: 2, cps: 0.5 });
    expect(plans.map((p) => [p.winBeginBar, p.contentStartBar, p.contentEndBar])).toEqual([
      [3, 4, 5],
      [4, 5, 17],
      [16, 17, 20],
    ]);
    expect(plans.map((p) => p.overlapBars)).toEqual([1, 1, 0]);
    expect(plans.map((p) => p.index)).toEqual([0, 1, 2]);
  });

  test('seams outside the window or out of order are refused', () => {
    const cut = (seams: number[]) => () =>
      plansAtSeams({ fromBar: 4, toBar: 20, seams, lookbackSec: 2, cps: 0.5 });
    for (const seams of [[4], [20], [9, 8], [9, 9]]) expect(cut(seams)).toThrow('not ascending');
  });

  test('evenSeams', () => {
    expect(evenSeams(2, 12, 4)).toEqual([6, 10]);
    expect(evenSeams(0, 8, 8)).toEqual([]);
  });
});

test('recordingEvents: the events whose hap plays a recording, with its bank', () => {
  const events = [ev({ s: 'sine' }), ev({ s: 'Take' }), ev({ s: 'take' })];
  const hap = (event: number, v: number) => ({ t: 0, duration: 1, cycle: 0, event, v });
  const job: Pick<EngineJob, 'pauses' | 'values' | 'samples'> = {
    samples: { take: ['a'], kit_take: ['b'] },
    values: [{ s: 'sine' }, { s: 'Take' }, { s: 'take', bank: 'kit' }],
    pauses: [
      { suspendSec: 0, haps: [hap(0, 0), hap(1, 1)] },
      { suspendSec: 1, haps: [hap(2, 2)] },
    ],
  };
  expect(recordingEvents(job, events)).toEqual([events[1]!, events[2]!]);
  expect(recordingEvents({ ...job, samples: undefined }, events)).toEqual([]);
});

test('sameFrameFraction: a 7/8 bar at 148 bpm is not a whole number of frames', () => {
  expect(sameFrameFraction([0, 3], 148 / 60 / 3.5)).toBe(false);
  expect(sameFrameFraction([0, 3], 0.5)).toBe(true);
});

test('folderRecordings: the WAVs of any folder, and why one cannot be read', () => {
  const dir = mkdtempSync(join(tmpdir(), 'folder-recordings-'));
  try {
    writeFileSync(join(dir, 'a.wav'), encodeWav([new Float32Array(9)], 48000, 'f32'));
    writeFileSync(join(dir, 'bad.wav'), 'RIFF');
    writeFileSync(join(dir, '._a.wav'), 'x');
    writeFileSync(join(dir, 'a.json'), '{}');
    expect(folderRecordings(dir)).toEqual({
      a: { frames: 9, sampleRate: 48000, channels: 1 },
      bad: { error: 'no fmt and data chunk' },
    });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  expect(Object.keys(corpusRecordings())).toHaveLength(4);
});
