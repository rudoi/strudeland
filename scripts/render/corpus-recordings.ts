/**
 * What the planner is told about the corpus recordings (`tests/render/corpus/recordings/`), read
 * from their WAV headers. The Chromium that `chromium.ts` drives finds the files at
 * `/recordings/<stem>.wav`.
 */

import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import type { RecordingInfos } from '../../src/lib/strudel/recordings';

export const CORPUS_RECORDINGS = resolve(import.meta.dir, '../../tests/render/corpus/recordings');

function readHeader(bytes: Buffer, name: string): RecordingInfos[string] {
  let align = 0;
  let info = { frames: 0, sampleRate: 0, channels: 0 };
  for (let off = 12; off + 8 <= bytes.length;) {
    const id = bytes.toString('latin1', off, off + 4);
    const size = bytes.readUInt32LE(off + 4);
    if (id === 'fmt ') {
      align = bytes.readUInt16LE(off + 20);
      info = {
        ...info,
        channels: bytes.readUInt16LE(off + 10),
        sampleRate: bytes.readUInt32LE(off + 12),
      };
    } else if (id === 'data' && align > 0) {
      return { ...info, frames: size / align };
    }
    off += 8 + size + (size % 2);
  }
  throw new Error(`${name}: no fmt and data chunk`);
}

/** Every corpus recording by its stem. */
export function corpusRecordings(): RecordingInfos {
  const files = readdirSync(CORPUS_RECORDINGS).filter((f) => f.endsWith('.wav'));
  return Object.fromEntries(
    files
      .sort()
      .map((f) => [f.slice(0, -4), readHeader(readFileSync(join(CORPUS_RECORDINGS, f)), f)]),
  );
}
