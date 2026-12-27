import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';
import { test } from 'bun:test';

const childFlag = 'STRUDELAND_TEST_HOST_RECORDINGS_CHILD';

if (process.env[childFlag] === '1') {
  await import('./helpers/recording-page-cases');
} else {
  test('the render page and the host plan and refuse the same recording songs', () => {
    // The page side registers sounds and needs the eval scope of its own prebake, so it gets a
    // process that no other suite has touched.
    const result = spawnSync(process.execPath, ['test', import.meta.path], {
      cwd: resolve(import.meta.dir, '..'),
      env: { ...process.env, [childFlag]: '1' },
      encoding: 'utf8',
      timeout: 30_000,
    });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(result.stdout + result.stderr);
  }, 35_000);
}
