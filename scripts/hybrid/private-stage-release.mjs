import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { inspectPe } from './private-pe.mjs';
import {
  noReparseChain, policy, runCmd, scanFiles, sha256, validateManifest,
  verifyCandidate, verifyDependencies, verifyLocalBeta, verifyLocalBetaRuntime, verifyPayload, verifyPrivateFrontend, verifyRelease, verifyRuntime
} from './private-package.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, '../..');
const cargoHome = process.env.CARGO_HOME || path.join(process.env.USERPROFILE, '.cargo');
const cargo = path.join(cargoHome, 'bin/cargo.exe');
const localAppData = process.env.LOCALAPPDATA;
const npmCache = path.join(localAppData, 'npm-cache/_cacache');
const registryCache = path.join(cargoHome, 'registry/cache');
const registrySource = path.join(cargoHome, 'registry/src');
const gitCheckouts = path.join(cargoHome, 'git/checkouts');
const vendorRoot = path.join(repository, 'rust/vendor');
const limit = 16 * 1024 * 1024;
const licenseName = /^(license|licence|copying|notice|copyright|thirdparty)/i;
const skippedNames = new Set(['target', '.git', 'node_modules', 'test', 'tests']);
const fail = reason => { throw new Error(`private-stage-${reason}`); };
const requireValue = (condition, reason) => { if (!condition) fail(reason); };
const safeName = value => value.replace(/[^A-Za-z0-9_.-]/g, '_').slice(0, 96);

function readJson(file) {
  return JSON.parse(fs.readFileSync(noReparseChain(file), 'utf8'));
}

function readBytes(file) {
  const bytes = fs.readFileSync(noReparseChain(file));
  requireValue(bytes.length > 0 && bytes.length <= limit, 'license-text-invalid');
  return bytes;
}

function packageName(manifest) {
  let inPackage = false;
  for (const line of manifest.split(/\r?\n/)) {
    const section = /^\s*\[([^\]]+)\]/.exec(line);
    if (section) {
      inPackage = section[1] === 'package';
      continue;
    }
    const name = /^\s*name\s*=\s*"([^"]+)"/.exec(line);
    if (inPackage && name) return name[1];
  }
  return null;
}

function scanTexts(folder, depth = 2) {
  if (!fs.existsSync(folder)) return [];
  const found = [];
  const walk = (directory, level) => {
    for (const name of fs.readdirSync(directory).sort()) {
      const full = path.join(directory, name);
      const stat = fs.lstatSync(full);
      if (stat.isSymbolicLink()) continue;
      if (stat.isDirectory()) {
        if (level < depth && !skippedNames.has(name)) walk(full, level + 1);
      } else if (stat.isFile() && licenseName.test(name) && stat.size > 0 && stat.size <= limit) {
        found.push(full);
      }
    }
  };
  walk(folder, 0);
  return found;
}

function tarballEntries(archive) {
  const result = spawnSync('tar.exe', ['-tf', archive], { windowsHide: true, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
  requireValue(!result.error && result.status === 0, 'archive-listing-failed');
  return result.stdout.split(/\r?\n/).filter(Boolean);
}

function tarballText(archive, entry) {
  const result = spawnSync('tar.exe', ['-xOf', archive, entry], { windowsHide: true, maxBuffer: limit });
  requireValue(!result.error && result.status === 0 && result.stdout?.length > 0 && result.stdout.length <= limit, 'archive-text-failed');
  return result.stdout;
}

function archiveLicenses(archive) {
  const entries = tarballEntries(archive).filter(entry => {
    const parts = entry.split('/');
    return parts.length >= 2 && parts.length <= 3 && licenseName.test(parts.at(-1));
  }).sort((a, b) => a.split('/').length - b.split('/').length || a.localeCompare(b));
  return entries.map(entry => ({ name: path.posix.basename(entry), bytes: tarballText(archive, entry) }));
}

function integrityArchive(integrity) {
  requireValue(typeof integrity === 'string' && integrity.startsWith('sha512-'), 'npm-integrity-required');
  const digest = Buffer.from(integrity.slice('sha512-'.length), 'base64').toString('hex');
  const archive = path.join(npmCache, 'content-v2/sha512', digest.slice(0, 2), digest.slice(2, 4), digest.slice(4));
  requireValue(fs.existsSync(archive), 'npm-cache-archive-missing');
  const bytes = fs.readFileSync(archive);
  requireValue(crypto.createHash('sha512').update(bytes).digest('hex') === digest, 'npm-cache-integrity-mismatch');
  return archive;
}

function crateArchive(package_) {
  if (!fs.existsSync(registryCache)) return null;
  const name = `${package_.name}-${package_.version}.crate`;
  for (const index of fs.readdirSync(registryCache)) {
    const archive = path.join(registryCache, index, name);
    if (fs.existsSync(archive)) return archive;
  }
  return null;
}

function locateRegistrySource(package_) {
  if (!fs.existsSync(registrySource)) return null;
  const name = `${package_.name}-${package_.version}`;
  for (const index of fs.readdirSync(registrySource)) {
    const folder = path.join(registrySource, index, name);
    if (fs.existsSync(path.join(folder, 'Cargo.toml'))) return folder;
  }
  return null;
}

function registryFile(relative) {
  if (!fs.existsSync(registrySource)) return null;
  for (const index of fs.readdirSync(registrySource)) {
    const file = path.join(registrySource, index, relative);
    if (fs.existsSync(file)) return file;
  }
  return null;
}

let gitIndex = null;
function gitSourceIndex() {
  if (gitIndex) return gitIndex;
  gitIndex = new Map();
  if (!fs.existsSync(gitCheckouts)) return gitIndex;
  for (const repository_ of fs.readdirSync(gitCheckouts)) {
    const root = path.join(gitCheckouts, repository_);
    for (const revision of fs.readdirSync(root)) {
      const checkout = path.join(root, revision);
      const pending = [{ folder: checkout, depth: 0 }];
      while (pending.length) {
        const { folder, depth } = pending.pop();
        const manifest = path.join(folder, 'Cargo.toml');
        if (fs.existsSync(manifest)) {
          const name = packageName(fs.readFileSync(manifest, 'utf8'));
          if (name && !gitIndex.has(name)) gitIndex.set(name, folder);
        }
        if (depth < 3) {
          for (const child of fs.readdirSync(folder)) {
            if (skippedNames.has(child)) continue;
            const full = path.join(folder, child);
            if (fs.lstatSync(full).isDirectory()) pending.push({ folder: full, depth: depth + 1 });
          }
        }
      }
    }
  }
  return gitIndex;
}

let workspaceIndex = null;
function workspaceSourceIndex() {
  if (workspaceIndex) return workspaceIndex;
  workspaceIndex = new Map();
  const roots = [path.join(repository, 'src-tauri'), path.join(repository, 'rust/crates')];
  for (const root of roots) {
    if (!fs.existsSync(root)) continue;
    const manifest = path.join(root, 'Cargo.toml');
    if (fs.existsSync(manifest)) {
      const name = packageName(fs.readFileSync(manifest, 'utf8'));
      if (name) workspaceIndex.set(name, root);
    }
    for (const child of fs.readdirSync(root)) {
      const folder = path.join(root, child);
      if (!fs.statSync(folder).isDirectory()) continue;
      const childManifest = path.join(folder, 'Cargo.toml');
      if (!fs.existsSync(childManifest)) continue;
      const name = packageName(fs.readFileSync(childManifest, 'utf8'));
      if (name) workspaceIndex.set(name, folder);
    }
  }
  return workspaceIndex;
}

function locatePackage(package_) {
  return locateRegistrySource(package_)
    ?? (fs.existsSync(path.join(vendorRoot, `${package_.name}-${package_.version}`)) ? path.join(vendorRoot, `${package_.name}-${package_.version}`) : null)
    ?? gitSourceIndex().get(package_.name)
    ?? workspaceSourceIndex().get(package_.name)
    ?? null;
}

function cargoTree(features = policy.features) {
  const format = '{p}@@{l}@@{r}';
  const offlineArgs = process.env.CI === 'true' ? [] : ['--offline'];
  const output = runCmd([cargo, 'tree', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype',
    '--target', policy.target, '--no-default-features', '--features', features.join(','),
    '--locked', ...offlineArgs, '--prefix', 'none', '-e', 'normal,build', '--format', format], repository);
  const packages = new Map();
  for (const line of output.split(/\r?\n/).filter(Boolean)) {
    const [identity, license, repository_] = line.split('@@');
    const match = /^([A-Za-z0-9_-]+) v([^ ]+)/.exec(identity ?? '');
    requireValue(match, 'dependency-tree-unrecognized-line');
    const key = `${match[1]}@${match[2]}`;
    const entry = { name: match[1], version: match[2], license, repository: repository_ };
    requireValue(typeof license === 'string' && license.trim().length > 0 && !/unknown|missing|unlicensed/i.test(license), 'dependency-license-invalid');
    const existing = packages.get(key);
    if (existing) requireValue(existing.license === license, 'dependency-license-conflict');
    else packages.set(key, entry);
  }
  const entries = [...packages.values()].sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
  const tree = entries.map(entry => `${entry.name} v${entry.version}`).join('\n') + '\n';
  return { entries, tree };
}

function supplements(file) {
  const source = path.dirname(file);
  const manifest = readJson(file);
  const map = new Map();
  for (const item of manifest.texts) {
    const key = `${item.package}@${item.version}`;
    const full = path.join(source, item.file);
    const bytes = readBytes(full);
    requireValue(sha256(bytes) === item.sha256, 'supplement-hash-mismatch');
    map.set(key, [...(map.get(key) ?? []), { name: path.basename(full), bytes }]);
  }
  return map;
}

function sourceSnapshot() {
  const commit = runCmd(['git', 'rev-parse', 'HEAD'], repository).trim();
  const status = runCmd(['git', 'status', '--porcelain=v1', '-z', '--untracked-files=all'], repository);
  const names = runCmd(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...policy.sourceScopes], repository)
    .split('\0').filter(Boolean);
  const files = [...new Set(names)].map(name => {
    const bytes = fs.readFileSync(noReparseChain(path.join(repository, name)));
    if (bytes.length === 0) return null;
    return { path: name, size: bytes.length, sha256: sha256(bytes) };
  }).filter(Boolean);
  return { commit, statusSha256: sha256(Buffer.from(status)), files };
}

function sameSource(left, right) {
  return left.commit === right.commit && left.statusSha256 === right.statusSha256
    && JSON.stringify(left.files) === JSON.stringify(right.files);
}

function staged(root) {
  const records = new Map();
  const payloadRoot = path.join(root, 'payload');
  const evidenceRoot = path.join(root, 'evidence');
  fs.mkdirSync(payloadRoot);
  fs.mkdirSync(evidenceRoot);

  function writePayload(relative, bytes) {
    const target = path.join(payloadRoot, relative);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, bytes, { flag: 'wx' });
    requireValue(fs.readFileSync(target).equals(bytes), 'payload-write-mismatch');
    const record = { path: relative, size: bytes.length, sha256: sha256(bytes) };
    requireValue(!records.has(relative.toLowerCase()), 'payload-collision');
    records.set(relative.toLowerCase(), record);
    return record;
  }

  function writeEvidence(relative, bytes) {
    const target = path.join(evidenceRoot, relative);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, bytes, { flag: 'wx' });
    requireValue(fs.readFileSync(target).equals(bytes), 'evidence-write-mismatch');
    return { path: relative, size: bytes.length, sha256: sha256(bytes) };
  }

  function addText(source, relative) {
    return writePayload(relative, readBytes(source));
  }

  return { payloadRoot, evidenceRoot, records, writePayload, writeEvidence, addText };
}

function collectLegal(root, tree, rustSupplements, npmSupplements) {
  const { writePayload, addText, records } = root;
  const legal = new Map();
  const add = (source, relative) => {
    const record = addText(source, relative);
    legal.set(relative, record);
    return record;
  };
  for (const name of policy.requiredNotices) add(path.join(repository, name.slice('legal/'.length)), name);
  add(path.join(repository, 'rust/target/onnxruntime-win-x64-1.31.1/licenses/LICENSE'), 'legal/onnxruntime/LICENSE');
  add(path.join(repository, 'rust/target/onnxruntime-win-x64-1.31.1/licenses/ThirdPartyNotices.txt'), 'legal/onnxruntime/ThirdPartyNotices.txt');
  const sdkLicense = path.join(repository, 'rust/target/webrtc-win-x64-a545de4/LICENSE.md');
  const webviewLicense = path.join(repository, 'licenses/hybrid/texts/microsoft_webview2/1.0.3800.47/LICENSE.txt');
  requireValue(fs.existsSync(sdkLicense) && fs.existsSync(webviewLicense), 'native-license-text-missing');

  const rust = [];
  for (const entry of tree) {
    const key = `${entry.name}@${entry.version}`;
    const folder = locatePackage(entry);
    const candidates = [];
    if (folder) candidates.push(...scanTexts(folder));
    if (folder && folder.includes(`${path.sep}git${path.sep}checkouts${path.sep}`)) candidates.push(...scanTexts(path.dirname(folder)));
    if (!candidates.length && folder && folder.startsWith(repository) && workspaceSourceIndex().has(entry.name)) candidates.push(path.join(repository, 'LICENSE'));
    if (!candidates.length && ['libwebrtc', 'webrtc-sys-build'].includes(entry.name)) candidates.push(sdkLicense);
    if (!candidates.length) for (const item of rustSupplements.get(key) ?? []) candidates.push(item);
    if (!candidates.length) {
      const archive = crateArchive(entry);
      if (archive) for (const item of archiveLicenses(archive)) candidates.push(item);
    }
    requireValue(candidates.length > 0, `rust-license-text-missing:${key}`);
    const files = [];
    const seen = new Set();
    for (const candidate of candidates) {
      const item = typeof candidate === 'string'
        ? { name: path.basename(candidate), bytes: readBytes(candidate) }
        : candidate;
      const digest = sha256(item.bytes);
      if (seen.has(digest)) continue;
      seen.add(digest);
      const directory = `legal/dependencies/rust/${safeName(entry.name)}@${safeName(entry.version)}-${digest.slice(0, 8)}`;
      files.push(writePayload(`${directory}/${safeName(item.name)}`, item.bytes));
    }
    requireValue(files.length > 0, `rust-license-text-missing:${key}`);
    rust.push({ name: entry.name, version: entry.version, license: entry.license, licenseFiles: files });
  }

  const lock = readJson(path.join(repository, 'package-lock.json'));
  const javascript = [];
  for (const [name, item] of Object.entries(lock.packages)) {
    if (!name || item.dev === true || item.link === true) continue;
    const package_ = item.name || name.split('node_modules/').at(-1);
    const license = item.license;
    requireValue(typeof license === 'string' && license.trim().length > 0 && !/unknown|missing|unlicensed/i.test(license), `npm-license-invalid:${package_}`);
    const candidates = [];
    for (const text of npmSupplements.get(`${package_}@${item.version}`) ?? []) candidates.push(text);
    if (!candidates.length) candidates.push(...archiveLicenses(integrityArchive(item.integrity)));
    requireValue(candidates.length > 0, `npm-license-text-missing:${package_}@${item.version}`);
    const files = [];
    const seen = new Set();
    for (const candidate of candidates) {
      const digest = sha256(candidate.bytes);
      if (seen.has(digest)) continue;
      seen.add(digest);
      const directory = `legal/dependencies/npm/${safeName(package_)}@${safeName(item.version)}-${digest.slice(0, 8)}`;
      files.push(writePayload(`${directory}/${safeName(candidate.name)}`, candidate.bytes));
    }
    requireValue(files.length > 0, `npm-license-text-missing:${package_}@${item.version}`);
    javascript.push({ name: package_, version: item.version, license, licenseFiles: files });
  }

  const native = [
    { name: 'onnxruntime', version: '1.31.1', license: 'MIT and bundled third-party notices', licenseFiles: [legal.get('legal/onnxruntime/LICENSE'), legal.get('legal/onnxruntime/ThirdPartyNotices.txt')] },
    { name: 'libwebrtc', version: 'a545de4', license: 'Apache-2.0', licenseFiles: [add(sdkLicense, 'legal/dependencies/native/libwebrtc/LICENSE.md')] },
    { name: 'WebView2Loader', version: '1.0.3800.47', license: 'MIT', licenseFiles: [add(webviewLicense, 'legal/dependencies/native/WebView2Loader/LICENSE.txt')] }
  ];
  requireValue(records.size <= 2048, 'payload-too-many-files');
  return { rust, javascript, native };
}

function collectPayload(root, legal) {
  const { writePayload } = root;
  const executable = path.join(repository, 'rust/target', policy.target, 'release', policy.executable);
  const bytes = fs.readFileSync(noReparseChain(executable));
  requireValue(bytes.length > 0, 'release-executable-missing');
  const loader = registryFile('webview2-com-sys-0.39.1/x64/WebView2Loader.dll');
  requireValue(loader, 'webview2-loader-missing');
  const runtime = path.join(repository, 'rust/target/onnxruntime-win-x64-1.31.1/native');
  const native = [
    [loader, 'WebView2Loader.dll'],
    [path.join(runtime, 'onnxruntime.dll'), 'onnxruntime.dll'],
    [path.join(runtime, 'onnxruntime_providers_shared.dll'), 'onnxruntime_providers_shared.dll']
  ];
  const records = [writePayload(policy.executable, bytes), ...legal];
  for (const [source, name] of native) records.push(writePayload(name, fs.readFileSync(noReparseChain(source))));
  return { executable: records[0], inventory: records };
}

function artifactHash(inventory) {
  return inventory.find(item => item.path === policy.executable)?.sha256;
}

export function collectHybridLegal(root) {
  const stage = staged(root);
  const tree = cargoTree(['hybrid-standard']);
  const legal = collectLegal(stage, tree.entries,
    supplements(path.join(repository, 'licenses/hybrid/supplements.json')),
    supplements(path.join(repository, 'licenses/hybrid/npm-supplements.json')));
  stage.writeEvidence('dependencies.json', Buffer.from(JSON.stringify({ schemaVersion: 1, ...legal })));
  stage.writeEvidence('dependency-tree.txt', Buffer.from(tree.tree));
  stage.addText(path.join(repository, 'licenses/hybrid/texts/microsoft_vc_runtime/14.51.36247.0/REDISTRIBUTION.html'), 'legal/dependencies/native/visual-c-runtime/REDISTRIBUTION.html');
  return stage.payloadRoot;
}

function verifySystemRuntime() {
  const root = path.join(process.env.SystemRoot ?? 'C:\\Windows', 'System32');
  for (const name of policy.systemRuntimeDlls ?? []) {
    const file = path.join(root, name);
    requireValue(fs.existsSync(file) && fs.lstatSync(file).isFile(), `system-runtime-missing:${name}`);
  }
  return root;
}

function verifyPeClosure(payloadRoot, inventory) {
  const names = new Set(inventory.filter(item => /\.(exe|dll)$/i.test(item.path)).map(item => path.posix.basename(item.path).toLowerCase()));
  const system = new Set([...policy.systemDlls, ...(policy.systemRuntimeDlls ?? [])]);
  for (const item of inventory.filter(value => /\.(exe|dll)$/i.test(value.path))) {
    const inspected = inspectPe(fs.readFileSync(path.join(payloadRoot, item.path)));
    const missing = [...new Set(inspected.imports.filter(name => !names.has(name) && !system.has(name)
      && !/^api-ms-win-[a-z0-9-]+\.dll$/.test(name) && !/^ext-ms-win-[a-z0-9-]+\.dll$/.test(name)))];
    requireValue(missing.length === 0, `pe-dependency-closure-missing:${path.posix.basename(item.path)}:${missing.join(',')}`);
  }
}

function verifyToolchainInputs() {
  const configuration = readJson(path.join(repository, 'src-tauri/tauri.private.conf.json'));
  requireValue(configuration.productName === policy.product && configuration.identifier === policy.identifier
    && /^[0-9]+\.[0-9]+\.[0-9]+-private\.[1-9][0-9]*$/.test(configuration.version), 'private-configuration-invalid');
  return configuration;
}

function verifyBuildInputs() {
  const executable = path.join(repository, 'rust/target', policy.target, 'release', policy.executable);
  requireValue(fs.existsSync(executable), 'release-executable-missing');
  const frontend = path.join(repository, 'dist/hybrid-private');
  requireValue(fs.existsSync(frontend), 'private-frontend-missing');
  return { executable, frontend };
}

function copyRuntime(sourceFile, evidenceRoot, artifact, seal) {
  const source = noReparseChain(sourceFile);
  const raw = fs.readFileSync(source);
  const report = JSON.parse(raw);
  requireValue(report.artifactSha256 === artifact, 'runtime-artifact-mismatch');
  requireValue(report.sourceSealSha256 === seal, 'runtime-source-seal-mismatch');
  const base = path.dirname(source);
  for (const check of report.checks ?? []) {
    const record = check.report;
    requireValue(record && typeof record.path === 'string' && !path.isAbsolute(record.path)
      && !record.path.split(/[\\/]/).includes('..'), 'runtime-report-path-invalid');
    const from = path.join(base, record.path);
    const bytes = fs.readFileSync(noReparseChain(from));
    requireValue(bytes.length === record.size && sha256(bytes) === record.sha256, 'runtime-report-hash-mismatch');
    const target = path.join(evidenceRoot, record.path);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, bytes, { flag: 'wx' });
  }
  if (report.testingApproval) {
    const record = report.testingApproval.report;
    requireValue(record && typeof record.path === 'string' && !path.isAbsolute(record.path)
      && !record.path.split(/[\\/]/).includes('..'), 'runtime-approval-path-invalid');
    const bytes = fs.readFileSync(noReparseChain(path.join(base, record.path)));
    requireValue(bytes.length === record.size && sha256(bytes) === record.sha256, 'runtime-approval-hash-mismatch');
    const target = path.join(evidenceRoot, record.path);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, bytes, { flag: 'wx' });
  }
  fs.writeFileSync(path.join(evidenceRoot, 'runtime-report.json'), raw, { flag: 'wx' });
  return { path: 'runtime-report.json', size: raw.length, sha256: sha256(raw) };
}

function assemble({ runtimeReport, checkOnly, candidate = false, localBeta = false, tempParent = path.join(localAppData, 'Temp') }) {
  const configuration = verifyToolchainInputs();
  const inputs = verifyBuildInputs();
  verifySystemRuntime();
  const source = sourceSnapshot();
  const tree = cargoTree();
  const rustSupplements = supplements(path.join(repository, 'licenses/hybrid/supplements.json'));
  const npmSupplements = supplements(path.join(repository, 'licenses/hybrid/npm-supplements.json'));
  fs.mkdirSync(tempParent, { recursive: true });
  const root = staged(fs.mkdtempSync(path.join(tempParent, 'hybrid-private-stage-')));
  try {
    const legal = collectLegal(root, tree.entries, rustSupplements, npmSupplements);
    const payload = collectPayload(root, [...legal.rust.flatMap(item => item.licenseFiles), ...legal.javascript.flatMap(item => item.licenseFiles), ...legal.native.flatMap(item => item.licenseFiles)]);
    const inventory = [...payload.inventory, ...root.records.values()].filter((item, index, values) => values.findIndex(value => value.path.toLowerCase() === item.path.toLowerCase()) === index);
    requireValue(inventory.length > 0 && new Set(inventory.map(item => item.path.toLowerCase())).size === inventory.length, 'payload-inventory-invalid');
    const frontend = scanFiles(inputs.frontend);
    requireValue(JSON.stringify(verifyPrivateFrontend(inputs.frontend)) === JSON.stringify(frontend), 'private-frontend-invalid');
    const evidenceRoot = root.evidenceRoot;
    const archive = root.writeEvidence('dependency-tree.txt', Buffer.from(tree.tree));
    const recipe = {
      schemaVersion: 1,
      kind: 'hybrid-private-release-build',
      fixture: false,
      sourceSealSha256: sha256(Buffer.from(JSON.stringify(source))),
      artifactSha256: artifactHash(inventory),
      commands: [
        'node node_modules/vite/bin/vite.js build --config vite.hybrid.config.ts --mode hybrid-private',
        `${cargo} build --manifest-path rust/Cargo.toml -p zabor-hybrid-prototype --bin zabor-hybrid-private --release --target ${policy.target} --no-default-features --features ${policy.features.join(',')} --locked --offline`
      ],
      installationMutex: policy.mutex
    };
    const recipeRecord = root.writeEvidence('build-recipe.json', Buffer.from(JSON.stringify(recipe)));
    const dependencyRecord = root.writeEvidence('dependencies.json', Buffer.from(JSON.stringify({ schemaVersion: 1, ...legal })));
    const payloadRecords = [...root.records.values()].sort((a, b) => a.path.localeCompare(b.path));
    const build = {
      profile: 'release',
      target: policy.target,
      locked: true,
      offline: true,
      defaultFeatures: false,
      features: [...policy.features],
      configuration: 'src-tauri/tauri.private.conf.json',
      frontend: 'dist/hybrid-private',
      cargoLockSha256: sha256(fs.readFileSync(path.join(repository, 'rust/Cargo.lock'))),
      npmLockSha256: sha256(fs.readFileSync(path.join(repository, 'package-lock.json'))),
      recipe: recipeRecord,
      dependencyTree: archive,
      dependencies: dependencyRecord
    };
    const manifest = {
      schemaVersion: 1,
      channel: policy.channel,
      identifier: policy.identifier,
      version: configuration.version,
      fixture: false,
      source,
      build,
      payload: payloadRecords,
      evidence: { frontendFiles: frontend, runtime: null }
    };
    const payloadRoot = root.payloadRoot;
    verifyPeClosure(payloadRoot, payloadRecords);
    const checked = verifyPayload(payloadRoot, payloadRecords);
    verifyDependencies(manifest, evidenceRoot, payloadRecords, repository);
    requireValue(JSON.stringify(scanFiles(inputs.frontend)) === JSON.stringify(frontend), 'private-frontend-changed');
    requireValue(sha256(fs.readFileSync(inputs.executable)) === artifactHash(payloadRecords), 'release-executable-changed');
    const counts = { payload: payloadRecords.length, rust: legal.rust.length, javascript: legal.javascript.length, native: legal.native.length };
    if (checkOnly) return { root, counts, tree, inventory: payloadRecords, verified: checked };
    if (candidate) {
      const marker = {
        schemaVersion: 1, kind: 'hybrid-private-acceptance-candidate', fixture: false,
        status: 'not-tested', artifactSha256: artifactHash(payloadRecords),
        sourceSealSha256: recipe.sourceSealSha256, checks: []
      };
      manifest.evidence.runtime = root.writeEvidence('runtime-candidate.json', Buffer.from(JSON.stringify(marker)));
      validateManifest(manifest);
      verifyCandidate({ manifest, payloadRoot, evidenceRoot, repository });
      const frozen = sourceSnapshot();
      requireValue(sameSource(source, frozen), 'source-changed-during-staging');
      return { root, manifest, counts, payloadRoot, evidenceRoot, tree, inventory: payloadRecords, frozen, candidate: true };
    }
    requireValue(runtimeReport, 'runtime-evidence-required');
    manifest.evidence.runtime = copyRuntime(runtimeReport, evidenceRoot, artifactHash(payloadRecords), recipe.sourceSealSha256);
    validateManifest(manifest);
    const runtime = JSON.parse(fs.readFileSync(path.join(evidenceRoot, 'runtime-report.json'), 'utf8'));
    if (localBeta) verifyLocalBetaRuntime(runtime, manifest, evidenceRoot);
    else verifyRuntime(runtime, manifest, evidenceRoot);
    const frozen = sourceSnapshot();
    requireValue(sameSource(source, frozen), 'source-changed-during-staging');
    return { root, manifest, counts, payloadRoot, evidenceRoot, tree, inventory: payloadRecords, frozen };
  } catch (error) {
    fs.rmSync(path.dirname(root.payloadRoot), { recursive: true, force: true });
    throw error;
  }
}

function main(arguments_) {
  const options = {};
  let check = false;
  let candidate = false;
  let localBeta = false;
  for (let index = 0; index < arguments_.length; index += 1) {
    const name = arguments_[index];
    if (name === '--check' || name === '--candidate' || name === '--local-beta') {
      requireValue(name === '--check' ? !check : name === '--candidate' ? !candidate : !localBeta, 'arguments-rejected');
      if (name === '--check') check = true;
      else if (name === '--candidate') candidate = true;
      else localBeta = true;
      continue;
    }
    requireValue(['--stage', '--runtime-report'].includes(name) && arguments_[index + 1] && !options[name], 'arguments-rejected');
    options[name] = arguments_[index + 1];
    index += 1;
  }
  requireValue(check !== Boolean(options['--stage']), 'check-or-stage-required');
  requireValue(!candidate || !options['--runtime-report'], 'candidate-runtime-not-allowed');
  requireValue(!localBeta || !candidate && !check && Boolean(options['--runtime-report']), 'local-beta-runtime-required');
  if (check) {
    requireValue(!options['--runtime-report'] && !candidate, 'check-runtime-not-allowed');
    const result = assemble({ runtimeReport: null, checkOnly: true });
    try {
      process.stdout.write(JSON.stringify({ mode: 'check', ...result.counts, runtime: 'not-tested', manifestWritten: false }) + '\n');
    } finally {
      fs.rmSync(path.dirname(result.root.payloadRoot), { recursive: true, force: true });
    }
    return;
  }
  const output = noReparseChain(options['--stage'], true);
  requireValue(!fs.existsSync(output), 'stage-directory-must-be-new');
  requireValue(path.resolve(output).startsWith(path.resolve(repository, 'release') + path.sep), 'stage-directory-must-be-under-release');
  const result = assemble({ runtimeReport: options['--runtime-report'], checkOnly: false, candidate, localBeta, tempParent: path.dirname(output) });
  const temp = path.dirname(result.root.payloadRoot);
  const manifestBytes = Buffer.from(JSON.stringify(result.manifest));
  fs.writeFileSync(path.join(temp, 'manifest.json'), manifestBytes, { flag: 'wx' });
  fs.mkdirSync(path.dirname(output), { recursive: true });
  fs.renameSync(temp, output);
  let verified;
  try {
    verified = candidate
      ? verifyCandidate({ manifest: result.manifest, payloadRoot: path.join(output, 'payload'), evidenceRoot: path.join(output, 'evidence'), repository })
      : localBeta ? verifyLocalBeta({ manifest: result.manifest, payloadRoot: path.join(output, 'payload'), evidenceRoot: path.join(output, 'evidence'), repository })
      : verifyRelease({ manifest: result.manifest, payloadRoot: path.join(output, 'payload'), evidenceRoot: path.join(output, 'evidence'), repository });
  } catch (error) {
    fs.rmSync(output, { recursive: true, force: true });
    throw error;
  }
  process.stdout.write(JSON.stringify({
    mode: candidate ? 'staged-candidate' : 'staged', candidate, stage: output, manifest: path.join(output, 'manifest.json'), payloadFiles: verified.payload.inventory.length,
    rust: verified.dependencies.rust, javascript: verified.dependencies.javascript, native: verified.dependencies.native,
    runtimeChecks: verified.runtime.checks, sourceSealSha256: sha256(Buffer.from(JSON.stringify(result.manifest.source))),
    signature: 'required', installer: candidate ? 'candidate-not-built' : 'not-built'
  }) + '\n');
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    const reason = /^private-stage-/.test(error.message) ? error.message
      : `private-stage-input-unavailable-or-invalid${process.env.ZABOR_STAGE_DEBUG === '1' ? `:${error.message}` : ''}`;
    process.stderr.write(`${reason}\n`);
    process.exitCode = 1;
  }
}
