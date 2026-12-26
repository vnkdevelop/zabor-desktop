import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { spawnSync } from 'node:child_process';

test('full native library harness provisions only original external test helpers and retains strict full-composition checks', () => {
  const source = readFileSync(new URL('../scripts/hybrid/native-library-check.mjs', import.meta.url), 'utf8');
  for (const value of ['update_host_native.cpp', 'update_host_fixture.cpp', '/W4', '/WX', '/MT', 'ZABOR_UPDATE_TEST_DIRECTORY', 'ZABOR_UPDATE_TEST_HELPER', 'ZABOR_HOST_TEST_ACQUISITION_HELPER', 'ZABOR_HOST_TEST_TARGET_', 'native-media,neural-dsp', '--locked', '--offline', '--test-threads=1']) assert.ok(source.includes(value));
  assert.match(source, /const allowed = new Set/);
  assert.match(source, /path.dirname\(process.execPath\)/);
  assert.match(source, /finally \{\s*fs.rmSync\(directory, \{ recursive: true \}\)/);
  assert.doesNotMatch(source, /taskkill|process\.kill|git reset|ZABOR_UPDATE_PUBLIC_TRUST|['"]\.env|allow\(dead_code\)/);
});

test('native full-library harness rejects arguments before compiling, running or creating a sandbox', () => {
  const script = new URL('../scripts/hybrid/native-library-check.mjs', import.meta.url);
  const result = spawnSync('cmd.exe', ['/d', '/c', process.execPath, script.pathname.replace(/^\//, ''), '--fixture-path=forbidden'], { encoding: 'utf8', timeout: 10000 });
  assert.equal(result.error, undefined);
  assert.equal(result.status, 1); assert.match(result.stderr, /native-library-arguments-rejected/);
});
