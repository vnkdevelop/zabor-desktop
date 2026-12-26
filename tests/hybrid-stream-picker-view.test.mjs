import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import test from 'node:test';
import ts from 'typescript';
import { prototypeBuild } from '../scripts/hybrid/prototype-build.mjs';
import { StreamPickerClient, readPickerSnapshot, readPickerFrame } from '../src/renderer/src/hybrid/stream-picker.ts';
import { StreamPickerPresentation } from '../src/renderer/src/hybrid/stream-picker-presentation.ts';

const context = () => ({ accountGeneration: 7, viewGeneration: 11, owner: 'owner', voice: { kind: 'channel', id: 'channel' } });
const inventory = (kind = 'screen', revision = 1, count = 1) => ({ context: context(), revision,
  sources: Array.from({ length: count }, (_, slot) => ({ id: `${kind === 'camera' ? 'camera:' : ''}native-source:11:${revision}:${slot}`, name: `source ${slot}`, kind, previewRevision: 0 })) });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const flush = async () => { for (let index = 0; index < 16; index++) await Promise.resolve(); };

function packet(snapshot, slot = 0, revision = 1) {
  const buffer = new ArrayBuffer(48 + 16 * 8 * 4);
  [0x5053425a, 1, 48, 7, 11, snapshot.revision, slot, revision, 16, 8, 0, 0].forEach((field, index) => new DataView(buffer).setUint32(index * 4, field, true));
  return buffer;
}

function pickerHarness(options = {}) {
  let state = { context: context() };
  let stops = 0, pauses = 0;
  const lists = [], frames = [];
  const session = {
    state: () => state,
    listSources: async kind => { lists.push(kind); return options.list ? options.list(kind) : inventory(kind); },
    sourcePreview: async (id, after) => { frames.push({ id, after }); return options.frame ? options.frame(id, after) : packet(inventory()); },
    pausePicker: async () => { pauses++; if (options.pause) await options.pause(); },
    stop: async () => { stops++; if (options.stop) await options.stop(); }
  };
  return { client: new StreamPickerClient(session), lists, frames, retire: () => { state = null; }, stats: () => ({ stops, pauses }) };
}

test('native picker metadata is immutable, exact-slot bounded and rejects browser and malformed inventories', () => {
  const input = inventory('camera', 2, 64);
  const owner = context();
  const snapshot = readPickerSnapshot(input, owner);
  assert.ok(Object.isFrozen(snapshot));
  assert.ok(Object.isFrozen(snapshot.sources));
  assert.ok(Object.isFrozen(snapshot.context));
  owner.viewGeneration++;
  assert.equal(snapshot.context.viewGeneration, 11);
  input.sources[0].name = 'mutated';
  assert.equal(snapshot.sources[0].name, 'source 0');
  for (const edit of [
    value => { value.sources[0] = null; }, value => { value.sources[0].id = 'camera:native-device'; },
    value => { value.sources[0].thumbnail = 'encoded'; }, value => { value.sources[0].name = 'source\n'; },
    value => { value.context.viewGeneration++; }, value => { value.sources[0].previewRevision = -1; },
    value => { value.sources = Array(65).fill(value.sources[0]); }, value => { value.sources[0].kind = 'browser'; }
  ]) { const value = inventory(); edit(value); assert.throws(() => readPickerSnapshot(value, context()), /native-picker/); }
});

test('native picker binary previews reject wrong ownership and bounds without copying RGBA', () => {
  const snapshot = readPickerSnapshot(inventory(), context());
  const buffer = packet(snapshot);
  const frame = readPickerFrame(buffer, snapshot, snapshot.sources[0]);
  assert.equal(frame.rgba.buffer, buffer);
  assert.equal(frame.rgba.byteOffset, 48);
  for (const index of [0, 1, 2, 3, 4, 5, 6, 10, 11]) {
    const bytes = packet(snapshot);
    const header = new DataView(bytes);
    header.setUint32(index * 4, header.getUint32(index * 4, true) + 1, true);
    assert.throws(() => readPickerFrame(bytes, snapshot, snapshot.sources[0]), /native-picker-frame/);
  }
  for (const [index, value] of [[7, 0], [8, 321], [9, 181]]) {
    const bytes = packet(snapshot); new DataView(bytes).setUint32(index * 4, value, true);
    assert.throws(() => readPickerFrame(bytes, snapshot, snapshot.sources[0]));
  }
});

test('picker frame reads remain at three and list replacement invalidates held previews before new inventory arrives', async () => {
  const reads = [];
  const next = deferred();
  let listed = 0;
  const h = pickerHarness({ list: kind => ++listed === 1 ? inventory(kind) : next.promise,
    frame: () => { const read = deferred(); reads.push(read); return read.promise; } });
  const snapshot = await h.client.list('screen');
  const id = snapshot.sources[0].id;
  const frames = [h.client.frame(id), h.client.frame(id), h.client.frame(id)];
  assert.equal(await h.client.frame(id), null);
  const replacement = h.client.list('window');
  for (const read of reads) read.resolve(packet(snapshot));
  assert.deepEqual(await Promise.all(frames), [null, null, null]);
  await assert.rejects(h.client.frame(id), /stale-native-picker-source/);
  next.resolve(inventory('window', 2));
  await replacement;
  assert.equal(h.frames.length, 3);
});

test('rapid picker tabs keep one native query plus the latest desired kind rather than Busy or stale inventory', async () => {
  const held = deferred();
  const h = pickerHarness({ list: kind => kind === 'screen' ? held.promise : inventory(kind, 2) });
  const states = [];
  const view = new StreamPickerPresentation(h.client, 'screen', state => states.push(state));
  const original = view.change('screen');
  assert.equal(view.change('window'), original);
  assert.equal(view.change('camera'), original);
  assert.deepEqual(h.lists, ['screen']);
  held.resolve(inventory());
  await original;
  assert.deepEqual(h.lists, ['screen', 'camera']);
  assert.deepEqual(states.filter(state => state.snapshot).map(state => state.snapshot.sources[0].kind), ['camera']);
  await view.close();
  assert.deepEqual(h.stats(), { pauses: 1, stops: 0 });
});

test('periodic picker refresh keeps loaded inventory and preview ownership without resetting to loading', async () => {
  const h = pickerHarness();
  const states = [];
  const view = new StreamPickerPresentation(h.client, 'screen', state => states.push(state));
  await view.change('screen');
  assert.deepEqual(h.lists, ['screen']);
  const loaded = states.at(-1);
  assert.equal(loaded.loading, false);
  assert.ok(loaded.snapshot?.sources.length);
  await view.change('screen');
  assert.deepEqual(h.lists, ['screen']);
  assert.equal(states.at(-1), loaded);
  await view.change('screen', true);
  assert.deepEqual(h.lists, ['screen', 'screen']);
  assert.equal(states.at(-1).loading, false);
  assert.ok(states.at(-1).snapshot?.sources.length);
  await view.close();
});

test('picker close retains held original list and pause, blocks replacement and discards late publication', async () => {
  const held = deferred(), cleanup = deferred();
  const h = pickerHarness({ list: () => held.promise, pause: () => cleanup.promise });
  const states = [];
  const view = new StreamPickerPresentation(h.client, 'screen', state => states.push(state));
  void view.change('screen');
  let complete = false;
  const closed = view.close();
  void closed.then(() => { complete = true; });
  assert.equal(view.close(), closed);
  assert.throws(() => new StreamPickerPresentation(h.client, 'camera', () => {}), /presentation-unavailable/);
  held.resolve(inventory());
  await flush();
  assert.equal(complete, false);
  assert.equal(h.stats().pauses, 1);
  assert.equal(states.filter(state => state.snapshot).length, 0);
  cleanup.resolve();
  await closed;
  const replacement = new StreamPickerPresentation(h.client, 'camera', () => {});
  await replacement.change('camera');
  await replacement.close();
});

test('failed picker pause keeps exact presentation ownership and the same failed cleanup', async () => {
  const failure = new Error('native-picker-cleanup-incomplete');
  const h = pickerHarness({ pause: () => { throw failure; } });
  const view = new StreamPickerPresentation(h.client, 'screen', () => {});
  await view.change('screen');
  const cleanup = view.close();
  await assert.rejects(cleanup, error => error === failure);
  assert.equal(view.close(), cleanup);
  assert.equal(h.client.pause(), h.client.pause());
  assert.throws(() => new StreamPickerPresentation(h.client, 'camera', () => {}), /presentation-unavailable/);
  await assert.rejects(h.client.list('camera'), /cleanup-incomplete/);
  assert.equal(h.stats().pauses, 1);
});

test('retired picker presentation joins its original full view cleanup instead of pausing a replacement view', async () => {
  const held = deferred();
  const h = pickerHarness({ stop: () => held.promise });
  const view = new StreamPickerPresentation(h.client, 'screen', () => {});
  await view.change('screen');
  h.retire();
  const closing = view.close();
  await flush();
  assert.deepEqual(h.stats(), { pauses: 0, stops: 1 });
  held.resolve();
  await closing;
});

test('original picker mapping removes browser capture, keeps grid geometry and awaits one exact opaque selection', () => {
  const root = path.resolve('.'), file = path.join(root, 'src/renderer/src/components/Stream/StreamPicker.tsx');
  const original = readFileSync(file, 'utf8');
  const result = prototypeBuild(root).transform(original, file).code;
  assert.equal(readFileSync(file, 'utf8'), original);
  assert.doesNotMatch(result, /getUserMedia|enumerateDevices|getDesktopSources|toDataURL|setSources|setInterval/);
  assert.match(result, /<NativePickerSurface source=\{src\} \/>/);
  assert.match(result, /useNativePickerPresentation\(activeTab, selectedSourceId\)/);
  assert.match(result, /checked=\{allowRemoteControl\}\s+disabled/);
  assert.match(result, /submissionRef\.current = true/);
  assert.match(result, /sources\.some\(source => source\.id === selectedSourceId\)/);
  assert.match(result, /await onSelect\(selectedSourceId/);
  assert.match(result, /catch \(error\) \{ setSelectedSourceId\(null\); setSelectionError\(error\); refreshSources\(\)/);
  assert.match(result, /onClick=\{\(\) => \{ setSelectionError\(null\); setSelectedSourceId\(src\.id\)/);
  assert.match(result, /glass-modal p-6 w-\[540px\]/);
  assert.match(result, /grid grid-cols-2 gap-4/);
  assert.throws(() => prototypeBuild(root).transform(original.replace('setSelectedSourceId(null)', 'setSelectedSourceId(other)'), file));
});

test('all native App, StreamCard and StreamPicker mappings typecheck together against untouched original files', () => {
  const root = path.resolve('.');
  const files = ['App.tsx', 'components/Stream/StreamCard.tsx', 'components/Stream/StreamPicker.tsx'].map(file => path.join(root, 'src/renderer/src', file));
  const originals = new Map(files.map(file => [file, readFileSync(file, 'utf8')]));
  const transformed = new Map(files.map(file => [file, prototypeBuild(root).transform(originals.get(file), file).code]));
  const configFile = ts.readConfigFile(path.join(root, 'tsconfig.web.json'), ts.sys.readFile);
  const config = ts.parseJsonConfigFileContent(configFile.config, ts.sys, root);
  const host = ts.createCompilerHost(config.options), getSourceFile = host.getSourceFile.bind(host);
  host.getSourceFile = (file, language, onError, create) => transformed.has(path.resolve(file))
    ? ts.createSourceFile(file, transformed.get(path.resolve(file)), language, true) : getSourceFile(file, language, onError, create);
  const program = ts.createProgram(config.fileNames, { ...config.options, noEmit: true }, host);
  const diagnostics = ts.getPreEmitDiagnostics(program).filter(diagnostic => diagnostic.file && transformed.has(path.resolve(diagnostic.file.fileName)));
  assert.deepEqual(diagnostics.map(diagnostic => ts.flattenDiagnosticMessageText(diagnostic.messageText, '\n')), []);
  for (const file of files) assert.equal(readFileSync(file, 'utf8'), originals.get(file));
});

test('native picker refresh preserves a selected opaque source and resumes querying only after deselection', () => {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/stream-picker-view.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText;
  const exports = {}, refs = [], effects = [], timers = new Map(), changes = [];
  const session = { state: () => ({ context: context() }) };
  let cursor = 0, channel = 'replacement';
  vm.runInNewContext(compiled, { exports,
    window: { setInterval: callback => { timers.set(1, callback); return 1; }, clearInterval: id => timers.delete(id), setTimeout: () => 2, clearTimeout: () => {}, dispatchEvent: () => {} },
    require: name => {
      if (name === 'react') return {
        useEffect: effect => effects.push(effect),
        useRef: value => { const index = cursor++; return refs[index] ??= { current: value }; },
        useState: initial => [initial, () => {}], useSyncExternalStore: (_subscribe, read) => read()
      };
      if (name === 'react-i18next') return { useTranslation: () => ({ t: key => key }) };
      if (name === 'react/jsx-runtime') return {};
      if (name === '../store/useAppStore') return { useAppStore: selector => selector({ currentChannelId: channel }) };
      if (name === './platform') return { isWindowHidden: () => false, subscribeWindowVisibility: () => () => {} };
      if (name === './stream-adapter') return { currentStreamSession: () => session, subscribeStreamAdapter: () => () => {}, nativePickerClient: () => ({}), resyncNativeStreamConnection: () => Promise.resolve() };
      if (name === './stream-picker-presentation') return { StreamPickerPresentation: class {
        change(kind) { changes.push(kind); return Promise.resolve(); }
        close() { return Promise.resolve(); }
      } };
      throw new Error(name);
    }
  });
  const waiting = exports.useNativePickerPresentation('screen', null);
  effects[0]();
  effects[1]();
  assert.equal(waiting.loading, true);
  assert.equal(waiting.error, null);
  assert.deepEqual(changes, []);
  channel = 'channel';
  cursor = 0;
  effects.length = 0;
  exports.useNativePickerPresentation('screen', null);
  const cleanup = effects[1]();
  assert.deepEqual(changes, ['screen']);
  cursor = 0;
  const selected = exports.useNativePickerPresentation('screen', inventory().sources[0].id);
  timers.get(1)();
  timers.get(1)();
  assert.deepEqual(changes, ['screen']);
  selected.refreshSources();
  assert.deepEqual(changes, ['screen', 'screen']);
  cursor = 0;
  exports.useNativePickerPresentation('screen', null);
  timers.get(1)();
  assert.deepEqual(changes, ['screen', 'screen', 'screen']);
  cleanup();
  assert.equal(timers.size, 0);
});

test('native picker canvas paints owned binary pixels only while mounted and visible and never synthesizes preview success', async () => {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/stream-picker-view.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText;
  const exports = {}, effects = [], paints = [], timers = new Map();
  const held = deferred();
  let hidden = false, calls = 0;
  const canvas = { width: 0, height: 0, getContext: () => ({ putImageData: image => paints.push(image) }) };
  vm.runInNewContext(compiled, { exports,
    ImageData: class { constructor(rgba, width, height) { Object.assign(this, { rgba, width, height }); } },
    window: { setInterval: callback => { timers.set(1, callback); return 1; }, clearInterval: id => timers.delete(id), dispatchEvent: () => {} },
    require: name => {
      if (name === 'react') return { useEffect: effect => effects.push(effect), useRef: () => ({ current: canvas }), useState: initial => [initial, () => {}] };
      if (name === 'react-i18next') return { useTranslation: () => ({ t: key => key }) };
      if (name === 'react/jsx-runtime') return { jsx: (_kind, props) => props, jsxs: (_kind, props) => props };
      if (name === '../store/useAppStore') return {};
      if (name === './platform') return { isWindowHidden: () => hidden };
      if (name === './stream-adapter' || name === './stream-picker-presentation') return {};
      throw new Error(name);
    }
  });
  exports.NativePickerSurface({ source: { id: inventory().sources[0].id, name: 'source', nativePicker: { frame: () => { calls++; return held.promise; } } } });
  const release = effects[0]();
  timers.get(1)();
  assert.equal(calls, 1);
  hidden = true;
  held.resolve({ width: 16, height: 8, revision: 1, rgba: new Uint8ClampedArray(512) });
  await flush();
  assert.equal(paints.length, 0);
  release();
  assert.equal(timers.size, 0);
  assert.deepEqual([canvas.width, canvas.height], [1, 1]);
  assert.doesNotMatch(source, /toDataURL|toBlob|base64|getUserMedia|getDisplayMedia/);
});

test('native stream canvas readiness and aspect ratio come only from rendered pixels and late released callbacks cannot repaint', () => {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/stream-surface.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText;
  const exports = {}, effects = [], ready = [], ratios = [], paints = [];
  let publish;
   const canvas = { width: 0, height: 0, getContext: kind => kind === '2d' ? { putImageData: image => paints.push(image), clearRect: () => {} } : null };
  const session = { state: () => ({ context: context() }), subscribe: (peer, live, callback) => {
    assert.equal(peer, 'peer'); assert.equal(live, true); publish = callback; callback(null); return () => callback(null);
  } };
  vm.runInNewContext(compiled, { exports, ImageData: class { constructor(rgba, width, height) { Object.assign(this, { rgba, width, height }); } },
    require: name => {
      if (name === 'react') return { useEffect: effect => effects.push(effect), useRef: value => ({ current: value === null ? canvas : value }), useSyncExternalStore: (_subscribe, read) => read() };
      if (name === 'react/jsx-runtime') return { jsx: (_kind, props) => props };
      if (name === './stream-adapter') return { currentStreamSession: () => session };
      throw new Error(name);
    }
  });
  exports.NativeStreamSurface({ userId: 'peer', onReady: value => ready.push(value), onRatioChange: value => ratios.push(value) });
  const release = effects[0]();
  assert.deepEqual(ready, [false]);
  const frame = { format: 'rgba', width: 16, height: 8, rgba: new Uint8ClampedArray(512) };
  publish({ ...frame, format: 'unsupported' });
  assert.deepEqual(ready, [false]);
  assert.equal(paints.length, 0);
  publish(frame); publish(frame);
  assert.deepEqual(ready, [false, true]);
  assert.deepEqual(ratios, [2]);
  assert.equal(paints[0].rgba, frame.rgba);
  publish(null);
  assert.deepEqual(ready, [false, true, false]);
  publish({ ...frame, width: 8, height: 16 });
  assert.deepEqual(ratios, [2, 0.5]);
  release();
  publish(frame);
  assert.equal(paints.length, 3);
  assert.deepEqual([canvas.width, canvas.height], [1, 1]);
  assert.equal(ready.at(-1), false);
});

test('native GPU surface uses WebGL1 shaders and uploads original I420 planes without a WebGL2 compatibility fallback', () => {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/stream-surface.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText;
  const exports = {}, effects = [], contexts = [], shaders = [], uploads = [], draws = [], ready = [];
  const gl = {
    VERTEX_SHADER: 1, FRAGMENT_SHADER: 2, COMPILE_STATUS: 3, LINK_STATUS: 4,
    TEXTURE0: 10, TEXTURE_2D: 11, LUMINANCE: 12, UNSIGNED_BYTE: 13,
    createShader: type => ({ type }), shaderSource: (_shader, text) => shaders.push(text), compileShader() {}, getShaderParameter: () => true,
    createProgram: () => ({}), attachShader() {}, bindAttribLocation() {}, linkProgram() {}, getProgramParameter: () => true,
    createBuffer: () => ({}), createTexture: () => ({}), activeTexture() {}, bindTexture() {}, texParameteri() {},
    bindBuffer() {}, bufferData() {}, enableVertexAttribArray() {}, vertexAttribPointer() {}, useProgram() {},
    uniform1i() {}, getUniformLocation: () => ({}), pixelStorei() {}, viewport() {}, clearColor() {}, clear() {},
    texImage2D: (...args) => uploads.push(args), texSubImage2D: (...args) => uploads.push(args), drawArrays: () => draws.push(true),
    deleteTexture() {}, deleteBuffer() {}, deleteProgram() {}, deleteShader() {}
  };
  const canvas = { width: 0, height: 0, getContext: kind => { contexts.push(kind); return kind === 'webgl' ? gl : null; } };
  let publish;
  const session = { state: () => ({ context: context() }), subscribe: (_peer, _live, callback) => { publish = callback; return () => {}; } };
  vm.runInNewContext(compiled, { exports, require: name => {
    if (name === 'react') return { useEffect: effect => effects.push(effect), useRef: value => ({ current: value === null ? canvas : value }), useSyncExternalStore: (_subscribe, read) => read() };
    if (name === 'react/jsx-runtime') return { jsx: (_kind, props) => props };
    if (name === './stream-adapter') return { currentStreamSession: () => session };
    throw new Error(name);
  } });
  exports.NativeStreamSurface({ userId: 'peer', onReady: value => ready.push(value) });
  const release = effects[0]();
  const frame = { format: 'i420', width: 16, height: 8, y: new Uint8Array(128), u: new Uint8Array(32), v: new Uint8Array(32) };
  publish(frame);
  assert.deepEqual(contexts, ['webgl']);
  assert.ok(shaders.every(shader => !shader.includes('#version 300')));
  assert.deepEqual(uploads.map(args => [args[3], args[4]]), [[16, 8], [8, 4], [8, 4]]);
  assert.equal(uploads[0].at(-1), frame.y);
  assert.equal(uploads[1].at(-1), frame.u);
  assert.equal(uploads[2].at(-1), frame.v);
  assert.equal(draws.length, 1);
  assert.deepEqual(ready, [false, true]);
  release();
  publish(frame);
  assert.equal(draws.length, 1);
});

test('native availability does not promote remote metadata or fake MediaStreams into registered sources and preserves the fixture-only fallback', () => {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/stream-presentation.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exports = {};
  let native = true;
  let snapshot = { sources: [{ peer: 'owned-peer' }] };
  vm.runInNewContext(compiled, { exports, require: name => {
    if (name === 'react') return { useMemo: callback => callback(), useSyncExternalStore: (_subscribe, read) => read() };
    if (name === './stream-adapter') return { currentStreamSession: () => ({ state: () => snapshot }) };
    if (name === './prototype') return { isPrivateNativePresentation: () => native };
    throw new Error(name);
  } });
  let available = exports.useNativeStreamAvailability();
  assert.equal(available('metadata-peer', true), false);
  assert.equal(available('owned-peer', false), true);
  assert.equal(available(undefined, true), false);
  snapshot = null;
  available = exports.useNativeStreamAvailability();
  assert.equal(available('owned-peer', true), false);
  native = false;
  assert.equal(available('fixture-peer', true), true);
  assert.equal(available('fixture-peer', false), false);
});

test('native picker stops spinning after repeated stale context or missing session timeout', () => {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/stream-picker-view.tsx', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText;
  const exports = {}, refs = [], effects = [], timeouts = [];
  const state = [undefined, true, null, false];
  let cursor = 0, stateCursor = 0, resyncs = 0, onPublish = null, session = null;
  const setStateAt = index => value => { state[index] = typeof value === 'function' ? value(state[index]) : value; };
  vm.runInNewContext(compiled, { exports,
    window: {
      setInterval: () => 1,
      clearInterval: () => {},
      setTimeout: callback => { timeouts.push(callback); return timeouts.length; },
      clearTimeout: () => {},
      dispatchEvent: () => {}
    },
    require: name => {
      if (name === 'react') return {
        useEffect: effect => effects.push(effect),
        useRef: value => { const index = cursor++; return refs[index] ??= { current: value }; },
        useState: initial => { const index = stateCursor++; if (state[index] === undefined) state[index] = initial; return [state[index], setStateAt(index)]; },
        useSyncExternalStore: (_subscribe, read) => read()
      };
      if (name === 'react-i18next') return { useTranslation: () => ({ t: key => key }) };
      if (name === 'react/jsx-runtime') return {};
      if (name === '../store/useAppStore') return { useAppStore: selector => selector({ currentChannelId: 'channel' }) };
      if (name === './platform') return { isWindowHidden: () => false, subscribeWindowVisibility: () => () => {} };
      if (name === './stream-adapter') return {
        currentStreamSession: () => session,
        subscribeStreamAdapter: () => () => {},
        nativePickerClient: () => ({}),
        resyncNativeStreamConnection: () => { resyncs++; return Promise.resolve(); }
      };
      if (name === './stream-picker-presentation') return { StreamPickerPresentation: class {
        constructor(_client, _kind, publish) { onPublish = publish; }
        change() { return Promise.resolve(); }
        close() { return Promise.resolve(); }
      } };
      throw new Error(name);
    }
  });
  let view = exports.useNativePickerPresentation('screen', null);
  assert.equal(view.loading, true);
  effects[0]();
  assert.equal(resyncs, 1);
  timeouts.shift()();
  cursor = 0; stateCursor = 0; effects.length = 0;
  view = exports.useNativePickerPresentation('screen', null);
  assert.equal(view.loading, false);
  assert.equal(view.error.message, 'native-stream-unavailable');

  session = { state: () => ({ context: context() }) };
  cursor = 0; stateCursor = 0; effects.length = 0;
  state[1] = true; state[2] = null;
  exports.useNativePickerPresentation('screen', null);
  effects[1]();
  onPublish({ kind: 'screen', loading: false, snapshot: null, error: 'stale-native-stream-context' });
  assert.equal(resyncs, 2);
  timeouts.shift()();
  onPublish({ kind: 'screen', loading: false, snapshot: null, error: 'stale-native-stream-context' });
  assert.equal(state[1], false);
  assert.equal(state[2], 'stale-native-stream-context');
});
