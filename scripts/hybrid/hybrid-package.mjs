import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
export const policy = JSON.parse(fs.readFileSync(path.join(here, 'hybrid-policy.json'), 'utf8'));
export const toolchain = JSON.parse(fs.readFileSync(path.join(here, 'hybrid-toolchain.json'), 'utf8'));
const reserved = /^(con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\.|$)/i;
const digestPattern = /^[a-f0-9]{64}$/;
export const sha256 = bytes => crypto.createHash('sha256').update(bytes).digest('hex');
const fail = reason => { throw new Error(`hybrid-package-${reason}`); };
const requireValue = (condition, reason) => { if (!condition) fail(reason); };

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
    const error = new Error('hybrid-package-command-failed');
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

export function verifyProductionFrontend(root) {
  const inventory = scanFiles(root);
  let jsFiles = 0;
  let chatInstalledCount = 0;
  let chatUnavailableCount = 0;
  for (const record of inventory) {
    requireValue(/^(index\.html|assets\/[a-zA-Z0-9_-]+\.(js|css))$/.test(record.path), 'production-frontend-file-rejected');
    const text = readRecord(root, record).toString('utf8');
    requireValue(!/prototype-owner|prototype-friend|prototype-channel|prototype-video-[0-2]|data-native-probe-owner|data-hybrid-prototype|receiver-fixture|invalid-hybrid-prototype-route/.test(text), 'production-frontend-fixture-rejected');
    if (record.path.endsWith('.js')) {
      jsFiles++;
      chatInstalledCount += (text.match(/native-chat-already-installed/g) || []).length;
      chatUnavailableCount += (text.match(/native-chat-unavailable/g) || []).length;
    }
  }
  requireValue(inventory.some(record => record.path === 'index.html') && jsFiles > 0, 'production-frontend-incomplete');
  requireValue(chatInstalledCount === 1 && chatUnavailableCount === 1, 'production-frontend-duplicate-module');
  return inventory;
}
