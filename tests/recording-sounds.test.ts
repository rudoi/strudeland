// The voices of project recordings: superdough's own sampler schedules them on a fake context, and
// `silence` fades out those that sound.
import { afterAll, afterEach, beforeAll, describe, expect, test } from 'bun:test';
import { soundAlias, soundMap } from 'superdough';
import { setAudioContext } from 'superdough/audioContext.mjs';
import { createRecordingSounds } from '../src/lib/audio/recording-sounds';

class FakeNode {
  onended: (() => void) | null = null;
  readonly stops: number[] = [];
  readonly ramps: [value: number, time: number][] = [];
  readonly param = {
    value: 1,
    setValueAtTime: (value: number, time: number) => this.ramps.push([value, time]),
    linearRampToValueAtTime: (value: number, time: number) => this.ramps.push([value, time]),
  };
  readonly gain = this.param;
  readonly playbackRate = { value: 1 };
  readonly detune = { value: 0 };
  buffer: unknown = null;
  constructor(readonly context: { currentTime: number }) {}
  connect<T>(to: T): T {
    return to;
  }
  disconnect(): void {}
  start(): void {}
  stop(time = 0): void {
    this.stops.push(time);
  }
}

const NODES = ['AudioNode', 'AudioScheduledSourceNode', 'AudioWorkletNode'] as const;
const globals = globalThis as any;
const nodesBefore = NODES.map((name) => globals[name]);
const soundsBefore = soundMap.get();
const context = {
  currentTime: 0,
  sampleRate: 44_100,
  state: 'closed',
  createGain: () => new FakeNode(context),
  createBufferSource: () => new FakeNode(context),
};
const TAKE_SEC = 180;

beforeAll(() => {
  globals.AudioNode = FakeNode;
  globals.AudioScheduledSourceNode = class {};
  globals.AudioWorkletNode = class {};
  setAudioContext(context);
});
afterEach(() => soundMap.set(soundsBefore));
afterAll(() => {
  NODES.forEach((name, i) => (globals[name] = nodesBefore[i]));
  setAudioContext(undefined);
});

/** Registers a take of three minutes as `take` and returns what plays it at a time. */
async function takeSounds(url: string) {
  context.currentTime = 0;
  const sounds = createRecordingSounds(async () => ({ duration: TAKE_SEC }) as AudioBuffer);
  await sounds.load(url, async () => new Uint8Array());
  sounds.replace(new Map([['take', [url]]]));
  const ended: number[] = [];
  const play = async (time: number, value: object = {}) => {
    const { onTrigger } = (soundMap.get() as any).take;
    const voice = await onTrigger(time, { s: 'take', ...value }, () => ended.push(time));
    return { out: voice.node as FakeNode, source: voice.nodes.source[0] as FakeNode };
  };
  return { sounds, play, ended };
}

describe('silence', () => {
  test('fades out a take that sounds and one that is only scheduled', async () => {
    const { sounds, play } = await takeSounds('data:,both');
    const sounding = await play(1);
    expect(sounding.source.stops).toEqual([1 + TAKE_SEC + 0.01 + 0.01]);
    context.currentTime = 2;
    const next = await play(2.1);
    next.out.gain.value = 0.5; // what a cut group left of it
    sounds.silence();
    for (const { out, source } of [sounding, next]) {
      expect(source.stops.at(-1)).toBe(2.01);
      expect(out.ramps.at(-1)).toEqual([0, 2.01]);
    }
    expect(sounding.out.ramps.at(-2)).toEqual([1, 2]);
    expect(next.out.ramps.at(-2)).toEqual([0.5, 2]);
  });

  test('catches a voice whose sound was still being looked up', async () => {
    const { sounds, play } = await takeSounds('data:,pending');
    const pending = play(1);
    sounds.silence();
    const { out, source } = await pending;
    expect(source.stops).toHaveLength(2);
    expect(out.ramps).toEqual([
      [1, 0],
      [0, 0.01],
    ]);
  });

  test('leaves ended voices and later ones alone', async () => {
    const { sounds, play, ended } = await takeSounds('data:,ended');
    const first = await play(1);
    first.source.onended!();
    expect(ended).toEqual([1]);
    sounds.silence();
    expect(first.out.ramps).toEqual([]);
    const later = await play(3);
    expect(later.source.stops).toHaveLength(1);
    expect(later.out.ramps).toEqual([]);
  });

  test('still knows the voices of a recording that another evaluate replaced', async () => {
    const { sounds, play } = await takeSounds('data:,replaced');
    const old = await play(1);
    sounds.replace(new Map());
    expect((soundMap.get() as any).take).toBeUndefined();
    sounds.silence();
    expect(old.source.stops).toHaveLength(2);
  });
});

describe('aliases of a recording', () => {
  const sounds = () => soundMap.get() as Record<string, unknown>;
  const bank = (url: string) => new Map([['take', [url]]]);

  test('go when the recording does, also under several names', async () => {
    const recordings = createRecordingSounds(async () => ({ duration: 1 }) as AudioBuffer);
    recordings.replace(bank('data:,a'));
    soundAlias('take', 'saved');
    soundAlias('saved', 'again');
    recordings.replace(new Map());
    for (const name of ['take', 'saved', 'again']) expect(sounds()[name]).toBeUndefined();
  });

  test('play the recording the name stands for now, and come back with an undo', async () => {
    const recordings = createRecordingSounds(async () => ({ duration: 1 }) as AudioBuffer);
    recordings.replace(bank('data:,a'));
    soundAlias('take', 'saved');
    const first = sounds().take;
    const undo = recordings.replace(bank('data:,b'));
    expect(sounds().take).not.toBe(first);
    expect(sounds().saved).toBe(sounds().take);
    undo();
    expect(sounds().saved).toBe(first);
    const undoRemoval = recordings.replace(new Map());
    expect(sounds().saved).toBeUndefined();
    undoRemoval();
    expect(sounds().saved).toBe(first);
  });

  test('an alias over another recording goes with the song, also after a failed evaluate', () => {
    const recordings = createRecordingSounds(async () => ({ duration: 1 }) as AudioBuffer);
    const two = new Map([...bank('data:,a'), ['other', ['data:,b']] as [string, string[]]]);
    recordings.replace(two);
    soundAlias('take', 'other');
    recordings.keep();
    recordings.replace(new Map());
    for (const name of ['take', 'other']) expect(sounds()[name]).toBeUndefined();
  });

  test('a recording declared under the name of an old alias stays', () => {
    const recordings = createRecordingSounds(async () => ({ duration: 1 }) as AudioBuffer);
    recordings.replace(bank('data:,a'));
    soundAlias('take', 'saved');
    recordings.replace(new Map([['saved', ['data:,b']]]));
    expect(sounds().take).toBeUndefined();
    expect(sounds().saved).toBeDefined();
  });

  test('ordinary sounds and their aliases stay', () => {
    const recordings = createRecordingSounds(async () => ({ duration: 1 }) as AudioBuffer);
    const drum = { onTrigger: () => {}, data: {} };
    soundMap.setKey('drum', drum as any);
    soundAlias('drum', 'kick');
    recordings.replace(bank('data:,a'));
    recordings.replace(new Map());
    expect([sounds().drum, sounds().kick]).toEqual([drum, drum]);
  });
});
