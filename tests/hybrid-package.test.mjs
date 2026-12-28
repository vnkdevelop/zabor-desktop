import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  policy,
  toolchain,
  sha256,
  relativeName,
  inventoryRecords,
  noReparseChain,
  scanFiles,
  verifyToolchain,
  verifyProductionFrontend
} from '../scripts/hybrid/hybrid-package.mjs';
import { inspectPe } from '../scripts/hybrid/hybrid-pe.mjs';

function withTemp(callback) {
  const base = path.join(process.env.LOCALAPPDATA ?? os.tmpdir(), 'Temp');
  fs.mkdirSync(base, { recursive: true });
  const root = fs.mkdtempSync(path.join(base, 'hybrid-package-test-'));
  try {
    return callback(root);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

function pe({ dll = false, imports = [], pdb = null, signed = false, managed = false, machine = 0x8664 } = {}) {
  const bytes = Buffer.alloc(4096);
  bytes.writeUInt16LE(0x5a4d, 0);
  bytes.writeUInt32LE(128, 60);
  bytes.writeUInt32LE(0x4550, 128);
  bytes.writeUInt16LE(machine, 132);
  bytes.writeUInt16LE(1, 134);
  bytes.writeUInt16LE(240, 148);
  bytes.writeUInt16LE(2 | (dll ? 0x2000 : 0), 150);
  const optional = 152;
  bytes.writeUInt16LE(0x20b, optional);
  bytes.writeUInt32LE(16, optional + 108);
  const section = optional + 240;
  bytes.writeUInt32LE(3584, section + 8);
  bytes.writeUInt32LE(4096, section + 12);
  bytes.writeUInt32LE(3584, section + 16);
  bytes.writeUInt32LE(512, section + 20);
  if (imports.length) {
    bytes.writeUInt32LE(4096, optional + 120);
    bytes.writeUInt32LE((imports.length + 1) * 20, optional + 124);
    imports.forEach((name, index) => {
      bytes.writeUInt32LE(4096 + 256 + index * 128, 512 + index * 20 + 12);
      bytes.write(name, 768 + index * 128, 'ascii');
    });
  }
  if (pdb) {
    bytes.writeUInt32LE(4096 + 1024, optional + 160);
    bytes.writeUInt32LE(28, optional + 164);
    bytes.writeUInt32LE(2, 1536 + 12);
    bytes.writeUInt32LE(24 + Buffer.byteLength(pdb) + 1, 1536 + 16);
    bytes.writeUInt32LE(1792, 1536 + 24);
    bytes.write('RSDS', 1792, 'ascii');
    bytes.write(pdb, 1792 + 24, 'utf8');
  }
  if (signed) {
    bytes.writeUInt32LE(3584, optional + 144);
    bytes.writeUInt32LE(64, optional + 148);
  }
  if (managed) {
    bytes.writeUInt32LE(4096, optional + 224);
    bytes.writeUInt32LE(72, optional + 228);
  }
  return bytes;
}

function manifestPe(entries, options = {}) {
  const groups = new Map();
  for (const { id, language, data } of entries) {
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push({ language, data });
  }
  let size = 40 + groups.size * 8;
  for (const languages of groups.values()) size += 16 + languages.length * 24;
  let dataOffset = size;
  for (const { data } of entries) size += Math.ceil(data.length / 4) * 4;
  const base = 4096;
  const rva = 7680;
  const bytes = Buffer.concat([pe(options), Buffer.alloc(size)]);
  bytes.writeUInt32LE(bytes.length - 512, 400);
  bytes.writeUInt32LE(bytes.length - 512, 408);
  bytes.writeUInt32LE(rva, 280);
  bytes.writeUInt32LE(size, 284);
  bytes.writeUInt16LE(1, base + 14);
  bytes.writeUInt32LE(24, base + 16);
  bytes.writeUInt32LE(0x80000018, base + 20);
  bytes.writeUInt16LE(groups.size, base + 38);
  let directory = 40 + groups.size * 8;
  let index = 0;
  for (const [id, languages] of groups) {
    bytes.writeUInt32LE(id, base + 40 + index * 8);
    bytes.writeUInt32LE(0x80000000 + directory, base + 44 + index * 8);
    bytes.writeUInt16LE(languages.length, base + directory + 14);
    let leaf = directory + 16 + languages.length * 8;
    languages.forEach(({ language, data }, idx) => {
      bytes.writeUInt32LE(language, base + directory + 16 + idx * 8);
      bytes.writeUInt32LE(leaf, base + directory + 20 + idx * 8);
      bytes.writeUInt32LE(rva + dataOffset, base + leaf);
      bytes.writeUInt32LE(data.length, base + leaf + 4);
      data.copy(bytes, base + dataOffset);
      dataOffset += Math.ceil(data.length / 4) * 4;
      leaf += 16;
    });
    directory = leaf;
    index++;
  }
  return bytes;
}

test('hybrid policy contains all fields required by standard build and legal staging without private keys', () => {
  assert.equal(policy.schemaVersion, 1);
  assert.equal(policy.target, 'x86_64-pc-windows-msvc');
  assert.deepEqual(policy.features, ['hybrid-standard']);
  assert.ok(Array.isArray(policy.requiredNotices) && policy.requiredNotices.includes('legal/LICENSE'));
  assert.ok(Array.isArray(policy.sourceScopes) && policy.sourceScopes.includes('src-tauri'));
  assert.ok(Array.isArray(policy.systemDlls) && policy.systemDlls.includes('kernel32.dll'));
  assert.equal('identifier' in policy, false);
  assert.equal('executable' in policy, false);
  assert.equal('nativeProfileRelative' in policy, false);
});

test('relativeName rejects traversal, reserved Windows device names, injection and env files', () => {
  for (const name of ['', '../a', 'a/../b', 'a\\b', '/a', 'CON', 'aux.txt', 'a.', 'a ', '.env', '.env.local', 'a:b', 'a$b', 'a"b', 'a*b']) {
    assert.throws(() => relativeName(name), /hybrid-package-invalid-relative-name/);
  }
  assert.equal(relativeName('assets/index-abc123.js'), 'assets/index-abc123.js');
});

test('inventoryRecords rejects case collisions, zero sizes and extra fields', () => {
  const digest = 'a'.repeat(64);
  assert.throws(() => inventoryRecords([{ path: 'App.exe', size: 1, sha256: digest }, { path: 'app.exe', size: 1, sha256: digest }]), /inventory-collision/);
  assert.throws(() => inventoryRecords([{ path: 'app.exe', size: 0, sha256: digest }]), /file-record-invalid/);
  assert.throws(() => inventoryRecords([{ path: 'app.exe', size: 1, sha256: digest, extra: true }]), /file-record-invalid/);
});

test('scanFiles hashes files deterministically and rejects network paths', () => {
  withTemp(root => {
    const file = path.join(root, 'sample.txt');
    fs.writeFileSync(file, 'hello');
    const records = scanFiles(root);
    assert.deepEqual(records, [{ path: 'sample.txt', size: 5, sha256: sha256(Buffer.from('hello')) }]);
    assert.throws(() => noReparseChain('\\\\server\\share\\file'), /local-path-required/);
  });
});

test('verifyProductionFrontend rejects fixtures, duplicate modules and unexpected files', () => {
  withTemp(root => {
    const assets = path.join(root, 'assets');
    fs.mkdirSync(assets, { recursive: true });
    fs.writeFileSync(path.join(root, 'index.html'), '<!doctype html><script src="./assets/index.js"></script>');
    const script = path.join(assets, 'index.js');
    fs.writeFileSync(script, 'const a="native-chat-already-installed";const b="native-chat-unavailable";');
    assert.equal(verifyProductionFrontend(root).length, 2);
    for (const marker of ['prototype-owner', 'prototype-friend', 'data-hybrid-prototype', 'receiver-fixture']) {
      fs.writeFileSync(script, marker);
      assert.throws(() => verifyProductionFrontend(root), /production-frontend-fixture-rejected/);
    }
    fs.writeFileSync(script, 'const a="native-chat-already-installed";const b="native-chat-unavailable";');
    fs.writeFileSync(path.join(assets, 'index.js.map'), '{}');
    assert.throws(() => verifyProductionFrontend(root), /production-frontend-file-rejected/);
    fs.unlinkSync(path.join(assets, 'index.js.map'));
    fs.writeFileSync(script, 'const a="native-chat-already-installed";');
    assert.throws(() => verifyProductionFrontend(root), /production-frontend-duplicate-module/);
  });
});

test('PE inspection enforces x64 native payload, dependency imports and debug provenance', () => {
  const release = inspectPe(pe({ imports: ['KERNEL32.dll'], pdb: 'C:\\sealed\\release\\zabor-hybrid.pdb' }));
  assert.equal(release.architecture, 'x64');
  assert.deepEqual(release.imports, ['kernel32.dll']);
  assert.equal(release.signed, false);
  for (const options of [{ machine: 0x14c }, { managed: true }, { pdb: 'C:\\target\\debug\\client.pdb' }, { pdb: 'C:\\target\\release\\zabor-hybrid-prototype.pdb' }]) {
    assert.throws(() => inspectPe(pe(options)), /hybrid-pe-/);
  }
  assert.equal(inspectPe(pe({ dll: true, signed: true })).dll, true);
  assert.equal(inspectPe(pe({ signed: true })).signed, true);
  assert.throws(() => inspectPe(Buffer.alloc(24)), /hybrid-pe-out-of-bounds/);
  const nonAscii = pe({ imports: ['kernel32.dll'] });
  nonAscii[768] = 0xeb;
  assert.throws(() => inspectPe(nonAscii), /hybrid-pe-invalid-import-name/);
});

test('PE dependency closure includes delayed imports and export forwarders without executing passive bytes', () => {
  const bytes = pe({ dll: true });
  bytes.writeUInt32LE(4096, 152 + 112 + 13 * 8);
  bytes.writeUInt32LE(64, 152 + 116 + 13 * 8);
  bytes.writeUInt32LE(1, 512);
  bytes.writeUInt32LE(4096 + 128, 516);
  bytes.write('delayed.dll\0', 640);
  bytes.writeUInt32LE(4096 + 256, 152 + 112);
  bytes.writeUInt32LE(256, 152 + 116);
  bytes.writeUInt32LE(1, 768 + 20);
  bytes.writeUInt32LE(4096 + 512, 768 + 28);
  bytes.writeUInt32LE(4096 + 320, 1024);
  bytes.write('forwarded.#17\0', 832);
  assert.deepEqual(inspectPe(bytes).imports, ['delayed.dll', 'forwarded.dll']);
  for (const forwarder of ['../foreign.Run', 'forwarded.', 'forwarded.bad/path']) {
    const changed = Buffer.from(bytes);
    changed.fill(0, 832, 900);
    changed.write(forwarder, 832);
    assert.throws(() => inspectPe(changed), /hybrid-pe-export-forwarder-invalid/);
  }
  const changed = Buffer.from(bytes);
  changed.writeUInt32LE(0, 512);
  assert.throws(() => inspectPe(changed), /hybrid-pe-delay-va-unsupported/);
});

test('PE manifest resource parser rejects malformed trees, aliasing, numeric overflow and manifest data outside the resource directory', () => {
  const original = manifestPe([{ id: 1, language: 1033, data: Buffer.from('passive-manifest') }]);
  for (const [offset, value] of [[280, 0], [284, 15], [284, 0xffffffff], [4108, 513 << 16], [4112, 0x10018], [4116, 24], [4116, 0x80000000],
    [4140, 0x80000018], [4140, 0x80000031], [4160, 0x10009], [4164, 0x80000000], [4168, 7680], [4168, 7679],
    [4168, 7704], [4172, 0], [4172, 65537], [4176, 65001], [4180, 1], [284, 100]]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt32LE(value, offset);
    assert.throws(() => inspectPe(bytes), /hybrid-pe-/, `offset=${offset},value=${value}`);
  }
  for (const offset of [4132, 4156]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt16LE(1, offset);
    assert.throws(() => inspectPe(bytes), /hybrid-pe-resource-directory-invalid/);
  }
  for (const offset of [4134, 4158]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt16LE(0, offset);
    assert.throws(() => inspectPe(bytes), /hybrid-pe-resource-directory-invalid/);
  }
  const duplicateType = Buffer.from(original);
  duplicateType.writeUInt16LE(2, 4110);
  duplicateType.writeUInt32LE(24, 4120);
  duplicateType.writeUInt32LE(0x80000018, 4124);
  assert.throws(() => inspectPe(duplicateType), /hybrid-pe-resource-directory-invalid/);
  for (const languages of [[1033, 1033], [1033, 0]]) {
    const bytes = manifestPe(languages.map(language => ({ id: 1, language, data: Buffer.from('passive') })));
    assert.throws(() => inspectPe(bytes), /hybrid-pe-resource-directory-invalid/);
  }
  const sharedLeaf = manifestPe([0, 1033].map(language => ({ id: 1, language, data: Buffer.from('passive') })));
  sharedLeaf.writeUInt32LE(80, 4172);
  assert.throws(() => inspectPe(sharedLeaf), /hybrid-pe-resource-directory-invalid/);
  const overlap = pe();
  overlap.writeUInt16LE(2, 134);
  overlap.writeUInt32LE(512, 440);
  overlap.writeUInt32LE(4096, 444);
  overlap.writeUInt32LE(512, 448);
  overlap.writeUInt32LE(512, 452);
  assert.throws(() => inspectPe(overlap), /hybrid-pe-ambiguous-section/);
});

test('PE manifest extraction enforces count, per-file bytes and aggregate byte budgets without executing synthetic images', () => {
  const entries = count => Array.from({ length: count }, (_, index) => ({ id: index + 1, language: 1033, data: Buffer.from('x') }));
  assert.equal(inspectPe(manifestPe(entries(32))).manifests.length, 32);
  assert.throws(() => inspectPe(manifestPe(entries(33))), /hybrid-pe-manifest-invalid/);
  const maximum = entries(16).map(entry => ({ ...entry, data: Buffer.alloc(65536, 120) }));
  assert.equal(inspectPe(manifestPe(maximum)).manifests.length, 16);
  assert.throws(() => inspectPe(manifestPe([...maximum, { id: 17, language: 1033, data: Buffer.alloc(65536, 120) }])), /hybrid-pe-manifest-invalid/);
});

test('verifyToolchain pins NSIS', () => {
  assert.equal(toolchain.reportedVersion, 'v3.04');
  const verified = verifyToolchain();
  assert.equal(verified.version, 'v3.04');
});
