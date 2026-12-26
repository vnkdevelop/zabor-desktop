import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import { parseEnv } from 'node:util';
import { admissionValues, lowSignature, protect, provisionAdmission, signInstallation, updatePublicEnvironment } from '../scripts/hybrid/private-local-authority.mjs';
import { runCmd, sha256 } from '../scripts/hybrid/private-package.mjs';

const order = BigInt('0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551');
const point = Buffer.from('046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5', 'hex');
const values = { ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1: point.toString('hex'),
  ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256: sha256(point), ZABOR_PRIVATE_UPDATE_FEED: 'https://example.invalid/private/' };

test('local admission selects only the existing client authority and refuses invalid or duplicate configuration', () => {
  assert.deepEqual(admissionValues('ZABOR_CLIENT_SECRET=synthetic-authority\nUNRELATED=not-selected'),
    { schemaVersion: 1, channel: 'dev', secret: 'synthetic-authority' });
  assert.deepEqual(admissionValues('ZABOR_CLIENT_SECRET=synthetic-authority\nZABOR_CLIENT_CHANNEL=official'),
    { schemaVersion: 1, channel: 'official', secret: 'synthetic-authority' });
  for (const original of ['', 'ZABOR_CLIENT_SECRET=', 'ZABOR_CLIENT_SECRET="first\nsecond"',
    'ZABOR_CLIENT_SECRET=first\nexport ZABOR_CLIENT_SECRET=second',
    'ZABOR_CLIENT_SECRET=synthetic\nZABOR_CLIENT_CHANNEL=unknown',
    'ZABOR_CLIENT_SECRET=synthetic\nZABOR_CLIENT_CHANNEL=',
    'ZABOR_CLIENT_SECRET=synthetic\nZABOR_CLIENT_CHANNEL=dev\nZABOR_CLIENT_CHANNEL=official',
    'ZABOR_CLIENT_SECRET=' + 'x'.repeat(8193), 'x'.repeat(131073)]) {
    assert.throws(() => admissionValues(original), /^Error: private-authority-input-or-protection-invalid$/);
  }
});

test('private release recipe preserves prototype targets and links the exact private binary sequentially without secrets in diagnostics', () => {
  const cargo = fs.readFileSync('src-tauri/Cargo.toml', 'utf8');
  for (const name of ['zabor-hybrid-prototype', 'zabor-hybrid-private']) {
    assert.ok(cargo.includes(`name = "${name}"\npath = "src/main.rs"`));
  }
  const recipe = fs.readFileSync('scripts/hybrid/private-release-build.mjs', 'utf8');
  assert.ok(recipe.indexOf("'node_modules/vite/bin/vite.js'") < recipe.indexOf("'--bin', 'zabor-hybrid-private'"));
  for (const required of ['--release', '--locked', '--offline', '--no-default-features', 'TAURI_CONFIG', 'verifyMainIdentity', 'private-release-build-source-changed']) {
    assert.ok(recipe.includes(required));
  }
  assert.doesNotMatch(recipe, /process\.(stdout|stderr)\.write\([^\n]*diagnostic\)/);
  assert.doesNotMatch(recipe, /ZABOR_CLIENT_SECRET|parseEnv|fs\.readFileSync\([^\n]*\.env/);
});

test('local authority emits valid canonical low-S signatures and rejects invalid scalars', () => {
  const pair = crypto.generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const raw = Buffer.from('synthetic-installation-domain');
  const signature = lowSignature(crypto.sign('sha256', raw, { key: pair.privateKey, dsaEncoding: 'ieee-p1363' }));
  assert.ok(BigInt('0x' + signature.subarray(32).toString('hex')) <= order / 2n);
  assert.ok(crypto.verify('sha256', raw, { key: pair.publicKey, dsaEncoding: 'ieee-p1363' }, signature));
  const high = Buffer.from(signature);
  const s = BigInt('0x' + signature.subarray(32).toString('hex'));
  Buffer.from((order - s).toString(16).padStart(64, '0'), 'hex').copy(high, 32);
  assert.deepEqual(lowSignature(high), signature);
  for (const invalid of [Buffer.alloc(64), Buffer.alloc(63), new Uint8Array(64)]) assert.throws(() => lowSignature(invalid));
  for (const offset of [0, 32]) {
    const invalid = Buffer.from(signature);
    Buffer.from(order.toString(16), 'hex').copy(invalid, offset);
    assert.throws(() => lowSignature(invalid));
  }
});

test('public env provisioning preserves unrelated bytes and values, line endings and idempotence', () => {
  for (const newline of ['\n', '\r\n']) {
    const original = `UNRELATED="synthetic=value"${newline}MULTILINE="first${newline}second"${newline}# retained${newline}`;
    const updated = updatePublicEnvironment(original, values);
    assert.ok(updated.startsWith(original));
    assert.equal(parseEnv(updated).UNRELATED, parseEnv(original).UNRELATED);
    assert.equal(parseEnv(updated).MULTILINE, parseEnv(original).MULTILINE);
    assert.equal(updatePublicEnvironment(updated, values), updated);
    const empty = `  export ZABOR_PRIVATE_UPDATE_FEED = ''${newline}`;
    assert.equal(parseEnv(updatePublicEnvironment(empty, values)).ZABOR_PRIVATE_UPDATE_FEED, values.ZABOR_PRIVATE_UPDATE_FEED);
  }
  for (const original of ['ZABOR_PRIVATE_UPDATE_FEED=https://other.invalid/private/',
    'ZABOR_PRIVATE_UPDATE_FEED=\n export ZABOR_PRIVATE_UPDATE_FEED=',
    'ZABOR_PRIVATE_UPDATE_FEED="\n"', 'X'.repeat(131073)]) assert.throws(() => updatePublicEnvironment(original, values));
  assert.throws(() => updatePublicEnvironment('', { ...values, ZABOR_PRIVATE_UPDATE_FEED: 'http://example.invalid/' }));
});

test('current-user DPAPI roundtrips binary bytes without plaintext output on rejection', () => {
  const bytes = crypto.randomBytes(138);
  const encrypted = protect('protect', bytes);
  assert.ok(!encrypted.equals(bytes));
  const plaintext = protect('unprotect', encrypted);
  assert.deepEqual(plaintext, bytes);
  plaintext.fill(0);
  bytes.fill(0);
  encrypted[encrypted.length - 1] ^= 1;
  assert.throws(() => protect('unprotect', encrypted), /^Error: private-authority-input-or-protection-invalid$/);
  for (const mode of ['invalid', 'protect']) assert.throws(() => protect(mode, Buffer.alloc(0)));
  assert.throws(() => protect('protect', Buffer.alloc(16385)));
});

test('admission provisioning refuses malformed, tracked and hardlinked sources before touching local authority', () => {
  const root = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-private-admission-input-'));
  try {
    runCmd(['git', 'init', '--quiet'], root);
    fs.writeFileSync(path.join(root, '.gitignore'), '.env\n');
    const source = path.join(root, '.env');
    fs.writeFileSync(source, 'ZABOR_CLIENT_SECRET=\n');
    assert.throws(() => provisionAdmission(source), /^Error: private-authority-input-or-protection-invalid$/);
    fs.writeFileSync(source, 'ZABOR_CLIENT_SECRET=synthetic-authority\n');
    fs.linkSync(source, path.join(root, 'alias'));
    assert.throws(() => provisionAdmission(source), /^Error: private-authority-input-or-protection-invalid$/);
    fs.unlinkSync(path.join(root, 'alias'));
    runCmd(['git', 'add', '--force', '.env'], root);
    assert.throws(() => provisionAdmission(source), /^Error: private-authority-input-or-protection-invalid$/);
  } finally { fs.rmSync(root, { recursive: true }); }
});

test('installation signing refuses noncanonical and hardlinked manifest inputs without writing a signature', () => {
  const root = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-private-signing-input-'));
  try {
    const source = path.join(root, 'invalid-manifest.json');
    const output = path.join(root, 'must-not-exist.sig');
    fs.writeFileSync(source, '{}');
    assert.throws(() => signInstallation(source, output));
    fs.linkSync(source, path.join(root, 'alias'));
    assert.throws(() => signInstallation(source, output), /^Error: private-authority-input-or-protection-invalid$/);
    assert.equal(fs.existsSync(output), false);
  } finally { fs.rmSync(root, { recursive: true }); }
});

test('private authority ACL replaces explicit outsider grants and verifies exactly owner and SYSTEM', () => {
  const root = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-private-authority-acl-'));
  try {
    const sid = /"(S-1-5-[0-9-]+)"$/.exec(runCmd(['whoami.exe', '/user', '/fo', 'csv', '/nh'], root).trim())?.[1];
    assert.ok(sid);
    runCmd(['icacls.exe', root, '/grant', '*S-1-5-32-545:(OI)(CI)R'], root);
    const helper = path.resolve('scripts/hybrid/private-acl.py');
    assert.match(runCmd(['python', helper, root, sid], root), /restricted-owner-and-system-acl-verified/);
    const file = path.join(root, 'synthetic-ciphertext');
    fs.writeFileSync(file, 'not-a-key');
    runCmd(['icacls.exe', file, '/grant', '*S-1-5-32-545:R'], root);
    assert.match(runCmd(['python', helper, file, sid], root), /restricted-owner-and-system-acl-verified/);
    assert.equal(fs.readFileSync(file, 'utf8'), 'not-a-key');
  } finally { fs.rmSync(root, { recursive: true }); }
});
