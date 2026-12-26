import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';

const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const settle = async () => { for (let index = 0; index <16; index++) await Promise.resolve(); };

function fixture() {
  const exports = {}, refs = [], states = [], effects = [], presented = [], errors = [], reads = [], writes = [];
  let context = { owner: 'owner', generation: 7 }, owner = 'owner', active = true, refIndex = 0, stateIndex = 0, cleanup;
  const read = deferred(), write = deferred(), recovered = deferred();
  const source = readFileSync(new URL('../src/renderer/src/hybrid/privacy-presentation.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 }, reportDiagnostics: true });
  assert.equal(compiled.diagnostics.length, 0);
  vm.runInNewContext(compiled.outputText, { exports, require: name => {
    if (name === 'react') return {
      useRef: value => { const slot = refIndex++; return refs[slot] ??= { current: value }; },
      useState: value => { const slot = stateIndex++; states[slot] ??= value; return [states[slot], next => { states[slot] = next; }]; },
      useEffect: effect => effects.push(effect)
    };
    if (name === '../store/useAppStore') return { useAppStore: select => select({ currentUser: owner ? { id: owner } : null }) };
    if (name === './signalr') return {
      accountAudioContext: () => context,
      getNativeRelayOnly: () => { reads.push(context); return reads.length === 1 ? read.promise : recovered.promise; },
      setNativeRelayOnly: enabled => { writes.push(enabled); return write.promise; }
    };
    if (name === './prototype') return { reportDesktopError: error => errors.push(error) };
    assert.fail(name);
  } });
  const present = value => presented.push(value);
  const render = () => { refIndex = 0; stateIndex = 0; return exports.useNativeRelayPrivacy(present, active); };
  const effect = () => { cleanup = effects.shift()(); effects.length = 0; };
  let view = render(); effect();
  return { read, write, recovered, presented, errors, reads, writes, render, effect, states,
    view: () => view = render(), dispose: () => cleanup(), replace: value => { cleanup(); context = value; owner = value?.owner ?? null; render(); effect(); },
    hide: () => { cleanup(); active = false; render(); effect(); } };
}

test('relay switch loads native ownership and never changes pixels before the exact save receipt', async () => {
  const f = fixture();
  assert.equal(f.view().available, false); assert.deepEqual(f.presented, []);
  f.read.resolve(false); await settle();
  assert.equal(f.view().available, true); assert.deepEqual(f.presented, [false]);
  const request = f.view().setEnabled(true);
  assert.equal(f.view().pending, true);
  assert.equal(await f.view().setEnabled(false), false);
  assert.deepEqual(f.writes, [true]); assert.deepEqual(f.presented, [false]);
  f.write.resolve(true); assert.equal(await request, true);
  assert.deepEqual(f.presented, [false, true]); assert.equal(f.view().pending, false);
  f.dispose();
});

test('failed relay save refreshes effective native pending policy and never reports success', async () => {
  const f = fixture(); f.read.resolve(false); await settle();
  const request = f.view().setEnabled(true);
  f.write.reject(new Error('native-save-failed')); await settle();
  assert.equal(f.view().available, false); assert.equal(f.view().pending, true);
  assert.deepEqual(f.presented, [false]); assert.equal(f.errors.length, 1);
  f.recovered.resolve(true); assert.equal(await request, false);
  assert.deepEqual(f.presented, [false, true]); assert.equal(f.view().available, true);
  f.dispose();
});

test('retired relay reads and same-owner generation replacement cannot publish or toast for the replacement', async () => {
  for (const write of [false, true]) {
    const f = fixture();
    let request;
    if (write) { f.read.resolve(false); await settle(); request = f.view().setEnabled(true); }
    f.replace({ owner: 'owner', generation: 8 });
    if (write) f.write.resolve(true); else f.read.reject(new Error('retired-read'));
    await settle();
    if (request) assert.equal(await request, false);
    assert.deepEqual(f.presented, write ? [false] : []); assert.equal(f.errors.length, 0);
    f.recovered.resolve(false); await settle();
    assert.equal(f.view().available, true); f.dispose();
  }
});

test('disposed relay recovery never publishes late native state or re-enables the old switch', async () => {
  const f = fixture(); f.read.resolve(false); await settle();
  const request = f.view().setEnabled(true);
  f.write.reject(new Error('native-save-failed')); await settle();
  f.dispose(); f.recovered.resolve(true);
  assert.equal(await request, false); assert.deepEqual(f.presented, [false]);
});

test('hidden privacy settings do not query the shared account lane or retain late presentation', async () => {
  const f = fixture(); f.hide(); f.read.resolve(false); await settle();
  assert.deepEqual(f.presented, []); assert.equal(f.view().available, false);
  assert.equal(await f.view().setEnabled(true), false); assert.equal(f.writes.length, 0); f.dispose();
});
