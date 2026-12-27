/**
 * The corpus one-shots (`tests/render/corpus/samples/{kick,hat,tone}.wav`): deterministic synthesis,
 * mono, 22050 Hz (the offline context resamples them), 16-bit PCM; and the corpus recordings
 * (`makeRecordings`). `makeSamples()` and `makeRecordings()` have no side effects; running this
 * file writes their files. A test compares the committed bytes.
 *
 *   bun scripts/render/make-samples.ts
 */

import { mulberry32 } from 'superdough/rng.mjs';
import { encodeWav } from '../../src/lib/render/wav';

export const SAMPLE_RATE = 22050;

const framesOf = (seconds: number) => Math.round(seconds * SAMPLE_RATE);

/** Sine with instantaneous frequency 45 + 105·exp(-t/0.03) Hz, amplitude 0.9·exp(-t/0.09), 0.2 s. */
export function kick(): Float32Array {
  const out = new Float32Array(framesOf(0.2));
  let phase = 0;
  for (let i = 0; i < out.length; i++) {
    const t = i / SAMPLE_RATE;
    out[i] = 0.9 * Math.exp(-t / 0.09) * Math.sin(phase);
    phase += (2 * Math.PI * (45 + 105 * Math.exp(-t / 0.03))) / SAMPLE_RATE;
  }
  return out;
}

/** mulberry32(0x5eed) white noise, high-passed as x[n] - 0.7·x[n-1], amplitude 0.6·exp(-t/0.015),
 *  0.1 s. */
export function hat(): Float32Array {
  const out = new Float32Array(framesOf(0.1));
  const rnd: () => number = mulberry32(0x5eed);
  let prev = 0;
  for (let i = 0; i < out.length; i++) {
    const t = i / SAMPLE_RATE;
    const x = rnd() * 2 - 1;
    out[i] = 0.6 * Math.exp(-t / 0.015) * (x - 0.7 * prev);
    prev = x;
  }
  return out;
}

/** 220 Hz with the 2nd and 3rd partials, 5 ms linear attack, exp(-t/0.12) decay, 0.4 s. */
export function tone(): Float32Array {
  const out = new Float32Array(framesOf(0.4));
  for (let i = 0; i < out.length; i++) {
    const t = i / SAMPLE_RATE;
    const w = 2 * Math.PI * t;
    const partials = (Math.sin(w * 220) + 0.4 * Math.sin(w * 440) + 0.2 * Math.sin(w * 660)) / 1.6;
    out[i] = 0.5 * partials * Math.min(1, t / 0.005) * Math.exp(-t / 0.12);
  }
  return out;
}

/** File name to WAV bytes, in the order of `corpus.json` `samples`. */
export function makeSamples(): Record<string, Uint8Array> {
  return {
    'kick.wav': encodeWav([kick()], SAMPLE_RATE, 'i16'),
    'hat.wav': encodeWav([hat()], SAMPLE_RATE, 'i16'),
    'tone.wav': encodeWav([tone()], SAMPLE_RATE, 'i16'),
  };
}

// ---- recordings

/** One channel of `seconds` at `rate`: `at(t)` with a 5 ms linear fade at both ends. */
function channel(seconds: number, rate: number, at: (t: number) => number): Float32Array {
  const out = new Float32Array(Math.round(seconds * rate));
  for (let i = 0; i < out.length; i++) {
    const t = i / rate;
    out[i] = at(t) * Math.min(1, t / 0.005, (seconds - t) / 0.005);
  }
  return out;
}

/** Sines `[Hz, amplitude]` at time `t`. */
const sines = (t: number, partials: readonly (readonly [hz: number, gain: number])[]): number =>
  partials.reduce((sum, [hz, gain]) => sum + gain * Math.sin(2 * Math.PI * hz * t), 0);

/** A 24-bit integer WAV of `channels`: `encodeWav`'s 16-bit layout with wider samples. */
function encodeWav24(channels: Float32Array[], sampleRate: number): Uint8Array {
  const frames = channels[0]!.length;
  const block = channels.length * 3;
  const out = new Uint8Array(44 + frames * block);
  out.set(encodeWav([new Float32Array(0)], sampleRate, 'i16'));
  const view = new DataView(out.buffer);
  view.setUint32(4, 36 + frames * block, true);
  view.setUint16(22, channels.length, true);
  view.setUint32(28, sampleRate * block, true);
  view.setUint16(32, block, true);
  view.setUint16(34, 24, true);
  view.setUint32(40, frames * block, true);
  let at = 44;
  for (let i = 0; i < frames; i++) {
    for (const samples of channels) {
      const x = Math.round(Math.max(-1, Math.min(1, samples[i]!)) * 0x7fffff);
      view.setUint16(at, x & 0xffff, true);
      view.setInt8(at + 2, x >> 16);
      at += 3;
    }
  }
  return out;
}

/**
 * The corpus recordings (`tests/render/corpus/recordings/<stem>.wav`), one per format a project
 * recording can have:
 * - `stereo-float`: 1 s, 44.1 kHz, 32-bit float, another chord and decay on each side.
 * - `mono-48k`: 1 s, 48 kHz, 16-bit, a sweep from 100 Hz to 18 kHz for the resampler.
 * - `stereo-24`: 0.5 s, 44.1 kHz, 24-bit, quiet enough that 16 bits would show.
 * - `long-take`: 6 s, 44.1 kHz, mono, 16-bit. The steady partials up to 9 kHz change a lot when
 *   the take moves by part of a frame, and the slow swell makes every second of it different.
 */
export function makeRecordings(): Record<string, Uint8Array> {
  const chord = (root: number, decay: number) =>
    channel(
      1,
      44100,
      (t) =>
        Math.exp(-t / decay) *
        sines(t, [
          [root, 0.4],
          [root * 1.5, 0.2],
          [root * 4, 0.1],
        ]),
    );
  const sweep = channel(1, 48000, (t) => {
    const octaves = Math.log(180);
    return 0.5 * Math.sin((2 * Math.PI * 100 * (Math.exp(octaves * t) - 1)) / octaves);
  });
  const quiet = (hz: number) => channel(0.5, 44100, (t) => 0.02 * Math.sin(2 * Math.PI * hz * t));
  const take = channel(
    6,
    44100,
    (t) =>
      (0.6 + 0.4 * Math.sin((2 * Math.PI * t) / 6 - 1)) *
      sines(t, [
        [220, 0.3],
        [1760, 0.15],
        [5280, 0.15],
        [9040, 0.15],
      ]),
  );
  return {
    'stereo-float.wav': encodeWav([chord(220, 0.5), chord(330, 0.2)], 44100, 'f32'),
    'mono-48k.wav': encodeWav([sweep], 48000, 'i16'),
    'stereo-24.wav': encodeWav24([quiet(440), quiet(660)], 44100),
    'long-take.wav': encodeWav([take], 44100, 'i16'),
  };
}

if (import.meta.main) {
  const { resolve } = await import('node:path');
  const corpus = resolve(import.meta.dir, '../../tests/render/corpus');
  for (const [dir, files] of [
    ['samples', makeSamples()],
    ['recordings', makeRecordings()],
  ] as const) {
    for (const [file, bytes] of Object.entries(files)) {
      await Bun.write(resolve(corpus, dir, file), bytes);
      console.log(`${dir}/${file}  ${bytes.length} bytes`);
    }
  }
}
