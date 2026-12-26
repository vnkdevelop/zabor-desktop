import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { RcClient } from '../src/renderer/src/hybrid/rc-client.ts';

const flush = () => new Promise(resolve => setImmediate(resolve));
function deferred() { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; }
const initial = () => ({ context: { accountGeneration: 7, viewGeneration: 11, owner: 'owner' }, revision: 1,
  target: { handle: '1'.padStart(32, '0'), sourceHandle: '2'.padStart(32, '0'), peer: 'peer' },
  phase: 'ready', hostActive: false, confined: true, cleanup: 'pending', host: null });
const receipt = action => ({ context: action.context, handle: action.handle, sourceHandle: action.sourceHandle, sequence: action.sequence, kind: 'submitted' });

function fixture(transport = async (_command, args) => args.action ? receipt(args.action) : { context: args.context, cleanupComplete: true }, bind = true) {
  const exports = {}, calls = [], states = [], events = [];
  const source = readFileSync(new URL('../src/renderer/src/hybrid/rc-adapter.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }, reportDiagnostics: true });
  assert.equal(compiled.diagnostics.length, 0);
  vm.runInNewContext(compiled.outputText, { exports, window: { dispatchEvent: event => events.push(event) },
    CustomEvent: class { constructor(type, options) { this.type = type; this.detail = options.detail; } },
    require: name => {
      if (name === './platform') return { invoke: (command, args) => { calls.push({ command, args }); return transport(command, args); } };
      if (name === '../store/useAppStore') return { useAppStore: { getState: () => ({ setRemoteControlState: value => states.push(value) }) } };
      if (name === '../services/remoteControl') return { RC_OP_START: 1, RC_OP_STOP: 2, RC_OP_RESET: 3, isShortcutSafe: (_vk, modifiers) => !modifiers.win };
      if (name === './rc-client') return { RcClient };
      throw new Error('unexpected-rc-adapter-import: ' + name);
    }
  });
  if (bind) exports.bindNativeRemoteControl(initial(), () => true);
  return { ...exports, calls, states, events };
}

test('RC facade uses the existing local IPC and retains native peer authority and shortcut filtering', async () => {
  const f = fixture();
  assert.equal(f.states.at(-1).isControlling, true);
  assert.throws(() => f.nativeRemoteControl.sendViewerMove('foreign', 0.5, 0.5), /native-rc-reference-required/);
  f.nativeRemoteControl.sendViewerKey('peer', 65, true, 8);
  assert.equal(f.calls.length, 0);
  f.nativeRemoteControl.sendViewerKey('peer', 65, false, 8);
  await flush();
  assert.equal(f.calls[0].command, 'rc_action');
  assert.equal(f.calls[0].args.action.handle, initial().target.handle);
  assert.equal(f.calls[0].args.action.operation.input.down, false);
  await f.releaseNativeRemoteControl();
  assert.equal(f.states.at(-1).isHostActive, false);
});

test('RC facade retains one release promise and forbids replacement until original input and cleanup finish', async () => {
  const input = deferred(), cleanup = deferred();
  const f = fixture((command) => command === 'rc_action' ? input.promise : cleanup.promise);
  f.nativeRemoteControl.sendViewerKey('peer', 65, true);
  const first = f.releaseNativeRemoteControl(), second = f.releaseNativeRemoteControl();
  try {
    assert.strictEqual(first, second);
    assert.throws(() => f.bindNativeRemoteControl(initial(), () => true), /native-rc-owner-already-bound/);
    let completed = false;
    void second.then(() => { completed = true; });
    cleanup.resolve({ context: initial().context, cleanupComplete: true }); await flush();
    assert.equal(completed, false);
    assert.equal(f.calls.filter(call => call.command === 'rc_close_view').length, 1);
    input.resolve(receipt(f.calls[0].args.action));
    await first;
    assert.equal(f.states.at(-1).isControlling, false);
    f.bindNativeRemoteControl(initial(), () => true);
    await f.releaseNativeRemoteControl();
    assert.equal(f.calls.filter(call => call.command === 'rc_close_view').length, 2);
  } finally {
    cleanup.resolve({ context: initial().context, cleanupComplete: true }); input.resolve({});
    await Promise.allSettled([first, second]);
  }
});

test('RC facade preserves failed native cleanup on repeated release and never admits a replacement owner', async () => {
  const cleanup = deferred(), failure = new Error('native-rc-cleanup-failed');
  const f = fixture(() => cleanup.promise);
  const first = f.releaseNativeRemoteControl();
  cleanup.reject(failure);
  await assert.rejects(first, error => error === failure);
  await assert.rejects(f.releaseNativeRemoteControl(), error => error === failure);
  assert.throws(() => f.bindNativeRemoteControl(initial(), () => true), /native-rc-owner-already-bound/);
  assert.equal(f.calls.filter(call => call.command === 'rc_close_view').length, 1);
  assert.equal(f.states.length, 1);
});

test('empty RC release cannot asynchronously clear a subsequently bound native owner', async () => {
  const f = fixture(undefined, false);
  const empty = f.releaseNativeRemoteControl();
  f.bindNativeRemoteControl(initial(), () => true);
  assert.equal(f.states.at(-1).isControlling, true);
  await empty;
  assert.equal(f.states.at(-1).isControlling, true);
  assert.equal(f.calls.length, 0);
  await f.releaseNativeRemoteControl();
});
