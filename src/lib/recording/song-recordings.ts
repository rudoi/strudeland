/**
 * The open project's recordings for the songs the app plays: what `samples({ take:
 * 'recording:stem' })` loads. Each evaluate belongs to the project open when it was called. It
 * reads the project's recordings the first time its code names one, loads and decodes them inside
 * `samples()`, and registers them only when its pattern takes over. An evaluate that fails, or
 * that a newer evaluate or another project overtakes, registers nothing.
 */
import type { RecordingSounds, SoundUrls } from '../audio/recording-sounds';
import { errorMessage } from '../errors';
import type { EvaluateRecordings } from '../strudel/runtime';
import {
  parseSampleMap,
  snapshotRecordings,
  type ProjectRecordings,
  type RecordingBank,
  type RecordingBanks,
  type RecordingSource,
} from '../strudel/recordings';
import type { RecordingApi } from './api';
import { RecordingError, type RecordingFiles } from './types';

export const OVERTAKEN = {
  project: 'recordings: another project was opened while they were loading',
  evaluate: 'recordings: a newer evaluate took over while they were loading',
} as const;

export interface SongRecordings {
  /** For `prebake`: the recordings of the evaluate that runs, else of the last one that played. */
  readonly source: RecordingSource;
  /** One evaluate's recordings; call it when the evaluate is called (`RuntimeOptions`). */
  open(): EvaluateRecordings;
  /** Another project is open: its recordings from now on, and none registered. */
  projectChanged(root: string): void;
}

export interface SongRecordingsDeps {
  /** Null outside Tauri: no song is in a project then. */
  api: Pick<RecordingApi, 'snapshot' | 'read'> | null;
  sounds: RecordingSounds;
}

/** The name of a recording's audio in superdough's cache: another project, or a file with another
 *  size or time, is another entry. An empty `data:` URL, so fetching it needs no network. */
export const recordingUrl = (
  root: string,
  stem: string,
  file: { size: number; modifiedMs: number },
): string =>
  `data:,${encodeURIComponent(JSON.stringify([root, stem, file.size, file.modifiedMs]))}`;

/** Fails as `samples()` does for a file whose header already says it cannot be read. */
function refuse(stem: string, reason: string): void {
  parseSampleMap({ take: `recording:${stem}` }, { [stem]: { error: reason } });
}

const isProjectChanged = (e: unknown): boolean =>
  e instanceof RecordingError && e.kind === 'projectChanged';

function bankUrls(bank: RecordingBank, urlOf: (stem: string) => string): SoundUrls {
  if (Array.isArray(bank)) return bank.map(urlOf);
  return Object.fromEntries(Object.entries(bank).map(([note, stems]) => [note, stems.map(urlOf)]));
}

export function createSongRecordings({ api, sounds }: SongRecordingsDeps): SongRecordings {
  let root: string | null = null;
  /** Counts the projects opened. */
  let projects = 0;
  /** Counts the evaluates called. */
  let evaluates = 0;
  const none = snapshotRecordings(null);
  let installed: RecordingSource = none;
  let current: RecordingSource = none;

  function open(): EvaluateRecordings {
    const project = root;
    const inProject = projects;
    const id = ++evaluates;
    let files: RecordingFiles = {};
    let snapshot = none;
    let listing: Promise<void> | undefined;

    function checkOvertaken(): void {
      if (inProject !== projects) throw new Error(OVERTAKEN.project);
      if (id !== evaluates) throw new Error(OVERTAKEN.evaluate);
    }

    async function list(): Promise<void> {
      checkOvertaken();
      let recordings: ProjectRecordings | null = null;
      if (project !== null && api !== null) {
        try {
          recordings = files = await api.snapshot(project);
        } catch (e) {
          if (isProjectChanged(e)) throw e;
          recordings = errorMessage(e);
        }
      }
      checkOvertaken();
      snapshot = snapshotRecordings(recordings);
    }

    const urlOf = (stem: string): string => {
      const file = files[stem];
      if (project === null || file === undefined || 'error' in file) {
        throw new Error(`recording '${stem}' was not checked`);
      }
      return recordingUrl(project, stem, file);
    };

    async function load(stem: string): Promise<void> {
      try {
        await sounds.load(urlOf(stem), async () => {
          const bytes = await api!.read(project!, stem);
          const file = files[stem]!;
          if ('error' in file || bytes.length !== file.size) {
            throw new Error('the file changed while it was loading, evaluate again');
          }
          return bytes;
        });
      } catch (e) {
        checkOvertaken();
        if (isProjectChanged(e)) throw e;
        refuse(stem, errorMessage(e));
      }
    }

    const source: RecordingSource = {
      async infos() {
        await (listing ??= list());
        return snapshot.infos();
      },
      async declare(banks: RecordingBanks) {
        const stems = new Set([...banks.values()].flatMap((bank) => Object.values(bank).flat()));
        await Promise.all([...stems].map(load));
        checkOvertaken();
        snapshot.declare(banks);
      },
      release: (names) => snapshot.release(names),
      declared: () => snapshot.declared(),
    };

    return {
      begin() {
        current = source;
      },
      get used() {
        return snapshot.declared().banks.size > 0;
      },
      install() {
        const { banks } = snapshot.declared();
        if (banks.size > 0) checkOvertaken();
        const undo = sounds.replace(
          new Map([...banks].map(([name, bank]) => [name, bankUrls(bank, urlOf)])),
        );
        const before = installed;
        installed = source;
        return () => {
          if (inProject !== projects) return;
          undo();
          installed = before;
        };
      },
      abandon() {
        current = installed;
        sounds.keep();
      },
    };
  }

  return {
    source: {
      infos: () => current.infos(),
      declare: (banks) => current.declare(banks),
      release: (names) => current.release(names),
      declared: () => current.declared(),
    },
    open,
    projectChanged(next) {
      root = next;
      projects++;
      installed = none;
      sounds.replace(new Map());
    },
  };
}
