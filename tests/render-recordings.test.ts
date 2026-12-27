// Project recordings in the render planner: where a take starts in each chunk, how long it is
// taken to sound, and the job's `samples` field; `renderOffline` places them the same way.
import { describe, expect, test } from 'bun:test';
import { registerRecordings, renderOffline } from '../src/lib/audio/offline';
import type { RenderRequest } from '../src/lib/render/contract';
import { planEngineJob, validateEngineJob } from '../src/lib/render/engine-job';
import { planRender, singleChunkRequest, type PlannerRuntime } from '../src/lib/render/job-plan';
import { exportDecay } from '../src/lib/render/lookback';
import { chunkHapTiming, eventSources, selectHaps, windowPlan } from '../src/lib/render/plan';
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
  // Never early, and at most a frame late.
  for (const [onset, frame] of frames) {
    const exact = (timing ? timing.secondsAt(onset) : onset / cps) * SR;
    expect(frame - exact).toBeGreaterThan(-1e-5);
    expect(frame - exact).toBeLessThan(1);
  }
  return checks;
}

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
