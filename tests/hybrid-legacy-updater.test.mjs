import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { legacyUpdater, LEGACY_UPDATE_ARGUMENTS } from './helpers/hybrid-legacy-updater.mjs';

const bytes = Buffer.from('owned-legacy-update-fixture');
const sha256 = createHash('sha256').update(bytes).digest('hex');
const url = 'https://github.com/vnkdevelop/zabor-desktop/releases/download/v3.7.2/ZABOR-Setup-3.7.2.exe';
const artifact = { name: 'ZABOR-Setup-3.7.2.exe', browser_download_url: url, size: bytes.length, digest: `sha256:${sha256}` };
const release = assets => ({ tag_name: 'v3.7.2', name: 'owned hybrid release fixture', assets, html_url: 'https://github.com/vnkdevelop/zabor-desktop/releases/tag/v3.7.2' });

test('immutable 3.7.1 reads GitHub latest and discovers an EXE, not a Tauri updater manifest', async () => {
  const runtime = legacyUpdater({ release: release([{ name: 'latest.json', browser_download_url: url + '.json' }, artifact]) });
  const result = await runtime.check();
  assert.equal(result.updateAvailable, true);
  assert.equal(result.updateInfo.downloadUrl, url);
  assert.equal(result.updateInfo.sha256, sha256);
  assert.equal(runtime.effects.filter(effect => effect.type === 'fetch').length, 1);
  const helper = { ...artifact, name: 'ZaborUpdater.exe', browser_download_url: url.replace('ZABOR-Setup-3.7.2.exe', 'ZaborUpdater.exe') };
  const wrongOrder = legacyUpdater({ release: release([helper, artifact]) });
  assert.equal((await wrongOrder.check()).updateInfo.downloadUrl, helper.browser_download_url);
});

test('legacy upgrade needs a higher numeric version and same-version metadata is not enough', async () => {
  for (const version of ['v3.7.0', 'v3.7.1', 'v3.7.1+hybrid']) {
    const runtime = legacyUpdater({ release: { ...release([artifact]), tag_name: version } });
    assert.equal((await runtime.check()).updateAvailable, false);
  }
  const runtime = legacyUpdater({ release: { ...release([artifact]), tag_name: 'v3.7.2' } });
  assert.equal((await runtime.check()).updateAvailable, true);
});

test('legacy verified download hands NSIS the original silent-update and data-retention arguments through elevation', async () => {
  const runtime = legacyUpdater({ release: release([artifact]), installer: bytes });
  const result = await runtime.check();
  const download = await runtime.download(result.updateInfo.downloadUrl, result.updateInfo.version);
  assert.equal(download.success, true);
  assert.deepEqual(runtime.files.get(download.filePath), bytes);
  assert.equal(runtime.snapshot().status, 'downloaded');
  const installed = await runtime.install();
  assert.equal(installed.success, true);
  const install = runtime.effects.find(effect => effect.type === 'spawn' && effect.executable === runtime.elevate);
  assert.ok(install);
  assert.equal(install.args[0], download.filePath);
  assert.deepEqual(install.args.slice(1), LEGACY_UPDATE_ARGUMENTS);
  assert.equal(runtime.snapshot().status, 'installing');
  assert.ok(runtime.effects.some(effect => effect.type === 'release-single-instance'));
  assert.ok(!runtime.effects.some(effect => effect.type === 'spawn' && effect.args.includes('--delete-app-data')));
});

test('legacy SHA-256 mismatch never starts the installer', async () => {
  const runtime = legacyUpdater({ release: release([artifact]), installer: Buffer.from('wrong-owned-fixture') });
  const result = await runtime.check();
  await runtime.download(result.updateInfo.downloadUrl, result.updateInfo.version);
  assert.equal((await runtime.install()).success, false);
  assert.equal(runtime.snapshot().error, 'installer-verification-failed:sha256-mismatch');
  assert.ok(!runtime.effects.some(effect => effect.type === 'spawn' && effect.executable === runtime.elevate));
});

test('a signer embedded in 3.7.1 is an additional compatibility gate, not bypassed by a valid digest', async () => {
  for (const [signature, accepted] of [
    [{ status: 'Valid', subject: 'CN=Expected Publisher' }, true],
    [{ status: 'Valid', subject: 'CN=Different Publisher' }, false],
    [{ status: 'NotSigned', subject: '' }, false]
  ]) {
    const runtime = legacyUpdater({ release: release([artifact]), installer: bytes, signer: 'Expected Publisher', signature });
    const result = await runtime.check();
    await runtime.download(result.updateInfo.downloadUrl, result.updateInfo.version);
    assert.equal((await runtime.install()).success, accepted);
    assert.equal(runtime.effects.some(effect => effect.type === 'spawn' && effect.executable === runtime.elevate), accepted);
  }
});
