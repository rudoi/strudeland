// Project recordings in songs: the sample map, its messages, the wrapped scope functions, and the
// sampler rules the planner copies from superdough.
import { describe, expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { mini } from '@strudel/mini';
import { registerSynthSounds, registerZZFXSounds, soundMap } from 'superdough';
import { getCommonSampleInfo } from 'superdough/util.mjs';
import {
  BUILT_IN_SOUNDS,
  decodedFrames,
  parseSampleMap,
  recordingOf,
  recordingScope,
  resolveSample,
  sliceSeconds,
  snapshotRecordings,
  soundName,
  type ProjectRecordings,
  type RecordingBank,
  type RecordingInfos,
} from '../src/lib/strudel/recordings';

const header = (frames = 44100, sampleRate = 44100) => ({ frames, sampleRate, channels: 1 });
const INFOS: RecordingInfos = {
  a: header(),
  b: header(88200),
  'my take-01': header(22050),
  fast: header(48000, 48000),
  bad: { error: 'no audio in the file' },
};
const parse = (map: unknown, infos: RecordingInfos | null = INFOS) => {
  const { banks, rest } = parseSampleMap(map, infos);
  return { banks: Object.fromEntries(banks), rest };
};
const message = (map: unknown, infos: RecordingInfos | null = INFOS): string => {
  try {
    parseSampleMap(map, infos);
  } catch (e) {
    return (e as Error).message;
  }
  throw new Error('the map was accepted');
};

describe('parseSampleMap', () => {
  test('one stem, a list and a map by note', () => {
    expect(parse({ take: 'recording:a' })).toEqual({ banks: { take: ['a'] }, rest: null });
    expect(parse({ take: ['recording:a', 'recording:my take-01'] }).banks).toEqual({
      take: ['a', 'my take-01'],
    });
    const byNote = {
      e4: 'recording:b',
      c3: ['recording:a', 'recording:b'],
      g3: [],
      _base: 'https://x/',
    };
    const { take } = parse({ take: byNote }).banks;
    expect(take).toEqual({ e4: ['b'], c3: ['a', 'b'] });
    expect(Object.keys(take!)).toEqual(['e4', 'c3']);
  });

  test('names are registered as superdough registers them', () => {
    expect(Object.keys(parse({ 'My  Take': 'recording:a' }).banks)).toEqual(['my_take']);
    expect(soundName('A b\tC')).toBe('a_b_c');
  });

  test('ordinary sounds stay for the original function', () => {
    const urls = { bd: 'bd.wav', keys: { c3: ['c.wav'] }, _base: 'https://x/' };
    expect(parse(urls)).toEqual({ banks: {}, rest: urls });
    expect(parse({ ...urls, take: 'recording:a' })).toEqual({ banks: { take: ['a'] }, rest: urls });
    expect(parse({ _base: 'https://x/', take: 'recording:a' }).rest).toBeNull();
    for (const other of ['github:tidalcycles/dirt-samples', undefined, null, 3, { bd: [] }]) {
      expect(parse(other)).toEqual({ banks: {}, rest: other });
    }
    // A pattern that holds no recording fails, or not, as it did before.
    const url = mini('x.wav');
    expect(parse({ x: url }).rest).toEqual({ x: url });
  });

  test('ordinary sounds need no project', () => {
    expect(parse({ bd: 'bd.wav' }, null).rest).toEqual({ bd: 'bd.wav' });
  });

  test('a stem the project does not have', () => {
    const want = "recording 'x' not found: this project has no recordings/x.wav";
    expect(message({ take: 'recording:x' })).toBe(want);
    expect(message({ take: ['recording:a', 'recording:x'] })).toBe(want);
    expect(message({ take: { c3: 'recording:x' } })).toBe(want);
    expect(message({ take: 'recording:x' }, {})).toBe(want);
    expect(message({ take: 'recording:constructor' })).toStartWith("recording 'constructor' not");
    expect(message({ take: 'recording:A' })).toStartWith("recording 'A' not found");
    for (const stem of ['café', 'cafe\u0301', '../a', 'a.b', ' a', 'x'.repeat(65)]) {
      expect(message({ take: `recording:${stem}` })).toBe(
        `recording '${stem}': a recording's file name can only have the letters a to z, digits, ` +
          'spaces, - and _ (64 characters at most), so rename the file',
      );
    }
  });

  test('a stem that cannot be read', () => {
    expect(message({ take: 'recording:bad' })).toBe(
      "recording 'bad' cannot be read: no audio in the file",
    );
  });

  test('a song outside a project', () => {
    expect(message({ take: 'recording:a' }, null)).toBe(
      "recording 'a': this song is not in a project, so it has no recordings folder",
    );
  });

  test('double quotes', () => {
    for (const map of [
      { take: mini('recording:my take-01') },
      { take: ['recording:a', mini('recording:my take-01')] },
      { take: { c3: mini('recording:my take-01') } },
    ]) {
      expect(message(map)).toBe(
        "recording: use single quotes, samples({ take: 'recording:my take-01' })",
      );
    }
    // The spelling is checked before the project.
    expect(message({ take: mini('recording:x') }, null)).toStartWith('recording: use single');
  });

  test('a recording without a name for the sound', () => {
    const want = "recording: name the sound, samples({ name: 'recording:a' })";
    expect(message('recording:a')).toBe(want);
    expect(message(mini('recording:a'))).toBe(want);
    expect(message({ '': 'recording:a' })).toBe(want);
  });

  test('the name of a built-in sound', () => {
    for (const name of ['sine', 'Sine', 'wt_flute', '~', 'z_noise']) {
      expect(message({ [name]: 'recording:a' })).toBe(
        `recording: '${name}' is a built-in sound, choose another name`,
      );
    }
  });

  test('recordings and URLs under one name', () => {
    const want = "recording: 'take' mixes recordings and URLs, use two names";
    expect(message({ take: ['recording:a', 'a.wav'] })).toBe(want);
    expect(message({ take: { c3: 'recording:a', e3: ['e.wav'] } })).toBe(want);
  });
});

describe('BUILT_IN_SOUNDS', () => {
  test('has every sound the engine builds', () => {
    const chain = readFileSync(
      new URL('../crates/strudeland-engine/src/chain.rs', import.meta.url),
      'utf8',
    );
    const table = /const NAMES: [^=]*= &\[([\s\S]*?)\n {4}\];/.exec(chain)![1]!;
    const names = [...table.matchAll(/\("([^"]+)", SourceKind::/g)].map((m) => m[1]!);
    expect(names).toContain('supersaw');
    expect(names.length).toBe(table.trim().split('\n').length);
    expect(names.filter((n) => !BUILT_IN_SOUNDS.has(n))).toEqual([]);
  });

  test('is what superdough registers, and the three rests', () => {
    const before = soundMap.get();
    try {
      soundMap.set({});
      registerSynthSounds();
      registerZZFXSounds();
      expect([...BUILT_IN_SOUNDS].sort()).toEqual(
        [...Object.keys(soundMap.get()), '-', '~', '_'].sort(),
      );
    } finally {
      soundMap.set(before);
    }
  });
});

describe('recordingScope', () => {
  function scope(infos: ProjectRecordings | null = INFOS) {
    const calls: unknown[][] = [];
    const registered: unknown[] = [];
    const source = snapshotRecordings(infos, (banks) => registered.push(Object.fromEntries(banks)));
    const original = {
      samples: (...args: unknown[]) => (calls.push(args), Promise.resolve('original')),
      getDuration: (...args: unknown[]) => ['original', ...args],
    };
    const fns = recordingScope(source, original);
    const names = () => [...source.declared().banks.keys()];
    return { ...fns, source, calls, registered, names };
  }

  test('recordings are declared, the rest goes to the original with its arguments', async () => {
    const s = scope();
    await s.samples({ take: 'recording:a', bd: 'bd.wav' }, 'https://x/', { tag: 't' });
    expect(s.registered).toEqual([{ take: ['a'] }]);
    expect(s.names()).toEqual(['take']);
    expect(s.calls).toEqual([[{ bd: 'bd.wav' }, 'https://x/', { tag: 't' }]]);
    await s.samples({ other: 'recording:b' });
    expect(s.calls).toHaveLength(1);
    expect(s.names()).toEqual(['take', 'other']);
  });

  test('ordinary maps reach the original at once, unchanged', async () => {
    const s = scope(null);
    const map = { bd: 'bd.wav' };
    const done = s.samples(map);
    expect(s.calls).toEqual([[map]]);
    expect(s.calls[0]![0]).toBe(map);
    expect(await done).toBe('original');
    await s.samples('github:x/y');
    expect(s.calls[1]).toEqual(['github:x/y']);
  });

  test('a map with one bad stem declares nothing', async () => {
    const s = scope();
    const map = { take: 'recording:a', other: 'recording:x', bd: 'bd.wav' };
    await expect(s.samples(map)).rejects.toThrow("recording 'x' not found");
    expect([s.names(), s.registered, s.calls]).toEqual([[], [], []]);
  });

  test('a folder that cannot be read refuses only a song that names a recording', async () => {
    const s = scope('permission denied');
    await expect(s.samples({ take: 'recording:a', bd: 'bd.wav' })).rejects.toThrow(
      /^recordings: the project's recordings folder cannot be read: permission denied$/,
    );
    expect([s.names(), s.registered, s.calls]).toEqual([[], [], []]);
    expect(await s.samples({ bd: 'bd.wav' })).toBe('original');
    expect(s.calls).toEqual([[{ bd: 'bd.wav' }]]);
    // What a song without `samples()` leaves the planner with.
    expect(scope('').source.declared()).toEqual({ banks: new Map(), infos: {} });
    await expect(scope('').samples({ take: 'recording:a' })).rejects.toThrow('cannot be read: ');
  });

  test('the last call for a name decides', async () => {
    const s = scope();
    await s.samples({ take: 'recording:a' });
    await s.samples({ Take: 'take.wav' });
    expect(s.names()).toEqual([]);
    await s.samples({ take: 'recording:b' });
    expect(s.source.declared().banks.get('take')).toEqual(['b']);
  });

  test('getDuration: a recording from its header, another sound from the original', async () => {
    const s = scope();
    await s.samples({ take: ['recording:a', 'recording:b', 'recording:fast'] });
    expect(await s.getDuration('take')).toBe(1);
    expect(await s.getDur('Take', 1)).toBe(2);
    expect(await s.getDur('take', 2)).toBe(decodedFrames(48000, 48000) / 44100);
    expect(s.getDuration('bd', 3)).toEqual(['original', 'bd', 3]);
  });
});

describe('recordingOf', () => {
  const { banks } = parseSampleMap({ take: 'recording:a', kit_take: 'recording:b' }, INFOS);
  const recordings = { banks, infos: INFOS };
  const name = (value: unknown) => recordingOf(value, recordings)?.name ?? null;

  test('finds the sound superdough would play', () => {
    expect(name({ s: 'take' })).toBe('take');
    expect(name({ s: 'TAKE' })).toBe('take');
    expect(name({ s: 'take', bank: 'Kit' })).toBe('kit_take');
    expect(recordingOf({ s: 'take' }, recordings)!.bank).toEqual(['a']);
  });

  test('null for every other hap', () => {
    for (const v of [{ s: 'sine' }, {}, { s: 'take', bank: 'x' }, { s: 1 }, null, 'take']) {
      expect(name(v)).toBeNull();
    }
    expect(name({ s: 'take', source: () => {} })).toBeNull();
    expect(recordingOf({ s: 'take' }, undefined)).toBeNull();
  });
});

describe('resolveSample', () => {
  const BANKS: Record<string, RecordingBank> = {
    list: ['a', 'b', 'c'],
    one: ['a'],
    notes: { c3: ['a', 'b'], g3: ['c'] },
    tied: { e3: ['b'], c3: ['a'] },
    flats: { eb2: ['a'], 'C#5': ['b', 'c'], bf4: ['c'], 'g-1': ['a'] },
    broken: { c3: ['a'], nope: ['b'] },
    empty: [],
  };
  const VALUES: Record<string, unknown>[] = [
    {},
    ...[0, 1, 2, 3, 7, -1, -4, 0.4, 0.5, 1.5, -0.5, '2', 'x', null, NaN, Infinity].map((n) => ({
      n,
    })),
    ...[36, 38, 60, 35.5, 'c3', 'd3', 'e', 'Eb4', 'bf2', 'fs3', 'g-1', 'h', '', null].map(
      (note) => ({ note }),
    ),
    { freq: 440 },
    { freq: 65.4, note: 'c5' },
    { freq: '440', note: 'c5' },
    { note: 'd3', n: 5 },
  ];

  test('is getCommonSampleInfo, null where that throws or finds nothing', () => {
    let resolved = 0;
    for (const [name, bank] of Object.entries(BANKS)) {
      for (const value of VALUES) {
        let want: unknown = null;
        try {
          const { url, index, transpose } = getCommonSampleInfo({ s: name, ...value }, bank);
          if (url !== undefined) want = { stem: url, index, transpose };
        } catch {
          // stays null
        }
        const got = resolveSample({ s: name, ...value }, bank);
        expect({ name, value, got }).toEqual({ name, value, got: want as typeof got });
        if (got) resolved++;
      }
    }
    expect(resolved).toBeGreaterThan(150);
  });
});

test('decodedFrames follows Chromium: a truncated f64 quotient', () => {
  expect(decodedFrames(12345, 44100)).toBe(12345);
  expect(decodedFrames(48000, 48000)).toBe(Math.trunc(48000 / (48000 / 44100)));
  expect(decodedFrames(100, 48000)).toBe(91);
  expect(decodedFrames(22050, 22050)).toBe(44100);
  expect(decodedFrames(0, 96000)).toBe(0);
});

describe('sliceSeconds', () => {
  const slice = (value: Record<string, unknown>, bank: RecordingBank = ['b']) =>
    sliceSeconds(value, bank, INFOS);
  const f32 = Math.fround;

  test('begin, end, speed and pitch', () => {
    expect(slice({})).toBe(2);
    expect(slice({ begin: 0.25, end: 0.75 })).toBe(1);
    expect(slice({ speed: 4 })).toBe(0.5);
    expect(slice({ speed: -2 })).toBe(1);
    expect(slice({ note: 'c3' })).toBe(1);
    expect(slice({ note: 'd2' })).toBe(2 / f32(2 ** (2 / 12)));
    expect(slice({ speed: 0.3, end: 0.7 })).toBe(0.7 * (2 / f32(0.3)));
  });

  test("unit 'c' makes the speed a share of the recording per second", () => {
    expect(slice({ unit: 'c' })).toBe(1);
    expect(slice({ unit: 'c', speed: 0.3 })).toBe(2 / f32(0.3 * 2));
  });

  test('0 when nothing plays', () => {
    for (const v of [
      { speed: 0 },
      { begin: 0.5, end: 0.5 },
      { begin: 0.8, end: 0.2 },
      { speed: 'x' },
      { note: 'h' },
    ]) {
      expect(slice(v)).toBe(0);
    }
    expect(slice({}, ['bad'])).toBe(0);
    expect(slice({}, ['missing'])).toBe(0);
  });
});
