/**
 * One recording in two chunks, planned with the committed host bundle: it must start after the
 * chunk does, open the gates of its worklet LFOs in the same render quantum, and carry the same
 * modulators in both.
 */

import { describe, expect, test } from 'bun:test';
import type { EngineJob } from '../src/lib/render/engine-job';
import { host } from './helpers/host-vm';

const SR = 44100;
const QUANTUM = 128;

interface Chunk {
  job: EngineJob;
  /** The song frame its buffer begins at. */
  origin: number;
}

async function plan(code: string, toBar: number, recordings = true): Promise<Chunk[]> {
  const h = host();
  const request = {
    ...(recordings
      ? { recordings: { take: { frames: 3 * SR, sampleRate: SR, channels: 1 } } }
      : {}),
    length: { kind: 'window', fromBar: 0, toBar, layout: 'linear' },
  };
  const result = await h.call('planRender', code, JSON.stringify(request));
  expect(result).toEqual({ ok: true, value: 'ok' });
  const planned = JSON.parse(h.get('__strudelandRender'));
  expect(planned.errors).toEqual([]);
  return planned.chunks.map((c: any) => ({
    job: JSON.parse(c.json),
    origin: Math.round((c.plan.fromBar * SR) / planned.cps) - c.plan.windowStartFrame,
  }));
}

const song = (bpm: number, pattern: string) =>
  `const meta = { bpm: ${bpm}, meter: '4/4' };\nsamples({ take: 'recording:take' });\n$: ${pattern}`;

/** The haps of a chunk's job with their values. */
const haps = ({ job }: Chunk) =>
  job.pauses.flatMap((p) => p.haps).map((h) => ({ ...h, value: job.values[h.v] as any }));

describe('a nudged recording that starts with the song', () => {
  for (const pattern of [
    "s('take').slow(4).late(0.035).nudge(-0.07)",
    "s('take').slow(4).late(0.5).nudge(-1).vib(5)",
    "s('take').slow(4).late(0.5).nudge(-1)",
  ]) {
    test(pattern, async () => {
      for (const chunk of await plan(song(120, pattern), 4)) {
        for (const { t, value } of haps(chunk)) expect(t + value.nudge).toBeGreaterThanOrEqual(0);
      }
    });
  }
});

/** The first quantum in which a worklet LFO of a hap at `t` runs: `currentTime > begin`, with
 *  `begin` as the float32 the worklet gets. */
function gate(t: number): number {
  let q = Math.max(0, Math.floor((t * SR) / QUANTUM) - 2);
  while ((q * QUANTUM) / SR <= Math.fround(t)) q++;
  return q * QUANTUM;
}

test('the LFOs of a recording start in the same quantum in every chunk', async () => {
  let shared = 0;
  const off: number[] = [];
  // At 163 bpm the onset is exactly on a quantum.
  for (let bpm = 63; bpm <= 190; bpm += 5) {
    const pattern = "s('take').slow(16).late(7).phaser(2).tremolo(3).tremolodepth(0.8)";
    const gates = (await plan(song(bpm, pattern), 16)).flatMap((chunk) =>
      haps(chunk)
        .filter((h) => h.cycle === 7)
        .map(({ t }) => chunk.origin + gate(t)),
    );
    if (gates.length > 1) shared++;
    if (new Set(gates).size > 1) off.push(bpm);
  }
  expect(off).toEqual([]);
  expect(shared).toBeGreaterThan(20);
});

describe('a note longer than a bar carries each modulator once', () => {
  const configs = (chunk: Chunk, kind: string) =>
    haps(chunk)
      .filter((h) => h.value.s === 'take' || h.value.s === 'sawtooth')
      .map((h) => {
        const { __ids, ...rest } = h.value[kind];
        return Object.values(rest);
      });

  for (const [kind, pattern] of [
    ['lfo', "slow(16).late(7).lfo({ c: 'gain', r: 3, da: 0.02 })"],
    ['lfo', "vib(4).slow(16).late(7).lfo({ c: 'vibmod', r: 3, da: 0.02 })"],
    ['env', "lpf(900).slow(16).late(7).env({ c: 'lpf', a: 1, d: 1, da: 300 })"],
  ] as const) {
    test(pattern, async () => {
      const chunks = await plan(song(120, `s('take').${pattern}`), 24);
      const all = chunks.flatMap((chunk) => configs(chunk, kind));
      expect(all.length).toBeGreaterThan(2);
      for (const one of all) expect(one).toEqual(all[0]!);
      expect(all[0]).toHaveLength(1);
    });
  }

  test('two modulators in a row stay two, each with the values at the onset', async () => {
    const pattern = `s('take').slow(16).late(7).lfo({ c: 'gain', r: "<3 5>" }).lfo({ c: 'pan', r: 2 })`;
    const chunks = await plan(song(120, pattern), 24);
    const at7 = chunks.flatMap((chunk) => configs(chunk, 'lfo')).slice(0, 2);
    for (const one of at7) {
      expect(one).toEqual([
        { control: 'gain', rate: 5 },
        { control: 'pan', rate: 2 },
      ] as any);
    }
  });

  test('an ordinary song keeps what it had', async () => {
    const code = `const meta = { bpm: 120, meter: '4/4' };\n$: s('sawtooth').slow(16).late(7).lfo({ c: 'gain', r: 3 })`;
    const [chunk] = await plan(code, 24, false);
    expect(configs(chunk!, 'lfo')[0]).toHaveLength(16);
  });
});
