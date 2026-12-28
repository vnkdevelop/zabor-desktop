import assert from 'node:assert/strict';
import test from 'node:test';
import { HybridUpdateClient } from '../src/renderer/src/hybrid/hybrid-update-client.ts';

test('retired hybrid updater facade cannot invoke or publish held native completion', async () => {
  let resolve;
  let calls = 0;
  const client = new HybridUpdateClient(() => { calls++; return new Promise(done => { resolve = done; }); });
  const held = client.check();
  client.dispose();
  resolve({ updateAvailable: false });
  await assert.rejects(held, /client-retired/);
  await assert.rejects(client.install(), /client-retired/);
  assert.equal(calls, 1);
});

test('ordinary hybrid update accepts only its own exact release route and sends no renderer path or hash authority', async () => {
  const calls = [];
  const client = new HybridUpdateClient(async (command, args) => { calls.push([command, args]); return { success: true }; }, 'standard_update_action');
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
