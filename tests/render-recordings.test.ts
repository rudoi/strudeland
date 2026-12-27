// Project recordings in the render planner: where a take starts in each chunk, how long it is
// taken to sound, and the job's `samples` field; `renderOffline` places them the same way.
import { describe, expect, test } from 'bun:test';
import { registerRecordings, renderOffline } from '../src/lib/audio/offline';
import type { RenderRequest } from '../src/lib/render/contract';
import { planEngineJob, validateEngineJob } from '../src/lib/render/engine-job';
import { planRender, singleChunkRequest, type PlannerRuntime } from '../src/lib/render/job-plan';
import { exportDecay } from '../src/lib/render/lookback';
import {
  chunkHapTiming,
  eventSources,
  pauseSchedule,
  preRollFrames,
  recordingWindow,
  selectHaps,
  windowPlan,
} from '../src/lib/render/plan';
import { eventsFromValues, exportTimingEvent } from '../src/lib/render/schedule';
import { layoutSegments, renderTiming, type RenderTiming } from '../src/lib/render/timing';
import { cpsFor, parseMeter } from '../src/lib/strudel/structure';
import type { DeclaredRecordings, RecordingBank } from '../src/lib/strudel/recordings';
import { hap, recordingDeps, req } from './helpers/fake-offline';
import { mixedMeterStructure } from './helpers/mixed-meter-structure';

const SR = 44100;
const cpsOf = (bpm: number, meter: string) => cpsFor(bpm, parseMeter(meter)!);
const declared = (banks: Record<string, RecordingBank>): DeclaredRecordings => ({
  banks: new Map(Object.entries(banks)),
  infos: {
    a: { frames: 6 * SR, sampleRate: SR, channels: 1 },
    b: { frames: SR, sampleRate: SR, channels: 2 },
  },
});
const TAKES = declared({ take: ['a', 'b'] });

/** The frame Blink starts a source at: `TimeToSampleFrame(t, 44100, kRoundUp)`. */
const blinkFrame = (t: number) => Math.ceil(Math.round(t * SR * 1024) / 1024);

/** A song's onsets on a grid of sixteenths, triplets and odd fractions of a bar. */
function onsets(bars: number): number[] {
  const out: number[] = [];
  for (let bar = 0; bar < bars; bar++) {
    for (const part of [0, 1 / 16, 1 / 3, 0.5, 5 / 7, 0.8125, 0.999]) out.push(bar + part);
  }
  return out;
}

/** Every chunk `[from, from + 8)` and lookback start: the hap's frame counted from the start of
 *  the song, by onset. Fails when it differs between chunks or a start is before frame 0. */
function checkPlacement(cps: number, timing: RenderTiming | undefined, bars: number): number {
  const frames = new Map<number, number>();
  const all = selectHaps(onsets(bars).map((at) => hap(at, at + 1, { s: 'take' }))).selected;
  let checks = 0;
  for (let from = 0; from < bars; from += 3) {
    const r = req({ fromBar: from, toBar: Math.min(bars, from + 8) });
    const contentFrame = timing ? timing.frameAt(from, SR) : Math.round((from * SR) / cps);
    for (const back of [0, 1, 5, 17, from]) {
      const plan = windowPlan(r, cps, Math.min(back, from) / cps, 0, timing);
      const origin = contentFrame - plan.windowStartFrame;
      for (const s of all) {
        if (s.onsetCycle < plan.c0 || s.onsetCycle >= plan.c1) continue;
        const { t } = chunkHapTiming(s, r, plan, cps, timing, true);
        const frame = blinkFrame(t);
        // On a whole frame, as Blink reads the time back.
        if (Math.abs(t * SR - frame) > 1e-6) throw new Error(`t ${t} is not on a frame`);
        // Above it, an envelope would begin one sample late.
        if (t * SR > frame) throw new Error(`t ${t} reads back above its frame`);
        const known = frames.get(s.onsetCycle) ?? origin + frame;
        frames.set(s.onsetCycle, known);
        if (origin + frame !== known || t < 0) {
          const at = `onset ${s.onsetCycle}, bar ${from}, ${back} bars back`;
          throw new Error(`${at}: frame ${origin + frame}, elsewhere ${known}`);
        }
        checks++;
      }
    }
  }
  // Never early, and at most a frame late; one more where that is the first frame of a quantum.
  for (const [onset, frame] of frames) {
    const exact = (timing ? timing.secondsAt(onset) : onset / cps) * SR;
    expect(frame - exact).toBeGreaterThan(-1e-5);
    if (frame > 0) expect(frame % 128).not.toBe(0);
    expect(frame - exact).toBeLessThan(frame % 128 === 1 ? 2 : 1);
  }
  return checks;
}

test('a source moved by whole frames never reads back above its frame', () => {
  const r = req({ fromBar: 0, toBar: 64 });
  const cps = cpsOf(148, '7/8');
  const plan = windowPlan(r, cps, 0);
  for (const nudge of [0.03, -0.03, 0.01]) {
    let last = 0;
    for (let k = 1; k < 64 * 16; k++) {
      const [s] = selectHaps([hap(k / 16, k / 16 + 1, { s: 'take', nudge })]).selected;
      const { t } = chunkHapTiming(s!, r, plan, cps, undefined, true);
      const start = (t + nudge) * SR;
      expect(start - Math.round(start)).toBeLessThanOrEqual(0);
      expect(t).toBeGreaterThan(last);
      last = t;
    }
  }
});

test('a take with vibrato starts at the same part of a frame wherever it is', () => {
  const r = req({ fromBar: 0, toBar: 64 });
  const cps = cpsOf(148, '7/8');
  const plan = windowPlan(r, cps, 0);
  const parts = Array.from({ length: 63 }, (_, k) => {
    const [s] = selectHaps([hap(k + 1, k + 2, { s: 'take', vib: 5 })]).selected;
    const { t } = chunkHapTiming(s!, r, plan, cps, undefined, true);
    return Math.round((t * SR - Math.round(t * SR)) * 2 ** 26) / 4;
  });
  expect(new Set(parts)).toEqual(new Set([-1]));
});

describe('placement of a recording', () => {
  test('constant meter: the same frame in every chunk', () => {
    let checks = 0;
    for (const [bpm, meter] of [
      [148, '7/8'],
      [137, '7/8'],
      [128, '4/4'],
      [97.3, '3/4'],
      [174, '4/4'],
      [120, '4/4'],
      [61.7, '5/4'],
    ] as const) {
      checks += checkPlacement(cpsOf(bpm, meter), undefined, 60);
    }
    expect(checks).toBeGreaterThan(20_000);
  });

  test('mixed meter: the same frame in every chunk', () => {
    let checks = 0;
    for (const layout of ['linear', 'clip'] as const) {
      const structure = mixedMeterStructure;
      const segments = layoutSegments(layout, structure);
      for (const factor of [1, 0.937, 1.2031]) {
        const cps = structure.cps * factor;
        checks += checkPlacement(cps, renderTiming(structure, segments, cps)!, 24);
      }
    }
    expect(checks).toBeGreaterThan(3_000);
  });

  test('without it the same take starts at other fractions of a frame', () => {
    // What the check above looks at: the unplaced times of the first tempo do differ.
    const cps = cpsOf(148, '7/8');
    const [s] = selectHaps([hap(20.3125, 21, { s: 'take' })]).selected;
    const at = (from: number, isRecording: boolean) => {
      const r = req({ fromBar: from, toBar: from + 8 });
      const plan = windowPlan(r, cps, 6 / cps);
      const { t } = chunkHapTiming(s!, r, plan, cps, undefined, isRecording);
      return Math.round((from * SR) / cps) - plan.windowStartFrame + t * SR;
    };
    const starts = Array.from({ length: 6 }, (_, i) => 15 + i);
    const spread = (xs: number[]) => Math.max(...xs) - Math.min(...xs);
    expect(spread(starts.map((from) => at(from, false)))).toBeGreaterThan(0.5);
    expect(spread(starts.map((from) => at(from, true)))).toBeLessThan(1e-6);
  });

  test('changes nothing but t', () => {
    const structure = mixedMeterStructure;
    const timing = renderTiming(structure, layoutSegments('linear', structure), structure.cps)!;
    const [s] = selectHaps([hap(5.3, 6.1, { s: 'take', clip: 1.5 })]).selected;
    for (const map of [undefined, timing]) {
      const r = req({ fromBar: 5, toBar: 7 });
      const plan = windowPlan(r, structure.cps, 1, 0, map);
      const plain = chunkHapTiming(s!, r, plan, structure.cps, map, false);
      const placed = chunkHapTiming(s!, r, plan, structure.cps, map, true);
      expect({ ...placed, t: plain.t }).toEqual(plain);
      expect(placed.t).not.toBe(plain.t);
    }
  });
});

describe('durSec of a recording', () => {
  const event = (value: Record<string, unknown>, recordings = TAKES) => {
    const source = { value, wholeBeginCycles: 0, wholeDurCycles: 1 };
    return eventsFromValues([source], 0.5, undefined, recordings)[0]!;
  };

  test('the slice when clip, loop and release are unset', () => {
    expect(event({ s: 'take' }).durSec).toBe(6);
    expect(event({ s: 'take', n: 1 }).durSec).toBe(1);
    expect(event({ s: 'take', begin: 0.5, speed: -1.5 }).durSec).toBe(2);
    expect(event({ s: 'take', speed: 0 }).durSec).toBe(0);
    expect(event({ s: 'take', clip: null, loop: null, release: null }).durSec).toBe(6);
  });

  test('the hap when one of them is set, or for another sound', () => {
    for (const o of [{ clip: 1 }, { loop: 0 }, { loop: 1 }, { release: 0.1 }, { s: 'sine' }]) {
      expect(event({ s: 'take', ...o }).durSec).toBe(2);
    }
    // Without recordings `take` is some other sound.
    expect(event({ s: 'take' }, declared({})).durSec).toBe(2);
  });

  test('clip and duration count for a recording that follows its hap, not for a synth', () => {
    const durations = (value: Record<string, unknown>, timing?: RenderTiming) => {
      const { selected } = selectHaps([hap(1, 1.5, value)]);
      const [event] = eventsFromValues(eventSources(selected), 0.5, timing, TAKES);
      const last = selected[0]!;
      const played = Number(last.hap.duration);
      const preset = exportTimingEvent(last.value, 1, played, 0.5, timing, TAKES);
      return [event!.durSec, preset.durSec];
    };
    expect(durations({ s: 'take', clip: 4 })).toEqual([4, 4]);
    expect(durations({ s: 'take', clip: 0.5 })).toEqual([0.5, 0.5]);
    expect(durations({ s: 'take', loop: 1, duration: 3 })).toEqual([6, 6]);
    expect(durations({ s: 'take', release: 0.1, duration: 3, clip: 2 })).toEqual([12, 12]);
    // The effects of an entry live for the played length too.
    expect(durations({ s: 'take', duration: 5, FX: [{ gain: 1 }] })).toEqual([10, 10]);
    // The slice is what it was.
    expect(durations({ s: 'take', duration: 5 })).toEqual([6, 6]);
    // A synth counts for its written length in a plain render.
    expect(durations({ s: 'sine', clip: 4 })).toEqual([1, 4]);

    // In a mixed meter the played length goes through the song's clock, as the hap's does.
    const structure = mixedMeterStructure;
    const timing = renderTiming(structure, layoutSegments('linear', structure), structure.cps)!;
    const { selected } = selectHaps([hap(1, 2, { s: 'take', clip: 6 })]);
    const [event] = eventsFromValues(eventSources(selected), structure.cps, timing, TAKES);
    expect(event!.durSec).toBeCloseTo(timing.secondsAt(7) - timing.secondsAt(1), 12);
  });

  test('the longer of slice and hap with FX entries', () => {
    expect(event({ s: 'take', FX: [{ gain: 1 }] }).durSec).toBe(6);
    expect(event({ s: 'take', n: 1, FX: [{ gain: 1 }] }).durSec).toBe(2);
    expect(event({ s: 'take', n: 1, FX: [] }).durSec).toBe(1);
  });

  test('an export keeps the end of a take that outlasts its last hap', () => {
    const decay = (recordings?: DeclaredRecordings) =>
      exportDecay([exportTimingEvent({ s: 'take' }, 3, 1, 0.5, undefined, recordings)], 8);
    // The hap is 6 s to 8 s, the take 6 s to 12 s, plus the 0.01 s release.
    expect(decay(TAKES).tailFrames).toBe(Math.ceil(4.01 * SR));
    expect(decay().tailFrames).toBe(Math.ceil((8.01 - 8) * SR));
    expect(decay(TAKES).lookbackSec).toBeCloseTo(6.51, 9);
  });
});

describe('the job', () => {
  const plan = (haps: any[], r: RenderRequest, recordings?: DeclaredRecordings) => {
    const { selected } = selectHaps(haps);
    const window = windowPlan(r, 0.5, 0);
    return planEngineJob(selected, selected, window, r, 0.5, 0, undefined, recordings).job;
  };

  test('samples: the names its haps play, sorted, with their stems', () => {
    const recordings = declared({
      zed: ['a'],
      keys: { e4: ['b'], c3: ['a', 'b'] },
      kit_take: ['b'],
      unused: ['a'],
      later: ['a'],
    });
    const haps = [
      hap(0, 1, { s: 'Zed' }),
      hap(0, 1, { s: 'take', bank: 'Kit' }),
      hap(0.5, 1, { s: 'keys', note: 'c3' }),
      hap(0.5, 1, { s: 'sine' }),
      hap(5, 6, { s: 'later' }),
    ];
    const job = plan(haps, req(), recordings);
    expect(JSON.stringify(job.samples)).toBe(
      '{"keys":{"e4":["b"],"c3":["a","b"]},"kit_take":["b"],"zed":["a"]}',
    );
    expect(validateEngineJob(job).errors).toEqual([]);
    // The values keep the names the song wrote.
    expect(job.values.map((v) => v.s)).toEqual(['Zed', 'take', 'keys', 'sine']);
  });

  test('a stem that is a path is refused', () => {
    const job = plan([hap(0, 1, { s: 'take' })], req(), declared({ take: ['a'] }));
    const errors = (stem: string) =>
      validateEngineJob({ ...job, samples: { take: [stem] } }).errors;
    for (const stem of ['a', 'A b_c-9', 'x'.repeat(64)]) expect(errors(stem)).toEqual([]);
    for (const stem of ['', '..', '../a', '/a', 'a/b', 'a\\b', 'a.b', ' a', 'a ', 'x'.repeat(65)]) {
      expect(errors(stem)).toEqual([
        `samples.take: ${JSON.stringify(stem)} is no name of a recording`,
      ]);
    }
  });

  test('is unchanged without a recording in it, whatever the song declared', () => {
    const haps = [hap(0.3, 0.7, { s: 'sine' }), hap(1.1, 2, { s: 'take' })];
    const without = plan(haps, req());
    expect('samples' in without).toBe(false);
    expect(JSON.stringify(plan(haps, req(), declared({ other: ['a'] })))).toBe(
      JSON.stringify(without),
    );
  });

  test("the hap's duration stays the hap's", () => {
    const job = plan([hap(0, 1, { s: 'take' })], req(), TAKES);
    expect(job.pauses[0]!.haps[0]!.duration).toBe(2);
  });

  test('clip and its other name legato arrive as clip', async () => {
    const { note } = (await import('@strudel/core')) as any;
    const value = note('c3').s('take').legato(1.5).queryArc(0, 1)[0].value;
    expect(value.clip).toBe(1.5);
    expect('legato' in value).toBe(false);
  });
});

describe('planRender', () => {
  test("a chunk after the written end of a clipped take holds the take's start", async () => {
    const played: PlannerRuntime = {
      evaluate: async () => true,
      evalError: () => null,
      state: () => ({ structure: null, cps: 0.5, seed: 0 }),
      query: (from, to) => (from <= 1 && to > 1 ? [hap(1, 1.5, { s: 'take', clip: 4 })] : []),
      recordings: () => TAKES,
    };
    const code = 'const meta = { bpm: 120 };';
    const at = req({ code, fromBar: 2, toBar: 4, lookbackSec: 'auto' });
    const planned = await planRender(played, code, singleChunkRequest(at), []);
    const job = JSON.parse(planned.chunks[0]!.json);
    // Bar 1 to bar 3 is four seconds, of which the window hears the last two.
    expect(job.pauses.flatMap((p: any) => p.haps)).toMatchObject([{ duration: 4 }]);
  });

  /** A song that plays the six-second take once, from bar 1 to the start of bar 4 (two seconds a
   *  bar), on a hap of half a second. */
  const rt = (recordings?: DeclaredRecordings): PlannerRuntime => ({
    evaluate: async () => true,
    evalError: () => null,
    state: () => ({ structure: null, cps: 0.5, seed: 0 }),
    query: (from, to) => (from <= 1 && to > 1 ? [hap(1, 1.25, { s: 'take' })] : []),
    ...(recordings ? { recordings: () => recordings } : {}),
  });
  const code = 'const meta = { bpm: 120 };';
  const request = req({ code, fromBar: 3, toBar: 4, lookbackSec: 'auto' });

  test("a chunk in the middle of a take starts early enough to hold the take's start", async () => {
    const chunk = async (recordings?: DeclaredRecordings) => {
      const planned = await planRender(rt(recordings), code, singleChunkRequest(request), []);
      const { json, plan } = planned.chunks[0]!;
      return { job: JSON.parse(json), c0: plan.c0 };
    };
    const withTake = await chunk(TAKES);
    expect(withTake.c0).toBe(0);
    expect(withTake.job.samples).toEqual({ take: ['a', 'b'] });
    expect((await chunk()).job.pauses.flatMap((p: any) => p.haps)).toEqual([]);
  });

  test('the single-chunk request carries the recordings, and none for no project', () => {
    expect(singleChunkRequest({ ...request, recordings: {} }).recordings).toEqual({});
    expect('recordings' in singleChunkRequest(request)).toBe(false);
  });
});

describe('seams inside a recording that moves', () => {
  /** A song of the given haps, at 120 BPM in 4/4 (two seconds a bar) unless `cps` says so. */
  const song = (
    haps: any[],
    cps = 0.5,
    recordings: DeclaredRecordings = TAKES,
  ): PlannerRuntime => ({
    evaluate: async () => true,
    evalError: () => null,
    state: () => ({ structure: null, cps, seed: 0 }),
    query: (from, to) =>
      haps.filter((h) => {
        const at = h.whole.begin.valueOf();
        return at >= from && at < to;
      }),
    recordings: () => recordings,
  });
  const code = 'const meta = { bpm: 120 };';
  const length = { kind: 'length', bars: 24 } as const;
  type Planned = Awaited<ReturnType<typeof planRender>>;
  type Chunk = Planned['chunks'][number];

  /** The frame of the song a chunk's buffer begins at. */
  const originOf = ({ plan }: Chunk, cps: number) =>
    Math.round((plan.fromBar * SR) / cps) - plan.windowStartFrame;

  /** Where each hap's recording starts, in frames from the start of the song, by its onset. */
  function starts(chunk: Chunk, cps: number): Map<number, number> {
    const job = JSON.parse(chunk.json);
    const out = new Map<number, number>();
    job.pauses.forEach((p: any, j: number) => {
      for (const h of p.haps) {
        const at = h.t + (job.values[h.v].nudge ?? 0);
        // The source must be scheduled before it starts, and inside the buffer.
        expect(at).toBeGreaterThanOrEqual(j === 0 ? 0 : p.suspendSec);
        out.set(h.cycle, originOf(chunk, cps) + at * SR);
      }
    });
    return out;
  }

  test('a take that starts before the seam is in the chunk that ends there', async () => {
    const haps = [2, 5, 8, 11, 14, 17, 20, 23].map((at) =>
      hap(at, at + 1, { s: 'take', nudge: -0.02 }),
    );
    const { chunks } = await planRender(song(haps), code, { length }, []);
    expect(chunks.length).toBeGreaterThan(1);
    const seams = chunks.slice(1).map((c) => c.plan.fromBar);
    // The song must have a take right on a seam, or the test shows nothing.
    expect(seams.some((bar) => haps.some((h) => h.whole.begin.valueOf() === bar))).toBe(true);
    for (const [i, bar] of seams.entries()) {
      if (!haps.some((h) => h.whole.begin.valueOf() === bar)) continue;
      const before = starts(chunks[i]!, 0.5).get(bar);
      expect(before).toBeCloseTo(bar * 2 * SR - 0.02 * SR, 3);
      expect(starts(chunks[i + 1]!, 0.5).get(bar)).toBeCloseTo(before!, 3);
    }
  });

  test('a nudge of either sign starts a take on the same frame in every chunk', async () => {
    const cps = cpsOf(148, '7/8');
    for (const nudge of [-3.1, -0.4, -0.02, 0.02, 0.7]) {
      const haps = Array.from({ length: 24 }, (_, i) => hap(i + 0.25, i + 1, { s: 'take', nudge }));
      const { chunks } = await planRender(song(haps, cps), code, { length }, []);
      expect(chunks.length).toBeGreaterThan(1);
      const known = new Map<number, number>();
      let shared = 0;
      for (const chunk of chunks) {
        for (const [onset, frame] of starts(chunk, cps)) {
          const exact = (onset / cps + nudge) * SR;
          if (known.has(onset)) shared++;
          expect(frame).toBeCloseTo(known.get(onset) ?? frame, 3);
          expect(Math.abs(frame - exact)).toBeLessThan(1.001);
          known.set(onset, frame);
        }
        // No take that starts inside the chunk's own bars is missing from it.
        const { fromBar, toBar } = chunk.plan;
        for (const h of haps) {
          const start = h.whole.begin.valueOf() / cps + nudge;
          if (start * cps >= fromBar && start * cps < toBar) {
            expect(starts(chunk, cps).has(h.whole.begin.valueOf())).toBe(true);
          }
        }
      }
      expect(shared).toBeGreaterThan(0);
    }
  });

  test('every chunk begins on a render quantum of the song', async () => {
    const structure = mixedMeterStructure;
    const mapped = renderTiming(structure, layoutSegments('linear', structure), structure.cps)!;
    const { selected } = selectHaps(
      Array.from({ length: 24 }, (_, i) => hap(i, i + 1, { s: 'take', nudge: -0.013 })),
    );
    for (const [cps, timing] of [
      [cpsOf(148, '7/8'), undefined],
      [cpsOf(97.3, '3/4'), undefined],
      [structure.cps, mapped],
    ] as const) {
      const offsets = new Set<number>();
      for (let from = 0; from < 16; from++) {
        for (const back of [0, 1, 5]) {
          const r = req({ fromBar: from, toBar: from + 4 });
          const bare = windowPlan(r, cps, Math.min(back, from) / cps, 0, timing);
          const inside = selected.filter((s) => s.onsetCycle >= bare.c0 && s.onsetCycle < bare.c1);
          const plan = recordingWindow(bare, inside, r, cps, timing, TAKES);
          const song = timing ? timing.frameAt(from, SR) : Math.round((from * SR) / cps);
          // `+ 0`: a buffer that begins before the song gives -0.
          expect(((song - plan.windowStartFrame) % 128) + 0).toBe(0);
          offsets.add((song - bare.windowStartFrame) % 128);
          const added = plan.windowStartFrame - bare.windowStartFrame;
          expect(preRollFrames(plan, r, cps, timing)).toBe(added);
          expect(plan.frames - bare.frames).toBe(added);
          expect(plan.contentFrames).toBe(bare.contentFrames);
          // The content is still where it was, and the bars are scheduled as long before it.
          expect(plan.bufferStartSec + plan.lookbackSecUsed).toBeCloseTo(
            bare.bufferStartSec + bare.lookbackSecUsed,
            9,
          );
          const nBars = plan.c1 - plan.c0;
          const pauses = (pre: number) => pauseSchedule(nBars, cps, SR, timing, plan.c0, pre);
          const [was, now] = [pauses(0).suspendSec, pauses(added / SR).suspendSec];
          expect(now[0]).toBe(0);
          for (let j = 1; j < nBars; j++) expect(now[j]).toBeCloseTo(was[j]! + added / SR, 9);
        }
      }
      // Without it they begin all over the quantum.
      expect(offsets.size).toBeGreaterThan(5);
    }
  });

  test('a song without recordings keeps its windows and jobs', async () => {
    const haps = Array.from({ length: 24 }, (_, i) => hap(i, i + 1, { s: 'sine', nudge: -0.02 }));
    const cps = cpsOf(148, '7/8');
    const plan = async (recordings: DeclaredRecordings) =>
      (await planRender(song(haps, cps, recordings), code, { length }, [])).chunks;
    const none = await plan(declared({}));
    for (const { plan: p } of none) {
      const bars = Math.round(((p.fromBar - p.c0) / cps) * SR);
      expect(p.windowStartFrame).toBe(bars);
    }
    const at = (chunks: Chunk[]) => chunks.map((c) => originOf(c, cps) % 128);
    expect(new Set(at(none)).size).toBeGreaterThan(1);
  });

  test('one chunk alone is the chunk of the whole plan', async () => {
    const haps = Array.from({ length: 24 }, (_, i) =>
      hap(i, i + 1, { s: 'take', nudge: i % 2 ? -0.02 : 0.02 }),
    );
    const whole = await planRender(song(haps), code, { length }, []);
    expect(whole.chunks.length).toBeGreaterThan(1);
    for (const { json, plan } of whole.chunks) {
      const r = req({
        code,
        fromBar: plan.fromBar,
        toBar: plan.toBar,
        lookbackSec: plan.lookbackSec,
        ...(plan.toBar < 24 ? { endBar: 24 } : {}),
      });
      const alone = await planRender(song(haps), code, singleChunkRequest(r), []);
      expect(alone.chunks[0]!.json).toBe(json);
    }
  });

  test('a take that starts before the song says so', async () => {
    const early = [hap(0, 1, { s: 'take', nudge: -0.02 }), hap(3, 4, { s: 'take', nudge: -0.02 })];
    const { errors, chunks } = await planRender(song(early), code, { length }, []);
    expect(errors.map((e) => e.message)).toEqual([
      "the recording 'take' starts before bar 1 (its nudge is negative): its start is cut",
    ]);
    // It plays from where it is, not from its first frame.
    expect(starts(chunks[0]!, 0.5).get(0)).toBeCloseTo(-0.02 * SR, 3);
    const later = await planRender(song(early.slice(1)), code, { length }, []);
    expect(later.errors).toEqual([]);
  });

  test('a loop export refuses a take that starts before its loop', async () => {
    const looped = `const meta = { bpm: 120, sections: [{ name: 'in', bars: 4 }, { name: 'body', bars: 4, loop: true }] };`;
    const clip = { kind: 'clip' } as const;
    const plan = (nudge: number, preset?: 'tagged-loop') =>
      planRender(
        song([hap(4, 5, { s: 'take', nudge })]),
        looped,
        { length: clip, ...(preset ? { preset } : {}) },
        [],
      );
    await expect(plan(-0.02, 'tagged-loop')).rejects.toThrow(
      "the recording 'take' in bar 5 starts before the loop does",
    );
    await plan(0.02, 'tagged-loop');
    await plan(-0.02);
  });
});

describe('renderOffline', () => {
  test('starts recordings on the frames the job has, and other sounds where they were', async () => {
    const cps = cpsOf(148, '7/8');
    const r = req({ fromBar: 3, toBar: 6 });
    const plan = windowPlan(r, cps, 2 / cps);
    const haps = [
      hap(1.3, 2, { s: 'take' }),
      hap(1.3, 2, { s: 'sine' }),
      hap(4.7, 5, { s: 'Take' }),
    ];
    const { selected } = selectHaps(haps);
    const want = planEngineJob(selected, selected, plan, r, cps, 0, undefined, TAKES);
    const { deps, calls } = recordingDeps();
    const got = await renderOffline({ haps, cps, seed: 0, req: r, plan, recordings: TAKES }, deps);
    expect(got.errors).toEqual([]);
    const jobHaps = want.job.pauses.flatMap((p) => p.haps);
    expect(calls.map((c) => c.t)).toEqual(jobHaps.map((h) => h.t));
    expect(calls.map((c) => c.dur)).toEqual(jobHaps.map((h) => h.duration));
    expect(calls[0]!.t).not.toBe(calls[1]!.t);
    expect(calls[1]!.t).toBe((1.3 - plan.c0) / cps);
    expect(got.events).toEqual(want.events);
  });
});

test('registerRecordings: a URL per stem, in the shape of the bank', () => {
  const maps: unknown[] = [];
  registerRecordings(
    new Map<string, RecordingBank>([
      ['take', ['a', 'my take']],
      ['keys', { e4: ['b'], c3: ['a'] }],
    ]),
    'http://x/recordings/',
    (map) => maps.push(map),
  );
  expect(maps).toEqual([
    {
      take: ['http://x/recordings/a.wav', 'http://x/recordings/my%20take.wav'],
      keys: { e4: ['http://x/recordings/b.wav'], c3: ['http://x/recordings/a.wav'] },
    },
  ]);
});
