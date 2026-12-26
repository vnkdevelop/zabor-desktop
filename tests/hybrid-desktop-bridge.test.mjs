import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { PrivateUpdateClient } from '../src/renderer/src/hybrid/private-update-client.ts';

function deferred() {
  let resolve, reject;
  const promise = new Promise((a, b) => { resolve = a; reject = b; });
  return { promise, resolve, reject };
}

function settings() { return { openAtLogin: false, minimizeToTray: true, relayOnly: true, trayReady: true }; }
function reply(kind, extra = {}) { return { generation: 7, result: { kind, ...extra } }; }

function fixture() {
  const exports = {};
  const listeners = new Map(), calls = [], removed = [], errors = [];
  const eventHandlers = new Map();
  let handler = async (_command, args) => {
    const kind = args?.request?.kind;
    if (kind === 'snapshot') return reply('snapshot', { settings: settings() });
    if (kind === 'before-quit-ready') return reply('before-quit-ready');
    if (kind === 'renderer-ready') return reply('renderer-ready');
    if (kind === 'before-quit-failed') return reply('before-quit-failed');
    if (kind === 'close') return reply('hidden');
    if (kind === 'quit') return reply('closed');
    return { protocol: 1, mode: 'ui-prototype', version: 'fixture', minimized: false, maximized: false };
  };
  const transport = async (command, args) => { calls.push({ command, args }); return handler(command, args); };
  const window = {
    __TAURI__: { core: { invoke: transport }, event: { listen: async (name, callback) => {
      listeners.set(name, callback);
      return () => { removed.push(name); listeners.delete(name); };
    } } },
    addEventListener: (name, callback) => eventHandlers.set(name, callback),
    removeEventListener: name => eventHandlers.delete(name)
  };
  const document = { hidden: false, addEventListener: () => {}, removeEventListener: () => {} };
  const source = readFileSync(new URL('../src/renderer/src/hybrid/platform.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }, reportDiagnostics: true });
  assert.equal(compiled.diagnostics.length, 0);
  vm.runInNewContext(compiled.outputText, { exports, window, document, require: name => {
    if (name === './private-update-client') return { PrivateUpdateClient };
    assert.equal(name, './prototype');
    return { prototypeFacade: value => value, inactiveSubscription: () => () => {}, reportPrototypeError: error => errors.push(error), reportDesktopError: error => errors.push(error) };
  } });
  return { ...exports, window, document, listeners, eventHandlers, calls, removed, errors, transport,
    setHandler: value => { handler = value; }, client: new exports.DesktopClient(7, transport),
    info: { protocol: 1, mode: 'ui-prototype', version: 'fixture', maximized: false, minimized: false, desktop: { protocol: 1, generation: 7 } } };
}

test('desktop metadata validates the native contract and ordinary prototype installs no desktop hooks', async () => {
  const f = fixture();
  for (const generation of [0, -1, 0x100000000, 1.5, NaN]) assert.throws(() => new f.DesktopClient(generation, f.transport));
  await assert.rejects(f.installPlatform({ ...f.info, desktop: { protocol: 2, generation: 7 } }), /desktop-contract-invalid/);
  const dispose = await f.installPlatform({ ...f.info, desktop: undefined });
  assert.equal(f.window.windowControls.getAutoLaunch, undefined);
  assert.deepEqual([...f.listeners.keys()], ['probe-window-minimized', 'probe-window-hidden']);
  dispose();
});

test('standard hybrid keeps native desktop close semantics and uses only its own one-click updater', async () => {
  const f = fixture();
  const info = { ...f.info, mode: 'hybrid-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return info;
    if (command === 'desktop_state') return { protocol: 1, generation: 7 };
    if (command === 'desktop_action' && args.request.kind === 'renderer-ready') return reply('renderer-ready');
    if (command === 'desktop_window_close') return { kind: args.explicit ? 'closed' : 'hidden' };
    if (command === 'standard_update_action') {
      if (args.request.kind === 'check') return { updateAvailable: false, currentVersion: info.version };
      if (args.request.kind === 'snapshot') return { status: 'idle', updateInfo: null, progress: null, error: null };
      return { success: true };
    }
    return reply('snapshot', { settings: settings() });
  });
  const dispose = await f.installPlatform(info);
  assert.equal((await f.window.windowControls.checkForUpdates()).updateAvailable, false);
  assert.equal((await f.window.windowControls.getUpdateStatus()).status, 'idle');
  const version = '3.7.2-beta.hybrid.2';
  await f.window.windowControls.startUpdateDownload(`https://github.com/vnkdevelop/zabor-desktop/releases/download/v${version}/ZABOR-Hybrid-Setup-${version}-x64.exe`, version);
  assert.deepEqual(f.calls.filter(value => value.command === 'standard_update_action').map(value => value.args.request.kind), ['check', 'snapshot', 'download', 'install']);
  f.window.windowControls.close();
  f.window.windowControls.quit();
  await new Promise(resolve => setImmediate(resolve));
  const close = f.calls.filter(value => value.command === 'desktop_window_close');
  assert.deepEqual(close.map(value => value.args.explicit), [false, true]);
  assert.equal(f.calls.some(value => value.command === 'private_update_action'), false);
  assert.equal(f.listeners.has('hybrid-private-update-state'), false);
  assert.equal(f.listeners.has('hybrid-standard-update-state'), true);
  dispose();
});

test('ordinary one-click update never installs after download failure or retired renderer completion', async () => {
  for (const retired of [false, true]) {
    const f = fixture();
    const held = deferred();
    const info = { ...f.info, mode: 'hybrid-native' };
    f.setHandler(async (command, args) => {
      if (command === 'probe_info') return info;
      if (command === 'desktop_state') return { protocol: 1, generation: 7 };
      if (command === 'standard_update_action') return held.promise;
      return reply('renderer-ready');
    });
    const dispose = await f.installPlatform(info);
    const version = '3.7.2-beta.hybrid.2';
    const pending = f.window.windowControls.startUpdateDownload(`https://github.com/vnkdevelop/zabor-desktop/releases/download/v${version}/ZABOR-Hybrid-Setup-${version}-x64.exe`, version);
    if (retired) dispose();
    held.resolve({ success: retired, error: retired ? undefined : 'hybrid-update-network' });
    if (retired) await assert.rejects(pending, /retired/);
    else assert.equal((await pending).success, false);
    assert.deepEqual(f.calls.filter(value => value.command === 'standard_update_action').map(value => value.args.request.kind), ['download']);
    if (!retired) dispose();
  }
});

test('private platform refresh rebinds the exact native desktop generation and rejects old visibility events', async () => {
  const f = fixture();
  let generation = 7;
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return { ...info, desktop: { protocol: 1, generation } };
    if (command === 'desktop_state') return { protocol: 1, generation };
    if (command === 'desktop_action' && args.request.kind === 'renderer-ready') return { generation, result: { kind: 'renderer-ready' } };
    return { generation, result: { kind: 'snapshot', settings: settings() } };
  });
  const dispose = await f.installPlatform(info);
  generation = 8;
  await f.eventHandlers.get('resize')();
  let value, failure;
  try { value = await f.window.windowControls.getAutoLaunch(); } catch (error) { failure = error; }
  f.listeners.get('hybrid-desktop-visibility')({ payload: { generation: 7, hidden: true } });
  const staleHidden = f.isWindowHidden();
  f.listeners.get('hybrid-desktop-visibility')({ payload: { generation: 8, hidden: true } });
  const hidden = f.isWindowHidden();
  dispose();
  assert.equal(failure, undefined);
  assert.equal(value, false);
  assert.equal(staleHidden, false);
  assert.equal(hidden, true);
});

test('logout generation changing between desktop metadata and binding retries without a false save error', async () => {
  const f = fixture(), info = { ...f.info, mode: 'hybrid-native' };
  let generation = 7, retiring = false, notify;
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return { ...info, desktop: { protocol: 1, generation } };
    if (command === 'desktop_state') {
      if (retiring) { retiring = false; generation = null; }
      return { protocol: 1, generation };
    }
    return { generation: args.generation, result: { kind: args.request.kind } };
  });
  const dispose = await f.installPlatform(info, callback => { notify = callback; return () => {}; });
  retiring = true; notify();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.errors.length, 0);
  assert.equal(info.desktop.generation, null);
  assert.equal(f.calls.filter(call => call.command === 'probe_info').length, 3);
  dispose();
});

test('private null-generation close uses only process intent and never an unqualified session action', async () => {
  const f = fixture();
  const info = { ...f.info, mode: 'private-native', desktop: { protocol: 1, generation: null } };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return info;
    if (command === 'desktop_state') return info.desktop;
    assert.equal(command, 'desktop_window_close');
    return { kind: args.explicit ? 'closed' : 'hidden' };
  });
  const dispose = await f.installPlatform(info);
  await assert.rejects(f.window.windowControls.getAutoLaunch(), /desktop-owner-retired/);
  f.window.windowControls.close(); f.window.windowControls.quit();
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(f.calls.filter(call => call.command === 'desktop_window_close').map(call => call.args.explicit), [false, true]);
  assert.equal(f.calls.some(call => call.command === 'desktop_action' || call.command === 'window_action'), false);
  assert.equal(f.errors.length, 0);
  dispose();
});

test('private relay controls use authenticated account receipts instead of desktop stored booleans', async () => {
  const f = fixture(), seen = [], held = deferred();
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return info;
    if (command === 'desktop_state') return info.desktop;
    if (args.request.kind === 'renderer-ready') return reply('renderer-ready');
    return { generation: args.generation, result: { kind: 'snapshot', settings: settings() } };
  });
  const dispose = await f.installPlatform(info, undefined, {
    getRelayOnly: async () => false,
    setRelayOnly: enabled => { seen.push(enabled); return held.promise; }
  });
  const value = await f.window.windowControls.getWebrtcRelayOnly();
  let saved = false;
  let failed;
  const pending = f.window.windowControls.setWebrtcRelayOnly(true).then(() => { saved = true; }, error => { failed = error; });
  await new Promise(resolve => setImmediate(resolve));
  const early = saved;
  held.resolve(true);
  await pending;
  const desktopActions = f.calls.filter(call => call.command === 'desktop_action').length;
  dispose();
  assert.equal(value, false); assert.equal(early, false); assert.equal(saved, true);
  assert.deepEqual(seen, [true]); assert.equal(failed, undefined); assert.equal(desktopActions, 0);
});

test('private relay refuses missing authority, false saves and held disposed receipts without desktop fallback', async () => {
  for (const mode of ['missing', 'false', 'disposed']) {
    const f = fixture(), held = deferred();
    const info = { ...f.info, mode: 'private-native' };
    f.setHandler(async command => command === 'probe_info' ? info : info.desktop);
    const privacy = mode === 'missing' ? undefined : { getRelayOnly: async () => false, setRelayOnly: () => mode === 'false' ? Promise.resolve(false) : held.promise };
    const dispose = await f.installPlatform(info, undefined, privacy);
    const pending = f.window.windowControls.setWebrtcRelayOnly(true);
    const checked = assert.rejects(pending, mode === 'missing' ? /account-privacy-unavailable/ : mode === 'false' ? /account-protocol-invalid/ : /desktop-owner-retired/);
    if (mode === 'disposed') { dispose(); held.resolve(true); }
    await checked;
    assert.equal(f.calls.some(call => call.command === 'desktop_action'), false);
    dispose();
  }
});

test('held private rebind revokes old visibility and quit callback authority before new publication', async () => {
  const f = fixture(), held = deferred(), flushed = deferred();
  let generation = 7, holding = false;
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return { ...info, desktop: { protocol: 1, generation } };
    if (command === 'desktop_state') return holding ? held.promise : { protocol: 1, generation };
    return { generation: args.generation, result: { kind: args.request.kind } };
  });
  const dispose = await f.installPlatform(info);
  f.window.windowControls.onBeforeQuit(() => flushed.promise);
  const notify = f.listeners.get('hybrid-desktop-before-quit');
  notify({ payload: { generation: 7, request: 1 } });
  generation = 8; holding = true;
  const refreshed = f.eventHandlers.get('resize')();
  await new Promise(resolve => setImmediate(resolve));
  f.listeners.get('hybrid-desktop-visibility')({ payload: { generation: 7, hidden: true } });
  const staleHidden = f.isWindowHidden();
  flushed.resolve();
  await new Promise(resolve => setImmediate(resolve));
  const oldAcks = f.calls.filter(call => call.args?.generation === 7 && call.args.request.kind.startsWith('before-quit-')).length;
  held.resolve({ protocol: 1, generation: 8 }); await refreshed;
  dispose();
  assert.equal(staleHidden, false); assert.equal(oldAcks, 0); assert.equal(f.errors.length, 0);
});

test('failed private binding never falls back to old desktop settings authority', async () => {
  const f = fixture();
  let failed = false;
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return info;
    if (command === 'desktop_state') { if (failed) throw new Error('desktop-bind-failed'); return info.desktop; }
    return { generation: args.generation, result: { kind: 'snapshot', settings: settings() } };
  });
  const dispose = await f.installPlatform(info);
  failed = true;
  let rejected = false;
  try { await f.window.windowControls.getAutoLaunch(); } catch { rejected = true; }
  const actions = f.calls.filter(call => call.command === 'desktop_action').length;
  dispose();
  assert.equal(rejected, true); assert.equal(actions, 0);
});

test('disposed held refresh suppresses late desktop errors and keeps account subscription removed', async () => {
  const f = fixture(), held = deferred();
  let holding = false, changed, removed = 0;
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async command => {
    if (command === 'probe_info') return holding ? held.promise : info;
    return info.desktop;
  });
  const dispose = await f.installPlatform(info, callback => { changed = callback; return () => { removed++; }; });
  holding = true; changed();
  const refresh = f.eventHandlers.get('resize')();
  dispose(); held.reject(new Error('late native failure')); await refresh;
  assert.equal(removed, 1); assert.equal(f.errors.length, 0); assert.equal(f.listeners.size, 0);
});

test('private platform refresh uses native window metadata without prototype video counters or fixture flags', async () => {
  const f = fixture();
  const info = { protocol: 1, mode: 'private-native', version: 'fixture', maximized: false, minimized: false,
    runtimeInfo: { kind: 'private-native', startup: 'native-session-resume', profileNamespace: 'zabor-desktop-hybrid-private', credentialStorage: 'native-only' } };
  let maximized = true, minimized = true;
  f.setHandler(async command => {
    assert.equal(command, 'probe_info');
    return { ...info, maximized, minimized };
  });
  const dispose = await f.installPlatform(info);
  const states = [];
  f.window.windowControls.onMaximizeChange(value => states.push(value));
  assert.equal(f.isWindowHidden(), true);
  assert.deepEqual(states, [true]);
  maximized = false; minimized = false;
  await f.eventHandlers.get('resize')();
  assert.equal(f.isWindowHidden(), false);
  assert.deepEqual(states, [true, false]);
  assert.equal('videoFrames' in info, false);
  assert.equal('videoSource' in info, false);
  assert.equal('accountFixture' in info, false);
  assert.equal(await f.window.windowControls.getAppVersion(), 'fixture');
  dispose();
  assert.equal(f.listeners.size, 0);
});

test('desktop snapshot is single-flight metadata-only and never reads paths or secrets', async () => {
  const f = fixture();
  const held = deferred();
  f.setHandler(() => held.promise);
  const first = f.client.snapshot();
  assert.equal(first, f.client.snapshot());
  assert.equal(f.calls.length, 1);
  assert.equal(f.calls[0].command, 'desktop_action');
  assert.equal(JSON.stringify(f.calls[0].args), JSON.stringify({ generation: 7, request: { kind: 'snapshot' } }));
  held.resolve(reply('snapshot', { settings: settings() }));
  assert.equal(JSON.stringify(await first), JSON.stringify(settings()));
});

test('desktop setters wait for exact saved boolean receipts and reject queued acknowledgements', async () => {
  for (const [kind, key] of [['set-auto-launch', 'openAtLogin'], ['set-minimize-to-tray', 'minimizeToTray'], ['set-relay-only', 'relayOnly']]) {
    const f = fixture();
    const held = deferred();
    f.setHandler(() => held.promise);
    let saved = false;
    const pending = f.client.set(kind, true).then(value => { saved = value; return value; });
    await Promise.resolve();
    assert.equal(saved, false);
    held.resolve(reply('saved', { settings: { ...settings(), [key]: true } }));
    assert.equal(await pending, true);
    assert.equal(JSON.stringify(f.calls[0].args), JSON.stringify({ generation: 7, request: { kind, enabled: true } }));
  }
  const f = fixture();
  for (const value of [reply('queued'), reply('saved', { settings: settings() }), { generation: 8, result: { kind: 'saved', settings: { ...settings(), openAtLogin: true } } }]) {
    f.setHandler(async () => value);
    await assert.rejects(f.client.set('set-auto-launch', true), /desktop-(receipt-invalid|save-not-confirmed)/);
  }
});

test('desktop DTO rejects native extras malformed fields and late disposed receipts', async () => {
  for (const value of [reply('snapshot', { settings: { ...settings(), path: 'forbidden' } }), reply('snapshot', { settings: { ...settings(), relayOnly: 'true' } }), { ...reply('snapshot', { settings: settings() }), extra: true }]) {
    const f = fixture();
    f.setHandler(async () => value);
    await assert.rejects(f.client.snapshot(), /desktop-receipt-invalid/);
  }
  const f = fixture(), held = deferred();
  f.setHandler(() => held.promise);
  const pending = f.client.snapshot();
  f.client.dispose();
  held.resolve(reply('snapshot', { settings: settings() }));
  await assert.rejects(pending, /desktop-owner-retired/);
  await assert.rejects(f.client.snapshot(), /desktop-owner-retired/);
});

test('native hidden events are exact-generation scoped and retired listeners cannot change visibility', async () => {
  const f = fixture();
  const dispose = await f.installPlatform(f.info);
  const callback = f.listeners.get('hybrid-desktop-visibility');
  callback({ payload: { generation: 8, hidden: true } });
  assert.equal(f.isWindowHidden(), false);
  callback({ payload: { generation: 7, hidden: true } });
  assert.equal(f.isWindowHidden(), true);
  callback({ payload: { generation: 7, hidden: false } });
  assert.equal(f.isWindowHidden(), false);
  dispose();
  callback({ payload: { generation: 7, hidden: true } });
  assert.equal(f.isWindowHidden(), false);
  assert.equal(f.listeners.size, 0);
});

test('close and explicit quit use different native actions and only terminal ownership replies qualify', async () => {
  const f = fixture();
  assert.equal(await f.client.close(false), 'hidden');
  assert.equal(await f.client.close(true), 'closed');
  assert.deepEqual(f.calls.map(call => call.args.request.kind), ['close', 'quit']);
  f.setHandler(async () => reply('hidden'));
  await assert.rejects(f.client.close(true), /desktop-receipt-invalid/);
});

test('external URLs wait for exact original native boolean receipt and reject malformed or stale results', async () => {
  const f = fixture(), held = deferred();
  f.setHandler(() => held.promise);
  const pending = f.client.openExternal('https://example.com/a?x=1&y=2');
  let settled = false; void pending.then(() => { settled = true; });
  await Promise.resolve();
  assert.equal(settled, false);
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls)), [{ command: 'desktop_action', args: { generation: 7, request: { kind: 'open-external', url: 'https://example.com/a?x=1&y=2' } } }]);
  held.resolve(reply('external-opened', { opened: true }));
  assert.equal(await pending, true);
  f.setHandler(async () => reply('external-opened', { opened: false }));
  assert.equal(await f.client.openExternal('https://example.com/'), false);
  for (const result of [reply('submitted'), reply('external-opened'), reply('external-opened', { opened: 1 }),
    reply('external-opened', { opened: true, url: 'https://example.com/' }), { generation: 8, result: { kind: 'external-opened', opened: true } }]) {
    f.setHandler(async () => result);
    await assert.rejects(f.client.openExternal('https://example.com/'), /desktop-receipt-invalid/);
  }
  const late = deferred(); f.setHandler(() => late.promise);
  const cancelled = f.client.openExternal('https://example.com/'); f.client.dispose();
  late.resolve(reply('external-opened', { opened: true }));
  await assert.rejects(cancelled, /desktop-owner-retired/);
});

test('private chat link facade fails closed on native failure or disposal without prototype browser fallback', async () => {
  const f = fixture();
  assert.equal(await f.client.openExternal(''), false);
  assert.equal(await f.client.openExternal('x'.repeat(2049)), false);
  const disposePrototype = await f.installPlatform(f.info);
  assert.equal(f.window.windowControls.openExternalUrl, undefined);
  disposePrototype();
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return info;
    if (command === 'desktop_state') return info.desktop;
    assert.equal(command, 'desktop_action');
    assert.equal(args.generation, 7);
    return reply('external-opened', { opened: true });
  });
  const dispose = await f.installPlatform(info);
  assert.equal(await f.window.windowControls.openExternalUrl('https://example.com/'), true);
  f.setHandler(async command => {
    if (command === 'probe_info') return info;
    if (command === 'desktop_state') return info.desktop;
    throw new Error('owned-native-unavailable');
  });
  assert.equal(await f.window.windowControls.openExternalUrl('https://example.com/'), false);
  dispose();
  const calls = f.calls.length;
  assert.equal(await f.window.windowControls.openExternalUrl('https://example.com/'), false);
  assert.equal(f.calls.length, calls);
});

test('external link native effect stays inside original desktop lease and validates URL before fixed ShellExecute', () => {
  const platform = readFileSync(new URL('../rust/crates/zabor-desktop-platform/src/external_url.rs', import.meta.url), 'utf8');
  const native = readFileSync(new URL('../src-tauri/src/desktop_native.rs', import.meta.url), 'utf8');
  const registry = readFileSync(new URL('../src-tauri/src/desktop_registry.rs', import.meta.url), 'utf8');
  const main = readFileSync(new URL('../src-tauri/src/main.rs', import.meta.url), 'utf8');
  assert.match(platform, /Url::parse\(value\)/);
  assert.match(platform, /SEE_MASK_NOASYNC \| SEE_MASK_FLAG_NO_UI/);
  assert.match(platform, /lpVerb: w!\("open"\)/);
  assert.match(platform, /ShellExecuteExW\(&mut request\)/);
  assert.doesNotMatch(platform, /Command::new|std::process|lpParameters:|runas|unsafe impl/);
  assert.match(native, /ExternalUrl::parse\(&url\)/);
  assert.match(native, /self\.dispatch\(Admission::Current, move \|ui\| ui\.open_external\(&url\)\)/);
  assert.match(registry, /self\.lease\.run\(false, move \|\| backend\.open_external\(url\)\)/);
  assert.match(main, /Some\("open-external"\)[\s\S]*?!window\.app_handle\(\)\.state::<AccountMode>\(\)\.private_native/);
});

test('old private link click cannot dispatch through a replacement generation or accept a late retired result', async () => {
  const f = fixture(), held = deferred();
  let generation = 7, holding = false;
  const info = { ...f.info, mode: 'private-native' };
  f.setHandler(async (command, args) => {
    if (command === 'probe_info') return holding ? held.promise : { ...info, desktop: { protocol: 1, generation } };
    if (command === 'desktop_state') return { protocol: 1, generation };
    return { generation: args.generation, result: { kind: 'external-opened', opened: true } };
  });
  const dispose = await f.installPlatform(info);
  holding = true;
  const pending = f.window.windowControls.openExternalUrl('https://example.com/');
  generation = 8;
  held.resolve({ ...info, desktop: { protocol: 1, generation } });
  assert.equal(await pending, false);
  assert.equal(f.calls.some(call => call.args?.request?.kind === 'open-external'), false);
  holding = false;
  const late = deferred();
  f.setHandler(async command => command === 'probe_info' ? { ...info, desktop: { protocol: 1, generation } }
    : command === 'desktop_state' ? { protocol: 1, generation } : late.promise);
  const sending = f.window.windowControls.openExternalUrl('https://example.com/');
  await new Promise(resolve => setImmediate(resolve));
  dispose();
  late.resolve({ generation: 8, result: { kind: 'external-opened', opened: true } });
  assert.equal(await sending, false);
});

test('before-quit callbacks precede acknowledgement and duplicate wrong-owner events never acknowledge', async () => {
  const f = fixture();
  const dispose = await f.installPlatform(f.info);
  const held = deferred(), observed = [];
  f.window.windowControls.onBeforeQuit(() => { observed.push('callback'); return held.promise; });
  const notify = f.listeners.get('hybrid-desktop-before-quit');
  notify({ payload: { generation: 8, request: 1 } });
  notify({ payload: { generation: 7, request: 1 } });
  notify({ payload: { generation: 7, request: 1 } });
  assert.deepEqual(observed, ['callback']);
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'before-quit-ready').length, 0);
  held.resolve();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'before-quit-ready').length, 1);
  dispose();
  notify({ payload: { generation: 7, request: 2 } });
  assert.deepEqual(observed, ['callback']);
});

test('callback failure or disposed listener never fabricates before-quit acknowledgement', async () => {
  const f = fixture();
  const dispose = await f.installPlatform(f.info);
  f.window.windowControls.onBeforeQuit(() => { throw new Error('owned callback failure'); });
  f.listeners.get('hybrid-desktop-before-quit')({ payload: { generation: 7, request: 1 } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'before-quit-ready').length, 0);
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'before-quit-failed').length, 1);
  assert.equal(f.errors.length, 1);
  dispose();
});

test('private updater subscriptions publish native terminal state once and retire all late callbacks', async () => {
  const f = fixture();
  const dispose = await f.installPlatform({ ...f.info, mode: 'private-native' });
  const downloaded = [], errors = [];
  f.window.windowControls.onUpdateDownloaded(value => downloaded.push(value));
  f.window.windowControls.onUpdateError(error => errors.push(error));
  const notify = f.listeners.get('hybrid-private-update-state');
  const state = { status: 'downloaded', updateInfo: null, progress: null, error: null };
  notify({ payload: state });
  notify({ payload: state });
  assert.equal(downloaded.length, 1);
  assert.equal(downloaded[0].filePath, 'private-native:staged-installer');
  notify({ payload: { ...state, status: 'error', error: 'private-update-payload-mismatch' } });
  assert.deepEqual(errors, ['private-update-payload-mismatch']);
  dispose();
  notify({ payload: { ...state, status: 'error', error: 'late' } });
  assert.deepEqual(errors, ['private-update-payload-mismatch']);
  assert.ok(f.removed.includes('hybrid-private-update-state'));
});

test('native helper has no second profile writer registry subprocess or unowned shutdown path', () => {
  const source = readFileSync(new URL('../src-tauri/src/desktop_bridge.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(source, /Profile::open|write_settings|read_settings|std::fs|std::process|Command::new|configure_autostart_named|reconcile_autostart_named/);
  assert.ok(source.includes('self.owner.persist_durable(change).await?'));
  assert.ok(source.includes('pub fn persist_original_desktop('));
  assert.ok(source.includes('preferences.local_save(&profile)'));
  assert.ok(source.includes('preferences.wait_local(receipt).await'));
  assert.ok(source.includes('let shutdown = self.owner.shutdown().await'));
  assert.ok(source.includes('pub const AUTOSTART_VALUE_NAME: &str = "zabor-hybrid-private"'));
  assert.ok(source.includes(' --minimized'));
});

test('native desktop ownership uses exact session admission and retains the original cleanup', () => {
  const owner = readFileSync(new URL('../src-tauri/src/account_desktop.rs', import.meta.url), 'utf8');
  const account = readFileSync(new URL('../src-tauri/src/account_bridge.rs', import.meta.url), 'utf8');
  const desktop = readFileSync(new URL('../src-tauri/src/desktop_bridge.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(owner, /Application::start|AudioPreferences::new|Profile::open|write_settings|std::fs|std::process/);
  assert.ok(owner.includes('Arc::ptr_eq(current, &self.session)'));
  assert.ok(owner.includes('Arc::ptr_eq(current, &owner.session)'));
  assert.ok(owner.includes('owner.session.cleanup.get().cloned()'));
  assert.ok(owner.includes('cleanup.wait().await'));
  assert.ok(account.includes('cleanup: OnceLock<Arc<Cleanup>>'));
  assert.ok(account.includes('state.cleanup = Some(session.begin_cleanup(close, logout))'));
  assert.ok(desktop.includes('admission.commit(&mut || {'));
  assert.ok(desktop.includes('if notify && !self.owner.current()'));
});

test('process desktop registry drains scopes without substituting account shutdown or another writer', () => {
  const registry = readFileSync(new URL('../src-tauri/src/desktop_registry.rs', import.meta.url), 'utf8');
  const bridge = readFileSync(new URL('../src-tauri/src/desktop_bridge.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(registry, /owner\.shutdown|Application::start|AudioPreferences::new|Profile::open|write_settings|std::process/);
  assert.ok(registry.includes('self.desktop.seal_for_retirement()'));
  assert.ok(registry.includes('self.lease.revoke()'));
  assert.ok(registry.includes('self.lease.wait_for_drain().await'));
  assert.ok(registry.includes('binding.owner.commit(&mut || { state.current = Some(binding.clone()); true })'));
  assert.ok(registry.includes('transition.owner.same_session(&owner)'));
  assert.ok(registry.includes('acknowledgement.key == (generation, request)'));
  assert.ok(registry.includes('impl Drop for Registry'));
  assert.ok(bridge.includes('.rollback_autostart(AUTOSTART_VALUE_NAME, replacement, previous)'));
});

test('native desktop effects use session permits, actual window callbacks and exact destruction receipts', () => {
  const native = readFileSync(new URL('../src-tauri/src/desktop_native.rs', import.meta.url), 'utf8');
  const owner = readFileSync(new URL('../src-tauri/src/account_desktop.rs', import.meta.url), 'utf8');
  const account = readFileSync(new URL('../src-tauri/src/account_bridge.rs', import.meta.url), 'utf8');
  const platform = readFileSync(new URL('../rust/crates/zabor-desktop-platform/src/autostart.rs', import.meta.url), 'utf8');
  assert.doesNotMatch(native, /std::process|Command::new|Application::start|AudioPreferences::new|Profile::open|write_settings/);
  assert.ok(native.includes('lease.current(|| edit(window.as_ref()))'));
  assert.ok(native.includes('self.window.app_handle().run_on_main_thread(task)'));
  assert.ok(native.includes('self.window.destroy().map_err'));
  assert.ok(native.includes('destroyed.changed().await'));
  assert.ok(native.includes('lease.notification(move ||'));
  assert.ok(owner.includes('self.session.desktop_effects.begin()?'));
  assert.ok(account.includes('session.desktop_effects.wait().await'));
  assert.ok(native.includes('autostart::compare_exchange(AUTOSTART_VALUE_NAME'));
  assert.ok(platform.includes('RegCreateKeyTransactedW'));
  assert.ok(platform.includes('CommitTransaction(transaction.handle)'));
  assert.ok(platform.includes('RollbackTransaction(self.handle)'));
});

test('durable original writer acceptance is independent of current renderer authority and gates rollback', () => {
  const source = readFileSync(new URL('../src-tauri/src/desktop_bridge.rs', import.meta.url), 'utf8');
  const persistence = source.slice(source.indexOf('pub(crate) fn persist_admitted_desktop('), source.indexOf('pub trait Backend:'));
  assert.equal((persistence.match(/admission\.commit/g) ?? []).length, 2);
  assert.ok(persistence.includes('preferences.wait_local(receipt).await.map_err(|_| Error::Storage)'));
  const save = source.slice(source.indexOf('async fn save('), source.indexOf('fn reply('));
  assert.match(save, /self\.owner\.persist_durable\(change\)\.await\?;\s+durable = true;/);
  assert.ok(save.includes('registry.filter(|_| !durable)'));
  assert.ok(save.indexOf('durable = true;') < save.indexOf('self.change_current(change)?'));
  assert.ok(save.indexOf('self.change_current(change)?') < save.indexOf('self.snapshot().await?'));
  assert.ok(persistence.includes('preferences.save_desktop(&profile, "openAtLogin", value)'));
  const writer = readFileSync(new URL('../rust/crates/zabor-native/src/audio_preferences/local_save.rs', import.meta.url), 'utf8');
  assert.ok(writer.includes('state.local_desktop_save.is_some() || completed.failed || completed.closed'));
  assert.ok(writer.includes('state.desktop.open_at_login = save.previous.open_at_login'));
  assert.ok(writer.includes('state.local_desktop_save = None'));
  const registry = readFileSync(new URL('../src-tauri/src/desktop_registry.rs', import.meta.url), 'utf8');
  const cleanup = registry.slice(registry.indexOf('pub(crate) fn cleanup<T>'), registry.indexOf('pub(crate) fn terminal<T>'));
  assert.ok(cleanup.includes('Operation { lease: self.clone(), completed: false }'));
  assert.ok(cleanup.indexOf('};\n        let result = edit();') > 0);
  assert.ok(cleanup.includes('operation.complete(result.as_ref().err().copied())'));
});

test('desktop recovery precedes publication and cannot use renderer metadata or a second writer', () => {
  const bridge = readFileSync(new URL('../src-tauri/src/desktop_bridge.rs', import.meta.url), 'utf8');
  const registry = readFileSync(new URL('../src-tauri/src/desktop_registry.rs', import.meta.url), 'utf8');
  const writer = readFileSync(new URL('../rust/crates/zabor-native/src/audio_preferences/local_save.rs', import.meta.url), 'utf8');
  const recovery = bridge.slice(bridge.indexOf('pub(crate) async fn recover('), bridge.indexOf('async fn save('));
  assert.ok(recovery.includes('preferences.durable_desktop(self.owner.profile().clone()).await'));
  assert.ok(recovery.includes('stored != self.command'));
  assert.doesNotMatch(recovery, /persist_durable|write_settings|rollback_autostart|serde_json|std::process/);
  assert.ok(registry.indexOf('binding.desktop.recover().await') < registry.indexOf('state.current = Some(binding.clone())'));
  assert.ok(registry.includes('transition.lease.get()'));
  const durable = writer.slice(writer.indexOf('pub async fn durable_desktop('), writer.indexOf('pub fn local_save('));
  assert.ok(durable.indexOf('self.wait_local(save).await?') < durable.indexOf('profile.read_settings()'));
  assert.ok(durable.includes('state.desktop != desktop'));
  assert.doesNotMatch(durable, /write_settings|Profile::open|AudioPreferences::new/);
});
