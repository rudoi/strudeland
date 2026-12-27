/**
 * Project recordings as superdough sounds: their decoded audio in the sampler's cache, and the
 * registered names of the song that plays. Only the names this module registered are ever
 * removed, so ordinary samples stay. Never creates a context itself: `decode` does the audio.
 */
import { loadBuffer, registerSampleSource, soundMap } from 'superdough';

/** The URLs of one sound: a list, or lists by note name. */
export type SoundUrls = readonly string[] | Readonly<Record<string, readonly string[]>>;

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
}

export function createRecordingSounds(
  decode: (bytes: Uint8Array) => Promise<AudioBuffer>,
): RecordingSounds {
  const loads = new Map<string, Promise<void>>();
  /** The recordings registered now, with the sound each one replaced. */
  const own = new Map<string, { sound: unknown; replaced: unknown }>();
  const registered = (name: string): unknown => soundMap.get()[name];

  function claim(name: string, register: () => void): void {
    const replaced = registered(name);
    register();
    own.set(name, { sound: registered(name), replaced });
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
      drop();
      for (const [name, urls] of banks) claim(name, () => registerSampleSource(name, urls, {}));
      return () => {
        drop();
        for (const [name, { sound }] of before) claim(name, () => soundMap.setKey(name, sound));
      };
    },
    keep() {
      for (const [name, { sound }] of [...own]) {
        if (registered(name) !== sound) claim(name, () => soundMap.setKey(name, sound));
      }
    },
  };
}
