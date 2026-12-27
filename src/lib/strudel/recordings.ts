/**
 * Project recordings in songs: `samples({ take: 'recording:stem' })` names the WAV
 * `recordings/stem.wav` of the song's own project. This module reads that map, checks it against
 * what the project has, and wraps `samples`, `getDuration` and `getDur` for every place that
 * evaluates songs, so all of them refuse the same songs with the same words. It also holds what
 * the render planner needs from superdough's sampler: which recording a hap plays and for how
 * long. Written again here because the headless host's bundle may not import superdough. No
 * Strudel, DOM or Tauri imports.
 */

/** What a project has under one stem: the WAV's header, or why it cannot be read. */
export type RecordingInfo =
  { frames: number; sampleRate: number; channels: number } | { error: string };

/** A project's recordings by stem. */
export type RecordingInfos = Readonly<Record<string, RecordingInfo>>;

/** What a render is told about the song's project: its recordings, or why its recordings folder
 *  cannot be read. Only a song that names a recording is refused for that. */
export type ProjectRecordings = RecordingInfos | string;

/** The stems of one sound, `s('take:1')` playing the second; or such lists by note name. */
export type RecordingBank = readonly string[] | Readonly<Record<string, readonly string[]>>;

/** Banks by the name the sound is registered under (`soundName`). */
export type RecordingBanks = ReadonlyMap<string, RecordingBank>;

/** The recordings an evaluated song declared, with the project's infos they were checked with. */
export interface DeclaredRecordings {
  banks: RecordingBanks;
  infos: RecordingInfos;
}

const PREFIX = 'recording:';
/** The rate renders decode at. */
const RENDER_RATE = 44100;

/** Sounds superdough and the engine build themselves. A recording under one of these names would
 *  replace it in the app and be ignored by the engine. `wt_` names are wavetables. */
export const BUILT_IN_SOUNDS: ReadonlySet<string> = new Set([
  ...['triangle', 'square', 'sawtooth', 'sine', 'tri', 'sqr', 'saw', 'sin', 'user', 'one'],
  ...['supersaw', 'pulse', 'bus', 'sbd', 'bytebeat', 'white', 'pink', 'brown', 'crackle'],
  ...['zzfx', 'z_sine', 'z_sawtooth', 'z_triangle', 'z_square', 'z_tan', 'z_noise'],
  ...['-', '~', '_'],
]);

/** The name superdough registers a sound under (`registerSound`). */
export const soundName = (name: string): string => name.toLowerCase().replace(/\s+/g, '_');

/** Whether a project can have a recording of this name: 1 to 64 letters, digits, spaces, `-` and
 *  `_`, with no space at either end (`is_valid_stem` in the project crate). Never a path. */
export const isRecordingStem = (stem: string): boolean =>
  /^[A-Za-z0-9_-](?:[A-Za-z0-9 _-]{0,62}[A-Za-z0-9_-])?$/.test(stem);

const isObject = (x: unknown): x is Record<string, unknown> => x !== null && typeof x === 'object';
const isAddress = (x: unknown): x is string => typeof x === 'string' && x.startsWith(PREFIX);

// ---- the sample map

const singleQuotes = (name: string, stem: string): string =>
  `recording: use single quotes, samples({ ${name}: 'recording:${stem}' })`;
const nameTheSound = (stem: string): string =>
  `recording: name the sound, samples({ name: 'recording:${stem}' })`;

/** The recording address a double-quoted string held before the transpiler made it a pattern
 *  (mini-notation splits it at spaces and `:`), or null for any other value. */
function patternAddress(x: unknown): string | null {
  if (!isObject(x) || typeof x.queryArc !== 'function') return null;
  try {
    const text = (x.queryArc(0, 1) as { value: unknown }[])
      .map(({ value }) => (Array.isArray(value) ? value.join(':') : String(value)))
      .join(' ');
    return isAddress(text) ? text : null;
  } catch {
    return null;
  }
}

/** The strings (or patterns, or anything else) one entry of a sample map holds. */
function leavesOf(value: unknown): unknown[] {
  if (Array.isArray(value)) return value;
  if (!isObject(value) || typeof value.queryArc === 'function') return [value];
  // superdough skips `_` keys (`_base`) when it looks up a note.
  return Object.entries(value).flatMap(([k, v]) => (k.startsWith('_') ? [] : v));
}

/** Whether `samples(map)` names a recording anywhere, in single or double quotes. */
function namesRecordings(map: unknown): boolean {
  const values =
    isObject(map) && typeof map.queryArc !== 'function'
      ? Object.entries(map).flatMap(([key, value]) => (key === '_base' ? [] : leavesOf(value)))
      : [map];
  return values.some((x) => isAddress(x) || patternAddress(x) !== null);
}

const stemsOf = (addresses: unknown): string[] =>
  (Array.isArray(addresses) ? addresses : [addresses]).map((a: string) => a.slice(PREFIX.length));

/** The bank of one entry, or null when it holds no recording. Throws when it is not usable. */
function parseEntry(key: string, value: unknown): RecordingBank | null {
  const leaves = leavesOf(value);
  for (const leaf of leaves) {
    const address = patternAddress(leaf);
    if (address !== null) throw new Error(singleQuotes(key, address.slice(PREFIX.length)));
  }
  if (!leaves.some(isAddress)) return null;
  if (!leaves.every(isAddress)) {
    throw new Error(`recording: '${key}' mixes recordings and URLs, use two names`);
  }
  const name = soundName(key);
  if (name === '') throw new Error(nameTheSound(stemsOf(leaves)[0]!));
  if (BUILT_IN_SOUNDS.has(name) || name.startsWith('wt_')) {
    throw new Error(`recording: '${key}' is a built-in sound, choose another name`);
  }
  if (!isObject(value) || Array.isArray(value)) return stemsOf(value);
  const byNote = Object.entries(value)
    .filter(([note]) => !note.startsWith('_'))
    .map(([note, addresses]): [string, string[]] => [note, stemsOf(addresses)]);
  // A note with an empty list has nothing to play, so the closest other note does.
  return Object.fromEntries(byNote.filter(([, stems]) => stems.length > 0));
}

/** Every stem of a bank. */
export const bankStems = (bank: RecordingBank): readonly string[] => Object.values(bank).flat();

/** `bank` with `of(stem)` in place of each stem. */
export function mapBank<T>(
  bank: RecordingBank,
  of: (stem: string) => T,
): T[] | Record<string, T[]> {
  if (Array.isArray(bank)) return bank.map(of);
  return Object.fromEntries(Object.entries(bank).map(([note, stems]) => [note, stems.map(of)]));
}

/** The error for a recording the project has but nobody can play. */
export const unreadableRecording = (stem: string, reason: string): Error =>
  new Error(`recording '${stem}' cannot be read: ${reason}`);

/** The info of a stem a song may play. Throws the message for any other stem. */
function checkStem(stem: string, infos: RecordingInfos | null): void {
  if (infos === null) {
    throw new Error(
      `recording '${stem}': this song is not in a project, so it has no recordings folder`,
    );
  }
  const info = Object.hasOwn(infos, stem) ? infos[stem]! : undefined;
  if (info === undefined && !isRecordingStem(stem)) {
    throw new Error(
      `recording '${stem}': a recording's file name can only have the letters a to z, digits, ` +
        'spaces, - and _ (64 characters at most), so rename the file',
    );
  }
  if (info === undefined) {
    throw new Error(`recording '${stem}' not found: this project has no recordings/${stem}.wav`);
  }
  if ('error' in info) throw unreadableRecording(stem, info.error);
}

/**
 * Splits the argument of `samples` into the banks that name recordings and the map of ordinary
 * sounds that is left (null when nothing is). `infos` is null for a song outside a project.
 * Throws the message for the user when a recording is misspelled, missing or unreadable.
 */
export function parseSampleMap(
  map: unknown,
  infos: RecordingInfos | null,
): { banks: RecordingBanks; rest: unknown } {
  const banks = new Map<string, RecordingBank>();
  const address = isAddress(map) ? map : patternAddress(map);
  if (address !== null) throw new Error(nameTheSound(address.slice(PREFIX.length)));
  if (!namesRecordings(map)) return { banks, rest: map };
  const rest: [string, unknown][] = [];
  for (const [key, value] of Object.entries(map as object)) {
    const bank = key === '_base' ? null : parseEntry(key, value);
    if (bank === null) rest.push([key, value]);
    else banks.set(soundName(key), bank);
  }
  for (const bank of banks.values()) for (const stem of bankStems(bank)) checkStem(stem, infos);
  const hasSounds = rest.some(([key]) => key !== '_base');
  return { banks, rest: hasSounds ? Object.fromEntries(rest) : null };
}

// ---- the eval scope

/** Where an evaluate gets its recordings from, and what it does with the ones a song names. */
export interface RecordingSource {
  /** What the song's project has; null when the song is in no project. Asked only when a song
   *  names a recording. Fails with the message for the user when the folder cannot be read. */
  infos(): RecordingInfos | null | Promise<RecordingInfos | null>;
  /** Takes the banks of one `samples()` call, all of them readable. The song goes on once this
   *  resolves. */
  declare(banks: RecordingBanks): unknown;
  /** Names (`soundName`) that `samples()` just gave to ordinary sounds. */
  release(names: readonly string[]): void;
  /** The banks declared and not released so far. */
  declared(): DeclaredRecordings;
}

/** A source over what was captured before the evaluate. `register` also makes the banks playable. */
export function snapshotRecordings(
  recordings: ProjectRecordings | null | undefined,
  register?: (banks: RecordingBanks) => unknown,
): RecordingSource {
  const banks = new Map<string, RecordingBank>();
  return {
    infos() {
      if (typeof recordings !== 'string') return recordings ?? null;
      throw new Error(`recordings: the project's recordings folder cannot be read: ${recordings}`);
    },
    declare(added) {
      for (const [name, bank] of added) banks.set(name, bank);
      return register?.(added);
    },
    release(names) {
      for (const name of names) banks.delete(name);
    },
    declared: () => ({ banks, infos: typeof recordings === 'string' ? {} : (recordings ?? {}) }),
  };
}

type AnyFunction = (...args: any[]) => any;

/** `samples`, `getDuration` and `getDur` for the eval scope: recordings are answered from
 *  `source`, everything else goes to the `original` functions unchanged. */
export function recordingScope(
  source: RecordingSource,
  original: { samples: AnyFunction; getDuration: AnyFunction },
): { samples: AnyFunction; getDuration: AnyFunction; getDur: AnyFunction } {
  const samples = async (map: unknown, ...args: unknown[]): Promise<unknown> => {
    // Ordinary maps reach the original before the first await, as without this wrapper.
    const infos = namesRecordings(map) ? await source.infos() : null;
    const { banks, rest } = parseSampleMap(map, infos);
    let result: unknown;
    if (rest !== null) {
      result = original.samples(rest, ...args);
      if (isObject(rest)) source.release(Object.keys(rest).map(soundName));
    }
    if (banks.size > 0) {
      await result;
      await source.declare(banks);
    }
    return result;
  };
  const getDuration = (name: unknown, n: unknown = 0): unknown => {
    const recordings = source.declared();
    const played = recordingOf({ s: name }, recordings);
    if (played === null) return original.getDuration(name, n);
    const sample = resolveSample({ s: name, n }, played.bank);
    return Promise.resolve(sample ? bufferSeconds(sample.stem, recordings.infos) : 0);
  };
  return { samples, getDuration, getDur: getDuration };
}

// ---- what a hap plays

/** The recording a hap value plays: its registered name and bank, or null for any other sound.
 *  Follows `superdough()`: a `source` wins, `bank` prefixes the name, the lookup ignores case. */
export function recordingOf(
  value: unknown,
  recordings: DeclaredRecordings | undefined,
): { name: string; bank: RecordingBank } | null {
  if (recordings === undefined || recordings.banks.size === 0) return null;
  if (!isObject(value) || value.source || typeof value.s !== 'string') return null;
  const s = value.bank && value.s ? `${String(value.bank)}_${value.s}` : value.s;
  const name = s.toLowerCase();
  const bank = recordings.banks.get(name);
  return bank === undefined ? null : { name, bank };
}

const CHROMAS: Record<string, number> = { c: 0, d: 2, e: 4, f: 5, g: 7, a: 9, b: 11 };
const ACCIDENTALS: Record<string, number> = { '#': 1, b: -1, s: 1, f: -1 };

/** superdough's `noteToMidi`; throws for text that is not a note. */
export function noteToMidi(note: string): number {
  const m = /^([a-gA-G])([#bsf]*)(-?[0-9]*)$/.exec(note);
  if (!m) throw new Error(`not a note: "${note}"`);
  const offset = [...m[2]!].reduce((sum, c) => sum + ACCIDENTALS[c]!, 0);
  return ((m[3] ? Number(m[3]) : 3) + 1) * 12 + CHROMAS[m[1]!.toLowerCase()]! + offset;
}

/** superdough's `getSoundIndex`: rounds, wraps around, and takes 0 for what is not a number. */
function soundIndex(n: any, count: number): number {
  const rounded = Math.round(Number.isNaN(Number(n)) ? 0 : n);
  return ((rounded % count) + count) % count;
}

/** Which stem of `bank` a hap plays, at which index, and how many semitones it is moved:
 *  superdough's `getCommonSampleInfo`. Null where superdough throws or finds no sample. */
export function resolveSample(
  value: Readonly<Record<string, unknown>>,
  bank: RecordingBank,
): { stem: string; index: number; transpose: number } | null {
  try {
    const { n = 0, note, freq } = value;
    let midi = 36;
    if (typeof freq === 'number') midi = (12 * Math.log(freq / 440)) / Math.LN2 + 69;
    else if (typeof note === 'string') midi = noteToMidi(note);
    else if (typeof note === 'number') midi = note;
    let transpose = midi - 36;
    let stems: readonly string[];
    if (Array.isArray(bank)) {
      stems = bank;
    } else {
      const byNote = bank as Readonly<Record<string, readonly string[]>>;
      const distance = (key: string) => noteToMidi(key) - midi;
      const closest = Object.keys(byNote).reduce((best, key) =>
        Math.abs(distance(key)) < Math.abs(distance(best)) ? key : best,
      );
      transpose = -distance(closest);
      stems = byNote[closest]!;
    }
    const index = soundIndex(n, stems.length);
    const stem = stems[index];
    return stem === undefined ? null : { stem, index, transpose };
  } catch {
    return null;
  }
}

/** Frames of a WAV after `decodeAudioData` at 44.1 kHz (Blink's
 *  `AudioBus::TryCreateBySampleRateConverting`). */
export const decodedFrames = (frames: number, sampleRate: number): number =>
  sampleRate === RENDER_RATE ? frames : Math.trunc(frames / (sampleRate / RENDER_RATE));

/** `AudioBuffer.duration` of a decoded recording; 0 for one that cannot be read. */
function bufferSeconds(stem: string, infos: RecordingInfos): number {
  const info = Object.hasOwn(infos, stem) ? infos[stem]! : undefined;
  if (info === undefined || 'error' in info) return 0;
  return decodedFrames(info.frames, info.sampleRate) / RENDER_RATE;
}

/** How long the slice a hap selects plays, in seconds: the `sliceDuration` of superdough's
 *  `getSampleBufferSource`. 0 when nothing plays (speed 0, an end before the begin). */
export function sliceSeconds(
  value: Readonly<Record<string, any>>,
  bank: RecordingBank,
  infos: RecordingInfos,
): number {
  const sample = resolveSample(value, bank);
  if (sample === null) return 0;
  const { speed = 1, begin = 0, end = 1, unit } = value;
  const duration = bufferSeconds(sample.stem, infos);
  let rate = Math.abs(speed) * Math.pow(2, sample.transpose / 12);
  if (unit === 'c') rate = rate * duration;
  // The rate passes through an AudioParam, which holds an f32.
  const seconds = (end - begin) * (duration / Math.fround(rate));
  return Number.isFinite(seconds) && seconds > 0 ? seconds : 0;
}
