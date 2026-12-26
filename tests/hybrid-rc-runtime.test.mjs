import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { RcClient } from '../src/renderer/src/hybrid/rc-client.ts';
import * as contract from '../src/renderer/src/hybrid/rc-contract.ts';

const flush = () => new Promise(resolve => setImmediate(resolve));
function deferred() { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; }
const projection = (view = 1, revision = 1) => ({ context: { accountGeneration: 7, viewGeneration: view, owner: 'owner' }, revision,
  target: null, phase: 'inactive', hostActive: false, confined: false, cleanup: 'restored', host: null });
const reference = { handle: 'a'.repeat(32), sourceHandle: 'b'.repeat(32), peer: 'peer' };

function fixture() {
  const calls = [], states = [], failures = [], scheduled = new Map(), listeners = new Set(), nativeChanges = new Set(), visibility = new Set();
  let account = null, hidden = false, next = 0;
  let snapshot = projection();
  let respond = async (command, args) => command === 'rc_state' ? account ? structuredClone(snapshot) : null
    : command === 'rc_close_view' ? { context: args.context, cleanupComplete: true } : undefined;
  const invoke = (command, args) => { calls.push({ command, args }); return respond(command, args); };
  const load = (file, imports) => {
    const source = readFileSync(new URL(`../src/renderer/src/hybrid/${file}`, import.meta.url), 'utf8');
    const output = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }, reportDiagnostics: true });
    assert.equal(output.diagnostics.length, 0);
    const exports = {};
    vm.runInNewContext(output.outputText, { exports, require: name => { if (!(name in imports)) throw new Error(`unexpected import: ${name}`); return imports[name]; },
      window: { dispatchEvent: () => {} }, CustomEvent: class {}, Promise });
    return exports;
  };
  const adapter = load('rc-adapter.ts', { './platform': { invoke }, './rc-client': { RcClient },
    '../services/remoteControl': { RC_OP_START: 1, RC_OP_STOP: 2, RC_OP_RESET: 3, isShortcutSafe: () => true },
    '../store/useAppStore': { useAppStore: { getState: () => ({ setRemoteControlState: value => states.push(value) }) } } });
  const runtime = load('rc-runtime.ts', { './rc-contract.ts': contract, './rc-adapter': adapter });
  const dependencies = { invoke, account: () => account, hidden: () => hidden, failure: error => failures.push(error),
    listenAccount: callback => { listeners.add(callback); return () => listeners.delete(callback); },
    listenNativeChanges: callback => { nativeChanges.add(callback); return () => nativeChanges.delete(callback); },
    listenVisibility: callback => { visibility.add(callback); return () => visibility.delete(callback); },
    schedule: callback => { const id = ++next; scheduled.set(id, callback); return id; }, cancel: handle => scheduled.delete(handle) };
  return { ...runtime, adapter, dependencies, calls, states, failures, scheduled, listeners, nativeChanges, visibility,
    authenticate: () => { account = { generation: 7, owner: 'owner' }; }, logout: () => { account = null; },
    notify: () => { for (const callback of listeners) callback(); },
    nativeChanged: () => { for (const callback of nativeChanges) callback(); },
    hide: () => { hidden = true; for (const callback of visibility) callback(); },
    show: () => { hidden = false; for (const callback of visibility) callback(); },
    snapshot: value => { snapshot = value; }, respond: callback => { respond = callback; },
    tick: () => { const [id, callback] = scheduled.entries().next().value; scheduled.delete(id); callback(); } };
}

test('RC runtime stays idle without changes and coalesces native notifications while a snapshot is pending', async () => {
  const f = fixture();
  const dispose = await f.installNativeRcRuntime(f.dependencies);
  assert.equal(f.calls.length, 0);
  f.authenticate(); f.notify(); await flush();
  assert.equal(f.adapter.nativeRemoteControlState().phase, 'inactive');
  assert.equal(f.calls.length, 1);
  assert.equal(f.scheduled.size, 0);
  const pending = deferred();
  f.respond(command => command === 'rc_state' ? pending.promise : Promise.resolve({ context: projection().context, cleanupComplete: true }));
  f.nativeChanged(); f.nativeChanged();
  assert.equal(f.calls.filter(call => call.command === 'rc_state').length, 2);
  const next = projection(1, 2); pending.resolve(next); await flush();
  assert.equal(f.adapter.nativeRemoteControlState().revision, 2);
  await dispose();
  assert.equal(f.listeners.size, 0); assert.equal(f.nativeChanges.size, 0); assert.equal(f.scheduled.size, 0);
  assert.deepEqual(f.failures, []);
});

test('RC runtime retires current authority immediately on hide and waits for exact cleanup before rebinding', async () => {
  const f = fixture(); f.authenticate();
  f.snapshot({ ...projection(), target: reference });
  const dispose = await f.installNativeRcRuntime(f.dependencies);
  const cleanup = deferred();
  f.respond((command) => command === 'rc_close_view' ? cleanup.promise : Promise.resolve(projection(2)));
  f.hide(); await flush();
  assert.equal(f.calls.at(-1).command, 'rc_close_view');
  const before = f.calls.length;
  f.show(); await flush(); assert.equal(f.calls.length, before);
  cleanup.resolve({ context: projection().context, cleanupComplete: true }); await flush();
  assert.equal(f.adapter.nativeRemoteControlState().context.viewGeneration, 2);
  f.respond(async (_command, args) => ({ context: args.context, cleanupComplete: true }));
  await dispose();
});

test('RC shutdown joins a late uninstalled native view and strict cleanup rejects wrong owner receipts', async () => {
  const f = fixture();
  const dispose = await f.installNativeRcRuntime(f.dependencies);
  const pending = deferred(), cleanup = deferred();
  f.respond(command => command === 'rc_state' ? pending.promise : cleanup.promise);
  f.authenticate(); f.notify(); await flush();
  const first = dispose(); assert.strictEqual(first, dispose());
  let settled = false; void first.then(() => { settled = true; }, () => { settled = true; });
  pending.resolve(projection()); await flush();
  assert.equal(settled, false);
  assert.equal(f.calls.at(-1).command, 'rc_close_view');
  assert.equal(f.adapter.nativeRemoteControlState(), null);
  cleanup.resolve({ context: { ...projection().context, owner: 'foreign' }, cleanupComplete: true });
  await assert.rejects(first, /invalid-native-rc-cleanup-receipt/);
  await assert.rejects(dispose(), /invalid-native-rc-cleanup-receipt/);
  await assert.rejects(f.installNativeRcRuntime(f.dependencies), /already-installed/);
});

test('RC logout clears the installed owner and cannot restore it from old native metadata', async () => {
  const f = fixture(); f.authenticate();
  const dispose = await f.installNativeRcRuntime(f.dependencies);
  f.logout(); f.notify(); await flush();
  assert.equal(f.adapter.nativeRemoteControlState(), null);
  assert.equal(f.calls.filter(call => call.command === 'rc_close_view').length, 1);
  f.nativeChanged(); await flush();
  assert.equal(f.calls.filter(call => call.command === 'rc_state').length, 1);
  await dispose();
});

test('hide revokes immediately during held metadata and a quick restore cannot reuse the closed original context', async () => {
  const f = fixture(); f.authenticate();
  f.snapshot({ ...projection(), target: reference });
  const dispose = await f.installNativeRcRuntime(f.dependencies);
  const poll = deferred(), cleanup = deferred();
  f.respond(command => command === 'rc_state' ? poll.promise : cleanup.promise);
  f.nativeChanged(); await flush();
  f.hide();
  assert.equal(f.calls.at(-1).command, 'rc_close_view');
  f.show(); poll.resolve(projection()); await flush();
  assert.equal(f.calls.filter(call => call.command === 'rc_state').length, 2);
  f.respond(async (command, args) => command === 'rc_state' ? projection(2) : { context: args.context, cleanupComplete: true });
  cleanup.resolve({ context: projection().context, cleanupComplete: true }); await flush();
  assert.equal(f.adapter.nativeRemoteControlState().context.viewGeneration, 2);
  await dispose();
});

test('hiding keeps native host authority through an in-flight snapshot until logout', async () => {
  const f = fixture(); f.authenticate();
  const host = { ...projection(), host: reference };
  f.snapshot(host);
  const dispose = await f.installNativeRcRuntime(f.dependencies);
  const poll = deferred();
  f.respond((command, args) => command === 'rc_state' ? poll.promise : Promise.resolve({ context: args.context, cleanupComplete: true }));
  f.nativeChanged(); await flush();
  f.hide(); poll.resolve({ ...host, revision: 2 }); await flush();
  assert.equal(f.calls.filter(call => call.command === 'rc_close_view').length, 0);
  assert.equal(f.adapter.nativeRemoteControlState().host.handle, reference.handle);
  f.show(); await flush();
  assert.equal(f.adapter.nativeRemoteControlState().revision, 2);
  f.hide(); f.logout(); f.notify(); await flush();
  assert.equal(f.calls.filter(call => call.command === 'rc_close_view').length, 1);
  assert.equal(f.adapter.nativeRemoteControlState(), null);
  await dispose();
});

test('RC commands compose main ACL, exact Session source ownership and native cleanup with native host prerequisites', () => {
  const source = file => readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');
  const main = source('src-tauri/src/main.rs');
  const build = source('src-tauri/build.rs');
  const capability = JSON.parse(source('src-tauri/capabilities/prototype.json'));
  for (const command of ['rc_state', 'rc_select', 'rc_action', 'rc_surface_hints', 'rc_close_view']) {
    assert.ok(build.includes(`"${command}"`));
    assert.ok(capability.permissions.includes(`allow-${command.replaceAll('_', '-')}`));
    const start = main.indexOf(`async fn ${command}(`);
    assert.ok(start > 0);
    assert.match(main.slice(start, main.indexOf('\n}', start)), /authorize\(&window\)\?/);
  }
  const account = source('src-tauri/src/account_bridge.rs');
  assert.match(account, /rc_events\.upgrade\(\).*rc\.event\(&event\)/);
  assert.match(account, /rc_video\.upgrade\(\).*rc\.decoded\(&frame\)/);
  assert.match(account, /session\.rc\.retire\(\)/);
  assert.match(account, /rc\.owner_joined\(application\.is_ok\(\)\)/);
  const registry = source('src-tauri/src/rc_registry.rs');
  assert.match(registry, /frame\.lease\.belongs_to\(&source\)/);
  assert.match(registry, /application\.shared_intents\(\)/);
  assert.doesNotMatch(registry, /CriticalIntents::default|send_remote_control|MediaEngine::new/);
  const surface = source('src/renderer/src/hybrid/rc-surface.ts');
  assert.match(surface, /current\.target\?\.handle !== reference\.handle/);
  assert.match(surface, /document\.hasFocus\(\)/);
  assert.match(surface, /Object\.values\(store\.modals\)\.some\(Boolean\)/);
  assert.doesNotMatch(surface, /Date\.now|decodedAt|ClipCursor|requestPointerLock|setRemoteControlState/);
  assert.match(account, /session\.rc\.prepare_host\(action\.context\(\)\.account_generation/);
  assert.match(source('scripts/hybrid/prototype-build.mjs'), /disabled=\{controlDisabled\}/);
});

test('transient rc-stale, rc-queue-full and rc-prerequisite errors release without triggering failure toast', async () => {
  for (const code of ['rc-stale', 'rc-queue-full', 'rc-prerequisite']) {
    const f = fixture();
    f.respond(() => { throw new Error(code); });
    const dispose = await f.installNativeRcRuntime(f.dependencies);
    f.authenticate();
    f.notify();
    await flush();
    assert.deepEqual(f.failures, []);
    f.respond(async (command, args) => command === 'rc_close_view' ? { context: args.context, cleanupComplete: true } : projection(2));
    f.tick();
    await flush();
    assert.equal(f.adapter.nativeRemoteControlState().context.viewGeneration, 2);
    assert.equal(f.scheduled.size, 0);
    assert.deepEqual(f.failures, []);
    await dispose();
  }
});
