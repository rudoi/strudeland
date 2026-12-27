/**
 * The recording fixtures, planned with the committed host bundle (no browser, no engine): every
 * hap plays an audible part of a recording, and the takes of `recording-long` lie across its seams.
 */

import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { CORPUS_RECORDINGS, corpusRecordings } from '../scripts/render/corpus-recordings';
import { recordingEvents, sameFrameFraction } from '../scripts/render/recording-seams';
import { renderChunkPlans } from '../src/lib/render/chunks';
import type { FixtureEntry } from '../src/lib/render/corpus';
import type { EngineJob } from '../src/lib/render/engine-job';
import { takesAcross } from '../src/lib/render/gates/recording-seam';
import { RECORDING_SEAM_MIN_PEAK } from '../src/lib/render/thresholds';
import type { RenderEvent } from '../src/lib/render/schedule';
import { recordingOf, resolveSample, sliceSeconds } from '../src/lib/strudel/recordings';
import { host } from './helpers/host-vm';
import corpusJson from './render/corpus.json';

/** Far above what a gate calls silent (-60 dBFS), and below the quiet 24-bit recording. */
const AUDIBLE = 0.01;

const INFOS = corpusRecordings();
const fixture = (name: string): FixtureEntry =>
  (corpusJson.fixtures as unknown as FixtureEntry[]).find((f) => f.name === name)!;

/** The whole window of a fixture as one chunk. */
async function planned(
  f: FixtureEntry,
): Promise<{ job: EngineJob; events: RenderEvent[]; cps: number }> {
  const code = readFileSync(join(CORPUS_RECORDINGS, '..', f.file), 'utf8');
  const [fromBar, toBar] = f.windowBars;
  const h = host();
  const request = {
    recordings: INFOS,
    length: { kind: 'window', fromBar, toBar, layout: f.layout },
    chunk: { overlapBars: 0, lookbackSec: 0, mode: 'mix' },
  };
  const result = await h.call('planRender', code, JSON.stringify(request));
  expect(result).toEqual({ ok: true, value: 'ok' });
  const plan = JSON.parse(h.get('__strudelandRender'));
  expect(plan.errors).toEqual([]);
  const [chunk] = plan.chunks;
  return { job: JSON.parse(chunk.json), events: chunk.info.events, cps: plan.cps };
}

/** The peak of `[begin, end)` of a recording, as parts of its length. */
function slicePeak(stem: string, begin: number, end: number): number {
  const bytes = readFileSync(join(CORPUS_RECORDINGS, `${stem}.wav`));
  const [float, bits] = [bytes.readUInt16LE(20) === 3, bytes.readUInt16LE(34)];
  const block = bytes.readUInt16LE(32);
  const frames = (bytes.length - 44) / block;
  let peak = 0;
  for (let i = Math.floor(begin * frames); i < Math.floor(end * frames); i++) {
    for (let at = 44 + i * block; at < 44 + (i + 1) * block; at += bits / 8) {
      const x = float ? bytes.readFloatLE(at) : bytes.readIntLE(at, bits / 8) / 2 ** (bits - 1);
      peak = Math.max(peak, Math.abs(x));
    }
  }
  return peak;
}

/** Every hap of the job, with its control map. */
const haps = (job: EngineJob) =>
  job.pauses.flatMap((p) => p.haps).map((h) => ({ ...h, value: job.values[h.v]! as any }));

/** Every hap plays a recording, and the part it plays can be heard. */
function expectAudible(job: EngineJob): void {
  const declared = { banks: new Map(Object.entries(job.samples!)), infos: INFOS };
  const seen = new Set<string>();
  for (const { value } of haps(job)) {
    const key = JSON.stringify(value);
    if (seen.has(key)) continue;
    seen.add(key);
    const played = recordingOf(value, declared);
    expect(played, key).not.toBeNull();
    expect(sliceSeconds(value, played!.bank, INFOS), key).toBeGreaterThan(0.05);
    const { stem } = resolveSample(value, played!.bank)!;
    const level = slicePeak(stem, value.begin ?? 0, value.end ?? 1) * (value.gain ?? 0.8);
    expect(level, key).toBeGreaterThan(AUDIBLE);
  }
  expect(seen.size).toBeGreaterThan(0);
}

describe('recording-shots', () => {
  test('every hap plays an audible part of a recording, and all four recordings are played', async () => {
    const { job, events } = await planned(fixture('recording-shots'));
    expectAudible(job);
    expect(recordingEvents(job, events)).toHaveLength(events.length);
    expect(Object.values(job.samples!).flat().sort()).toEqual(Object.keys(INFOS).sort());
  });

  test('it covers speed, backwards, slices and sends, with one orbit for each pattern', async () => {
    const { job } = await planned(fixture('recording-shots'));
    const values = haps(job).map((h) => h.value);
    const speeds = new Set(values.map((v) => v.speed ?? 1));
    expect([...speeds].sort()).toEqual([-1, -1.3, 0.75, 1, 1.5]);
    expect(values.some((v) => v.begin > 0 && v.delay > 0 && v.room > 0)).toBe(true);
    expect(new Set(values.map((v) => v.orbit))).toEqual(new Set([2, 3, 4, 5, 6, 7]));
    expect(new Set(haps(job).map((h) => Math.floor(h.cycle)))).toEqual(
      new Set([0, 1, 2, 3, 4, 5, 6, 7]),
    );
  });
});

describe('recording-long', () => {
  test('a take sounds across every seam, and each chunk starts at another part of a frame', async () => {
    const f = fixture('recording-long');
    const { job, events, cps } = await planned(f);
    expectAudible(job);
    const takes = recordingEvents(job, events);
    expect(takes).toHaveLength(events.length);
    expect(events.every((e) => f.seamTakes!.includes(e.s))).toBe(true);

    const [fromBar, toBar] = f.windowBars;
    const plans = renderChunkPlans({ fromBar, toBar, events, cps });
    expect(plans).toHaveLength(f.expectChunks!);
    expect(plans.map((p) => p.contentStartBar)).toEqual([0, 8, 16]);
    plans.slice(1).forEach((after, k) => {
      const before = plans[k]!;
      const at = after.contentStartBar / cps;
      const [take, ...others] = takesAcross(takes, at);
      expect(others).toEqual([]);
      // Heard on both sides, for the whole overlap bar, and longer than a bar.
      expect(take!.tSec + take!.durSec).toBeGreaterThan(at + before.overlapBars / cps);
      expect(take!.durSec).toBeGreaterThan(1 / cps);
      const [from, to] = [at - take!.tSec, at + 1 / cps - take!.tSec];
      const heard = slicePeak('long-take', from / take!.durSec, to / take!.durSec) * take!.gain;
      expect(heard).toBeGreaterThan(100 * RECORDING_SEAM_MIN_PEAK);
      // The take starts inside both chunks, which start at different fractions of a frame.
      expect(take!.tSec).toBeGreaterThan(after.winBeginBar / cps);
      expect(sameFrameFraction([before.winBeginBar, after.winBeginBar], cps)).toBe(false);
    });
  });
});

describe('recording-moved', () => {
  test('a moving pitch crosses every seam, and nudge starts a take on both sides of a bar line', async () => {
    const f = fixture('recording-moved');
    const { job, events, cps } = await planned(f);
    expectAudible(job);
    const takes = recordingEvents(job, events);
    expect(takes).toHaveLength(events.length);

    const [fromBar, toBar] = f.windowBars;
    const plans = renderChunkPlans({ fromBar, toBar, events, cps });
    expect(plans).toHaveLength(f.expectChunks!);
    const seams = plans.slice(1).map((p) => p.contentStartBar);
    const moving = haps(job).filter((h) => h.value.penv && h.value.vib);
    for (const bar of seams) {
      const at = bar / cps;
      expect(takesAcross(takes, at).length).toBeGreaterThan(0);
      expect(moving.some((h) => h.cycle < bar && (h.cycle + 3) / cps > at)).toBe(true);
    }
    const nudges = haps(job)
      .filter((h) => seams.includes(h.cycle))
      .map((h) => Math.sign(h.value.nudge));
    expect(nudges.sort()).toEqual([-1, 1]);
  });
});
