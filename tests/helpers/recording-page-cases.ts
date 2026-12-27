/**
 * Songs with project recordings planned as the render page plans them (the app's prebake over the
 * real superdough) and as the headless host does (the committed bundle): the same jobs, byte for
 * byte, and the same refusals. Runs in a process of its own (`host-recordings.test.ts`): it
 * registers sounds, and the page side needs the real scope functions.
 */

import { afterAll, beforeEach, expect, test } from 'bun:test';
import { get } from 'svelte/store';
import { soundMap } from 'superdough';
import { createOfflineBackend, registerRecordings } from '../../src/lib/audio/offline';
import type { RenderPlanInput } from '../../src/lib/render/contract';
import { PlanJobError, planRender, type PlannedRender } from '../../src/lib/render/job-plan';
import { prebake } from '../../src/lib/strudel/prebake';
import {
  snapshotRecordings,
  type ProjectRecordings,
  type RecordingInfos,
} from '../../src/lib/strudel/recordings';
import { createRuntime } from '../../src/lib/strudel/runtime';
import { host } from './host-vm';

const INFOS: RecordingInfos = {
  'my take': { frames: 6 * 44100, sampleRate: 44100, channels: 1 },
  low: { frames: 48000, sampleRate: 48000, channels: 1 },
  high: { frames: 22050, sampleRate: 44100, channels: 2 },
  bad: { error: 'no audio in the file' },
};

const runtimes: { dispose?(): void }[] = [];
afterAll(() => runtimes.forEach((r) => r.dispose?.()));
beforeEach(() => soundMap.set({}));

type Outcome = { planned: PlannedRender } | { kind: string; error: string };

async function onPage(code: string, request: RenderPlanInput): Promise<Outcome> {
  const recordings = snapshotRecordings(request.recordings, (banks) =>
    registerRecordings(banks, 'http://localhost/recordings/'),
  );
  const runtime = createRuntime({
    backends: { superdough: createOfflineBackend() },
    prebake: () => prebake(recordings),
  });
  runtimes.push(runtime as { dispose?(): void });
  try {
    const planned = await planRender(
      {
        evaluate: (c, opts) => runtime.evaluate(c, opts),
        evalError: () => get(runtime.store).evalError,
        state: () => {
          const s = get(runtime.store);
          return { structure: s.structure, cps: s.cps, seed: s.seed };
        },
        query: (from, to, segments) => runtime.query(from, to, segments),
        recordings: () => recordings.declared(),
      },
      code,
      request,
      [],
    );
    return { planned };
  } catch (e) {
    if (e instanceof PlanJobError) return { kind: e.kind, error: e.message };
    throw e;
  }
}

async function onHost(code: string, request: RenderPlanInput): Promise<Outcome> {
  const h = host();
  const r = await h.call('planRender', code, JSON.stringify(request));
  if (!r.ok) return { kind: r.kind, error: r.error };
  return { planned: JSON.parse(h.get('__strudelandRender')) };
}

async function both(code: string, request: RenderPlanInput): Promise<Outcome> {
  const page = await onPage(code, request);
  const inHost = await onHost(code, request);
  // `errors` differs by design (the host README); everything else is one plan.
  const plain = (o: Outcome) =>
    'planned' in o ? { ...JSON.parse(JSON.stringify(o.planned)), errors: null } : o;
  expect(plain(inHost)).toEqual(plain(page));
  if ('planned' in page && 'planned' in inHost) {
    expect(inHost.planned.chunks.map((c) => c.json)).toEqual(
      page.planned.chunks.map((c) => c.json),
    );
  }
  return page;
}

const HEADER = "const meta = { bpm: 148, meter: '7/8' };\n";
const LENGTH: RenderPlanInput = { length: { kind: 'length', bars: 20 }, recordings: INFOS };

test('one plan for a list, a map by note, a bank and other sounds', async () => {
  const code = `${HEADER}samples({ 'My Take': 'recording:my take' })
samples({ keys: { c3: 'recording:low', c5: ['recording:high', 'recording:low'] }, x: 'x.wav' })
samples({ kit_hit: ['recording:low', 'recording:high'] })
stack(
  s("My_Take").slow(4).begin("<0 0.25>"),
  note("c2 e4 g5").s("keys").n("<0 1>").room(0.2),
  s("hit*3").bank("Kit").speed("<1 -1.5>").FX(gain(0.5)),
  note("c e").s("sine"),
)`;
  const outcome = await both(code, { ...LENGTH, includeEvents: true });
  if (!('planned' in outcome)) throw new Error(outcome.error);
  const jobs = outcome.planned.chunks.map((c) => JSON.parse(c.json));
  expect(jobs.length).toBeGreaterThan(1);
  expect(jobs[0].samples).toEqual({
    keys: { c3: ['low'], c5: ['high', 'low'] },
    kit_hit: ['low', 'high'],
    my_take: ['my take'],
  });
  // The take is six seconds long, on haps of four bars.
  const takes = outcome.planned.events!.filter((e) => e.s === 'My_Take');
  expect(takes.map((e) => e.durSec)).toContain(6);
});

test('one plan for the length of a recording in a song', async () => {
  const code = `${HEADER}samples({ take: ['recording:my take', 'recording:low'] })
const seconds = await getDur('take', 1)
s("take").n(1).end(0.5 / seconds).slow(2)`;
  const outcome = await both(code, LENGTH);
  if (!('planned' in outcome)) throw new Error(outcome.error);
  const [value] = JSON.parse(outcome.planned.chunks[0]!.json).values;
  // Chromium decodes a second at 48 kHz to one frame less than a second (`decodedFrames`).
  expect(value).toMatchObject({ s: 'take', n: 1, end: 0.5 / (44099 / 44100) });
});

test('a preset export keeps the end of the last take', async () => {
  const code = `${HEADER}samples({ take: 'recording:my take' })\ns("take")`;
  const length = { kind: 'length', bars: 1 } as const;
  const outcome = await both(code, { length, recordings: INFOS, preset: 'one-shot' });
  if (!('planned' in outcome)) throw new Error(outcome.error);
  // The take starts at 0 and lasts 6 s, more than four times the one bar.
  const { musicFrames, export: preset } = outcome.planned;
  expect((musicFrames + preset!.tailFrames) / 44100).toBeCloseTo(6.01, 3);
});

const song = (map: string) => `${HEADER}samples(${map})\ns("take")`;

test.each([
  ["{ take: 'recording:x' }", INFOS, "'x' not found: this project has no recordings/x.wav"],
  ["{ take: 'recording:low' }", {}, "'low' not found"],
  ["{ take: 'recording:bad' }", INFOS, "'bad' cannot be read: no audio in the file"],
  ["{ take: 'recording:low' }", undefined, "'low': this song is not in a project"],
  ["{ take: 'recording:low' }", 'denied', "recordings: the project's recordings folder cannot be"],
  ['{ take: "recording:my take" }', INFOS, "single quotes, samples({ take: 'recording:my take' })"],
  ["'recording:low'", INFOS, "name the sound, samples({ name: 'recording:low' })"],
  ["{ sine: 'recording:low' }", INFOS, "'sine' is a built-in sound"],
  ["{ take: ['recording:low', 'x.wav'] }", INFOS, "'take' mixes recordings and URLs"],
] as [string, ProjectRecordings | undefined, string][])(
  'one refusal for samples(%s)',
  async (map, recordings, text) => {
    const outcome = await both(song(map), {
      length: LENGTH.length,
      ...(recordings ? { recordings } : {}),
    });
    expect(outcome).toEqual({ kind: 'eval', error: expect.stringContaining(text) });
  },
);

test('an unreadable folder changes nothing in a song without recordings', async () => {
  for (const code of [`${HEADER}s("sine")`, `${HEADER}samples({ bd: 'bd.wav' })\ns("sine")`]) {
    const { length } = LENGTH;
    const outcome = await both(code, { length, recordings: 'denied' });
    expect(outcome).toHaveProperty('planned');
    expect(outcome).toEqual(await both(code, { length, recordings: {} }));
  }
});

test('query plans no recordings: it has no project', async () => {
  const r = await host().call('query', song("{ take: 'recording:low' }"), 0, 1, 'linear');
  expect(r.ok).toBe(false);
  expect(r.error).toContain('this song is not in a project');
});
