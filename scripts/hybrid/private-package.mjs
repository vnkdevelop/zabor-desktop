import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { inspectPe } from './private-pe.mjs';
import { loadProvisioning } from './private-provisioning.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
export const policy = JSON.parse(fs.readFileSync(path.join(here, 'private-policy.json'), 'utf8'));
export const toolchain = JSON.parse(fs.readFileSync(path.join(here, 'private-toolchain.json'), 'utf8'));
const reserved = /^(con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i;
const digestPattern = /^[a-f0-9]{64}$/;
export const sha256 = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const fail = reason => { throw new Error(`private-package-${reason}`); };
const requireValue = (condition, reason) => { if (!condition) fail(reason); };
const authenticatedPrevious = new WeakSet();
const authenticatedInstallation = new WeakSet();

export function relativeName(value) {
  requireValue(typeof value === 'string' && value.length > 0 && value.length <= 220, 'invalid-relative-name');
  requireValue(!/[\\\x00-\x1f\x7f:$"<>|?*%&!^]/.test(value), 'invalid-relative-name');
  requireValue(value.split('/').every(part => part && part !== '.' && part !== '..' && !/[. ]$/.test(part) && !reserved.test(part)), 'invalid-relative-name');
  requireValue(!value.startsWith('/') && !value.split('/').some(part => /^\.env(?:\.|$)/i.test(part)), 'invalid-relative-name');
  return value;
}

function exactKeys(value, names, reason) {
  requireValue(value && typeof value === 'object' && !Array.isArray(value), reason);
  requireValue(Object.keys(value).sort().join('\0') === [...names].sort().join('\0'), reason);
}

function fileRecord(value) {
  exactKeys(value, ['path', 'size', 'sha256'], 'file-record-invalid');
  relativeName(value.path);
  requireValue(Number.isSafeInteger(value.size) && value.size > 0 && value.size <= 1_073_741_824 && digestPattern.test(value.sha256), 'file-record-invalid');
  return value;
}

export function inventoryRecords(values) {
  requireValue(Array.isArray(values) && values.length > 0 && values.length <= 50_000, 'inventory-invalid');
  const seen = new Set();
  for (const value of values) {
    fileRecord(value);
    const key = value.path.toLowerCase();
    requireValue(!seen.has(key), 'inventory-collision');
    seen.add(key);
  }
  return values;
}

export function noReparseChain(value, allowMissing = false) {
  const absolute = path.resolve(value);
  requireValue(!absolute.startsWith('\\\\') && !/["\x00-\x1f]/.test(absolute), 'local-path-required');
  let current = absolute;
  while (true) {
    try {
      const stat = fs.lstatSync(current);
      requireValue(!stat.isSymbolicLink(), 'reparse-path-rejected');
      if (current !== absolute) requireValue(stat.isDirectory(), 'ancestor-not-directory');
    } catch (error) {
      if (error.code !== 'ENOENT' || !allowMissing) throw error;
    }
    const parent = path.dirname(current);
    if (parent === current) break;
    current = parent;
  }
  return absolute;
}

export function scanFiles(root) {
  root = noReparseChain(root);
  requireValue(fs.lstatSync(root).isDirectory(), 'inventory-root-not-directory');
  const records = [];
  function walk(directory) {
    for (const name of fs.readdirSync(directory).sort()) {
      const full = path.join(directory, name);
      const relative = relativeName(path.relative(root, full).split(path.sep).join('/'));
      const stat = fs.lstatSync(full);
      requireValue(!stat.isSymbolicLink(), 'reparse-payload-rejected');
      if (stat.isDirectory()) {
        requireValue(fs.readdirSync(full).length > 0, 'unexpected-empty-directory');
        walk(full);
      } else {
        requireValue(stat.isFile() && stat.nlink === 1, 'nonregular-or-hardlinked-file');
        const bytes = fs.readFileSync(full);
        records.push({ path: relative, size: bytes.length, sha256: sha256(bytes) });
      }
    }
  }
  walk(root);
  return inventoryRecords(records);
}

function sameInventory(actual, expected, reason) {
  const canonical = entries => JSON.stringify([...entries].sort((a, b) => a.path.localeCompare(b.path)));
  requireValue(canonical(actual) === canonical(expected), reason);
}

function readRecord(root, record) {
  fileRecord(record);
  const full = noReparseChain(path.join(root, record.path));
  const stat = fs.lstatSync(full);
  requireValue(stat.isFile() && stat.nlink === 1 && stat.size === record.size, 'evidence-file-size');
  const bytes = fs.readFileSync(full);
  requireValue(sha256(bytes) === record.sha256, 'evidence-file-hash');
  return bytes;
}

export function runCmd(arguments_, cwd, environment = process.env) {
  requireValue(process.platform === 'win32', 'windows-cmd-required');
  requireValue(arguments_.every(value => typeof value === 'string' && !/["&|<>^%!\r\n]/.test(value)), 'unsafe-command-argument');
  const command = arguments_.map(value => `"${value}"`).join(' ');
  const result = spawnSync('cmd.exe', ['/d', '/s', '/c', `"${command}"`], { cwd, env: environment, windowsHide: true, windowsVerbatimArguments: true, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
  if (result.error || result.status !== 0) {
    const error = new Error('private-package-command-failed');
    error.diagnostic = `${result.stdout || ''}${result.stderr || ''}`;
    throw error;
  }
  return result.stdout;
}

export function defaultNsisRoot() {
  requireValue(process.env.LOCALAPPDATA, 'localappdata-required');
  return path.join(process.env.LOCALAPPDATA, 'electron-builder', 'Cache', 'nsis', 'nsis-3.0.4.1');
}

export function verifyToolchain(root = defaultNsisRoot()) {
  root = noReparseChain(root);
  for (const [name, expected] of Object.entries(toolchain.files)) {
    const full = noReparseChain(path.join(root, name));
    const stat = fs.lstatSync(full);
    requireValue(stat.isFile() && stat.nlink === 1 && sha256(fs.readFileSync(full)) === expected, 'nsis-pin-mismatch');
  }
  const compiler = path.join(root, toolchain.compiler);
  requireValue(runCmd([compiler, '/VERSION'], here).trim() === toolchain.reportedVersion, 'nsis-version-mismatch');
  return { root, compiler, version: toolchain.reportedVersion, files: toolchain.files };
}

export function validateManifest(manifest) {
  exactKeys(manifest, ['schemaVersion', 'channel', 'identifier', 'version', 'fixture', 'source', 'build', 'payload', 'evidence'], 'manifest-fields');
  requireValue(manifest.schemaVersion === 1 && manifest.channel === policy.channel && manifest.identifier === policy.identifier && manifest.fixture === false, 'production-private-identity-required');
  requireValue(typeof manifest.version === 'string' && /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)-private\.[1-9]\d*$/.test(manifest.version) && manifest.version.split(/[.-]/).filter(value => /^\d+$/.test(value)).every(value => Number(value) <= 65535), 'private-version-required');
  exactKeys(manifest.source, ['commit', 'statusSha256', 'files'], 'source-fields');
  requireValue(/^[a-f0-9]{40}$/.test(manifest.source.commit) && digestPattern.test(manifest.source.statusSha256), 'source-seal-invalid');
  inventoryRecords(manifest.source.files);
  exactKeys(manifest.build, ['profile', 'target', 'locked', 'offline', 'defaultFeatures', 'features', 'configuration', 'frontend', 'cargoLockSha256', 'npmLockSha256', 'recipe', 'dependencyTree', 'dependencies'], 'build-fields');
  const build = manifest.build;
  requireValue(build.profile === 'release' && build.target === policy.target && build.locked === true && build.offline === true && build.defaultFeatures === false, 'release-locked-offline-required');
  requireValue(Array.isArray(build.features) && [...build.features].sort().join('\0') === [...policy.features].sort().join('\0'), 'release-features-required');
  requireValue(build.configuration === 'src-tauri/tauri.private.conf.json' && build.frontend === 'dist/hybrid-private' && digestPattern.test(build.cargoLockSha256) && digestPattern.test(build.npmLockSha256), 'private-build-configuration-required');
  [build.recipe, build.dependencyTree, build.dependencies].forEach(fileRecord);
  inventoryRecords(manifest.payload);
  requireValue(!manifest.payload.some(value => policy.rejectedArtifacts.includes(value.sha256)), 'historical-prototype-artifact-rejected');
  exactKeys(manifest.evidence, ['runtime', 'frontendFiles'], 'evidence-fields');
  fileRecord(manifest.evidence.runtime);
  inventoryRecords(manifest.evidence.frontendFiles);
  return manifest;
}

export function verifyEmbeddedManifests(name, inspected) {
  const expected = policy.embeddedManifests[name] ?? [];
  requireValue(Array.isArray(inspected.manifests) && inspected.manifests.length === expected.length
    && expected.every((profile, index) => {
      const actual = inspected.manifests[index];
      return actual.id === profile.id && actual.language === profile.language && actual.size === profile.size && actual.sha256 === profile.sha256;
    }), 'pe-embedded-manifest-policy-rejected');
}

export function verifyPayload(root, entries) {
  entries = inventoryRecords(entries);
  sameInventory(scanFiles(root), entries, 'payload-inventory-mismatch');
  const map = new Map(entries.map(value => [value.path, value]));
  requireValue(entries.length <= 2048, 'payload-too-many-files');
  for (const value of entries) {
    const name = path.posix.basename(value.path);
    requireValue(!policy.forbiddenNames.some(forbidden => forbidden.toLowerCase() === name.toLowerCase()) && !/prototype|fixture|probe|\.pdb$|\.lib$|\.map$|update|baseline|acceptance|health|latest\.json|\.sig$|\.env/i.test(name), 'forbidden-payload');
    requireValue(value.path.startsWith('legal/') || policy.requiredPayload.includes(value.path) || /^[A-Za-z0-9_.-]+\.dll$/.test(value.path), 'unexpected-payload-location');
  }
  for (const name of [...policy.requiredPayload, ...policy.requiredNotices]) requireValue(map.has(name), 'required-payload-missing');
  for (const [name, hash] of Object.entries({ ...policy.pinnedPayload, ...policy.requiredLegal })) requireValue(map.get(name)?.sha256 === hash, 'native-dependency-pin-mismatch');
  const peFiles = new Map();
  const system = new Set([...policy.systemDlls, ...(policy.systemRuntimeDlls ?? [])]);
  for (const entry of entries.filter(value => /\.(exe|dll)$/i.test(value.path))) {
    requireValue(!system.has(entry.path.toLowerCase()) && !/^(api|ext)-ms-win-[a-z0-9-]+\.dll$/i.test(entry.path), 'payload-system-dll-shadow-rejected');
    const inspected = inspectPe(readRecord(root, entry));
    requireValue(inspected.dll === entry.path.endsWith('.dll'), 'pe-file-kind-mismatch');
    verifyEmbeddedManifests(entry.path, inspected);
    if (entry.path === policy.executable) requireValue(!inspected.signed, 'private-main-must-be-unsigned');
    peFiles.set(entry.path.toLowerCase(), inspected);
  }
  for (const inspected of peFiles.values()) {
    for (const imported of inspected.imports) requireValue(peFiles.has(imported) || system.has(imported) || /^api-ms-win-[a-z0-9-]+\.dll$/.test(imported) || /^ext-ms-win-[a-z0-9-]+\.dll$/.test(imported), 'pe-dependency-closure-missing');
  }
  return { inventory: entries, peFiles: Object.fromEntries(peFiles) };
}

function verifySource(repository, source) {
  repository = noReparseChain(repository);
  const commit = runCmd(['git', 'rev-parse', 'HEAD'], repository).trim();
  const status = runCmd(['git', 'status', '--porcelain=v1', '-z', '--untracked-files=all'], repository);
  requireValue(commit === source.commit && sha256(Buffer.from(status)) === source.statusSha256, 'source-status-not-frozen');
  const names = runCmd(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...policy.sourceScopes], repository).split('\0').filter(name => name && fs.existsSync(path.join(repository, name)));
  requireValue(names.length > 0, 'source-closure-empty');
  const actual = [...new Set(names)].map(name => {
    relativeName(name);
    const full = noReparseChain(path.join(repository, name));
    const stat = fs.lstatSync(full);
    requireValue(stat.isFile() && stat.nlink === 1, 'source-closure-nonregular');
    if (stat.size === 0) return null;
    const bytes = fs.readFileSync(full);
    return { path: name, size: bytes.length, sha256: sha256(bytes) };
  }).filter(Boolean);
  sameInventory(actual, source.files, 'source-byte-closure-mismatch');
  return { commit, statusSha256: source.statusSha256, sealSha256: sha256(Buffer.from(JSON.stringify(source))) };
}

export function verifyDependencies(manifest, evidenceRoot, payload, repository) {
  const build = manifest.build;
  const cargoLock = fs.readFileSync(path.join(repository, 'rust/Cargo.lock'), 'utf8');
  const npmBytes = fs.readFileSync(path.join(repository, 'package-lock.json'));
  requireValue(sha256(Buffer.from(cargoLock)) === build.cargoLockSha256 && sha256(npmBytes) === build.npmLockSha256, 'dependency-lock-mismatch');
  const tree = readRecord(evidenceRoot, build.dependencyTree).toString('utf8');
  requireValue(!/slint|gpui|zabor-native-ui|electron/i.test(tree), 'forbidden-normal-build-dependency');
  const expectedRust = new Set();
  for (const line of tree.trim().split(/\r?\n/)) {
    const match = /^([a-zA-Z0-9_-]+) v([0-9][^ ]*)(?: \([^\r\n]*\))?(?: \(\*\))?$/.exec(line);
    requireValue(match, 'dependency-tree-unrecognized-line');
    expectedRust.add(`${match[1]}@${match[2]}`);
  }
  requireValue(expectedRust.has('tauri@2.12.5') && expectedRust.has('tauri-build@2.7.4') && [...expectedRust].some(value => value.startsWith('wry@')), 'hybrid-tauri-closure-required');
  const lockedRust = new Set([...cargoLock.matchAll(/\[\[package\]\]\r?\nname = "([^"]+)"\r?\nversion = "([^"]+)"/g)].map(match => `${match[1]}@${match[2]}`));
  requireValue([...expectedRust].every(value => lockedRust.has(value)), 'rust-dependency-not-locked');
  const inventory = JSON.parse(readRecord(evidenceRoot, build.dependencies));
  exactKeys(inventory, ['schemaVersion', 'rust', 'javascript', 'native'], 'dependency-inventory-fields');
  requireValue(inventory.schemaVersion === 1, 'dependency-inventory-version');
  const legal = new Map(payload.filter(value => value.path.startsWith('legal/')).map(value => [value.path, value]));
  function validate(entries) {
    requireValue(Array.isArray(entries) && entries.length > 0, 'dependency-license-inventory-empty');
    const ids = new Set();
    for (const item of entries) {
      exactKeys(item, ['name', 'version', 'license', 'licenseFiles'], 'dependency-license-fields');
      requireValue(typeof item.name === 'string' && /^[a-zA-Z0-9@/_.-]+$/.test(item.name) && typeof item.version === 'string' && /^[a-zA-Z0-9_.+-]+$/.test(item.version) && typeof item.license === 'string' && item.license.trim().length > 0 && !/unknown|missing|unlicensed/i.test(item.license), 'dependency-license-invalid');
      const id = `${item.name}@${item.version}`;
      requireValue(!ids.has(id), 'dependency-license-duplicate');
      ids.add(id);
      inventoryRecords(item.licenseFiles);
      for (const record of item.licenseFiles) requireValue(JSON.stringify(legal.get(record.path)) === JSON.stringify(record), 'dependency-license-file-not-shipped');
    }
    return ids;
  }
  const actualRust = validate(inventory.rust);
  requireValue([...expectedRust].sort().join('\0') === [...actualRust].sort().join('\0'), 'rust-license-closure-mismatch');
  const npm = JSON.parse(npmBytes);
  requireValue(npm.lockfileVersion >= 2 && npm.packages, 'npm-lockfile-closure-required');
  const expectedJs = new Set();
  for (const [name, item] of Object.entries(npm.packages)) {
    if (!name || item.dev === true || item.link === true) continue;
    requireValue(item.version && (item.integrity || item.resolved?.startsWith('file:')), 'javascript-lock-integrity-required');
    expectedJs.add(`${item.name || name.split('node_modules/').at(-1)}@${item.version}`);
  }
  const actualJs = validate(inventory.javascript);
  requireValue([...expectedJs].every(value => actualJs.has(value)), 'javascript-license-closure-missing');
  for (const item of inventory.javascript) requireValue(Object.entries(npm.packages).some(([name, record]) => (record.name || name.split('node_modules/').at(-1)) === item.name && record.version === item.version), 'javascript-license-not-locked');
  const native = validate(inventory.native);
  requireValue(native.has('onnxruntime@1.31.1') && native.has('libwebrtc@a545de4') && [...native].some(value => value.startsWith('WebView2Loader@')), 'native-license-closure-missing');
  const recipe = JSON.parse(readRecord(evidenceRoot, build.recipe));
  exactKeys(recipe, ['schemaVersion', 'kind', 'fixture', 'sourceSealSha256', 'artifactSha256', 'commands', 'installationMutex'], 'build-recipe-fields');
  requireValue(recipe.schemaVersion === 1 && recipe.kind === 'hybrid-private-release-build' && recipe.fixture === false && recipe.sourceSealSha256 === sha256(Buffer.from(JSON.stringify(manifest.source))) && recipe.artifactSha256 === payload.find(value => value.path === policy.executable).sha256 && recipe.installationMutex === policy.mutex, 'build-recipe-artifact-mismatch');
  verifyBuildCommands(recipe.commands);
  return { rust: actualRust.size, javascript: actualJs.size, native: native.size };
}

export function verifyBuildCommands(commands) {
  const expected = ['build', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype',
    '--bin', 'zabor-hybrid-private', '--release', '--target', policy.target, '--no-default-features',
    '--features', policy.features.join(','), '--locked', '--offline'];
  let privateRelease = false;
  requireValue(Array.isArray(commands) && commands.length > 0 && commands.every(value => {
    if (typeof value !== 'string') return false;
    let inspected = value;
    if (/^(?:"[^"\r\n]+"|[^\s"]+)(?:\s+(?:"[^"\r\n]+"|[^\s"]+))*$/.test(value)) {
      const tokens = value.match(/"[^"\r\n]+"|[^\s"]+/g).map(token => token.startsWith('"') ? token.slice(1, -1) : token);
      if (tokens[0] === 'cmd.exe' && tokens[1] === '/c') tokens.splice(0, 2);
      if (tokens.length === 0) return false;
      if (['cargo', 'cargo.exe'].includes(path.win32.basename(tokens[0] ?? '')) && tokens.length === expected.length + 1
          && expected.every((argument, index) => tokens[index + 1] === argument)
          && !tokens.some(token => /["&|<>^%!\r\n]/.test(token))) {
        inspected = tokens.filter((_, index) => index !== 5).join(' ');
        privateRelease = true;
      }
    }
    return !/prototype|fixture|probe|--updated|publish|release:|dist:win|native\.bat|olddebug|oldmain/i.test(inspected);
  }) && privateRelease, 'release-build-recipe-required');
  return commands;
}

export function verifyRuntime(report, manifest, evidenceRoot) {
  exactKeys(report, ['schemaVersion', 'kind', 'fixture', 'artifactSha256', 'sourceSealSha256', 'failed', 'pending', 'checks'], 'runtime-evidence-fields');
  requireValue(report.schemaVersion === 1 && report.kind === 'hybrid-private-release-runtime' && report.fixture === false && report.artifactSha256 === manifest.payload.find(value => value.path === policy.executable)?.sha256 && report.sourceSealSha256 === sha256(Buffer.from(JSON.stringify(manifest.source))), 'current-production-runtime-evidence-required');
  requireValue(Array.isArray(report.failed) && Array.isArray(report.pending) && report.failed.length === 0 && report.pending.length === 0, 'runtime-failed-or-pending');
  requireValue(Array.isArray(report.checks) && report.checks.length === policy.requiredRuntimeChecks.length, 'runtime-check-closure-required');
  const names = new Set();
  for (const check of report.checks) {
    exactKeys(check, ['name', 'status', 'report'], 'runtime-check-fields');
    requireValue(policy.requiredRuntimeChecks.includes(check.name) && !names.has(check.name) && check.status === 'passed', 'runtime-check-not-passed');
    names.add(check.name);
    readRecord(evidenceRoot, check.report);
  }
  return { checks: names.size, boundary: 'producer-reports-hash-verified-not-independently-executed' };
}

export function verifyLocalBetaRuntime(report, manifest, evidenceRoot) {
  exactKeys(report, ['schemaVersion', 'kind', 'fixture', 'artifactSha256', 'sourceSealSha256', 'failed', 'pending', 'checks', 'testingApproval'], 'local-beta-runtime-fields');
  requireValue(report.schemaVersion === 1 && report.kind === 'hybrid-private-local-beta-runtime' && report.fixture === false
    && report.artifactSha256 === manifest.payload.find(value => value.path === policy.executable)?.sha256
    && report.sourceSealSha256 === sha256(Buffer.from(JSON.stringify(manifest.source))), 'current-local-beta-runtime-required');
  exactKeys(report.testingApproval, ['scope', 'twoComputerAcceptance', 'report'], 'local-beta-approval-fields');
  requireValue(report.testingApproval.scope === 'local-private-beta-testing-only'
    && report.testingApproval.twoComputerAcceptance === 'user-after-installer', 'local-beta-testing-approval-required');
  const approval = JSON.parse(readRecord(evidenceRoot, report.testingApproval.report));
  exactKeys(approval, ['schemaVersion', 'kind', 'scope', 'twoComputerAcceptance', 'testAccountOperations', 'publication'], 'local-beta-approval-report-fields');
  requireValue(approval.schemaVersion === 1 && approval.kind === 'hybrid-private-user-testing-approval'
    && approval.scope === report.testingApproval.scope && approval.twoComputerAcceptance === report.testingApproval.twoComputerAcceptance
    && approval.testAccountOperations === true && approval.publication === 'forbidden', 'local-beta-testing-approval-required');
  requireValue(Array.isArray(report.failed) && report.failed.length === 0 && Array.isArray(report.pending), 'local-beta-failed-runtime');
  requireValue(Array.isArray(report.checks) && report.checks.length === policy.requiredRuntimeChecks.length, 'local-beta-check-closure-required');
  const names = new Set(), passed = new Set(), pending = [];
  for (const check of report.checks) {
    exactKeys(check, ['name', 'status', 'report'], 'local-beta-check-fields');
    requireValue(policy.requiredRuntimeChecks.includes(check.name) && !names.has(check.name)
      && ['passed', 'deferred-to-beta-testing'].includes(check.status), 'local-beta-check-invalid');
    names.add(check.name);
    const evidence = JSON.parse(readRecord(evidenceRoot, check.report));
    requireValue(evidence.schemaVersion === 1 && evidence.fixture === false && evidence.name === check.name
      && evidence.artifactSha256 === report.artifactSha256 && evidence.sourceSealSha256 === report.sourceSealSha256
      && evidence.status === check.status, 'local-beta-check-evidence-mismatch');
    if (check.status === 'passed') passed.add(check.name);
    else {
      requireValue(typeof evidence.reason === 'string' && evidence.reason.trim().length > 0, 'local-beta-deferred-reason-required');
      pending.push(check.name);
    }
  }
  requireValue(new Set(report.pending).size === report.pending.length
    && [...report.pending].sort().join('\0') === [...pending].sort().join('\0'), 'local-beta-pending-mismatch');
  requireValue(['production-noargs', 'production-minimized', 'saved-session-resume', 'durable-logout',
    'desktop-tray-autostart', 'voice-device-dsp', 'paired-profile-webview-cleanup', 'installed-path-install-lease-contract']
    .every(name => passed.has(name)), 'local-beta-minimum-installed-checks-required');
  return { checks: names.size, passed: passed.size, pending, fullReleaseAccepted: false,
    boundary: 'local-private-beta-only-user-two-computer-acceptance-pending' };
}

export function verifyMainIdentity(inspected, version) {
  const identity = inspected.version;
  const numeric = version.split('-')[0];
  requireValue(inspected.architecture === 'x64' && inspected.subsystem === 2 && inspected.dll === false && inspected.signed === false && identity && identity.fileType === 1 && identity.strings.ProductName === policy.product && identity.strings.ProductVersion === version && [version, numeric, `${numeric}.0`].includes(identity.strings.FileVersion) && (!identity.strings.OriginalFilename || identity.strings.OriginalFilename === policy.executable) && (!identity.strings.InternalName || [policy.executable, path.posix.basename(policy.executable, '.exe')].includes(identity.strings.InternalName)), 'private-main-pe-version-identity-required');
  return identity;
}

export function authenticateInstallation({ raw, signature, publicKey, pinnedSha256, manifest }) {
  requireValue(Buffer.isBuffer(raw) && raw.length > 0 && raw.length <= 8388608
    && Buffer.isBuffer(publicKey) && publicKey.length === 65 && publicKey[0] === 4
    && digestPattern.test(pinnedSha256) && !/^0+$/.test(pinnedSha256) && sha256(publicKey) === pinnedSha256, 'installation-independent-pin-required');
  requireValue(Buffer.isBuffer(signature) && signature.length === 64, 'installation-signature-invalid');
  const order = BigInt('0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551');
  const s = BigInt('0x' + signature.subarray(32).toString('hex'));
  requireValue(s > 0n && s <= order / 2n, 'installation-signature-invalid');
  const key = crypto.createPublicKey({ key: { kty: 'EC', crv: 'P-256', x: publicKey.subarray(1, 33).toString('base64url'), y: publicKey.subarray(33).toString('base64url') }, format: 'jwk' });
  requireValue(crypto.verify('sha256', Buffer.concat([Buffer.from('ZABOR-HYBRID-PRIVATE-INSTALL-V1\0'), raw]), { key, dsaEncoding: 'ieee-p1363' }, signature), 'installation-signature-invalid');
  requireValue(raw.equals(Buffer.from(JSON.stringify(validateManifest(manifest)))), 'installation-exact-release-manifest-required');
  const result = Object.freeze({ raw: raw.toString('base64'), signature: signature.toString('base64'),
    records: Object.freeze([Object.freeze({ path: '.private-admission.json', size: raw.length, sha256: sha256(raw) }),
      Object.freeze({ path: '.private-admission.sig', size: signature.length, sha256: sha256(signature) })]) });
  authenticatedInstallation.add(result);
  return result;
}

export function authenticatePreviousRelease({ raw, signature, publicKey, pinnedSha256, manifest, installationAcceptance, installationSignature }) {
  requireValue(Buffer.isBuffer(raw) && raw.length > 0 && raw.length <= 65536
    && Buffer.isBuffer(publicKey) && publicKey.length === 65 && publicKey[0] === 4
    && digestPattern.test(pinnedSha256) && !/^0+$/.test(pinnedSha256) && sha256(publicKey) === pinnedSha256, 'previous-independent-pin-required');
  requireValue(Buffer.isBuffer(signature) && signature.length === 64, 'previous-signature-invalid');
  const order = BigInt('0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551');
  const s = BigInt('0x' + signature.subarray(32).toString('hex'));
  requireValue(s > 0n && s <= order / 2n, 'previous-signature-invalid');
  const key = crypto.createPublicKey({ key: { kty: 'EC', crv: 'P-256', x: publicKey.subarray(1, 33).toString('base64url'), y: publicKey.subarray(33).toString('base64url') }, format: 'jwk' });
  requireValue(crypto.verify('sha256', Buffer.concat([Buffer.from('ZABOR-HYBRID-PRIVATE-UPDATE-V1\0'), raw]), { key, dsaEncoding: 'ieee-p1363' }, signature), 'previous-signature-invalid');
  const signed = JSON.parse(raw.toString('utf8'));
  requireValue(JSON.stringify(signed) === raw.toString('utf8'), 'previous-canonical-manifest-required');
  exactKeys(signed, ['manifestVersion', 'channel', 'identifier', 'profileNamespace', 'version', 'platform', 'architecture', 'fixture', 'commit', 'sequence', 'issuedAt', 'expiresAt', 'dataSchema', 'minimumDataSchema', 'maximumDataSchema', 'releaseManifestSha256', 'installationAcceptanceSha256', 'installer'], 'previous-update-fields');
  exactKeys(signed.installer, ['name', 'size', 'sha256', 'unsigned'], 'previous-installer-fields');
  validateManifest(manifest);
  const admission = authenticateInstallation({ raw: Buffer.from(JSON.stringify(manifest)), signature: installationSignature, publicKey, pinnedSha256, manifest });
  requireValue(signed.manifestVersion === 1 && signed.channel === policy.channel && signed.identifier === policy.identifier
    && signed.profileNamespace === 'zabor-desktop-hybrid-private' && signed.version === manifest.version
    && signed.platform === 'win32' && signed.architecture === 'x64' && signed.fixture === false
    && typeof signed.commit === 'string' && !/^0+$/.test(signed.commit)
    && signed.commit === manifest.source.commit && signed.releaseManifestSha256 === sha256(Buffer.from(JSON.stringify(manifest)))
    && Number.isSafeInteger(signed.sequence) && signed.sequence > 0
    && Number.isSafeInteger(signed.issuedAt) && signed.issuedAt >= 0
    && Number.isSafeInteger(signed.expiresAt) && signed.expiresAt > signed.issuedAt
    && signed.expiresAt - signed.issuedAt <= 604800
    && signed.installer.name === `ZABOR-Hybrid-Private-${manifest.version}-x64-unsigned.exe`
    && Number.isSafeInteger(signed.installer.size) && signed.installer.size > 0 && signed.installer.size <= 1073741824
    && digestPattern.test(signed.installer.sha256) && !/^0+$/.test(signed.installer.sha256)
    && signed.installer.unsigned === true && signed.dataSchema === 1
    && signed.minimumDataSchema === 1 && signed.maximumDataSchema === 1, 'previous-release-authentication-mismatch');
  requireValue(digestPattern.test(signed.installationAcceptanceSha256) && !/^0+$/.test(signed.installationAcceptanceSha256), 'previous-installation-evidence-required');
  requireValue(Buffer.isBuffer(installationAcceptance) && installationAcceptance.length > 0 && installationAcceptance.length <= 65536
    && sha256(installationAcceptance) === signed.installationAcceptanceSha256, 'previous-installation-evidence-required');
  const acceptance = JSON.parse(installationAcceptance.toString('utf8'));
  exactKeys(acceptance, ['schemaVersion', 'kind', 'fixture', 'releaseManifestSha256', 'installerSha256', 'uninstallerSha256', 'checks'], 'previous-installation-evidence-fields');
  requireValue(acceptance.schemaVersion === 1 && acceptance.kind === 'hybrid-private-installation-acceptance' && acceptance.fixture === false
    && acceptance.releaseManifestSha256 === signed.releaseManifestSha256 && acceptance.installerSha256 === signed.installer.sha256
    && digestPattern.test(acceptance.uninstallerSha256) && !/^0+$/.test(acceptance.uninstallerSha256)
    && Array.isArray(acceptance.checks) && acceptance.checks.every(name => typeof name === 'string')
    && ['install', 'reinstall', 'uninstall', 'stable-preservation', 'private-data-preservation'].every(name => acceptance.checks.includes(name)), 'previous-installation-evidence-rejected');
  const result = { manifest: structuredClone(manifest), signed: structuredClone(signed), admission, seal: sha256(Buffer.from(JSON.stringify(manifest))), uninstallerSha256: acceptance.uninstallerSha256 };
  result.manifest.payload.forEach(Object.freeze);
  Object.freeze(result.manifest.payload);
  Object.freeze(result.manifest);
  Object.freeze(result);
  authenticatedPrevious.add(result);
  return result;
}

export function verifyPrivateFrontend(root) {
  const inventory = scanFiles(root);
  for (const record of inventory) {
    requireValue(/^(index\.html|assets\/[a-zA-Z0-9_-]+\.(js|css))$/.test(record.path), 'private-frontend-file-rejected');
    const text = readRecord(root, record).toString('utf8');
    requireValue(!/prototype-owner|prototype-friend|prototype-channel|prototype-video-[0-2]|data-native-probe-owner|data-hybrid-prototype|receiver-fixture|invalid-hybrid-prototype-route/.test(text), 'private-frontend-fixture-rejected');
  }
  requireValue(inventory.some(record => record.path === 'index.html') && inventory.some(record => record.path.endsWith('.js')), 'private-frontend-incomplete');
  return inventory;
}

function verifyCommon({ manifest: value, payloadRoot, evidenceRoot, repository }) {
  const manifest = validateManifest(value);
  payloadRoot = noReparseChain(payloadRoot);
  evidenceRoot = noReparseChain(evidenceRoot);
  const source = verifySource(repository, manifest.source);
  const payload = verifyPayload(payloadRoot, manifest.payload);
  verifyMainIdentity(payload.peFiles[policy.executable], manifest.version);
  const configuration = JSON.parse(fs.readFileSync(path.join(repository, manifest.build.configuration)));
  requireValue(configuration.productName === policy.product && configuration.identifier === policy.identifier && configuration.version === manifest.version && configuration.build?.frontendDist === '../dist/hybrid-private' && configuration.bundle?.active === false && configuration.bundle?.createUpdaterArtifacts === false, 'private-configuration-not-wired');
  sameInventory(verifyPrivateFrontend(path.join(repository, manifest.build.frontend)), manifest.evidence.frontendFiles, 'embedded-frontend-byte-mismatch');
  const dependencies = verifyDependencies(manifest, evidenceRoot, manifest.payload, repository);
  verifySource(repository, manifest.source);
  return { manifest, payloadRoot, evidenceRoot, source, payload, dependencies };
}

export function verifyRelease(options) {
  const common = verifyCommon(options);
  const runtime = verifyRuntime(JSON.parse(readRecord(common.evidenceRoot, common.manifest.evidence.runtime)), common.manifest, common.evidenceRoot);
  return { schemaVersion: 1, channel: policy.channel, unsigned: true, source: common.source, payload: common.payload, dependencies: common.dependencies, runtime, installationAcceptance: 'pending-isolated-windows', clientDeliveryAllowed: false };
}

export function verifyLocalBeta(options) {
  const common = verifyCommon(options);
  const runtime = verifyLocalBetaRuntime(JSON.parse(readRecord(common.evidenceRoot, common.manifest.evidence.runtime)), common.manifest, common.evidenceRoot);
  return { schemaVersion: 1, channel: policy.channel, unsigned: true, localBeta: true, source: common.source,
    payload: common.payload, dependencies: common.dependencies, runtime, installationAcceptance: 'pending-local-verification',
    clientDeliveryAllowed: false, localTestingAllowed: true, fullReleaseAccepted: false };
}

export function verifyCandidate(options) {
  const common = verifyCommon(options);
  const report = JSON.parse(readRecord(common.evidenceRoot, common.manifest.evidence.runtime));
  const artifact = common.manifest.payload.find(value => value.path === policy.executable)?.sha256;
  requireValue(report.schemaVersion === 1 && report.kind === 'hybrid-private-acceptance-candidate' && report.fixture === false
    && report.status === 'not-tested' && report.artifactSha256 === artifact
    && report.sourceSealSha256 === sha256(Buffer.from(JSON.stringify(common.manifest.source)))
    && Array.isArray(report.checks) && report.checks.length === 0, 'acceptance-candidate-marker-required');
  return { schemaVersion: 1, channel: policy.channel, unsigned: true, candidate: true, source: common.source, payload: common.payload, dependencies: common.dependencies, runtime: { candidate: true, status: 'not-tested', checks: 0 }, installationAcceptance: 'candidate-not-final', clientDeliveryAllowed: false };
}

function nsisLiteral(value) {
  requireValue(typeof value === 'string' && !/[\r\n"$]/.test(value), 'unsafe-nsis-literal');
  return value.replaceAll('/', '\\');
}

export function generatePayloadInclude(entries, stagedRoot, seal, fixture = false, previous = null, admission = null) {
  inventoryRecords(entries);
  requireValue(digestPattern.test(seal), 'installer-seal-invalid');
  if (admission) requireValue(authenticatedInstallation.has(admission), 'installation-authentication-required');
  const payload = [...entries, ...(admission?.records ?? []), { path: '.private-owner', size: 0, sha256: '' }];
  const owner = `${policy.identifier}\n${seal}\n${fixture ? 'SYNTHETIC-NOT-A-CLIENT' : 'UNSIGNED-LOCAL-NOT-PUBLIC'}\n`;
  payload.at(-1).size = Buffer.byteLength(owner);
  payload.at(-1).sha256 = sha256(Buffer.from(owner));
  const directories = new Set(['']);
  for (const entry of payload) {
    let directory = path.posix.dirname(entry.path);
    while (directory !== '.') { directories.add(directory); directory = path.posix.dirname(directory); }
  }
  const directoryList = [...directories].sort((a, b) => a.length - b.length || a.localeCompare(b));
  if (previous) {
    inventoryRecords(previous.manifest.payload);
    requireValue(authenticatedPrevious.has(previous) && digestPattern.test(previous.seal), 'previous-authentication-required');
    requireValue([...previous.manifest.payload].map(entry => entry.path).sort().join('\0') === [...entries].map(entry => entry.path).sort().join('\0'), 'upgrade-inventory-layout-change-rejected');
  }
  const previousHashes = new Map(previous?.manifest.payload.map(entry => [entry.path, entry.sha256]) ?? []);
  if (previous && admission) for (const record of previous.admission.records) previousHashes.set(record.path, record.sha256);
  if (previous) previousHashes.set('.private-owner', sha256(Buffer.from(`${policy.identifier}\n${previous.seal}\nUNSIGNED-LOCAL-NOT-PUBLIC\n`)));
  const lines = [...payload.map((_, index) => `Var PayloadHandle${index}`), ...directoryList.filter(Boolean).map((_, index) => `Var OwnedDirectoryHandle${index}`)];
  lines.push('Var UninstallerHandle', 'Var DigestHandle', '!macro PrivatePayload PREFIX', 'Function ${PREFIX}ValidateInventory');
  for (const [index, directory] of directoryList.filter(Boolean).entries()) lines.push(`Push "$INSTDIR\\${nsisLiteral(directory)}"`, 'Call ${PREFIX}PinOwnedDirectory', `StrCpy $OwnedDirectoryHandle${index} $CheckedHandle`);
  lines.push('Call ${PREFIX}CheckDirectoryInventory');
  for (const [index, entry] of payload.entries()) {
    lines.push(`Push "$INSTDIR\\${nsisLiteral(entry.path)}"`);
    if (previous) {
      requireValue(digestPattern.test(previousHashes.get(entry.path)), 'previous-payload-hash-required');
      lines.push('!if "${PREFIX}" == ""', `Push "${previousHashes.get(entry.path)}"`, '!else');
    }
    lines.push(`Push "${entry.sha256}"`);
    if (previous) lines.push('!endif');
    lines.push('Call ${PREFIX}OpenOwnedFile', `Pop $PayloadHandle${index}`);
  }
  lines.push('Push "$INSTDIR\\.private-uninstaller.sha256"', 'Push ""', 'Call ${PREFIX}OpenOwnedFile', 'Pop $DigestHandle', 'Push $DigestHandle', 'Call ${PREFIX}ReadDigest', 'Pop $0');
  if (previous) lines.push('!if "${PREFIX}" == ""', `StrCmpS $0 "${previous.uninstallerSha256}" 0 inventory_digest_failed`, 'Goto inventory_digest_ready', 'inventory_digest_failed:', 'Call ${PREFIX}Refuse', 'inventory_digest_ready:', '!endif');
  lines.push('Push "$INSTDIR\\Uninstall.exe"', 'Push $0', 'Call ${PREFIX}OpenOwnedFile', 'Pop $UninstallerHandle', 'FunctionEnd', 'Function ${PREFIX}CheckDirectoryInventory');
  for (const directory of directoryList) {
    const children = new Set(payload.filter(entry => path.posix.dirname(entry.path) === (directory || '.')).map(entry => path.posix.basename(entry.path)));
    for (const descendant of directoryList.filter(value => value && path.posix.dirname(value) === (directory || '.'))) children.add(path.posix.basename(descendant));
    if (!directory) { children.add('Uninstall.exe'); children.add('.private-uninstaller.sha256'); }
    const id = directoryList.indexOf(directory);
    lines.push(`FindFirst $0 $1 "$INSTDIR${directory ? `\\${nsisLiteral(directory)}` : ''}\\*"`, `IfErrors inventory_bad_${id}`, `inventory_loop_${id}:`, `StrCmpS $1 "." inventory_next_${id}`, `StrCmpS $1 ".." inventory_next_${id}`);
    for (const child of children) lines.push(`StrCmpS $1 "${nsisLiteral(child)}" inventory_next_${id}`);
    lines.push(`FindClose $0`, 'Goto inventory_bad', `inventory_next_${id}:`, 'ClearErrors', 'FindNext $0 $1', `IfErrors inventory_end_${id}`, `Goto inventory_loop_${id}`, `inventory_end_${id}:`, 'FindClose $0', `Goto inventory_ok_${id}`, `inventory_bad_${id}:`, 'Goto inventory_bad', `inventory_ok_${id}:`);
  }
  lines.push('Return', 'inventory_bad:', 'Call ${PREFIX}Refuse', 'FunctionEnd', '!if "${PREFIX}" != ""', 'Function ${PREFIX}DeleteInventory');
  for (const [index] of payload.entries()) lines.push(`Push $PayloadHandle${index}`, 'Call ${PREFIX}DeleteHandle', `StrCpy $PayloadHandle${index} 0`);
  lines.push('Push $DigestHandle', 'Call ${PREFIX}DeleteHandle', 'StrCpy $DigestHandle 0', 'Push $UninstallerHandle', 'Call ${PREFIX}DeleteHandle', 'StrCpy $UninstallerHandle 0', 'FunctionEnd', '!endif', 'Function ${PREFIX}ClosePayloadChildHandles');
  for (const [index] of payload.entries()) lines.push(`System::Call 'kernel32::CloseHandle(p $PayloadHandle${index})'`, `StrCpy $PayloadHandle${index} 0`);
  for (const [index] of directoryList.filter(Boolean).entries()) lines.push(`System::Call 'kernel32::CloseHandle(p $OwnedDirectoryHandle${index})'`, `StrCpy $OwnedDirectoryHandle${index} 0`);
  lines.push("System::Call 'kernel32::CloseHandle(p $DigestHandle)'", 'StrCpy $DigestHandle 0', "System::Call 'kernel32::CloseHandle(p $UninstallerHandle)'", 'StrCpy $UninstallerHandle 0', 'FunctionEnd', 'Function ${PREFIX}CloseInventory', 'Call ${PREFIX}ClosePayloadChildHandles', "System::Call 'kernel32::CloseHandle(p $RootHandle)'", 'StrCpy $RootHandle 0', "System::Call 'kernel32::CloseHandle(p $ShortcutHandle)'", 'StrCpy $ShortcutHandle 0', "System::Call 'kernel32::CloseHandle(p $DesktopShortcutHandle)'", 'StrCpy $DesktopShortcutHandle 0', 'FunctionEnd', '!macroend', '!macro PrivateExtract');
  for (const directory of directoryList) {
    if (directory) lines.push('StrCmp $Existing 1 +4', `Push "$INSTDIR\\${nsisLiteral(directory)}"`, 'Call CreatePinnedDirectory', `StrCpy $OwnedDirectoryHandle${directoryList.filter(Boolean).indexOf(directory)} $CheckedHandle`);
    lines.push('SetOutPath "$PLUGINSDIR"');
    for (const entry of payload.filter(value => path.posix.dirname(value.path) === (directory || '.'))) {
      const index = payload.indexOf(entry);
      lines.push(`File "/oname=private-staged-${index}" "${nsisLiteral(path.join(stagedRoot, entry.path))}"`, 'IfErrors install_write_failed', `Push "$PLUGINSDIR\\private-staged-${index}"`, `Push "$INSTDIR\\${nsisLiteral(entry.path)}"`, `Push "${entry.sha256}"`, 'Call CopyNewOwnedFile', `Pop $PayloadHandle${index}`);
    }
  }
  lines.push('!macroend', '!macro PrivateRemoveEmptyDirectories');
  for (const [index] of [...directoryList.filter(Boolean).entries()].reverse()) lines.push(`Push $OwnedDirectoryHandle${index}`, 'Call un.DeleteHandle', `StrCpy $OwnedDirectoryHandle${index} 0`);
  lines.push('!macroend');
  lines.push('!macro PrivateRetainPrevious');
  if (previous) lines.push('Call RetainPreviousInstallation');
  else lines.push('StrCpy $Failure "private-install-replacement-requires-authenticated-previous-release: no existing bytes were changed."', 'Call Refuse');
  lines.push('!macroend');
  return { include: lines.join('\n') + '\n', owner };
}

function compileOwned(manifest, payloadRoot, output, nsis, workspace, fixture, previous = null, admission = null) {
  const staged = path.join(workspace, 'payload');
  fs.mkdirSync(staged);
  for (const entry of manifest.payload) {
    const destination = path.join(staged, entry.path);
    fs.mkdirSync(path.dirname(destination), { recursive: true });
    fs.writeFileSync(destination, readRecord(payloadRoot, entry), { flag: 'wx' });
  }
  const seal = sha256(Buffer.from(JSON.stringify(manifest)));
  const generated = generatePayloadInclude(manifest.payload, staged, seal, fixture, previous, admission);
  if (admission) {
    fs.writeFileSync(path.join(staged, '.private-admission.json'), Buffer.from(admission.raw, 'base64'), { flag: 'wx' });
    fs.writeFileSync(path.join(staged, '.private-admission.sig'), Buffer.from(admission.signature, 'base64'), { flag: 'wx' });
  }
  fs.writeFileSync(path.join(staged, '.private-owner'), generated.owner, { flag: 'wx' });
  const include = path.join(workspace, 'private-payload.nsh');
  fs.writeFileSync(include, generated.include, { flag: 'wx' });
  const numeric = manifest.version.replace('-private.', '.');
  const icon = noReparseChain(path.resolve(here, '../../build/icon.ico'));
  const iconBytes = fs.readFileSync(icon);
  requireValue(iconBytes.length > 6 && iconBytes.readUInt32LE(0) === 0x00010000 && iconBytes.readUInt16LE(4) > 0, 'installer-icon-invalid');
  runCmd([nsis.compiler, '/NOCONFIG', '/INPUTCHARSET', 'UTF8', '/V2', '/WX', `/DPRIVATE_INCLUDE=${include}`, `/DPRIVATE_OUTPUT=${output}`, `/DPRIVATE_LOADER=${path.join(staged, 'WebView2Loader.dll')}`, `/DPRIVATE_ICON=${icon}`, `/DPRIVATE_EXECUTABLE_SHA256=${manifest.payload.find(entry => entry.path === policy.executable)?.sha256}`, `/DPRIVATE_VERSION=${manifest.version}`, `/DPRIVATE_NUMERIC_VERSION=${numeric}`, `/DPRIVATE_SEAL=${seal}`, `/DPRIVATE_PREVIOUS_SEAL=${previous?.seal ?? seal}`, `/DPRIVATE_UPGRADE=${previous ? '1' : '0'}`, `/DPRIVATE_FIXTURE=${fixture ? '1' : '0'}`, path.join(here, 'private-installer.nsi')], workspace, { ...process.env, TMP: workspace, TEMP: workspace });
  const bytes = fs.readFileSync(output);
  requireValue(bytes.length > 1024 && bytes.readUInt16LE(0) === 0x5a4d, 'nsis-output-invalid');
  const pe = bytes.readUInt32LE(60);
  requireValue(pe + 24 + 136 <= bytes.length && bytes.readUInt32LE(pe) === 0x4550 && bytes.readUInt16LE(pe + 24) === 0x10b && bytes.readUInt32LE(pe + 24 + 128) === 0 && bytes.readUInt32LE(pe + 24 + 132) === 0, 'nsis-output-not-unsigned-pe');
  return { size: bytes.length, sha256: sha256(bytes), sealSha256: seal };
}

function temporaryDirectory() {
  const root = process.platform === 'win32' ? path.join(process.env.LOCALAPPDATA || fail('localappdata-required'), 'Temp') : path.resolve(process.env.TMPDIR || '/tmp');
  noReparseChain(root);
  const workspace = fs.mkdtempSync(path.join(root, 'hybrid-private-package-'));
  fs.writeFileSync(path.join(workspace, 'owned.fixture'), 'hybrid-private-package-owned-temporary-not-a-client', { flag: 'wx' });
  return workspace;
}

export function compileSyntheticFixture(entries, payloadRoot, nsisRoot = defaultNsisRoot(), previous = null, admission = null) {
  const workspace = temporaryDirectory();
  try {
    const nsis = verifyToolchain(nsisRoot);
    const artifact = compileOwned({ version: '0.0.0-private.1', payload: entries, fixture: true }, payloadRoot, path.join(workspace, 'SYNTHETIC-NOT-A-CLIENT.exe'), nsis, workspace, true, previous, admission);
    return { ...artifact, synthetic: true, installed: false, executed: false, retained: false };
  } finally { fs.rmSync(workspace, { recursive: true, force: true }); }
}

export function buildRelease(options) {
  return buildVerified(options, verifyRelease(options), false);
}

export function buildLocalBeta(options) {
  requireValue(!options.previous, 'local-beta-upgrade-not-accepted');
  return buildVerified(options, verifyLocalBeta(options), true);
}

function buildVerified(options, verified, localBeta) {
  const admission = authenticateInstallation({ ...options.installation, manifest: options.manifest });
  const previous = options.previous ? authenticatePreviousRelease(options.previous) : null;
  if (previous) {
    const numeric = version => version.replace('-private.', '.').split('.').map(Number);
    const old = numeric(previous.manifest.version), next = numeric(options.manifest.version);
    const difference = next.findIndex((value, index) => value !== old[index]);
    requireValue(difference >= 0 && next[difference] > old[difference], 'upgrade-version-not-newer');
  }
  const nsis = verifyToolchain(options.nsisRoot);
  const outputDirectory = noReparseChain(options.outputDirectory, true);
  requireValue(!fs.existsSync(outputDirectory), 'output-directory-must-be-new');
  requireValue(!/["$&|<>^%!\r\n]/.test(outputDirectory), 'unsafe-output-path');
  const workspace = temporaryDirectory();
  let created = false;
  const ownedOutputs = [];
  try {
    const name = `ZABOR-Hybrid-Private-${options.manifest.version}-x64-unsigned.exe`;
    const temporaryOutput = path.join(workspace, name);
    const artifact = compileOwned(options.manifest, options.payloadRoot, temporaryOutput, nsis, workspace, false, previous, admission);
    if (localBeta) verifyLocalBeta(options);
    else verifyRelease(options);
    verifyToolchain(options.nsisRoot);
    fs.mkdirSync(outputDirectory);
    created = true;
    fs.copyFileSync(temporaryOutput, path.join(outputDirectory, name), fs.constants.COPYFILE_EXCL);
    ownedOutputs.push({ path: path.join(outputDirectory, name), sha256: artifact.sha256 });
    fs.writeFileSync(path.join(outputDirectory, 'SHA256SUMS'), `${artifact.sha256}  ${name}\n`, { flag: 'wx' });
    ownedOutputs.push({ path: path.join(outputDirectory, 'SHA256SUMS'), sha256: sha256(Buffer.from(`${artifact.sha256}  ${name}\n`)) });
    const result = { ...verified, installer: { name, ...artifact }, nsis: { version: nsis.version, files: nsis.files }, packagingSourceSha256: Object.fromEntries(['private-package.mjs', 'private-pe.mjs', 'private-policy.json', 'private-toolchain.json', 'private-installer.nsi'].map(file => [file, sha256(fs.readFileSync(path.join(here, file)))])), publication: 'forbidden', updaterArtifacts: false, installationAcceptance: localBeta ? 'pending-local-verification' : 'pending-isolated-windows', clientDeliveryAllowed: false };
    fs.writeFileSync(path.join(outputDirectory, 'private-package-report.json'), JSON.stringify(result, null, 2) + '\n', { flag: 'wx' });
    ownedOutputs.push({ path: path.join(outputDirectory, 'private-package-report.json'), sha256: sha256(Buffer.from(JSON.stringify(result, null, 2) + '\n')) });
    fs.writeFileSync(path.join(outputDirectory, 'frozen-release-manifest.json'), Buffer.from(admission.raw, 'base64'), { flag: 'wx' });
    ownedOutputs.push({ path: path.join(outputDirectory, 'frozen-release-manifest.json'), sha256: sha256(Buffer.from(admission.raw, 'base64')) });
    return result;
  } catch (error) {
    if (created) {
      for (const output of ownedOutputs) {
        if (fs.existsSync(output.path) && !fs.lstatSync(output.path).isSymbolicLink() && sha256(fs.readFileSync(output.path)) === output.sha256) fs.unlinkSync(output.path);
      }
      if (fs.existsSync(outputDirectory) && fs.readdirSync(outputDirectory).length === 0) fs.rmdirSync(outputDirectory);
    }
    throw error;
  } finally { fs.rmSync(workspace, { recursive: true, force: true }); }
}

export function buildCandidate(options) {
  requireValue(!options.previous, 'candidate-does-not-accept-previous-release');
  const verified = verifyCandidate(options);
  const admission = authenticateInstallation({ ...options.installation, manifest: options.manifest });
  const nsis = verifyToolchain(options.nsisRoot);
  const outputDirectory = noReparseChain(options.outputDirectory, true);
  requireValue(!fs.existsSync(outputDirectory), 'output-directory-must-be-new');
  requireValue(!/["$&|<>^%!\r\n]/.test(outputDirectory), 'unsafe-output-path');
  const workspace = temporaryDirectory();
  let created = false;
  const ownedOutputs = [];
  try {
    const name = `ZABOR-Hybrid-Private-${options.manifest.version}-x64-unsigned-candidate.exe`;
    const temporaryOutput = path.join(workspace, name);
    const artifact = compileOwned(options.manifest, options.payloadRoot, temporaryOutput, nsis, workspace, false, null, admission);
    verifyCandidate(options);
    verifyToolchain(options.nsisRoot);
    fs.mkdirSync(outputDirectory);
    created = true;
    fs.copyFileSync(temporaryOutput, path.join(outputDirectory, name), fs.constants.COPYFILE_EXCL);
    ownedOutputs.push({ path: path.join(outputDirectory, name), sha256: artifact.sha256 });
    fs.writeFileSync(path.join(outputDirectory, 'SHA256SUMS'), `${artifact.sha256}  ${name}\n`, { flag: 'wx' });
    ownedOutputs.push({ path: path.join(outputDirectory, 'SHA256SUMS'), sha256: sha256(Buffer.from(`${artifact.sha256}  ${name}\n`)) });
    const result = { ...verified, candidate: true, installer: { name, ...artifact }, nsis: { version: nsis.version, files: nsis.files }, packagingSourceSha256: Object.fromEntries(['private-package.mjs', 'private-pe.mjs', 'private-policy.json', 'private-toolchain.json', 'private-installer.nsi'].map(file => [file, sha256(fs.readFileSync(path.join(here, file)))])), publication: 'forbidden', updaterArtifacts: false, installationAcceptance: 'candidate-not-final', clientDeliveryAllowed: false };
    fs.writeFileSync(path.join(outputDirectory, 'private-package-report.json'), JSON.stringify(result, null, 2) + '\n', { flag: 'wx' });
    ownedOutputs.push({ path: path.join(outputDirectory, 'private-package-report.json'), sha256: sha256(Buffer.from(JSON.stringify(result, null, 2) + '\n')) });
    fs.writeFileSync(path.join(outputDirectory, 'frozen-release-manifest.json'), Buffer.from(admission.raw, 'base64'), { flag: 'wx' });
    ownedOutputs.push({ path: path.join(outputDirectory, 'frozen-release-manifest.json'), sha256: sha256(Buffer.from(admission.raw, 'base64')) });
    return result;
  } catch (error) {
    if (created) {
      for (const output of ownedOutputs) {
        if (fs.existsSync(output.path) && !fs.lstatSync(output.path).isSymbolicLink() && sha256(fs.readFileSync(output.path)) === output.sha256) fs.unlinkSync(output.path);
      }
      if (fs.existsSync(outputDirectory) && fs.readdirSync(outputDirectory).length === 0) fs.rmdirSync(outputDirectory);
    }
    throw error;
  } finally { fs.rmSync(workspace, { recursive: true, force: true }); }
}

function main(arguments_) {
  const [command, ...rest] = arguments_;
  requireValue(['verify', 'verify-local-beta', 'build', 'build-local-beta', 'build-candidate'].includes(command), 'usage-verify-build-or-candidate');
  const options = {};
  const allowed = new Set(['--manifest', '--payload', '--evidence', '--repository', '--nsis-root', '--output-dir', '--installation-signature']);
  for (let index = 0; index < rest.length; index += 2) {
    requireValue(allowed.has(rest[index]) && rest[index + 1] && !options[rest[index]], 'cli-arguments-rejected');
    options[rest[index]] = rest[index + 1];
  }
  for (const required of ['--manifest', '--payload', '--evidence', '--repository']) requireValue(options[required], 'cli-required-input-missing');
  const verificationOnly = command === 'verify' || command === 'verify-local-beta';
  requireValue(verificationOnly ? !options['--output-dir'] : Boolean(options['--output-dir']), 'cli-output-scope-invalid');
  const input = { manifest: JSON.parse(fs.readFileSync(noReparseChain(options['--manifest']), 'utf8')), payloadRoot: options['--payload'], evidenceRoot: options['--evidence'], repository: options['--repository'], nsisRoot: options['--nsis-root'], outputDirectory: options['--output-dir'] };
  if (!verificationOnly) {
    requireValue(options['--installation-signature'], 'installation-signature-required');
    const provisioning = loadProvisioning(noReparseChain(input.repository));
    input.installation = { raw: Buffer.from(JSON.stringify(input.manifest)), signature: fs.readFileSync(noReparseChain(options['--installation-signature'])),
      publicKey: Buffer.from(provisioning.publicKeySec1, 'hex'), pinnedSha256: provisioning.publicKeySha256 };
  } else requireValue(!options['--installation-signature'], 'verify-installation-input-not-allowed');
  const result = command === 'verify' ? verifyRelease(input) : command === 'verify-local-beta' ? verifyLocalBeta(input)
    : command === 'build' ? buildRelease(input) : command === 'build-local-beta' ? buildLocalBeta(input) : buildCandidate(input);
  process.stdout.write(JSON.stringify({ channel: result.channel, installer: result.installer, unsigned: true, installationAcceptance: result.installationAcceptance, clientDeliveryAllowed: false }) + '\n');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(process.argv.slice(2)); }
  catch (error) { process.stderr.write(`${/^private-package-|^private-pe-/.test(error.message) ? error.message : 'private-package-input-unavailable-or-invalid'}${process.env.ZABOR_PACKAGE_DEBUG === '1' && typeof error.diagnostic === 'string' ? `:${error.diagnostic.slice(0, 4000)}` : ''}\n`); process.exitCode = 1; }
}
