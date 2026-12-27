/**
 * The committed headless host bundle in a bare `node:vm` context: no DOM, no timers that fire, a
 * zero clock and a throwing `Math.random`, as the embedded runtime gives it. Results come back
 * through the slots `__strudelandResult` and `__strudelandRender`.
 */

import { expect } from 'bun:test';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import vm from 'node:vm';
import { HOST_JS, REPO_ROOT } from '../../scripts/host/build';

const HOST_SOURCE = readFileSync(join(REPO_ROOT, HOST_JS), 'utf8');
const script = new vm.Script(HOST_SOURCE, { filename: 'host.js' });

export interface Host {
  console: { level: string; text: string }[];
  call(fn: 'planRender' | 'query', ...args: unknown[]): Promise<any>;
  get(name: string): any;
}

/** A fresh context with the bundle loaded. */
export function host(): Host {
  const logged: { level: string; text: string }[] = [];
  const sink =
    (level: string) =>
    (...a: unknown[]) =>
      void logged.push({ level, text: a.map(String).join(' ') });
  const ctx = vm.createContext({
    console: {
      log: sink('log'),
      info: sink('info'),
      debug: sink('debug'),
      warn: sink('warn'),
      error: sink('error'),
    },
    performance: { now: () => 0 },
    setTimeout: () => 0,
    clearTimeout: () => {},
  });
  vm.runInContext('Math.random = () => { throw new Error("Math.random is not available"); };', ctx);
  script.runInContext(ctx);
  ctx.__args = undefined;
  return {
    console: logged,
    get: (name) => (ctx as any)[name],
    async call(fn, ...args) {
      (ctx as any).__args = args;
      const ret = vm.runInContext(`strudelandHost.${fn}(...__args)`, ctx);
      expect(ret).toBeUndefined();
      // Drain microtasks (the embedder does the same); nothing waits on a timer.
      for (let i = 0; i < 100 && (ctx as any).__strudelandResult === undefined; i++) {
        await new Promise((r) => setImmediate(r));
      }
      return JSON.parse(vm.runInContext('JSON.stringify(__strudelandResult ?? null)', ctx));
    },
  };
}
