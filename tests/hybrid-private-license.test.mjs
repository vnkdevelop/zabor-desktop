import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { runCmd } from '../scripts/hybrid/private-package.mjs';

const repository = path.resolve('.');
const cache = path.join(process.env.USERPROFILE, '.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f');
const source = path.join(repository, 'licenses/hybrid');
const checker = path.join(repository, 'scripts/hybrid/private-license-check.py');

function temporary(body) {
  const root = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-private-license-test-'));
  try {
    fs.cpSync(source, root, { recursive: true, errorOnExist: true, force: false });
    return body(root);
  } finally { fs.rmSync(root, { recursive: true, force: true }); }
}

function verify(manifest, cargoCache = cache) {
  return JSON.parse(runCmd(['python', '-B', checker, '--manifest', manifest, '--cargo-cache', cargoCache], repository));
}

test('private licence supplement matches exact immutable text and published locked crate metadata without claiming release closure', () => {
  const result = verify(path.join(source, 'supplements.json'));
  assert.equal(result.components, 4);
  assert.equal(result.uniqueTexts, 3);
  assert.equal(result.publishedCrateProvenance, 'checked');
  assert.equal(result.legalApproval, false);
  assert.equal(result.releaseClosureComplete, false);
});

test('private licence supplement refuses wrong revisions, package closure, copied licences and byte provenance', () => temporary(root => {
  const manifest = path.join(root, 'supplements.json');
  const original = JSON.parse(fs.readFileSync(manifest, 'utf8'));
  for (const change of [
    value => { value.legalApproval = true; },
    value => { value.supplementVersion = true; },
    value => { value.texts.pop(); },
    value => { value.texts[1] = value.texts[0]; },
    value => { value.texts[0].package = 'selectors'; },
    value => { value.texts[0].version = '0.39.0'; },
    value => { value.texts[0].licenseExpression = 'Apache-2.0'; },
    value => { value.texts[0].registryChecksum = '0'.repeat(64); },
    value => { value.texts[0].publishedVcs.git.sha1 = 'a'.repeat(40); },
    value => { value.texts[0].publishedVcs.path_in_vcs = 'unrelated'; },
    value => { value.texts[0].source = value.texts[0].source.replace(/\/[^/]+\/LICENSE$/, '/main/LICENSE'); },
    value => { value.texts[0].file = '../foreign/LICENSE'; },
    value => { value.texts[0].size = 1068; },
    value => { value.texts[0].sha256 = '0'.repeat(64); },
    value => { value.texts[0].gitBlob = '0'.repeat(40); },
    value => { value.texts[0].trusted = true; }
  ]) {
    const value = structuredClone(original);
    change(value);
    fs.writeFileSync(manifest, JSON.stringify(value));
    assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  }
  fs.writeFileSync(manifest, JSON.stringify(original));
  const text = path.join(root, original.texts[0].file);
  fs.appendFileSync(text, 'different');
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
}));

test('private licence checker refuses duplicate JSON, hardlinked files and redirected ancestors without writing evidence', () => temporary(root => {
  const manifest = path.join(root, 'supplements.json');
  const original = fs.readFileSync(manifest);
  fs.writeFileSync(manifest, original.toString().replace('"legalApproval": false', '"legalApproval": true, "legalApproval": false'));
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  fs.writeFileSync(manifest, original);
  const alias = path.join(root, 'alias.json');
  fs.linkSync(manifest, alias);
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  fs.unlinkSync(alias);
  const text = path.join(root, JSON.parse(original).texts[0].file);
  fs.linkSync(text, path.join(root, 'alias.txt'));
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  fs.unlinkSync(path.join(root, 'alias.txt'));
  const redirected = path.join(root, 'redirected');
  fs.symlinkSync(source, redirected, 'junction');
  assert.throws(() => verify(path.join(redirected, 'supplements.json')), /^Error: private-package-command-failed$/);
  assert.equal(fs.existsSync(path.join(root, 'release-manifest.json')), false);
  assert.equal(fs.existsSync(path.join(root, 'private-package-report.json')), false);
}));

test('private licence checker authenticates cached crate archive bytes and creates no expanded archive or pycache', () => temporary(root => {
  const localCache = path.join(root, 'cache');
  fs.mkdirSync(localCache);
  const manifest = path.join(root, 'supplements.json');
  const entries = JSON.parse(fs.readFileSync(manifest, 'utf8')).texts;
  for (const item of entries) {
    const name = `${item.package}-${item.version}.crate`;
    fs.copyFileSync(path.join(cache, name), path.join(localCache, name));
  }
  assert.equal(verify(manifest, localCache).components, 4);
  fs.appendFileSync(path.join(localCache, 'webview2-com-0.39.1.crate'), 'corrupt');
  assert.throws(() => verify(manifest, localCache), /^Error: private-package-command-failed$/);
  assert.deepEqual(fs.readdirSync(localCache).sort(), entries.map(item => `${item.package}-${item.version}.crate`).sort());
  assert.equal(fs.existsSync(path.join(root, '__pycache__')), false);
}));

test('selectors supplement binds the official MPL text to the exact published source notice, not a neighbouring repository revision', () => temporary(root => {
  const manifest = path.join(root, 'supplements.json');
  const original = JSON.parse(fs.readFileSync(manifest, 'utf8'));
  const index = original.texts.findIndex(item => item.package === 'selectors');
  assert.notEqual(index, -1);
  assert.equal(original.texts[index].publishedVcs.git.sha1, '572ecba2d1600e7c3d490586692a209faf703baa');
  for (const change of [
    value => { value.source = 'https://raw.githubusercontent.com/servo/stylo/main/LICENSE'; },
    value => { value.sourceNotice.file = 'README.md'; },
    value => { value.sourceNotice.size = 204; },
    value => { value.sourceNotice.sha256 = '0'.repeat(64); },
    value => { value.publishedVcs.path_in_vcs = ''; },
    value => { value.gitBlob = '0'.repeat(40); },
    value => { delete value.sourceNotice; }
  ]) {
    const value = structuredClone(original);
    change(value.texts[index]);
    fs.writeFileSync(manifest, JSON.stringify(value));
    assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  }
  fs.writeFileSync(manifest, JSON.stringify(original));
  fs.appendFileSync(path.join(root, original.texts[index].file), 'changed');
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
}));
