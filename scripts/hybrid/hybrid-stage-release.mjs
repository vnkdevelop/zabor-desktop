import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { noReparseChain, policy, runCmd, scanFiles, sha256 } from './hybrid-package.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, '../..');
const cargoHome = process.env.CARGO_HOME || path.join(process.env.USERPROFILE, '.cargo');
const cargo = path.join(cargoHome, 'bin/cargo.exe');
const localAppData = process.env.LOCALAPPDATA;
const npmCacheCandidates = (() => {
  const roots = [];
  const push = value => {
    if (typeof value === 'string' && value.trim()) {
      const candidate = path.join(value.trim(), '_cacache');
      if (!roots.includes(candidate)) roots.push(candidate);
    }
  };
  push(process.env.npm_config_cache);
  push(process.env.NPM_CONFIG_CACHE);
  try {
    const result = spawnSync('npm config get cache', { cwd: repository, shell: true, windowsHide: true, encoding: 'utf8' });
    if (!result.error && result.status === 0) push(result.stdout);
  } catch {}
  if (localAppData) push(path.join(localAppData, 'npm-cache'));
  if (process.env.APPDATA) push(path.join(process.env.APPDATA, 'npm-cache'));
  return roots;
})();
const registryCache = path.join(cargoHome, 'registry/cache');
const registrySource = path.join(cargoHome, 'registry/src');
const gitCheckouts = path.join(cargoHome, 'git/checkouts');
const vendorRoot = path.join(repository, 'rust/vendor');
const limit = 16 * 1024 * 1024;
const licenseName = /^(license|licence|copying|notice|copyright|thirdparty)/i;
const skippedNames = new Set(['target', '.git', 'node_modules', 'test', 'tests']);
const fail = reason => { throw new Error(`hybrid-stage-${reason}`); };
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
  const relative = path.join('content-v2/sha512', digest.slice(0, 2), digest.slice(2, 4), digest.slice(4));
  const archive = npmCacheCandidates.map(root => path.join(root, relative)).find(fs.existsSync);
  requireValue(archive, 'npm-cache-archive-missing');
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

