/**
 * Decoded recordings: what Chromium's `decodeAudioData` makes of the corpus recordings in a
 * 44.1 kHz context, as they are and with other sample rates written in their headers. The engine
 * is held to it bit for bit (`crates/strudeland-engine/tests/decoded.rs`).
 *
 *   bun scripts/render/probes/decode.probe.ts [--write]
 *
 * Prints whether `crates/strudeland-engine/tests/data/decoded.json` is current (exit 1: it is
 * not); `--write` writes it. Run it after a Playwright bump or a change of the recordings.
 */

import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Chromium } from '../chromium';

const FILE = resolve(import.meta.dir, '../../../crates/strudeland-engine/tests/data/decoded.json');
/** Samples written out per channel, to see how a difference looks. */
const HEAD = 8;

const CASES: { stem: string; rate?: number }[] = [
  { stem: 'long-take' },
  { stem: 'stereo-24' },
  { stem: 'stereo-float' },
  { stem: 'mono-48k' },
  // Lower, a little off, much higher, and the ends of what an AudioBuffer allows.
  ...[3000, 8000, 22050, 32000, 44099, 88200, 96000, 768000].map((rate) => ({
    stem: 'mono-48k',
    rate,
  })),
  { stem: 'stereo-24', rate: 48000 },
  { stem: 'stereo-float', rate: 37800 },
];

const chromium = new Chromium();
try {
  const { page } = await chromium.newPage();
  const cases = [];
  for (const { stem, rate } of CASES) {
    const decoded = await page.evaluate(
      async ({ url, rate, head }) => {
        const bytes = await (await fetch(url)).arrayBuffer();
        if (rate !== undefined) new DataView(bytes).setUint32(24, rate, true);
        const buffer = await new OfflineAudioContext(1, 1, 44100).decodeAudioData(bytes);
        const channels = Array.from({ length: buffer.numberOfChannels }, (_, c) => {
          const samples = buffer.getChannelData(c);
          let hash = 2166136261;
          for (const byte of new Uint8Array(samples.buffer, samples.byteOffset, samples.byteLength))
            hash = Math.imul(hash ^ byte, 16777619);
          return {
            head: [...new Uint32Array(samples.buffer, samples.byteOffset, head)],
            fnv1a: hash >>> 0,
          };
        });
        return { frames: buffer.length, channels };
      },
      { url: `/recordings/${stem}.wav`, rate, head: HEAD },
    );
    cases.push({ stem, ...(rate === undefined ? {} : { rate }), ...decoded });
  }
  const body = { chromium: await chromium.version(), cases };
  const text = `${JSON.stringify(body, null, 1)}\n`;
  const current = existsSync(FILE) && readFileSync(FILE, 'utf8') === text;
  if (Bun.argv.includes('--write')) writeFileSync(FILE, text);
  else if (!current) process.exitCode = 1;
  console.log(current ? 'decoded.json is current' : 'decoded.json differs');
} finally {
  await chromium.close();
}
