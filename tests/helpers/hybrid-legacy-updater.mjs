import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { join } from 'node:path';
import { Readable, Writable } from 'node:stream';
import { createContext, runInContext } from 'node:vm';
import ts from 'typescript';

export const LEGACY_COMMIT = 'a4934d378a498fadecbd680e381bad794546634e';
export const LEGACY_UPDATE_ARGUMENTS = ['/S', '--updated', '--keep-app-data', '--force-run'];

export function legacyUpdater({ release, installer = Buffer.from('owned-legacy-update-fixture'), signer = '', signature = { status: 'Valid', subject: '' } }) {
  const source = execFileSync('cmd.exe', ['/d', '/c', 'git', 'show', `${LEGACY_COMMIT}:src/main/updater.ts`], { encoding: 'utf8' });
  assert.ok(source.includes("const setupAsset = assets.find("));
  assert.ok(source.includes("const installerArgs = ['/S', '--updated', '--keep-app-data', '--force-run'];"));
  const handlers = new Map();
  const effects = [];
  const files = new Map();
  const timers = [];
  const temp = join('C:\\', 'owned-hybrid-updater-fixture');
  const resources = join(temp, 'resources');
  const elevate = join(resources, 'elevate.exe');
  files.set(elevate, Buffer.from('not-an-executable'));
  files.set(join(resources, 'ZaborUpdater.exe'), Buffer.from('not-an-executable'));
  let destroyed = false;
  const window = {
    isDestroyed: () => destroyed,
    destroy: () => { destroyed = true; effects.push({ type: 'window-destroy' }); },
    webContents: { send: (channel, payload) => effects.push({ type: 'event', channel, payload }) }
  };
  const app = {
    getVersion: () => '3.7.1',
    getPath: name => { assert.equal(name, 'temp'); return temp; },
    getAppPath: () => join(temp, 'app'),
    releaseSingleInstanceLock: () => effects.push({ type: 'release-single-instance' }),
    exit: code => effects.push({ type: 'app-exit', code })
  };
  const fs = {
    existsSync: path => files.has(path),
    mkdirSync: () => undefined,
    rmSync: path => {
      effects.push({ type: 'remove', path });
      for (const key of files.keys()) if (key === path || key.startsWith(path + '\\')) files.delete(key);
    },
    writeFileSync: (path, value) => files.set(path, Buffer.from(value)),
    copyFileSync: (from, to) => { assert.ok(files.has(from)); files.set(to, files.get(from)); },
    createReadStream: path => { assert.ok(files.has(path)); return Readable.from([files.get(path)]); },
    createWriteStream: path => {
      const chunks = [];
      files.set(path, Buffer.alloc(0));
      return new Writable({
        write(chunk, _encoding, next) { chunks.push(Buffer.from(chunk)); next(); },
        final(next) { files.set(path, Buffer.concat(chunks)); next(); }
      });
    }
  };
  const childProcess = {
    spawn(executable, args, options) {
      effects.push({ type: 'spawn', executable, args: [...args], options });
      const child = new EventEmitter();
      child.unref = () => undefined;
      return child;
    },
    execFile(executable, args, options, callback) {
      effects.push({ type: 'signature-check', executable, args, options });
      callback(null, JSON.stringify(signature));
    }
  };
  const exports = {};
  const dependencies = {
    electron: {
      app,
      BrowserWindow: { getAllWindows: () => [window] },
      shell: { openExternal: async () => undefined, openPath: async () => undefined },
      ipcMain: { handle: (name, handler) => { assert.ok(!handlers.has(name)); handlers.set(name, handler); } }
    },
    path: { join },
    fs,
    child_process: childProcess,
    crypto: { createHash }
  };
  const context = createContext({
    exports,
    require: name => { assert.ok(Object.hasOwn(dependencies, name), name); return dependencies[name]; },
    process: { platform: 'win32', pid: 12345, arch: 'x64', resourcesPath: resources },
    __ZABOR_UPDATE_SIGNER__: signer,
    Buffer,
    AbortController,
    URL,
    console: { warn: () => undefined },
    setTimeout: callback => { timers.push(callback); return { unref() {} }; },
    fetch: async url => {
      effects.push({ type: 'fetch', url });
      if (url === 'https://api.github.com/repos/vnkdevelop/zabor-desktop/releases/latest') {
        return { ok: true, json: async () => structuredClone(release) };
      }
      assert.ok(release.assets.some(asset => asset.browser_download_url === url), 'only owned release fixture URLs');
      let read = false;
      return {
        ok: true,
        headers: { get: name => name === 'content-length' ? String(installer.length) : null },
        body: { getReader: () => ({ read: async () => read ? { done: true } : (read = true, { done: false, value: installer }) }) }
      };
    }
  });
  const javascript = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } }).outputText;
  runInContext(javascript, context, { filename: 'immutable-3.7.1-updater.js', timeout: 1000 });
  exports.setupUpdater(() => window);
  return {
    effects,
    files,
    timers,
    elevate,
    check: () => handlers.get('check-for-updates')(),
    snapshot: () => handlers.get('get-update-status')(),
    download: (url, version) => handlers.get('start-update-download')({}, url, version),
    install: () => handlers.get('install-update')()
  };
}
