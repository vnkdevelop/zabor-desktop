import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import test from 'node:test';
import { loadProvisioning, validateProvisioning } from '../scripts/hybrid/private-provisioning.mjs';

function environment() {
  const publicKey = Buffer.from('046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5', 'hex');
  return {
    ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1: publicKey.toString('hex'),
    ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256: crypto.createHash('sha256').update(publicKey).digest('hex'),
    ZABOR_PRIVATE_UPDATE_FEED: 'https://example.invalid/private/'
  };
}

test('private provisioning requires an existing complete public trust and never generates keys or exposes credentials', () => {
  assert.equal(validateProvisioning({}, false), null);
  assert.throws(() => validateProvisioning({}), /complete-existing-trust-and-feed-required/);
  assert.throws(() => validateProvisioning({ ZABOR_PRIVATE_UPDATE_FEED: environment().ZABOR_PRIVATE_UPDATE_FEED }, false), /complete-existing-trust-and-feed-required/);
  const configured = environment();
  const result = validateProvisioning({ ...configured, ZABOR_CLIENT_SECRET: 'fixture-secret-not-for-output' });
  assert.deepEqual(Object.keys(result), ['publicKeySec1', 'publicKeySha256', 'feed']);
  assert.equal(Object.isFrozen(result), true);
  for (const change of [
    value => { value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256 = '0'.repeat(64); },
    value => { value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256 = 'a'.repeat(64); },
    value => {
      value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1 = '04' + '0'.repeat(128);
      value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256 = crypto.createHash('sha256').update(Buffer.from(value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1, 'hex')).digest('hex');
    },
    value => { value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1 = '02' + value.ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1.slice(2, 66); }
  ]) { const value = { ...configured }; change(value); assert.throws(() => validateProvisioning(value), /^Error: private-provisioning-[a-z-]+$/); }
});

test('private feed rejects credentials, local authority, arbitrary paths and empty query or fragment delimiters', () => {
  for (const feed of ['http://example.invalid/private/', 'https://localhost./private/', 'https://127.0.0.1/private/',
    'https://[::1]/private/', 'https://[::ffff:127.0.0.1]/private/', 'https://[::ffff:0.0.0.0]/private/',
    'https://user:fixture-password@example.invalid/private/', 'https://example.invalid/private/?',
    'https://example.invalid/private/#', 'https://example.invalid/private', ' https://example.invalid/private/']) {
    assert.throws(() => validateProvisioning({ ...environment(), ZABOR_PRIVATE_UPDATE_FEED: feed }), /^Error: private-provisioning-https-feed-invalid$/);
  }
});

test('private provisioning loads only public variables from untracked env and respects explicit environment authority', () => {
  const root = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-private-provisioning-'));
  try {
    const configured = environment();
    fs.writeFileSync(path.join(root, '.env'), Object.entries({ ...configured, ZABOR_CLIENT_SECRET: 'fixture-secret-not-for-output' }).map(([name, value]) => `${name}=${value}`).join('\n'));
    assert.equal(loadProvisioning(root, {}).feed, configured.ZABOR_PRIVATE_UPDATE_FEED);
    assert.equal(loadProvisioning(root, { ZABOR_PRIVATE_UPDATE_FEED: 'https://other.invalid/private/' }).feed, 'https://other.invalid/private/');
    assert.throws(() => loadProvisioning(root, { ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256: 'a'.repeat(64) }), /public-pin-mismatch/);
    assert.doesNotMatch(JSON.stringify(loadProvisioning(root, {})), /fixture-secret-not-for-output/);
  } finally { fs.rmSync(root, { recursive: true }); }
});

test('build and packager share frozen public provisioning while private admission versions come from the original bridge', () => {
  const read = name => fs.readFileSync(new URL('../' + name, import.meta.url), 'utf8');
  assert.match(read('src-tauri/build.rs'), /private-provisioning\.mjs/);
  assert.match(read('src-tauri/build.rs'), /rerun-if-changed=\.\.\/\.env/);
  assert.match(read('src-tauri/src/private_admission.rs'), /include_str!\(concat!\(env!\("OUT_DIR"\)/);
  assert.match(read('scripts/hybrid/private-package.mjs'), /loadProvisioning\(noReparseChain\(input\.repository\)\)/);
  assert.match(read('src-tauri/src/main.rs'), /let version = bridge\.admission_version\(\)\.to_owned\(\)/);
  const bridge = read('src-tauri/src/account_bridge.rs');
  const start = bridge.indexOf('pub fn production(');
  const factory = bridge.slice(start, bridge.indexOf('fn new(', start));
  assert.match(factory, /configuration\.version\(\)/);
  assert.match(factory, /with_private_admission\(&version\)/);
  assert.doesNotMatch(read('scripts/hybrid/private-provisioning.mjs'), /generateKeyPair|generateKeys|createPrivateKey|console\.log/);
});
