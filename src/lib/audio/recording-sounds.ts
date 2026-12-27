/**
 * Project recordings as superdough sounds: their decoded audio in the sampler's cache, and the
 * registered names of the song that plays. Only the names this module registered are ever
 * removed, so ordinary samples stay. Never creates a context itself: `decode` does the audio.
 * It also keeps the voices that sound: superdough only gives a voice its end when it starts, and a
 * take can last for minutes after the stop button.
 */
import { loadBuffer, registerSampleSource, soundMap } from 'superdough';

/** The URLs of one sound: a list, or lists by note name. */
export type SoundUrls = readonly string[] | Readonly<Record<string, readonly string[]>>;

/** What superdough's sampler returns for a voice it scheduled. */
interface Voice {
  node: GainNode;
  stop(time: number): void;
}
type Trigger = (
  time: number,
  value: unknown,
  onended: () => void,
  ...rest: unknown[]
) => Promise<Voice | undefined>;

/** How long a silenced voice fades, in seconds: too short to hear, long enough not to click. */
const FADE_SEC = 0.01;

function fadeOut({ node, stop }: Voice): void {
  const { gain, context } = node;
  const now = context.currentTime;
  // From where it is: a cut group may have faded this voice already.
  gain.setValueAtTime(gain.value, now);
  gain.linearRampToValueAtTime(0, now + FADE_SEC);
  stop(now + FADE_SEC);
}

export interface RecordingSounds {
  /**
   * Decodes what `read` gives and keeps it under `url`, once per URL; a failure is not kept. The
   * URL names the audio in superdough's cache and must be one `fetch` answers without a network
   * (`data:,...`). Superdough has no way to drop a buffer, so it stays until the page reloads.
   */
  load(url: string, read: () => Promise<Uint8Array>): Promise<void>;
  /** Registers `banks` in place of every recording registered before; returns the undo. */
  replace(banks: ReadonlyMap<string, SoundUrls>): () => void;
  /** Registers the current recordings again where another sound has taken their name. */
  keep(): void;
  /** Fades out every recording that sounds or is scheduled. */
  silence(): void;
}

export function createRecordingSounds(
  decode: (bytes: Uint8Array) => Promise<AudioBuffer>,
): RecordingSounds {
  const loads = new Map<string, Promise<void>>();
  /** The recordings registered now, with the sound each one replaced. */
  const own = new Map<string, { sound: unknown; replaced: unknown }>();
  const registered = (name: string): unknown => soundMap.get()[name];
  const voices = new Set<Voice>();
  /** Counts the calls of `silence`. */
  let silences = 0;

  /** `trigger` with its voices kept in `voices` while they last. */
  const kept =
    (trigger: Trigger): Trigger =>
    async (time, value, onended, ...rest) => {
      const before = silences;
      let voice: Voice | undefined;
      const ended = () => {
        if (voice) voices.delete(voice);
        onended();
      };
      voice = await trigger(time, value, ended, ...rest);
      if (!voice) return voice;
      if (silences === before) voices.add(voice);
      else fadeOut(voice);
      return voice;
    };

  function register(name: string, urls: SoundUrls): void {
    registerSampleSource(name, urls, {});
    const sound = registered(name) as { onTrigger: Trigger };
    soundMap.setKey(name, { ...sound, onTrigger: kept(sound.onTrigger) });
  }

  function claim(name: string, set: () => void): void {
    const taken = registered(name);
    // Another recording, through an alias: it must not come back when this one goes.
    const ours = [...own.values()].find(({ sound }) => sound === taken);
    const replaced = ours ? ours.replaced : taken;
    set();
    own.set(name, { sound: registered(name), replaced });
  }

  /** The other names (`soundAlias`) that play one of the recordings registered now. */
  function aliases(): [alias: string, name: string][] {
    const names = new Map([...own].map(([name, { sound }]) => [sound, name]));
    return Object.entries(soundMap.get()).flatMap(([alias, sound]) => {
      const name = names.get(sound);
      return name === undefined || name === alias ? [] : [[alias, name] as [string, string]];
    });
  }

  /** Points each alias at what its name plays now, and removes one whose recording is gone. A
   *  recording registered under the alias stays. */
  function follow(found: [alias: string, name: string][]): void {
    for (const [alias, name] of found) {
      if (own.has(alias)) continue;
      soundMap.setKey(alias, own.has(name) ? registered(name) : undefined);
    }
  }

  function drop(): void {
    for (const [name, { sound, replaced }] of own) {
      // An ordinary sound registered under the name since then is not ours.
      if (registered(name) === sound) soundMap.setKey(name, replaced);
    }
    own.clear();
  }

  return {
    load(url, read) {
      let loading = loads.get(url);
      if (!loading) {
        loading = (async () => {
          const buffer = await decode(await read());
          // The sampler's cache fills only through its own loader: it fetches the empty `url` and
          // gets the finished buffer from this stand-in for the context.
          await loadBuffer(url, { decodeAudioData: async () => buffer });
        })();
        loads.set(url, loading);
        loading.catch(() => loads.delete(url));
      }
      return loading;
    },
    replace(banks) {
      const before = [...own];
      const named = aliases();
      drop();
      for (const [name, urls] of banks) claim(name, () => register(name, urls));
      follow(named);
      return () => {
        const since = aliases();
        drop();
        for (const [name, { sound }] of before) claim(name, () => soundMap.setKey(name, sound));
        follow([...since, ...named]);
      };
    },
    keep() {
      for (const [name, { sound }] of [...own]) {
        if (registered(name) !== sound) claim(name, () => soundMap.setKey(name, sound));
      }
    },
    silence() {
      silences++;
      for (const voice of voices) fadeOut(voice);
      voices.clear();
    },
  };
}
