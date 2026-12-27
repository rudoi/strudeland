// Project recordings in the app: songs evaluated by the real runtime load takes from a fake
// recording API into superdough's own cache and sound map. Nothing sounds: the decoder and the
// output are fakes.
import { afterAll, afterEach, describe, expect, spyOn, test } from 'bun:test';
import * as core from '@strudel/core';
import * as mini from '@strudel/mini';
import { getDuration, getLoadedBuffer, getSampleBufferSource, samples, soundMap } from 'superdough';
import { setAudioContext } from 'superdough/audioContext.mjs';
import { get } from 'svelte/store';
import { createRecordingSounds } from '../src/lib/audio/recording-sounds';
import { createSuperdoughBackend } from '../src/lib/audio/superdough';
import {
  createSongRecordings,
  OVERTAKEN,
  recordingUrl,
} from '../src/lib/recording/song-recordings';
import { RecordingError } from '../src/lib/recording/types';
import { recordingScope, sliceSeconds, type RecordingInfos } from '../src/lib/strudel/recordings';
import { entry, fakeRecordingApi } from './helpers/fake-recording-api';
import { fakeRuntime } from './helpers/fake-runtime';

const SCOPE = ['samples', 'getDuration', 'getDur'] as const;
const globals = globalThis as any;
const scopeBefore = SCOPE.map((name) => globals[name]);
const soundsBefore = soundMap.get();
// superdough's loader and the failed evaluates log.
const logs = [spyOn(console, 'log'), spyOn(console, 'error')].map((s) =>
  s.mockImplementation(() => {}),
);
afterEach(() => soundMap.set(soundsBefore));
afterAll(() => {
  SCOPE.forEach((name, i) => (globals[name] = scopeBefore[i]));
  logs.forEach((s) => s.mockRestore());
});

/** A promise that waits until `open()`. */
function gate() {
  let open!: () => void;
  const closed = new Promise<void>((r) => (open = r));
  return { closed, open };
}
const settle = () => new Promise((r) => setTimeout(r, 20));

const GUITAR = "samples({ guitar: 'recording:my take' })\ns('guitar')";

let suites = 0;

function setup(opts: { tauri?: boolean; rust?: boolean } = {}) {
  // superdough's cache lives as long as the process, so every setup has its own projects.
  const suite = ++suites;
  const [P, Q] = [`/p${suite}`, `/q${suite}`];
  const { api, fake } = fakeRecordingApi({ roots: [P, Q] });
  /** Puts a take in a project: `bytes` is its file, whose first byte the fake decoder keeps. */
  const take = (root: string, stem: string, bytes: number[], modifiedMs = 1) => {
    const file = new Uint8Array(bytes);
    const others = fake.memos.get(root)!.filter((m) => m.stem !== stem);
    fake.memos.set(root, [...others, entry(stem, { size: file.length, modifiedMs })]);
    fake.bytes.set(`${root}:${stem}`, file);
  };
  take(P, 'my take', [1, 0]);
  take(P, 'other', [2, 0]);
  take(Q, 'my take', [3, 0]);
  const decoder = { calls: 0, hold: null as Promise<void> | null, fail: null as string | null };
  const sounds = createRecordingSounds(async (bytes) => {
    decoder.calls++;
    if (decoder.hold) await decoder.hold;
    if (decoder.fail) throw new Error(decoder.fail);
    return { take: bytes[0] } as unknown as AudioBuffer;
  });
  const recordings = createSongRecordings({ api: opts.tauri === false ? null : api, sounds });
  const f = fakeRuntime({
    rust: opts.rust,
    recordings: recordings.open,
    prebake: async () => {
      await core.evalScope(core, mini, recordingScope(recordings.source, { samples, getDuration }));
    },
  });
  const error = () => get(f.rt.store).evalError;
  /** The audio a registered sound plays: the first byte of its file, or null. */
  const plays = (name: string): number | null => {
    const url = (soundMap.get() as any)[name]?.data.samples[0];
    return url === undefined ? null : ((getLoadedBuffer(url) as any)?.take ?? null);
  };
  /** The sounds of the installed pattern. */
  const pattern = () => f.rt.query(0, 1)?.map((h) => h.value.s) ?? null;
  return { ...f, P, Q, api, fake, take, decoder, recordings, error, plays, pattern };
}

/** `setup` with project P open. */
function inProject(opts: Parameters<typeof setup>[0] = {}) {
  const s = setup(opts);
  s.recordings.projectChanged(s.P);
  return s;
}

describe('loading', () => {
  test('the song starts only once its take is decoded', async () => {
    const s = inProject();
    const { closed, open } = gate();
    s.decoder.hold = closed;
    const run = s.rt.evaluate(GUITAR);
    await settle();
    expect(s.decoder.calls).toBe(1);
    expect(s.pattern()).toBeNull();
    expect(s.plays('guitar')).toBeNull();
    s.tick();
    expect(s.b.calls).toEqual([]);
    expect(get(s.rt.store).started).toBe(false);
    open();
    expect(await run).toBe(true);
    expect(s.plays('guitar')).toBe(1);
    expect(get(s.rt.store).started).toBe(true);
    s.tick();
    await settle();
    expect(s.b.calls[0][0].value.s).toBe('guitar');
  });

  test('the take is there when the scheduler gets the pattern', async () => {
    const s = inProject();
    const seen: unknown[] = [];
    const start = s.rt.scheduler.start.bind(s.rt.scheduler);
    s.rt.scheduler.start = () => (seen.push(s.plays('guitar')), start());
    expect(await s.rt.evaluate(GUITAR)).toBe(true);
    expect(seen).toEqual([1]);
  });

  test('evaluate resumes audio before its first await', () => {
    const s = inProject();
    void s.rt.evaluate(GUITAR);
    expect(s.b.resumes).toBe(1);
    expect(s.fake.calls).toEqual([]);
  });

  test('an unchanged take is read once, an edited one again', async () => {
    const s = inProject();
    await s.rt.evaluate(GUITAR);
    await s.rt.evaluate(GUITAR);
    expect(s.fake.argsOf('read')).toEqual([[s.P, 'my take']]);
    expect(s.decoder.calls).toBe(1);
    s.take(s.P, 'my take', [9, 0], 2); // the same size, later
    await s.rt.evaluate(GUITAR);
    expect(s.plays('guitar')).toBe(9);
    s.take(s.P, 'my take', [8, 0, 0], 2); // the same time, longer
    await s.rt.evaluate(GUITAR);
    expect(s.plays('guitar')).toBe(8);
    expect(s.decoder.calls).toBe(3);
  });

  test('lists and maps by note, and two names for one take', async () => {
    const s = inProject();
    const code = `samples({ both: ['recording:my take', 'recording:other'],
      keys: { c3: 'recording:other', g3: ['recording:my take'] } })\ns('both')`;
    expect(await s.rt.evaluate(code)).toBe(true);
    const bank = (name: string) => (soundMap.get() as any)[name].data.samples;
    const taken = (urls: string[]) => urls.map((url) => (getLoadedBuffer(url) as any).take);
    expect(taken(bank('both'))).toEqual([1, 2]);
    expect(taken(bank('keys').c3)).toEqual([2]);
    expect(taken(bank('keys').g3)).toEqual([1]);
    expect(s.decoder.calls).toBe(2);
  });

  test('a stop pressed while the take loads wins', async () => {
    const s = inProject();
    const { closed, open } = gate();
    s.decoder.hold = closed;
    const run = s.rt.evaluate(GUITAR);
    await settle();
    s.rt.stop();
    open();
    expect(await run).toBe(true);
    expect(get(s.rt.store).started).toBe(false);
    expect(await s.rt.start()).toBe(true);
    expect(s.plays('guitar')).toBe(1);
  });
});

describe('which sounds are registered', () => {
  test('a name the new code does not declare is gone', async () => {
    const s = inProject();
    await s.rt.evaluate(GUITAR);
    await s.rt.evaluate("samples({ bass: 'recording:other' })\ns('bass')");
    expect([s.plays('guitar'), s.plays('bass')]).toEqual([null, 2]);
    expect('guitar' in soundMap.get()).toBe(false);
    await s.rt.evaluate("s('sine')");
    expect('bass' in soundMap.get()).toBe(false);
  });

  test('a failed evaluate leaves the old sounds and their pattern', async () => {
    const s = inProject();
    await s.rt.evaluate(GUITAR);
    const { guitar } = soundMap.get() as any;
    const failing = [
      "samples({ guitar: 'recording:other', bass: 'recording:other' })\ns('bass').nope()",
      "samples({ guitar: 'recording:missing' })\ns('guitar')",
      "samples({ guitar: 'https://x/y.wav' })\ns('guitar').nope()",
      "s('sine').nope()",
    ];
    for (const code of failing) {
      expect(await s.rt.evaluate(code)).toBe(false);
      expect((soundMap.get() as any).guitar).toBe(guitar);
      expect('bass' in soundMap.get()).toBe(false);
      expect(s.pattern()).toEqual(['guitar']);
      expect(await globals.getDuration('guitar')).toBeCloseTo(1, 3);
    }
    expect(get(s.rt.store).started).toBe(true);
  });

  test('a start that fails puts the old sounds back', async () => {
    const s = inProject();
    await s.rt.evaluate(GUITAR, { autostart: false });
    const { guitar } = soundMap.get() as any;
    s.rt.scheduler.start = async () => {
      throw new Error('no start');
    };
    expect(await s.rt.evaluate("samples({ bass: 'recording:other' })\ns('bass')")).toBe(false);
    expect((soundMap.get() as any).guitar).toBe(guitar);
    expect('bass' in soundMap.get()).toBe(false);
  });

  test('ordinary samples are never removed', async () => {
    const s = inProject();
    const url = 'https://x/bd.wav';
    await s.rt.evaluate(`samples({ bd: '${url}', guitar: '${url}' })\ns('bd')`);
    const ordinary = soundMap.get() as any;
    expect(ordinary.bd.data.samples).toEqual([url]);
    // A recording takes the name over, and gives it back.
    await s.rt.evaluate(`samples({ hh: '${url}', guitar: 'recording:my take' })\ns('hh')`);
    expect(s.plays('guitar')).toBe(1);
    await s.rt.evaluate("s('sine')");
    expect((soundMap.get() as any).guitar).toBe(ordinary.guitar);
    // The other way round: a song takes the name back for an ordinary sound.
    await s.rt.evaluate(GUITAR);
    await s.rt.evaluate(`samples({ guitar: '${url}' })\ns('guitar')`);
    s.recordings.projectChanged(s.Q);
    const after = soundMap.get() as any;
    for (const name of ['bd', 'hh', 'guitar']) expect(after[name].data.samples).toEqual([url]);
    expect(s.fake.argsOf('snapshot')).toHaveLength(2);
  });
});

describe('overtaken', () => {
  test('two quick evaluates end with the sounds of the last', async () => {
    const s = inProject();
    const second = "samples({ bass: 'recording:other' })\ns('bass')";
    const runs = [s.rt.evaluate(GUITAR), s.rt.evaluate(second)];
    expect(await Promise.all(runs)).toEqual([false, true]);
    expect([s.plays('guitar'), s.plays('bass')]).toEqual([null, 2]);
    expect(s.pattern()).toEqual(['bass']);
    expect(s.error()).toBeNull();
  });

  test('a newer evaluate while the take decodes: the first registers nothing', async () => {
    const s = inProject();
    await s.rt.evaluate("samples({ old: 'recording:other' })\ns('old')");
    const { closed, open } = gate();
    s.decoder.hold = closed;
    const first = s.rt.evaluate(GUITAR);
    await settle();
    const second = s.rt.evaluate("samples({ bass: 'recording:my take' })\ns('bass').nope()");
    open();
    expect(await first).toBe(false);
    expect(await second).toBe(false);
    expect([s.plays('guitar'), s.plays('bass'), s.plays('old')]).toEqual([null, null, 2]);
    expect(s.pattern()).toEqual(['old']);
    expect(s.error()).toContain('nope');
    // The second waited for the same load.
    expect(s.fake.argsOf('read').map(([, stem]) => stem)).toEqual(['other', 'my take']);
  });

  test('the first is told why', async () => {
    const s = inProject();
    const first = s.rt.evaluate(GUITAR).then(() => s.error());
    void s.rt.evaluate("s('sine')");
    expect(await first).toBe(OVERTAKEN.evaluate);
  });

  test('another project opened while the take loads', async () => {
    const s = inProject();
    const { closed, open } = gate();
    s.decoder.hold = closed;
    const run = s.rt.evaluate(GUITAR);
    await settle();
    s.rt.stop();
    s.recordings.projectChanged(s.Q);
    open();
    expect(await run).toBe(false);
    expect(s.error()).toBe(OVERTAKEN.project);
    expect('guitar' in soundMap.get()).toBe(false);
    expect(s.pattern()).toBeNull();
  });

  test('another project opened between the call and its turn', async () => {
    const s = inProject();
    const run = s.rt.evaluate(GUITAR);
    s.recordings.projectChanged(s.Q);
    expect(await run).toBe(false);
    expect(s.error()).toBe(OVERTAKEN.project);
    expect(s.fake.calls).toEqual([]);
  });
});

describe('projects', () => {
  test('one stem in two projects is two buffers, also with the same size and time', async () => {
    const s = inProject();
    await s.rt.evaluate(GUITAR);
    expect(s.plays('guitar')).toBe(1);
    s.recordings.projectChanged(s.Q);
    expect('guitar' in soundMap.get()).toBe(false);
    await s.rt.evaluate(GUITAR);
    expect(s.plays('guitar')).toBe(3);
    s.recordings.projectChanged(s.P);
    await s.rt.evaluate(GUITAR);
    expect(s.plays('guitar')).toBe(1);
    expect(s.decoder.calls).toBe(2);
  });

  test('a project moved to another folder plays its take', async () => {
    const s = inProject();
    await s.rt.evaluate(GUITAR);
    const moved = `${s.P} moved #1`;
    s.fake.memos.set(moved, s.fake.memos.get(s.P)!);
    s.fake.memos.delete(s.P);
    s.fake.bytes.set(`${moved}:my take`, s.fake.bytes.get(`${s.P}:my take`)!);
    s.recordings.projectChanged(moved);
    expect(await s.rt.evaluate(GUITAR)).toBe(true);
    expect(s.plays('guitar')).toBe(1);
  });
});

describe('messages', () => {
  const cases: [name: string, code: string, message: string][] = [
    [
      'missing',
      "samples({ take: 'recording:x' })",
      "recording 'x' not found: this project has no recordings/x.wav",
    ],
    ['double quotes', 'samples({ take: "recording:x" })', 'recording: use single quotes'],
    ['no name', "samples('recording:x')", 'recording: name the sound'],
    ['built in', "samples({ sine: 'recording:other' })", "'sine' is a built-in sound"],
    [
      'mixed',
      "samples({ take: ['recording:other', 'a.wav'] })",
      "'take' mixes recordings and URLs, use two names",
    ],
  ];
  for (const [name, code, message] of cases) {
    test(name, async () => {
      const s = inProject();
      expect(await s.rt.evaluate(`${code}\ns('take')`)).toBe(false);
      expect(s.error()).toContain(message);
      expect(s.fake.argsOf('read')).toEqual([]);
    });
  }

  test('a file an export refuses is refused with the same reason', async () => {
    const s = inProject();
    s.fake.unplayable.set(`${s.P}:my take`, '4 channels (use one or two)');
    expect(await s.rt.evaluate(GUITAR)).toBe(false);
    expect(s.error()).toBe("recording 'my take' cannot be read: 4 channels (use one or two)");
    expect(s.fake.argsOf('read')).toEqual([]);
  });

  test('a file that is cut off plays, and the state says so while its song is the last one', async () => {
    const s = inProject();
    const reason = 'the file is cut off: 6 of 10 frames are there';
    s.fake.cutOff.set(`${s.P}:my take`, reason);
    const warnings = () => get(s.rt.store).recordingWarnings;
    expect(await s.rt.evaluate(GUITAR)).toBe(true);
    expect(s.plays('guitar')).toBe(1);
    const said = `recording 'my take': ${reason}; they play, but an export refuses the file`;
    expect(warnings()).toEqual([said]);
    // A failed evaluate leaves the song and its warning.
    expect(await s.rt.evaluate('nope(')).toBe(false);
    expect(warnings()).toEqual([said]);
    expect(await s.rt.evaluate("samples({ x: 'recording:other' })\ns('x')")).toBe(true);
    expect(warnings()).toEqual([]);
  });

  test('a read or a decode that fails, and the next evaluate tries again', async () => {
    const s = inProject();
    s.fake.failNext('read', new RecordingError('disk gone', 'other'));
    expect(await s.rt.evaluate(GUITAR)).toBe(false);
    expect(s.error()).toBe("recording 'my take' cannot be read: disk gone");
    s.decoder.fail = 'Decoding failed';
    expect(await s.rt.evaluate(GUITAR)).toBe(false);
    expect(s.error()).toBe("recording 'my take' cannot be read: Decoding failed");
    s.decoder.fail = null;
    expect(await s.rt.evaluate(GUITAR)).toBe(true);
    expect(s.plays('guitar')).toBe(1);
  });

  test('a file written to between the listing and the read', async () => {
    const s = inProject();
    s.fake.bytes.set(`${s.P}:my take`, new Uint8Array([1, 0, 0]));
    expect(await s.rt.evaluate(GUITAR)).toBe(false);
    expect(s.error()).toBe(
      "recording 'my take' cannot be read: the file changed while it was loading, evaluate again",
    );
  });

  test('a plain browser and a window without a project', async () => {
    const want =
      "recording 'my take': this song is not in a project, so it has no recordings folder";
    const browser = inProject({ tauri: false });
    expect(await browser.rt.evaluate(GUITAR)).toBe(false);
    expect(browser.error()).toBe(want);
    const closed = setup();
    expect(await closed.rt.evaluate(GUITAR)).toBe(false);
    expect(closed.error()).toBe(want);
    expect(closed.fake.calls).toEqual([]);
    expect(await browser.rt.evaluate("samples({ bd: 'bd.wav' })\ns('bd')")).toBe(true);
  });

  test('a folder that cannot be read refuses only a song that names a recording', async () => {
    const s = inProject();
    const denied = () => new RecordingError('permission denied', 'other');
    s.fake.failNext('snapshot', denied());
    expect(await s.rt.evaluate("samples({ bd: 'bd.wav' })\ns('bd')")).toBe(true);
    expect(await s.rt.evaluate("s('sine')")).toBe(true);
    expect(s.fake.calls).toEqual([]);
    expect(await s.rt.evaluate(GUITAR)).toBe(false);
    expect(s.error()).toBe(
      "recordings: the project's recordings folder cannot be read: permission denied",
    );
    expect(s.pattern()).toEqual(['sine']);
  });
});

test('a song on the rust engine loads its take and still shows the engine warning', async () => {
  const s = inProject({ rust: true });
  expect(await s.rt.evaluate(GUITAR, { engine: 'rust' })).toBe(true);
  s.tick();
  await settle();
  expect(s.rb.calls[0][0].value.s).toBe('guitar');
  const warning = { signature: 's=guitar', keys: ['s'], firstCycle: 0 };
  s.rb.warn(warning);
  expect(get(s.rt.store).engineWarnings).toEqual([warning]);
  // A take with the song as backing plays it on superdough.
  expect(s.plays('guitar')).toBe(1);
});

describe('length', () => {
  const FRAMES = 44_101;

  test('a 48 kHz context plays the length an export plans, to within a frame', async () => {
    const rates: number[] = [];
    // What `decodeAudioData` does with the file's rate, which this context does not have.
    const context = {
      state: 'closed',
      currentTime: 0,
      sampleRate: 48_000,
      resume: async () => {},
      async decodeAudioData(bytes: ArrayBuffer) {
        rates.push(this.sampleRate);
        expect(bytes.byteLength).toBe(3);
        const length = Math.floor((FRAMES * this.sampleRate) / 44_100);
        return { length, sampleRate: this.sampleRate, duration: length / this.sampleRate } as any;
      },
      createBufferSource: () => ({ buffer: null, playbackRate: { value: 1 } }),
    };
    const backend = createSuperdoughBackend({
      getContext: () => context,
      init: async () => {},
      output: () => {},
      setSeed: () => {},
    });
    const bytes = new Uint8Array([1, 2, 3]);
    const url = recordingUrl('/length', 'a', { stamp: '1' });
    await createRecordingSounds((b) => backend.decode(b)).load(url, async () => bytes);
    expect(rates).toEqual([48_000]);

    setAudioContext(context);
    try {
      const infos: RecordingInfos = { a: { frames: FRAMES, sampleRate: 44_100, channels: 1 } };
      for (const value of [{}, { begin: 0.25, end: 0.75 }, { speed: 2 }]) {
        const { sliceDuration } = await getSampleBufferSource({ s: 'a', ...value }, [url]);
        const planned = sliceSeconds({ s: 'a', ...value }, ['a'], infos);
        expect(Math.abs(sliceDuration - planned)).toBeLessThanOrEqual(1 / 44_100);
      }
    } finally {
      setAudioContext(undefined);
    }
  });

  test('getDuration gives the seconds of an export', async () => {
    const s = inProject();
    s.fake.memos.set(s.P, [
      entry('my take', { frames: 48_001, sampleRate: 48_000, size: 2, modifiedMs: 1 }),
    ]);
    const code = `samples({ guitar: 'recording:my take' })
      const seconds = await getDuration('guitar')
      s('guitar').speed(seconds)`;
    expect(await s.rt.evaluate(code)).toBe(true);
    expect(s.rt.query(0, 1)![0].value.speed).toBe(Math.trunc(48_001 / (48_000 / 44_100)) / 44_100);
  });
});
