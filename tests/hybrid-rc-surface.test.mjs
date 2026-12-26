import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import * as contract from '../src/renderer/src/hybrid/rc-contract.ts';
import * as streamContract from '../src/renderer/src/hybrid/stream-contract.ts';

const flush = () => new Promise(resolve => setImmediate(resolve));
function deferred() { let resolve; const promise = new Promise(yes => { resolve = yes; }); return { promise, resolve }; }
const reference = { handle: '1'.padStart(32, '0'), sourceHandle: '2'.padStart(32, '0'), peer: 'peer' };
const context = { accountGeneration: 7, viewGeneration: 1, owner: 'owner' };

function fixture() {
  const exports = {}, calls = [], windowListeners = new Map(), elementListeners = new Map(), storeListeners = new Set(), visibility = new Set();
  const store = { activeStreamId: 'peer', isStreamFullscreen: true, modals: {}, setSystemToast: value => calls.push(['toast', value]) };
  let hidden = false, focused = true, projection = { context, phase: 'inactive', target: null, host: null, confined: false }, cleanup;
  let streams = { context: { ...context, voice: { kind: 'channel', id: 'channel' } }, sources: [{ peer: 'peer', slot: 0, sourceGeneration: 1, sourceEpoch: null }] };
  let releaseResult = async () => {};
  let closeResult = async context => ({ context, cleanupComplete: true });
  const selectCurrent = async () => { projection = { ...projection, target: reference }; return reference; };
  let selected = selectCurrent;
  const canvas = { width: 1600, height: 900, getBoundingClientRect: () => ({ left: 20, top: 30, width: 800, height: 600 }) };
  const element = { querySelector: () => canvas, addEventListener: (name, listener) => elementListeners.set(name, listener), removeEventListener: name => elementListeners.delete(name) };
  const source = readFileSync(new URL('../src/renderer/src/hybrid/rc-surface.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }, reportDiagnostics: true });
  assert.equal(compiled.diagnostics.length, 0);
  const clearTarget = () => { projection = { ...projection, target: null, phase: 'inactive', confined: false }; };
  const release = async () => { calls.push(['release']); await releaseResult(); clearTarget(); };
  vm.runInNewContext(compiled.outputText, { exports, document: { hasFocus: () => focused },
    window: { addEventListener: (name, listener) => windowListeners.set(name, listener), removeEventListener: name => windowListeners.delete(name) },
    ResizeObserver: class { observe() {} disconnect() {} },
    require: name => {
      if (name === 'react') return { useEffect: effect => { cleanup = effect(); } };
      if (name === '../store/useAppStore') return { useAppStore: { getState: () => store, subscribe: callback => { storeListeners.add(callback); return () => storeListeners.delete(callback); } } };
      if (name === '../services/remoteControl') return { getWinVkCode: () => 65, RC_OP_START: 1 };
      if (name === '../i18n') return { default: { t: key => key } };
      if (name === './prototype') return { isPrivateNativePresentation: () => true };
      if (name === './rc-contract') return contract;
      if (name === './stream-contract') return streamContract;
      if (name === './stream-adapter') return { currentStreamSession: () => ({ state: () => streams }) };
      if (name === './rc-runtime') return { resyncNativeRcRuntime: async () => calls.push(['refresh']) };
      if (name === './platform') return { isWindowHidden: () => hidden,
        subscribeWindowVisibility: callback => { visibility.add(callback); return () => visibility.delete(callback); },
        invoke: async (command, args) => {
          calls.push([command, args]); return command === 'rc_select' ? selected() : closeResult(args.context);
        } };
      if (name === './rc-adapter') return { nativeRemoteControlState: () => projection, releaseNativeRemoteControl: release,
        refreshNativeRemoteControl: async () => calls.push(['refresh']), nativeRemoteControl: {
          sendViewerSignal: (...args) => calls.push(['start', ...args]), sendViewerKey: (...args) => calls.push(['key', ...args]),
          sendViewerMove: (...args) => calls.push(['move', ...args]), sendViewerMouseButton: (...args) => calls.push(['mouse', ...args]),
          sendViewerMouseWheel: (...args) => calls.push(['wheel', ...args]), setViewerConfinement: (...args) => calls.push(['confine', ...args]),
          viewerSurface: async (...args) => calls.push(['hints', ...args])
        } };
      throw new Error(`unexpected-surface-import: ${name}`);
    }
  });
  const mount = () => exports.useNativeRemoteControlSurface({ current: element }, 'peer', true, false);
  mount();
  const event = values => ({ ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, code: 'KeyA', button: 0,
    clientX: 420, clientY: 330, preventDefault() {}, stopImmediatePropagation() {}, ...values });
  const setHidden = value => { hidden = value; for (const callback of visibility) callback(); };
  return { calls, store, windowListeners, elementListeners, storeListeners, visibility, mount, cleanup: () => cleanup(),
    toggle: peer => exports.toggleNativeRemoteControl(peer),
    start: repeat => windowListeners.get('keydown')(event({ code: 'KeyK', ctrlKey: true, altKey: true, repeat })),
    key: values => windowListeners.get('keydown')(event(values)), move: values => elementListeners.get('mousemove')(event(values)),
    ready: () => { projection = { ...projection, target: reference, phase: 'ready' }; },
    replaceSource: () => { streams = { ...streams, sources: [{ ...streams.sources[0], sourceGeneration: 2 }] }; },
    replaceView: () => { projection = { ...projection, context: { ...context, viewGeneration: 2 }, target: null }; },
    select: callback => { selected = callback; }, selectCurrent,
    blur: () => { focused = false; windowListeners.get('blur')(); }, focus: () => { focused = true; },
    hide: () => setHidden(true), show: () => setHidden(false),
    holdRelease: task => { releaseResult = () => task; },
    closeWith: callback => { closeResult = callback; },
    notify: () => { for (const callback of storeListeners) callback(); } };
}

test('fullscreen RC selection submits only exact stream metadata and letterboxed bounds without optimistic ready state', async () => {
  const f = fixture(); f.start(); f.start(); await flush();
  assert.equal(f.calls.filter(call => call[0] === 'rc_select').length, 1);
  const args = f.calls.find(call => call[0] === 'rc_select')[1];
  assert.deepEqual(JSON.parse(JSON.stringify(args.bounds)), [20, 105, 800, 450]);
  assert.deepEqual(Object.keys(args).sort(), ['bounds', 'context', 'request']);
  assert.deepEqual(f.calls.at(-1), ['start', 'peer', 1]);
  f.key({}); assert.equal(f.calls.some(call => call[0] === 'key'), false);
  f.cleanup();
});

test('toolbar toggle shares fullscreen selection and cannot invoke a missing or retired surface', async () => {
  const f = fixture();
  await assert.rejects(f.toggle('other'), /native-rc-surface-unavailable/);
  await f.toggle('peer');
  assert.equal(f.calls.filter(call => call[0] === 'rc_select').length, 1);
  assert.deepEqual(f.calls.at(-1), ['start', 'peer', 1]);
  await f.toggle('peer');
  assert.deepEqual(f.calls.at(-1), ['release']);
  f.cleanup();
  await assert.rejects(f.toggle('peer'), /native-rc-surface-unavailable/);
});

test('idle blur prevents selection until focus returns without permanently retiring the toolbar', async () => {
  const f = fixture();
  f.blur(); await f.toggle('peer');
  assert.deepEqual(f.calls, []);
  f.focus(); await f.toggle('peer');
  assert.deepEqual(f.calls.at(-1), ['start', 'peer', 1]);
  f.cleanup();
});

test('blur during selection closes only the exact late native context even if focus and a new view have returned', async () => {
  const f = fixture(), pending = deferred(), cleanup = deferred();
  f.select(() => pending.promise);
  f.closeWith(async exact => { await cleanup.promise; return { context: exact, cleanupComplete: true }; });
  f.start(); await flush(); f.blur(); f.focus(); f.replaceView(); pending.resolve(reference); await flush();
  assert.deepEqual(f.calls.map(call => call[0]), ['refresh', 'rc_select', 'rc_close_view']);
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls.at(-1)[1].context)), context);
  cleanup.resolve(); await flush();
  f.select(f.selectCurrent); await f.toggle('peer');
  assert.equal(f.calls.filter(([name]) => name === 'rc_select').at(-1)[1].context.viewGeneration, 2);
  assert.deepEqual(f.calls.at(-1), ['start', 'peer', 1]);
  f.cleanup();
});

test('a replacement stream during selection retires the original view without starting control', async () => {
  const f = fixture(), pending = deferred();
  f.select(async () => { await pending.promise; return f.selectCurrent(); });
  f.start(); await flush(); f.replaceSource(); pending.resolve(); await flush();
  assert.equal(f.calls.some(([name]) => name === 'start'), false);
  assert.deepEqual(f.calls.at(-1), ['release']);
  f.cleanup();
});

test('a late close with the wrong receipt keeps a remounted surface blocked', async () => {
  const f = fixture(), pending = deferred();
  f.select(() => pending.promise);
  f.closeWith(async () => ({ context: { ...context, viewGeneration: 2 }, cleanupComplete: true }));
  const start = f.toggle('peer'); await flush();
  f.cleanup(); f.replaceView(); f.mount();
  pending.resolve(reference);
  await assert.rejects(start, /invalid-native-rc-cleanup-receipt/);
  f.ready(); f.focus(); f.key({}); f.move({}); await f.toggle('peer');
  assert.deepEqual(f.calls.map(call => call[0]), ['refresh', 'rc_select', 'rc_close_view']);
  f.cleanup();
});

test('restoring a minimized viewer waits for cleanup before honoring a new explicit capture', async () => {
  const f = fixture(), pending = deferred(); f.ready(); f.holdRelease(pending.promise);
  f.hide(); f.show(); f.focus(); f.notify(); f.key({}); f.move({});
  const capture = f.toggle('peer'); await flush();
  assert.deepEqual(f.calls.map(call => call[0]), ['release']);
  f.replaceView(); pending.resolve(); await capture;
  assert.equal(f.calls.find(([name]) => name === 'rc_select')[1].context.viewGeneration, 2);
  assert.deepEqual(f.calls.at(-1), ['start', 'peer', 1]);
  f.key({}); assert.equal(f.calls.some(call => call[0] === 'key'), false);
  f.cleanup();
});

test('native cleanup failure keeps the surface blocked even after refocus', async () => {
  const f = fixture(), pending = deferred(); f.ready(); f.holdRelease(pending.promise.then(() => { throw new Error('cleanup-failed'); }));
  f.hide(); pending.resolve(); await flush(); f.show(); f.focus();
  f.key({}); f.move({}); await f.toggle('peer');
  assert.deepEqual(f.calls.map(call => call[0]), ['release', 'toast']);
  f.cleanup();
});

test('ready input uses normalized canvas geometry and modal retirement synchronously prevents further sends', () => {
  const f = fixture(); f.ready();
  f.move({});
  assert.deepEqual(f.calls.at(-1), ['move', 'peer', 0.5, 0.5]);
  f.key({ code: 'Escape', ctrlKey: true }); assert.deepEqual(f.calls.at(-1), ['confine', 'peer', true]);
  f.key({ code: 'Escape' }); assert.deepEqual(f.calls.at(-1), ['key', 'peer', 65, true, 0]);
  f.store.modals.settings = true; f.notify();
  const count = f.calls.length; f.key({}); f.move({});
  assert.equal(f.calls.length, count);
  assert.equal(f.calls.at(-1)[0], 'release');
  f.cleanup(); assert.equal(f.windowListeners.size, 0); assert.equal(f.elementListeners.size, 0); assert.equal(f.storeListeners.size, 0);
});
