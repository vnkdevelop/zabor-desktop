import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { policy, sha256, relativeName, inventoryRecords, scanFiles, generatePayloadInclude, validateManifest, verifyBuildCommands, verifyRuntime, verifyLocalBetaRuntime, verifyPayload, verifyEmbeddedManifests, verifyPrivateFrontend, verifyMainIdentity, compileSyntheticFixture, verifyToolchain, runCmd, authenticatePreviousRelease, authenticateInstallation } from '../scripts/hybrid/private-package.mjs';
import { inspectPe } from '../scripts/hybrid/private-pe.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const record = (name, text = name) => ({ path: name, size: Buffer.byteLength(text), sha256: sha256(Buffer.from(text)) });

test('private build recipe permits the retained package only with the exact private release target and unchanged command guards', () => {
  const command = 'cargo.exe build --manifest-path rust/Cargo.toml -p zabor-hybrid-prototype --bin zabor-hybrid-private --release --target x86_64-pc-windows-msvc --no-default-features --features account-bridge,neural-dsp --locked --offline';
  for (const recipe of [[command], ['cmd.exe /c ' + command], [command.replace('cargo.exe', '"C:\\Program Files\\Rust\\cargo.exe"')],
    ['node node_modules/vite/bin/vite.js build --config vite.hybrid.config.ts --mode hybrid-private', command]]) {
    assert.equal(verifyBuildCommands(recipe), recipe);
  }
  for (const invalid of [[], [1], [null], [command.replace('--bin zabor-hybrid-private', '--bin zabor-hybrid-prototype')],
    [command.replace('--bin zabor-hybrid-private', '--all-targets')], [command.replace('--release ', '')],
    [command.replace('--locked ', '')], [command.replace('--offline', '')], [command.replace('--no-default-features ', '')],
    [command.replace('account-bridge,neural-dsp', 'account-bridge,neural-dsp,receiver-probe')],
    [command.replace('x86_64-pc-windows-msvc', 'i686-pc-windows-msvc')], [command + ' --bin zabor-hybrid-prototype'],
    ['echo ' + command], [command.replace('cargo.exe', 'cargo-fixture.exe')], [command.replace('cargo.exe', 'C:/prototype/cargo.exe')],
    [command.replace('cargo.exe', 'C:/bad&path/cargo.exe')], [command + ' && publish'], [command + ' > fixture'],
    ['node scripts/prototype.mjs', command], ['cargo.exe --help'], [command.replace('-p zabor-hybrid-prototype', '-p zabor-hybrid-prototype-alias')],
    ['cmd.exe /c'], ['cmd.exe /c', command], [command.replace('-p zabor-hybrid-prototype', '-p foreign')],
    [command.replace('-p zabor-hybrid-prototype ', '')], [command.replace('-p zabor-hybrid-prototype ', '').replace('cargo.exe', 'echo')],
    [command.replace('-p zabor-hybrid-prototype ', '').replace('--bin zabor-hybrid-private', '--bin foreign')]]) {
    assert.throws(() => verifyBuildCommands(invalid), /private-package-release-build-recipe-required/);
  }
});

test('private PE identity accepts the exact Tauri private FileVersion but never arbitrary numeric suffixes', () => {
  const version = '3.7.2-private.1';
  const inspected = { architecture: 'x64', subsystem: 2, dll: false, signed: false,
    version: { fileType: 1, strings: { ProductName: policy.product, ProductVersion: version, FileVersion: version } } };
  assert.equal(verifyMainIdentity(inspected, version), inspected.version);
  for (const fileVersion of ['3.7.2', '3.7.2.0']) {
    assert.doesNotThrow(() => verifyMainIdentity({ ...inspected,
      version: { ...inspected.version, strings: { ...inspected.version.strings, FileVersion: fileVersion } } }, version));
  }
  for (const fileVersion of ['3.7.2.other', '3.7.2.99', '3.7.2-private.2', '3.8.0-rust']) {
    assert.throws(() => verifyMainIdentity({ ...inspected,
      version: { ...inspected.version, strings: { ...inspected.version.strings, FileVersion: fileVersion } } }, version),
      /private-main-pe-version-identity-required/);
  }
});

function temporary(body) {
  const base = path.join(process.env.LOCALAPPDATA, 'Temp');
  const root = fs.mkdtempSync(path.join(base, 'hybrid-private-package-test-'));
  fs.writeFileSync(path.join(root, 'SYNTHETIC-NOT-A-CLIENT.fixture'), 'passive-test-only');
  try { return body(root); }
  finally { fs.rmSync(root, { recursive: true, force: true }); }
}

function manifest() {
  return {
    schemaVersion: 1, channel: policy.channel, identifier: policy.identifier, version: '3.7.2-private.1', fixture: false,
    source: { commit: 'a'.repeat(40), statusSha256: 'b'.repeat(64), files: [record('src-tauri/src/main.rs')] },
    build: {
      profile: 'release', target: policy.target, locked: true, offline: true, defaultFeatures: false, features: [...policy.features],
      configuration: 'src-tauri/tauri.private.conf.json', frontend: 'dist/hybrid-private', cargoLockSha256: 'c'.repeat(64), npmLockSha256: 'd'.repeat(64),
      recipe: record('build-recipe.json'), dependencyTree: record('dependency-tree.txt'), dependencies: record('dependencies.json')
    },
    payload: [record(policy.executable)], evidence: { runtime: record('runtime.json'), frontendFiles: [record('index.html')] }
  };
}

function authenticatedPrevious(entries, acceptanceChange = () => {}) {
  const value = manifest(); value.payload = entries;
  const { publicKey, privateKey } = crypto.generateKeyPairSync('ec', { namedCurve: 'prime256v1' });
  const jwk = publicKey.export({ format: 'jwk' });
  const sec1 = Buffer.concat([Buffer.from([4]), Buffer.from(jwk.x, 'base64url'), Buffer.from(jwk.y, 'base64url')]);
  const acceptanceValue = { schemaVersion: 1, kind: 'hybrid-private-installation-acceptance', fixture: false,
    releaseManifestSha256: sha256(Buffer.from(JSON.stringify(value))), installerSha256: 'c'.repeat(64), uninstallerSha256: 'd'.repeat(64),
    checks: ['install', 'reinstall', 'uninstall', 'stable-preservation', 'private-data-preservation'] };
  acceptanceChange(acceptanceValue);
  const acceptance = Buffer.from(JSON.stringify(acceptanceValue));
  const raw = Buffer.from(JSON.stringify({ manifestVersion: 1, channel: policy.channel, identifier: policy.identifier,
    profileNamespace: 'zabor-desktop-hybrid-private', version: value.version, platform: 'win32', architecture: 'x64', fixture: false,
    commit: value.source.commit, sequence: 1, issuedAt: 100, expiresAt: 200, dataSchema: 1, minimumDataSchema: 1, maximumDataSchema: 1,
    releaseManifestSha256: sha256(Buffer.from(JSON.stringify(value))), installationAcceptanceSha256: sha256(acceptance),
    installer: { name: `ZABOR-Hybrid-Private-${value.version}-x64-unsigned.exe`, size: 1, sha256: 'c'.repeat(64), unsigned: true } }));
  const order = BigInt('0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551');
  const sign = (domain, bytes) => {
    const signature = crypto.sign('sha256', Buffer.concat([Buffer.from(domain), bytes]), { key: privateKey, dsaEncoding: 'ieee-p1363' });
    const s = BigInt('0x' + signature.subarray(32).toString('hex'));
    if (s > order / 2n) Buffer.from((order - s).toString(16).padStart(64, '0'), 'hex').copy(signature, 32);
    return signature;
  };
  const signature = sign('ZABOR-HYBRID-PRIVATE-UPDATE-V1\0', raw);
  const installationSignature = sign('ZABOR-HYBRID-PRIVATE-INSTALL-V1\0', Buffer.from(JSON.stringify(value)));
  return { raw, signature, installationSignature, publicKey: sec1, pinnedSha256: sha256(sec1), manifest: value, installationAcceptance: acceptance };
}

test('previous payload is authenticated by independent low-S signature and exact evidence, not caller boolean or old seal', () => {
  const input = authenticatedPrevious([record(policy.executable)]);
  const previous = authenticatePreviousRelease(input);
  const generated = generatePayloadInclude([record(policy.executable, 'next')], 'C:\\passive\\payload', 'e'.repeat(64), false, previous);
  assert.ok(generated.include.includes(input.manifest.payload[0].sha256));
  assert.match(generated.include, /Call RetainPreviousInstallation/);
  assert.throws(() => generatePayloadInclude(input.manifest.payload, 'C:\\passive', 'e'.repeat(64), false, { ...previous }), /previous-authentication-required/);
  assert.throws(() => authenticatePreviousRelease({ ...input, pinnedSha256: '0'.repeat(64) }), /previous-independent-pin-required/);
  assert.throws(() => authenticatePreviousRelease({ ...input, raw: Buffer.concat([input.raw, Buffer.from(' ')]) }), /previous-signature-invalid/);
  assert.throws(() => authenticatePreviousRelease({ ...input, installationAcceptance: Buffer.from('{}') }), /previous-installation-evidence-required/);
  assert.throws(() => generatePayloadInclude([record('foreign.exe')], 'C:\\passive', 'e'.repeat(64), false, previous), /upgrade-inventory-layout-change-rejected/);
  const admission = authenticateInstallation({ ...input, raw: Buffer.from(JSON.stringify(input.manifest)), signature: input.installationSignature });
  const installation = generatePayloadInclude(input.manifest.payload, 'C:\\passive', previous.seal, false, previous, admission);
  assert.match(installation.include, /\.private-admission\.json/);
  assert.match(installation.include, /\.private-admission\.sig/);
  assert.throws(() => authenticateInstallation({ ...input, raw: Buffer.from(JSON.stringify(input.manifest)) }), /installation-signature-invalid/);
  assert.throws(() => generatePayloadInclude(input.manifest.payload, 'C:\\passive', previous.seal, false, null, { ...admission }), /installation-authentication-required/);
});

test('previous installation evidence uses the native typed checks contract and rejects signed malformed reports', () => {
  for (const change of [
    value => { value.checks.push(1); },
    value => { value.checks.push(null); },
    value => { value.checks = ['install', 'reinstall', 'uninstall', 'stable-preservation']; },
    value => { value.uninstallerSha256 = '0'.repeat(64); },
    value => { value.fixture = true; }
  ]) assert.throws(() => authenticatePreviousRelease(authenticatedPrevious([record(policy.executable)], change)), /previous-installation-evidence-rejected/);
});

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

const commonControls = Buffer.from(' <assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">  <dependency>  <dependentAssembly>  <assemblyIdentity  type="win32"  name="Microsoft.Windows.Common-Controls"  version="6.0.0.0"  processorArchitecture="*"  publicKeyToken="6595b64144ccf1df"  language="*"  />  </dependentAssembly>  </dependency>  </assembly> ');
const asInvoker = Buffer.from('<?xml version=\'1.0\' encoding=\'UTF-8\' standalone=\'yes\'?>\r\n<assembly xmlns=\'urn:schemas-microsoft-com:asm.v1\' manifestVersion=\'1.0\'>\r\n  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">\r\n    <security>\r\n      <requestedPrivileges>\r\n        <requestedExecutionLevel level=\'asInvoker\' uiAccess=\'false\' />\r\n      </requestedPrivileges>\r\n    </security>\r\n  </trustInfo>\r\n</assembly>\r\n');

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
    languages.forEach(({ language, data }, index) => {
      bytes.writeUInt32LE(language, base + directory + 16 + index * 8);
      bytes.writeUInt32LE(leaf, base + directory + 20 + index * 8);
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

test('private identity is disjoint, fixed per-user and never public or native-beta', () => {
  assert.equal(policy.identifier, 'com.zabor.hybrid-private');
  assert.equal(policy.installRelative, 'Programs/ZABOR Hybrid Private');
  assert.equal(policy.nativeProfileRelative, 'zabor-desktop-hybrid-private/native-profile');
  assert.equal(policy.webviewRelative, 'zabor-desktop-hybrid-private/webview');
  const config = JSON.parse(fs.readFileSync(path.join(repository, 'src-tauri/tauri.private.conf.json')));
  assert.equal(config.productName, policy.product);
  assert.equal(config.identifier, policy.identifier);
  assert.equal(config.build.frontendDist, '../dist/hybrid-private');
  assert.equal(config.bundle.active, false);
  assert.equal(config.bundle.createUpdaterArtifacts, false);
});

test('Windows relative paths reject traversal, device names, aliases, injection and secrets', () => {
  for (const name of ['../stable', '/stable', 'a//b', 'a\\b', 'a/.', 'a/..', 'a/file.', 'a/file ', 'CON', 'aux.txt', 'com1.dll', 'x:y', 'x$y', 'a"b', 'x%y', 'x&y', '.env', 'legal/.env.local', 'x\ny']) {
    assert.throws(() => relativeName(name), /private-package-invalid-relative-name/);
  }
  assert.equal(relativeName('legal/tauri/LICENSE-MIT'), 'legal/tauri/LICENSE-MIT');
});

test('inventory rejects case collisions, zero bytes and extra fields', () => {
  assert.throws(() => inventoryRecords([record('A.dll'), record('a.dll')]), /inventory-collision/);
  assert.throws(() => inventoryRecords([{ ...record('a'), size: 0 }]), /file-record-invalid/);
  assert.throws(() => inventoryRecords([{ ...record('a'), accepted: true }]), /file-record-invalid/);
});

test('passive inventory hashes bytes and rejects unexpected files and hard links', () => temporary(root => {
  const payload = path.join(root, 'payload');
  fs.mkdirSync(payload);
  fs.writeFileSync(path.join(payload, 'owned.txt'), 'owned');
  assert.deepEqual(scanFiles(payload), [record('owned.txt', 'owned')]);
  fs.linkSync(path.join(payload, 'owned.txt'), path.join(payload, 'alias.txt'));
  assert.throws(() => scanFiles(payload), /nonregular-or-hardlinked-file/);
}));

test('junction or symbolic payload and ancestor targets are rejected without following them', () => temporary(root => {
  const payload = path.join(root, 'payload');
  const outside = path.join(root, 'outside');
  fs.mkdirSync(payload);
  fs.mkdirSync(outside);
  fs.writeFileSync(path.join(outside, 'preserved'), 'untouched');
  fs.symlinkSync(outside, path.join(payload, 'redirect'), 'junction');
  assert.throws(() => scanFiles(payload), /reparse-payload-rejected/);
  assert.throws(() => scanFiles(path.join(payload, 'redirect')), /reparse-path-rejected/);
  assert.equal(fs.readFileSync(path.join(outside, 'preserved'), 'utf8'), 'untouched');
}));

test('production manifest rejects fixture, debug, loose or wrong feature/version builds', () => {
  validateManifest(manifest());
  const cases = [
    value => { value.fixture = true; },
    value => { value.build.profile = 'debug'; },
    value => { value.version = '3.7.2-beta.rust.2'; },
    value => { value.version = '03.7.2-private.1'; },
    value => { value.version = '3.07.2-private.1'; },
    value => { value.version = '3.7.02-private.1'; },
    value => { value.version = '3.7.2-private.01'; },
    value => { value.version = '3.7.2-private.65536'; },
    value => { value.build.locked = false; },
    value => { value.build.offline = false; },
    value => { value.build.defaultFeatures = true; },
    value => { value.build.features.push('device-probe'); },
    value => { value.build.frontend = 'dist/hybrid-prototype'; },
    value => { value.accepted = true; }
  ];
  for (const change of cases) { const value = manifest(); change(value); assert.throws(() => validateManifest(value), /private-package-/); }
});

test('runtime prerequisite requires every exact producer report, not a ready or accepted boolean', () => temporary(root => {
  const value = manifest();
  const report = {
    schemaVersion: 1, kind: 'hybrid-private-release-runtime', fixture: false,
    artifactSha256: value.payload[0].sha256, sourceSealSha256: sha256(Buffer.from(JSON.stringify(value.source))), failed: [], pending: [],
    checks: policy.requiredRuntimeChecks.map(name => {
      const text = `SYNTHETIC POLICY DATA ONLY ${name}`;
      const item = record(`${name}.json`, text);
      fs.writeFileSync(path.join(root, item.path), text);
      return { name, status: 'passed', report: item };
    })
  };
  assert.equal(verifyRuntime(report, value, root).boundary, 'producer-reports-hash-verified-not-independently-executed');
  for (const change of [
    next => { next.pending.push('isolated-windows'); },
    next => { next.failed.push('webview-close-os32-regression'); },
    next => { next.checks.pop(); },
    next => { next.checks[0].status = 'pending'; },
    next => { next.fixture = true; },
    next => { next.accepted = true; },
    next => { next.artifactSha256 = 'e'.repeat(64); },
    next => { next.checks[0].report.sha256 = 'f'.repeat(64); }
  ]) { const next = structuredClone(report); change(next); assert.throws(() => verifyRuntime(next, value, root), /private-package-/); }
}));

test('local beta has a separate hash-bound testing approval and never satisfies full release runtime acceptance', () => temporary(root => {
  const value = manifest();
  const approval = { schemaVersion: 1, kind: 'hybrid-private-user-testing-approval', scope: 'local-private-beta-testing-only',
    twoComputerAcceptance: 'user-after-installer', testAccountOperations: true, publication: 'forbidden' };
  const raw = JSON.stringify(approval);
  const approvalRecord = record('testing-approval.json', raw);
  fs.writeFileSync(path.join(root, approvalRecord.path), raw);
  const report = { schemaVersion: 1, kind: 'hybrid-private-local-beta-runtime', fixture: false,
    artifactSha256: value.payload[0].sha256, sourceSealSha256: sha256(Buffer.from(JSON.stringify(value.source))), failed: [],
    pending: ['remote-control-current-p2p-ack'], testingApproval: { scope: approval.scope,
      twoComputerAcceptance: approval.twoComputerAcceptance, report: approvalRecord },
    checks: policy.requiredRuntimeChecks.map(name => {
      const evidence = { schemaVersion: 1, fixture: false, name, artifactSha256: value.payload[0].sha256,
        sourceSealSha256: sha256(Buffer.from(JSON.stringify(value.source))),
        status: name === 'remote-control-current-p2p-ack' ? 'deferred-to-beta-testing' : 'passed',
        reason: 'Synthetic policy test, not executed client evidence' };
      const text = JSON.stringify(evidence);
      const item = record(`${name}.json`, text);
      fs.writeFileSync(path.join(root, item.path), text);
      return { name, status: evidence.status, report: item };
    }) };
  const result = verifyLocalBetaRuntime(report, value, root);
  assert.equal(result.fullReleaseAccepted, false);
  assert.equal(result.passed, 16);
  assert.deepEqual(result.pending, ['remote-control-current-p2p-ack']);
  assert.throws(() => verifyRuntime(report, value, root), /private-package-/);
  for (const change of [
    next => { next.testingApproval.scope = 'production'; },
    next => { next.testingApproval.report.sha256 = '0'.repeat(64); },
    next => { next.failed.push('voice-device-dsp'); },
    next => { next.pending = []; },
    next => { next.checks[0].status = 'deferred-to-beta-testing'; },
    next => { next.checks.pop(); },
    next => { next.artifactSha256 = 'e'.repeat(64); },
    next => { next.checks[0].report.sha256 = 'f'.repeat(64); }
  ]) { const next = structuredClone(report); change(next); assert.throws(() => verifyLocalBetaRuntime(next, value, root), /private-package-/); }
}));

test('private frontend closure rejects sample routes, probe pixels, source maps and extra files before packaging', () => temporary(root => {
  const frontend = path.join(root, 'frontend'); fs.mkdirSync(frontend); fs.mkdirSync(path.join(frontend, 'assets'));
  fs.writeFileSync(path.join(frontend, 'index.html'), '<script type="module" src="./assets/index-owned.js"></script>');
  const script = path.join(frontend, 'assets/index-owned.js');
  fs.writeFileSync(script, 'private-native-route-required');
  assert.equal(verifyPrivateFrontend(frontend).length, 2);
  for (const marker of ['prototype-owner', 'prototype-video-0', 'data-native-probe-owner', 'data-hybrid-prototype', 'receiver-fixture', 'invalid-hybrid-prototype-route']) {
    fs.writeFileSync(script, marker); assert.throws(() => verifyPrivateFrontend(frontend), /private-frontend-fixture-rejected/);
  }
  fs.writeFileSync(script, 'private-native-route-required');
  fs.writeFileSync(path.join(frontend, 'assets/index-owned.js.map'), '{}');
  assert.throws(() => verifyPrivateFrontend(frontend), /private-frontend-file-rejected/);
}));

test('PE inspection enforces x64 native payload, dependency imports and debug provenance', () => {
  const release = inspectPe(pe({ imports: ['KERNEL32.dll'], pdb: 'C:\\sealed\\release\\zabor-hybrid-private.pdb' }));
  assert.equal(release.architecture, 'x64');
  assert.deepEqual(release.imports, ['kernel32.dll']);
  assert.equal(release.signed, false);
  for (const options of [{ machine: 0x14c }, { managed: true }, { pdb: 'C:\\target\\debug\\client.pdb' }, { pdb: 'C:\\target\\release\\zabor-hybrid-prototype.pdb' }]) assert.throws(() => inspectPe(pe(options)), /private-pe-/);
  assert.equal(inspectPe(pe({ dll: true, signed: true })).dll, true);
  assert.equal(inspectPe(pe({ signed: true })).signed, true);
  assert.throws(() => inspectPe(Buffer.alloc(24)), /private-pe-out-of-bounds/);
  const nonAscii = pe({ imports: ['kernel32.dll'] });
  nonAscii[768] = 0xeb;
  assert.throws(() => inspectPe(nonAscii), /private-pe-invalid-import-name/);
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
    assert.throws(() => inspectPe(changed), /private-pe-export-forwarder-invalid/);
  }
  const changed = Buffer.from(bytes);
  changed.writeUInt32LE(0, 512);
  assert.throws(() => inspectPe(changed), /private-pe-delay-va-unsupported/);
});

test('embedded manifest policy requires exact bytes per filename, resource ID and language rather than XML semantics or a signed payload name', () => {
  const main = { id: 1, language: 1033, data: commonControls };
  const library = { id: 2, language: 1033, data: asInvoker };
  const inspected = inspectPe(manifestPe([main]));
  assert.deepEqual(inspected.manifests, policy.embeddedManifests[policy.executable]);
  verifyEmbeddedManifests(policy.executable, inspected);
  for (const name of ['onnxruntime.dll', 'onnxruntime_providers_shared.dll']) {
    const image = inspectPe(manifestPe([library], { dll: true }));
    assert.deepEqual(image.manifests, policy.embeddedManifests[name]);
    verifyEmbeddedManifests(name, image);
    assert.throws(() => verifyEmbeddedManifests(name, inspected), /pe-embedded-manifest-policy-rejected/);
  }
  for (const name of Object.keys(policy.embeddedManifests).filter(name => name !== 'WebView2Loader.dll')) {
    assert.throws(() => verifyEmbeddedManifests(name, inspectPe(pe())), /pe-embedded-manifest-policy-rejected/);
  }
  for (const name of ['WebView2Loader.dll', 'additional.dll']) {
    verifyEmbeddedManifests(name, inspectPe(pe({ dll: true })));
    assert.throws(() => verifyEmbeddedManifests(name, inspectPe(manifestPe([library], { dll: true }))), /pe-embedded-manifest-policy-rejected/);
  }
  for (const entries of [[{ ...main, id: 2 }], [{ ...main, language: 0 }], [{ ...main, data: Buffer.concat([commonControls, Buffer.from(' ')]) }],
    [{ ...main, data: Buffer.from(commonControls.toString().replace('6.0.0.0', '7.0.0.0')) }], [main, library]]) {
    assert.throws(() => verifyEmbeddedManifests(policy.executable, inspectPe(manifestPe(entries))), /pe-embedded-manifest-policy-rejected/);
  }
});

test('PE manifest resource parser rejects malformed trees, aliasing, numeric overflow and manifest data outside the resource directory', () => {
  const original = manifestPe([{ id: 1, language: 1033, data: Buffer.from('passive-manifest') }]);
  for (const [offset, value] of [[280, 0], [284, 15], [284, 0xffffffff], [4108, 513 << 16], [4112, 0x10018], [4116, 24], [4116, 0x80000000],
    [4140, 0x80000018], [4140, 0x80000031], [4160, 0x10009], [4164, 0x80000000], [4168, 7680], [4168, 7679],
    [4168, 7704], [4172, 0], [4172, 65537], [4176, 65001], [4180, 1], [284, 100]]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt32LE(value, offset);
    assert.throws(() => inspectPe(bytes), /private-pe-/, `offset=${offset},value=${value}`);
  }
  for (const offset of [4132, 4156]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt16LE(1, offset);
    assert.throws(() => inspectPe(bytes), /private-pe-resource-directory-invalid/);
  }
  for (const offset of [4134, 4158]) {
    const bytes = Buffer.from(original);
    bytes.writeUInt16LE(0, offset);
    assert.throws(() => inspectPe(bytes), /private-pe-resource-directory-invalid/);
  }
  const duplicateType = Buffer.from(original);
  duplicateType.writeUInt16LE(2, 4110);
  duplicateType.writeUInt32LE(24, 4120);
  duplicateType.writeUInt32LE(0x80000018, 4124);
  assert.throws(() => inspectPe(duplicateType), /private-pe-resource-directory-invalid/);
  for (const languages of [[1033, 1033], [1033, 0]]) {
    const bytes = manifestPe(languages.map(language => ({ id: 1, language, data: Buffer.from('passive') })));
    assert.throws(() => inspectPe(bytes), /private-pe-resource-directory-invalid/);
  }
  const sharedLeaf = manifestPe([0, 1033].map(language => ({ id: 1, language, data: Buffer.from('passive') })));
  sharedLeaf.writeUInt32LE(80, 4172);
  assert.throws(() => inspectPe(sharedLeaf), /private-pe-resource-directory-invalid/);
  const overlap = pe();
  overlap.writeUInt16LE(2, 134);
  overlap.writeUInt32LE(512, 440);
  overlap.writeUInt32LE(4096, 444);
  overlap.writeUInt32LE(512, 448);
  overlap.writeUInt32LE(512, 452);
  assert.throws(() => inspectPe(overlap), /private-pe-ambiguous-section/);
});

test('PE manifest extraction enforces count, per-file bytes and aggregate byte budgets without executing synthetic images', () => {
  const entries = count => Array.from({ length: count }, (_, index) => ({ id: index + 1, language: 1033, data: Buffer.from('x') }));
  assert.equal(inspectPe(manifestPe(entries(32))).manifests.length, 32);
  assert.throws(() => inspectPe(manifestPe(entries(33))), /private-pe-manifest-invalid/);
  const maximum = entries(16).map(entry => ({ ...entry, data: Buffer.alloc(65536, 120) }));
  assert.equal(inspectPe(manifestPe(maximum)).manifests.length, 16);
  assert.throws(() => inspectPe(manifestPe([...maximum, { id: 17, language: 1033, data: Buffer.alloc(65536, 120) }])), /private-pe-manifest-invalid/);
});

test('legal and ONNX payload pins are mandatory even when a file is named like the dependency', () => temporary(root => {
  const payload = path.join(root, 'payload');
  fs.mkdirSync(payload);
  for (const name of [...policy.requiredPayload, ...policy.requiredNotices, ...Object.keys(policy.requiredLegal)]) {
    fs.mkdirSync(path.dirname(path.join(payload, name)), { recursive: true });
    fs.writeFileSync(path.join(payload, name), 'SYNTHETIC-NOT-A-CLIENT');
  }
  assert.throws(() => verifyPayload(payload, scanFiles(payload)), /native-dependency-pin-mismatch/);
}));

test('NSIS source has fixed namespace, handle-based deletion, current-user, pinned setup and explicit finish launch', () => {
  const installer = fs.readFileSync(path.join(repository, 'scripts/hybrid/private-installer.nsi'), 'utf8');
  assert.match(installer, /RequestExecutionLevel user/);
  assert.match(installer, /SetShellVarContext current/);
  assert.match(installer, /SetRegView 64/);
  assert.match(installer, /SetFileInformationByHandle/);
  assert.match(installer, /GetFileInformationByHandleEx/);
  assert.match(installer, /CreateMutexW.*ZABOR\.Hybrid\.Private\.InstallLease/);
  assert.match(installer, /EdgeUpdate\\Clients\\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5\}/);
  assert.match(installer, /SYNTHETIC-NOT-A-CLIENT.*passive NSIS compile proof/);
  assert.doesNotMatch(installer, /taskkill|nsProcess|ExecShell|RMDir\s+\/r|Delete\s+"|installer\.nsh|DeleteAppData|keep-app-data|force-run/i);
  const launches = installer.split('\n').filter(line => /\bExec\b/.test(line));
  assert.deepEqual(launches.map(line => line.trim()), ['Exec \'$\\"$INSTDIR\\zabor-hybrid-private.exe$\\"\'']);
  assert.match(installer, /MUI_FINISHPAGE_RUN_FUNCTION PrivateLaunch/);
  const launch = installer.slice(installer.indexOf('Function PrivateLaunch'), installer.indexOf('Function .onGUIEnd'));
  assert.match(launch, /Call CloseGuards/);
  assert.match(launch, /StrCmp \$SetupReady 1 0 launch_done/);
  assert.match(installer, /Icon "\$\{PRIVATE_ICON\}"/);
  assert.match(installer, /UninstallIcon "\$\{PRIVATE_ICON\}"/);
  assert.match(installer, /StrCmpS \$Digest "\$\{PRIVATE_EXECUTABLE_SHA256\}" 0 setup_failed/);
  const execution = installer.split('\n').filter(line => /\bExecWait\b/.test(line));
  assert.equal(execution.length, 2);
  for (const line of execution) assert.match(line, /ExecWait '\$\\"\$INSTDIR\\zabor-hybrid-private\.exe\$\\" --private-(setup|check-admission)' \$Result/);
  const section = installer.slice(installer.indexOf('Section "Private local client"'), installer.indexOf('new_install:', installer.indexOf('Section "Private local client"')));
  assert.match(section, /!if \$\{PRIVATE_UPGRADE\} == 0[\s\S]*SetErrorLevel 0[\s\S]*Goto install_done[\s\S]*!endif[\s\S]*PrivateRetainPrevious/);
  const machineRegistry = installer.split('\n').filter(line => line.includes('HKLM'));
  assert.ok(machineRegistry.length > 0);
  for (const line of machineRegistry) assert.match(line, /^\s*ReadRegStr\s+/);
  const generated = generatePayloadInclude([record(policy.executable), record('legal/LICENSE')], 'C:\\synthetic\\payload', 'a'.repeat(64), true);
  assert.match(generated.owner, /SYNTHETIC-NOT-A-CLIENT/);
  assert.match(generated.include, /StrCmpS \$1 "zabor-hybrid-private\.exe"/);
  assert.match(generated.include, /Call \$\{PREFIX\}OpenOwnedFile/);
  assert.doesNotMatch(generated.include, /RMDir|Delete\s/);
});

test('cached NSIS pins and version verify through cmd without downloads', () => {
  const verified = verifyToolchain();
  assert.equal(verified.version, 'v3.04');
  assert.equal(verified.files['Bin/makensis.exe'], 'e277b7378931b74392015f5ad6b1d744dcd8a347baa4480350a75ebeab8d8e3d');
  assert.throws(() => runCmd(['node', 'bad&command'], repository), /unsafe-command-argument/);
  assert.throws(() => runCmd(['node', 'bad%command'], repository), /unsafe-command-argument/);
});

test('real pinned NSIS compiles a permanently disabled dummy fixture and removes it without install or execution', () => temporary(root => {
  const payload = path.join(root, 'payload');
  fs.mkdirSync(payload);
  fs.mkdirSync(path.join(payload, 'legal'));
  fs.writeFileSync(path.join(payload, policy.executable), pe());
  fs.writeFileSync(path.join(payload, 'WebView2Loader.dll'), pe({ dll: true }));
  fs.writeFileSync(path.join(payload, 'legal', 'LICENSE'), 'SYNTHETIC-NOT-A-CLIENT');
  try {
    const result = compileSyntheticFixture(scanFiles(payload), payload);
    assert.equal(result.synthetic, true);
    assert.equal(result.installed, false);
    assert.equal(result.executed, false);
    assert.equal(result.retained, false);
    assert.ok(result.size > 1024);
    assert.match(result.sha256, /^[a-f0-9]{64}$/);
    const input = authenticatedPrevious(scanFiles(payload));
    const previous = authenticatePreviousRelease(input);
    const admission = authenticateInstallation({ ...input, raw: Buffer.from(JSON.stringify(input.manifest)), signature: input.installationSignature });
    const upgrade = compileSyntheticFixture(scanFiles(payload), payload, undefined, previous, admission);
    assert.equal(upgrade.executed, false);
    assert.equal(upgrade.retained, false);
    console.log(`passive synthetic NSIS: ${result.size} bytes ${result.sha256}; not installed/executed/retained`);
  } catch (error) {
    if (error.diagnostic) console.error(error.diagnostic);
    throw error;
  }
}));
