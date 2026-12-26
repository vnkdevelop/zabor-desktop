import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { runCmd } from '../scripts/hybrid/private-package.mjs';

const repository = path.resolve('.');
const cache = path.join(process.env.LOCALAPPDATA, 'npm-cache/_cacache');
const source = path.join(repository, 'licenses/hybrid');
const checker = path.join(repository, 'scripts/hybrid/private-npm-license-check.py');

function temporary(body) {
  const root = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-private-npm-license-test-'));
  try {
    fs.cpSync(source, root, { recursive: true, errorOnExist: true, force: false });
    return body(root);
  } finally { fs.rmSync(root, { recursive: true, force: true }); }
}

function verify(manifest, npmCache = cache) {
  return JSON.parse(runCmd(['python', '-B', checker, '--manifest', manifest, '--npm-cache', npmCache], repository));
}

function archivePath(root, integrity) {
  const digest = Buffer.from(integrity.slice('sha512-'.length), 'base64').toString('hex');
  return path.join(root, 'content-v2/sha512', digest.slice(0, 2), digest.slice(2, 4), digest.slice(4));
}

test('private npm licence supplement binds both exact locked ONNX archives and guid-typescript provenance without claiming legal or release closure', () => {
  const result = verify(path.join(source, 'npm-supplements.json'));
  assert.equal(result.components, 3);
  assert.equal(result.uniqueTexts, 2);
  assert.match(result.manifestSha256, /^[a-f0-9]{64}$/);
  assert.equal(result.publishedNpmProvenance, 'archive-integrity-and-exact-source-notices-checked');
  assert.equal(result.upstreamRevision, '8f0278c77bf44b0cc83c098c6c722b92a36ac4b5');
  assert.equal(result.sourceTransport, 'public-repository-copy-not-original-endpoint');
  assert.equal(result.legalApproval, false);
  assert.equal(result.releaseClosureComplete, false);
  assert.deepEqual(result.remainingTextGaps, []);
});

test('private npm licence supplement refuses neighbouring versions, native ONNX licences, changed revisions and byte provenance', () => temporary(root => {
  const manifest = path.join(root, 'npm-supplements.json');
  const original = JSON.parse(fs.readFileSync(manifest, 'utf8'));
  for (const change of [
    value => { value.legalApproval = true; },
    value => { value.supplementVersion = true; },
    value => { value.texts.pop(); },
    value => { value.texts[1] = value.texts[0]; },
    value => { value.texts[0].package = 'guid-typescript'; },
    value => { value.texts[0].version = '1.31.1'; },
    value => { value.texts[0].licenseExpression = 'ISC'; },
    value => { value.texts[0].integrity = value.texts[1].integrity; },
    value => { value.texts[0].revision = 'a'.repeat(40); },
    value => { value.texts[0].source = value.texts[0].source.replace(/\/[^/]+\/LICENSE$/, '/main/LICENSE'); },
    value => { value.texts[0].file = '../foreign/LICENSE'; },
    value => { value.texts[0].size = 1074; },
    value => { value.texts[0].sha256 = '0'.repeat(64); },
    value => { value.texts[0].gitBlob = '0'.repeat(40); },
    value => { value.texts[0].sourceNotice.file = 'README.md'; },
    value => { value.texts[0].sourceNotice.upstreamFile = 'js/web/lib/index.ts'; },
    value => { value.texts[0].sourceNotice.size = 10072; },
    value => { value.texts[0].sourceNotice.sha256 = '0'.repeat(64); },
    value => { value.texts[0].sourceNotice.gitBlob = '0'.repeat(40); },
    value => { delete value.texts[0].sourceNotice; },
    value => { value.texts[1].embeddedRevision.value = 'git-commit-id=0000000000'; },
    value => { value.texts[1].embeddedRevision.file = 'dist/ort-wasm.wasm'; },
    value => { delete value.texts[1].embeddedRevision; },
    value => { value.texts[2].unmergedPr30Used = true; },
    value => { value.texts[2].upstreamLicenseFilePresent = true; },
    value => { value.texts[2].licenseExpression = 'MIT'; },
    value => { value.texts[2].packageJson.sha256 = '0'.repeat(64); },
    value => { value.texts[2].sha256 = '0'.repeat(64); },
    value => { value.texts[0].trusted = true; }
  ]) {
    const value = structuredClone(original);
    change(value);
    fs.writeFileSync(manifest, JSON.stringify(value));
    assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  }
  fs.writeFileSync(manifest, JSON.stringify(original));
  fs.appendFileSync(path.join(root, original.texts[0].file), 'different');
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
}));

test('private npm licence checker refuses duplicate JSON, hardlinked files and redirected ancestors without writing evidence', () => temporary(root => {
  const manifest = path.join(root, 'npm-supplements.json');
  const original = fs.readFileSync(manifest);
  for (const changed of [
    original.toString().replace('"legalApproval": false', '"legalApproval": true, "legalApproval": false'),
    original.toString().replace('"file": "lib/env.ts"', '"file": "README.md", "file": "lib/env.ts"')
  ]) {
    fs.writeFileSync(manifest, changed);
    assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  }
  fs.writeFileSync(manifest, original);
  const alias = path.join(root, 'alias.json');
  fs.linkSync(manifest, alias);
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  fs.unlinkSync(alias);
  const text = path.join(root, JSON.parse(original).texts[0].file);
  const textAlias = path.join(root, 'alias.txt');
  fs.linkSync(text, textAlias);
  assert.throws(() => verify(manifest), /^Error: private-package-command-failed$/);
  fs.unlinkSync(textAlias);
  const redirected = path.join(root, 'redirected');
  fs.symlinkSync(source, redirected, 'junction');
  assert.throws(() => verify(path.join(redirected, 'npm-supplements.json')), /^Error: private-package-command-failed$/);
  assert.equal(fs.existsSync(path.join(root, 'release-manifest.json')), false);
  assert.equal(fs.existsSync(path.join(root, 'private-package-report.json')), false);
}));

test('private npm licence checker authenticates cache bytes, rejects cache aliases and creates no expanded archive or pycache', () => temporary(root => {
  const localCache = path.join(root, 'cache');
  const manifest = path.join(root, 'npm-supplements.json');
  const entries = JSON.parse(fs.readFileSync(manifest, 'utf8')).texts;
  for (const item of entries) {
    const target = archivePath(localCache, item.integrity);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.copyFileSync(archivePath(cache, item.integrity), target);
  }
  assert.equal(verify(manifest, localCache).components, 3);
  const first = archivePath(localCache, entries[0].integrity);
  const alias = path.join(root, 'archive-alias');
  fs.linkSync(first, alias);
  assert.throws(() => verify(manifest, localCache), /^Error: private-package-command-failed$/);
  fs.unlinkSync(alias);
  const redirected = path.join(root, 'redirected-cache');
  fs.symlinkSync(localCache, redirected, 'junction');
  assert.throws(() => verify(manifest, redirected), /^Error: private-package-command-failed$/);
  for (const item of entries) {
    const target = archivePath(localCache, item.integrity);
    fs.appendFileSync(target, 'corrupt');
    assert.throws(() => verify(manifest, localCache), /^Error: private-package-command-failed$/);
    fs.copyFileSync(archivePath(cache, item.integrity), target);
  }
  fs.unlinkSync(first);
  assert.throws(() => verify(manifest, localCache), /^Error: private-package-command-failed$/);
  assert.equal(fs.existsSync(path.join(root, 'package')), false);
  assert.equal(fs.existsSync(path.join(root, '__pycache__')), false);
  assert.equal(fs.existsSync(path.join(repository, 'scripts/hybrid/__pycache__')), false);
}));

test('private npm licence checker reads the actual lock and rejects changed versions, integrity and duplicate lock keys', () => temporary(root => {
  const manifest = path.join(root, 'npm-supplements.json');
  const lockPath = path.join(root, 'package-lock.json');
  const original = JSON.parse(fs.readFileSync(path.join(repository, 'package-lock.json'), 'utf8'));
  const runner = 'import importlib.util,json,sys; from pathlib import Path; s=importlib.util.spec_from_file_location("checker",sys.argv[1]); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.ROOT=Path(sys.argv[2]); print(json.dumps(m.verify(Path(sys.argv[3]),Path(sys.argv[4]))))';
  const runnerPath = path.join(root, 'runner.py');
  fs.writeFileSync(runnerPath, runner);
  const invoke = () => JSON.parse(runCmd(['python', '-B', runnerPath, checker, root, manifest, cache], repository));
  fs.writeFileSync(lockPath, JSON.stringify(original));
  assert.equal(invoke().components, 3);
  for (const name of ['onnxruntime-common', 'onnxruntime-web', 'guid-typescript']) {
    for (const field of ['version', 'integrity']) {
      const value = structuredClone(original);
      value.packages[`node_modules/${name}`][field] = field === 'version' ? '1.27.1' : value.packages[name === 'guid-typescript' ? 'node_modules/onnxruntime-web' : 'node_modules/guid-typescript'].integrity;
      fs.writeFileSync(lockPath, JSON.stringify(value));
      assert.throws(invoke, /^Error: private-package-command-failed$/);
    }
  }
  fs.writeFileSync(lockPath, JSON.stringify(original).replace('"packages":{', '"packages":{},"packages":{'));
  assert.throws(invoke, /^Error: private-package-command-failed$/);
}));

test('private npm archive reader rejects duplicate, empty, oversized and linked entries and duplicate archive metadata keys', () => temporary(root => {
  const runner = [
    'import importlib.util,io,sys,tarfile',
    's=importlib.util.spec_from_file_location("checker",sys.argv[1])',
    'm=importlib.util.module_from_spec(s)',
    's.loader.exec_module(m)',
    'for kind in ("valid","duplicate","empty","oversized","symlink","hardlink"):',
    '    buffer=io.BytesIO()',
    '    with tarfile.open(fileobj=buffer,mode="w:gz") as archive:',
    '        for index in range(2 if kind=="duplicate" else 1):',
    '            member=tarfile.TarInfo("package/package.json")',
    '            raw=b"{}" if kind!="empty" else b""',
    '            if kind=="oversized": raw=b"x"*9',
    '            member.size=len(raw)',
    '            if kind in ("symlink","hardlink"):',
    '                member.type=tarfile.SYMTYPE if kind=="symlink" else tarfile.LNKTYPE',
    '                member.linkname="other.json"',
    '                member.size=0',
    '            archive.addfile(member,io.BytesIO(raw))',
    '    with tarfile.open(fileobj=io.BytesIO(buffer.getvalue()),mode="r:gz") as archive:',
    '        try: result=m.entry(archive,"package.json",8)',
    '        except ValueError: assert kind!="valid"',
    '        else: assert kind=="valid" and result==b"{}"',
    'try: m.load_json(b\'{"name":"different","name":"onnxruntime-web"}\')',
    'except ValueError: pass',
    'else: raise AssertionError("duplicate metadata accepted")',
    'print("archive-reader-checked")'
  ].join('\n');
  const runnerPath = path.join(root, 'runner.py');
  fs.writeFileSync(runnerPath, runner);
  assert.equal(runCmd(['python', '-B', runnerPath, checker], repository).trim(), 'archive-reader-checked');
}));
