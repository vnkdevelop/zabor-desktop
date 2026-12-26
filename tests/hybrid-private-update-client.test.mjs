import assert from 'node:assert/strict';
import test from 'node:test';
import { PrivateUpdateClient } from '../src/renderer/src/hybrid/private-update-client.ts';

test('private updater renderer sends no URL, key, hash, path or installed readiness authority', async () => {
  const calls = [];
  const client = new PrivateUpdateClient(async (command, args) => { calls.push([command, args]); return { success: false }; });
  await client.check(); await client.snapshot(); await client.download('private-native:verified-installer', '3.7.2-private.2');
  await client.cancel(); await client.install();
  assert.deepEqual(calls, ['check', 'snapshot', 'download', 'cancel', 'install'].map(kind => ['private_update_action', { request: kind === 'download' ? { kind, version: '3.7.2-private.2' } : { kind } }]));
  for (const url of ['https://foreign.invalid/a.exe', '../installer', 'C:\\installer.exe']) await assert.rejects(client.download(url, '3.7.2-private.2'));
  await assert.rejects(client.download('private-native:verified-installer', '3.7.2-beta.2'));
  assert.equal(calls.length, 5);
});

test('retired private updater facade cannot invoke or publish held native completion', async () => {
  let resolve;
  let calls = 0;
  const client = new PrivateUpdateClient(() => { calls++; return new Promise(done => { resolve = done; }); });
  const held = client.check();
  client.dispose();
  resolve({ updateAvailable: false });
  await assert.rejects(held, /client-retired/);
  await assert.rejects(client.install(), /client-retired/);
  assert.equal(calls, 1);
});

test('ordinary hybrid update accepts only its own exact release route and sends no renderer path or hash authority', async () => {
  const calls = [];
  const client = new PrivateUpdateClient(async (command, args) => { calls.push([command, args]); return { success: true }; }, 'standard_update_action');
  const version = '3.7.2-beta.hybrid.2';
  const url = `https://github.com/vnkdevelop/zabor-desktop/releases/download/v${version}/ZABOR-Hybrid-Setup-${version}-x64.exe`;
  await client.download(url, version);
  assert.deepEqual(calls, [['standard_update_action', { request: { kind: 'download', version } }]]);
  for (const route of [url + '?other', url.replace('https:', 'http:'), 'C:\\installer.exe', 'private-native:verified-installer']) {
    await assert.rejects(client.download(route, version));
  }
  await assert.rejects(client.download(url, '3.7.2-private.2'));
  assert.equal(calls.length, 1);
});
