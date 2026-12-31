import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import path from 'node:path';
import { prototypeBuild } from '../scripts/hybrid/prototype-build.mjs';

const deferred = () => {
  let resolve, reject;
  const promise = new Promise((a, b) => { resolve = a; reject = b; });
  return { promise, resolve, reject };
};
const idle = () => ({ stage: 'idle', issue: null, prepared: true, visible: true, playing: false,
  capturedSamples: 0, storedSamples: 0, durationSeconds: 0, positionSeconds: 0, peakDb: null, meterDb: -45 });
const ready = (playing = true) => ({ ...idle(), stage: 'ready', playing, storedSamples: 240000, durationSeconds: 5, peakDb: -41 });
async function flush() { for (let index = 0; index < 30; index++) await Promise.resolve(); }

function fixture() {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/audio-client.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exports = {};
  vm.runInNewContext(compiled, { exports, setTimeout });
  const f = { context: { generation: 1, owner: 'owned' }, state: idle(), sequence: 0, calls: [], delays: [], handlers: new Map(), errors: [], hidden: false };
  f.reply = () => ({ generation: f.context.generation, result: { kind: 'snapshot', sequence: ++f.sequence, snapshot: { ...f.state } } });
  f.client = new exports.AudioClient(async (command, args) => {
    assert.equal(command, 'audio_action');
    f.calls.push(args);
    const kind = args.request.kind;
    if (f.handlers.has(kind)) return f.handlers.get(kind)(args);
    if (kind === 'devices') return { generation: f.context.generation, result: { kind: 'devices', devices: { inputs: [{ deviceId: 'native-input', label: 'Owned Input' }], outputs: [] } } };
    if (kind === 'record') Object.assign(f.state, { stage: 'arming', playing: false, storedSamples: 0, durationSeconds: 0, positionSeconds: 0, peakDb: null });
    if (kind === 'pause') f.state.playing = false;
    if (kind === 'play') { f.state.playing = true; if (args.request.offset != null) f.state.positionSeconds = args.request.offset; }
    if (kind === 'seek') f.state.positionSeconds = args.request.seconds;
    if (kind === 'dispose' || kind === 'close') f.state = { ...idle(), prepared: false, visible: false };
    if (kind === 'release') Object.assign(f.state, { visible: false, playing: false });
    return f.reply();
  }, () => f.context, () => f.hidden, error => f.errors.push(error.message), () => {
    const wait = deferred(); f.delays.push(wait); return wait.promise;
  });
  f.step = async () => { const waits = f.delays.splice(0); for (const wait of waits) wait.resolve(); await flush(); };
  f.dispose = async () => { f.client.dispose(); await f.step(); };
  return f;
}

test('native device metadata is single-flight, bounded and never includes arbitrary native fields', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('devices', () => held.promise);
  const a = f.client.getAudioDevices();
  assert.equal(a, f.client.getAudioDevices());
  held.resolve({ generation: 1, result: { kind: 'devices', devices: { inputs: [{ deviceId: 'input', label: 'Label', privateNative: 'omitted' }], outputs: [] } } });
  const data = await a;
  assert.deepEqual(Object.keys(data.inputs[0]).sort(), ['deviceId', 'label']);
  f.handlers.set('devices', () => ({ generation: 1, result: { kind: 'devices', devices: { inputs: Array(129).fill({ deviceId: 'x', label: 'x' }), outputs: [] } } }));
  await assert.rejects(f.client.getAudioDevices(), /audio-protocol-invalid/);
  await f.dispose();
});

test('record completion waits for the native five-second clip and preserves native auto-play', async () => {
  const f = fixture();
  let armed = 0;
  const recording = f.client.recordMicTest(() => armed++);
  assert.equal(recording, f.client.recordMicTest());
  await flush();
  assert.equal(f.calls.filter(call => call.request.kind === 'record').length, 1);
  assert.equal(f.client.isMicTestRecording(), true);
  assert.equal(armed, 0);
  Object.assign(f.state, { stage: 'recording', capturedSamples: 48000 });
  await f.step(); await f.step();
  assert.equal(armed, 1);
  f.state = ready();
  await f.step(); await f.step();
  const clip = await recording;
  assert.equal(clip.durationSeconds, 5);
  assert.equal(clip.peakDb, -41);
  assert.equal(f.client.isMicTestPlaying(), true);
  assert.equal(f.client.playMicTest(0), true);
  await flush();
  assert.equal(f.state.playing, true);
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls.find(call => call.request.kind === 'play').request)), { kind: 'play', offset: 0 });
  assert.equal(armed, 1);
  await f.dispose();
});

test('malformed clips and variable-duration requests cannot produce a successful recording', async () => {
  const f = fixture();
  await assert.rejects(f.client.recordMicTest(undefined, 10000), /audio-duration-not-supported/);
  const recording = f.client.recordMicTest();
  await flush();
  f.state = { ...ready(), storedSamples: 239999 };
  const rejected = assert.rejects(recording, /audio-protocol-invalid/);
  await f.step(); await rejected;
  assert.equal(f.client.getMicTestDuration(), 0);
  await f.dispose();
});

test('native silent clips preserve the actual minus-120 dB peak rather than becoming protocol failures', async () => {
  const f = fixture();
  const recording = f.client.recordMicTest();
  await flush();
  f.state = { ...ready(), peakDb: -120, issue: 'silent' };
  await f.step(); await f.step();
  const clip = await recording;
  assert.equal(clip.peakDb, -120);
  assert.equal(clip.durationSeconds, 5);
  assert.equal(f.client.isMicTestPlaying(), true);
  assert.equal(f.errors.length, 0);
  await f.dispose();
});

test('dispose cancels a held recording without accepting its late ready reply', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('record', () => held.promise);
  const recording = f.client.recordMicTest();
  await flush();
  f.client.disposeMicTest();
  const rejected = assert.rejects(recording, /MIC_TEST_CANCELLED/);
  held.resolve({ generation: 1, result: { kind: 'snapshot', sequence: 100, snapshot: ready() } });
  await flush(); await rejected;
  await f.step();
  assert.equal(f.client.getMicTestDuration(), 0);
  assert.equal(f.client.isMicTestPlaying(), false);
  await f.dispose();
});

test('owner replacement and wrong native generations cannot restore an earlier clip', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('devices', () => held.promise);
  const task = f.client.getAudioDevices();
  f.context = { generation: 2, owner: 'replacement' };
  assert.equal(f.client.getMicTestDuration(), 0);
  held.resolve({ generation: 1, result: { kind: 'devices', devices: { inputs: [], outputs: [] } } });
  await assert.rejects(task, /MIC_TEST_CANCELLED/);
  f.handlers.set('devices', () => ({ generation: 1, result: { kind: 'devices', devices: { inputs: [], outputs: [] } } }));
  await assert.rejects(f.client.getAudioDevices(), /audio-protocol-invalid/);
  assert.equal(f.client.playMicTest(), false);
  await f.dispose();
});

test('old snapshot watermarks cannot roll back pause and EOF is delivered once', async () => {
  const f = fixture();
  await f.client.prepareMicTest();
  await flush();
  f.state = ready();
  await f.step();
  assert.equal(f.client.isMicTestPlaying(), true);
  let ended = 0;
  f.client.onMicTestEnded(() => ended++);
  const held = deferred();
  const older = f.reply();
  f.handlers.set('snapshot', () => held.promise);
  await f.step();
  f.client.pauseMicTest();
  await flush();
  assert.equal(f.client.isMicTestPlaying(), false);
  assert.equal(ended, 0);
  held.resolve(older);
  await flush();
  assert.equal(f.client.isMicTestPlaying(), false);
  assert.equal(ended, 0);
  f.handlers.delete('snapshot');
  f.state = ready(true);
  await f.step();
  f.state = { ...ready(false), positionSeconds: 5 };
  await f.step();
  assert.equal(ended, 1);
  await f.step();
  assert.equal(ended, 1);
  await f.dispose();
});

test('hidden meters report silence and all requests stay metadata-only and owner-derived', async () => {
  const f = fixture();
  const levels = [];
  const release = f.client.subscribeMicLevel(db => levels.push(db));
  await flush();
  assert.ok(levels.includes(-45));
  f.hidden = true;
  f.client.visibilityChanged();
  assert.equal(levels.at(-1), -100);
  assert.equal(f.client.playMicTest(), false);
  release();
  await flush();
  await f.dispose();
  assert.ok(f.calls.every(call => !('owner' in call) && !('owner' in call.request) && !('pcm' in call.request)));
  assert.ok(f.calls.some(call => call.request.kind === 'meter' && !call.request.enabled));
});

test('mic-test cancellation cannot stop a separately subscribed native meter polling lane', async () => {
  const f = fixture();
  const levels = [];
  const release = f.client.subscribeMicLevel(db => levels.push(db));
  await flush();
  const held = deferred();
  f.handlers.set('snapshot', () => held.promise);
  await f.step();
  f.client.disposeMicTest();
  await flush();
  held.resolve({ generation: 1, result: { kind: 'snapshot', sequence: 100, snapshot: ready() } });
  await flush();
  f.handlers.delete('snapshot');
  f.state = { ...idle(), meterDb: -36 };
  await f.step(); await f.step();
  assert.equal(levels.at(-1), -36);
  assert.equal(f.client.getMicTestDuration(), 0);
  assert.equal(f.errors.length, 0);
  release(); await f.dispose();
});

test('mute and deafen use one bounded latest-only native state lane independent of RAM-test cancellation', async () => {
  const f = fixture();
  const held = deferred(); let states = 0;
  f.handlers.set('set-user-state', args => ++states === 1 ? held.promise
    : ({ generation: 1, result: { kind: 'user-state', state: { muted: args.request.muted, deafened: args.request.deafened, serverMuted: true, serverDeafened: false } } }));
  f.client.setUserState(true, false); await flush();
  f.client.setUserState(true, true); f.client.setUserState(false, false);
  f.client.disposeMicTest(); await flush();
  held.resolve({ generation: 1, result: { kind: 'user-state', state: { muted: true, deafened: false, serverMuted: true, serverDeafened: false } } });
  await flush();
  const requests = f.calls.filter(call => call.request.kind === 'set-user-state').map(call => call.request);
  assert.equal(requests.length, 2);
  assert.equal(requests[0].muted, true); assert.equal(requests[0].deafened, false);
  assert.equal(requests[1].muted, false); assert.equal(requests[1].deafened, false);
  assert.deepEqual(Object.keys(requests[1]).sort(), ['deafened', 'kind', 'muted']);
  assert.equal(f.errors.length, 0);
  await f.dispose();
});

test('native user state reads are single-flight typed and never echo arbitrary fields', async () => {
  const f = fixture(), held = deferred();
  f.handlers.set('user-state', () => held.promise);
  const first = f.client.getUserState();
  assert.equal(first, f.client.getUserState());
  held.resolve({ generation: 1, result: { kind: 'user-state', state: { muted: true, deafened: true, serverMuted: false, serverDeafened: true, privateNative: 'excluded' } } });
  const state = await first;
  assert.equal(state.muted, true); assert.equal(state.serverDeafened, true);
  assert.equal('privateNative' in state, false);
  assert.equal(f.calls.filter(call => call.request.kind === 'user-state').length, 1);
  await f.dispose();
});

test('malformed native state receipts cannot become success or mutate RAM-clip presentation', async () => {
  for (const result of [{ kind: 'applied' }, { kind: 'snapshot', sequence: 100, snapshot: ready() },
    { kind: 'user-state', state: { muted: false, deafened: false, serverMuted: false, serverDeafened: false } }]) {
    const f = fixture();
    f.handlers.set('set-user-state', () => ({ generation: 1, result }));
    f.client.setUserState(true, false); await flush();
    assert.equal(f.errors.length, 1);
    assert.equal(f.client.getMicTestDuration(), 0);
    await f.dispose();
  }
});

test('retired native state work cannot submit a pending pair or apply to the replacement owner', async () => {
  const f = fixture(), held = deferred();
  f.handlers.set('set-user-state', () => held.promise);
  f.client.setUserState(true, false); await flush();
  f.client.setUserState(true, true);
  f.context = { generation: 2, owner: 'replacement' };
  held.resolve({ generation: 1, result: { kind: 'user-state', state: { muted: true, deafened: false, serverMuted: false, serverDeafened: false } } });
  await flush();
  assert.equal(f.calls.filter(call => call.request.kind === 'set-user-state').length, 1);
  assert.equal(f.errors.length, 0);
  await f.dispose();
});

function userStatePresentationFixture() {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/signalr.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const setter = deferred(), leave = deferred();
  const f = { context: { generation: 1, owner: 'owned' }, leaves: 0, signouts: 0, reads: 0, logouts: 0, failLeave: false, failRead: false };
  const store = { currentUser: { id: 'owned', isMuted: true, isDeafened: false },
    currentChannelId: null, voiceUsers: [], channelUsersMap: {}, isJoiningChannel: false, speaking: {},
    setIsJoiningChannel: value => { store.isJoiningChannel = value; },
    setSystemToast: () => {},
    friends: [], modals: {},
    updateUserStatus: (id, update) => { assert.equal(id, store.currentUser.id); Object.assign(store.currentUser, update); },
    logout: () => { f.logouts++; store.currentUser = null; } };
  class FakeAccountClient {
    constructor(_invoke, apply, _format, _report, presentVoice) { f.applyData = apply; f.presentVoice = presentVoice; }
    audioContext() { return f.context; }
    async voiceAction(action) { return f.voiceAction ? f.voiceAction(action) : { kind: 'rejected', reason: 'network' }; }
    async leaveVoice() { f.leaves++; if (f.failLeave) throw new Error('native leave failed'); await leave.promise; }
    async signOut() { f.signouts++; f.context = null; }
    onAchievementProposal() { return () => {}; }
    onIncomingChannelCall() { return () => {}; }
    onAchievementUnlocked() { return () => {}; }
    onForceLogout() { return () => {}; }
    onConnectionUpdate() { return () => {}; }
    isSessionReady() { return f.context !== null; }
    dispose() {}
  }
  const exports = {};
  const achievementExports = {};
  const cacheExports = {};
  const startupExports = {};
  for (const [file, module] of [['achievement-client.ts', achievementExports], ['achievement-cache.ts', cacheExports], ['startup-presentation.ts', startupExports]]) {
    const source = readFileSync(new URL('../src/renderer/src/hybrid/' + file, import.meta.url), 'utf8');
    vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, { exports: module, TextEncoder });
  }
  const mocks = {
    './prototype': { prototypeFacade: value => value, inactiveSubscription: () => () => {}, PrototypeOperationError: Error },
    './account-client': { AccountClient: FakeAccountClient },
    './platform': { invoke: async () => {} },
    '../store/useAppStore': { useAppStore: { getState: () => store, setState: value => Object.assign(store, value), subscribe: () => () => {} } },
    '../store/useSpeakingStore': {
      useSpeakingStore: {
        getState: () => ({ speaking: store.speaking, setSpeaking: (id, value) => { store.speaking[id] = value; } }),
        setState: value => { store.speaking = value.speaking ? { ...value.speaking } : {}; }
      }
    },
    './achievement-client': achievementExports,
    './achievement-cache': cacheExports,
    './startup-presentation': startupExports,
    './chatPeer': { installNativeChat: () => () => {} },
    './stream-adapter': {
      clearNativeLocalStream: () => {},
      confirmNativeCapture: () => { throw new Error('audio fixture must not start capture'); },
      stopNativeCapture: () => { throw new Error('audio fixture must not stop capture'); }
    },
     '../assets/sounds/call.mp3': { default: 'sound:call' },
     '../assets/sounds/join.mp3': { default: 'sound:join' },
     '../assets/sounds/leave.mp3': { default: 'sound:leave' },
     '../assets/sounds/achievement.mp3': { default: 'sound:achievement' },
     '../i18n': { default: { t: key => key } },
    './audio-preferences': { enableAudioPreferences: () => {}, presentAudioSettings: value => value, resetAudioPreferences: () => {} },
    './audio': { audioClient: () => ({ setUserState: () => setter.promise, getUserState: async () => {
      f.reads++; if (f.failRead) throw new Error('native state unavailable');
      return { muted: false, deafened: false, serverMuted: true, serverDeafened: false };
    } }) }
  };
  vm.runInNewContext(compiled, { exports, require: id => { if (!(id in mocks)) throw new Error('Unexpected native-state adapter import: ' + id); return mocks[id]; } });
  f.dispose = exports.installAccountFixture();
  return { ...f, live: f, store, setter, leave, set: exports.setNativeUserState, service: exports.signalRService, dispose: f.dispose };
}

test('failed native mute cannot leave the optimistic UI claiming silence while voice continues', async () => {
  const f = userStatePresentationFixture();
  f.set(true, false); f.setter.reject(new Error('native state failed')); await flush();
  assert.equal(f.live.leaves, 1); assert.equal(f.live.reads, 0);
  f.leave.resolve(); await flush();
  assert.equal(f.live.reads, 1);
  assert.equal(f.store.currentUser.isMuted, false);
  assert.equal(f.live.signouts, 0);
  f.dispose();
});

test('unconfirmed native silence retires only the current account when safe Leave or state recovery also fails', async () => {
  for (const failure of ['failLeave', 'failRead']) {
    const f = userStatePresentationFixture(); f.live[failure] = true;
    f.set(true, true); f.setter.reject(new Error('native state failed')); f.leave.resolve(); await flush();
    assert.equal(f.live.leaves, 1); assert.equal(f.live.signouts, 1); assert.equal(f.live.logouts, 1);
    assert.equal(f.store.currentUser, null);
    f.dispose();
  }
});

test('late failed mute cannot leave or log out a replacement native account generation', async () => {
  const f = userStatePresentationFixture(); f.set(true, false);
  f.live.context = { generation: 2, owner: 'replacement' };
  f.store.currentUser = { id: 'replacement', isMuted: false, isDeafened: false };
  f.setter.reject(new Error('retired state failed')); await flush();
  assert.equal(f.live.leaves, 0); assert.equal(f.live.signouts, 0); assert.equal(f.live.logouts, 0);
  assert.equal(f.store.currentUser.id, 'replacement');
  f.dispose();
});

test('native call status follows accepted state instead of peer connection', () => {
  const f = userStatePresentationFixture();
  const call = { channelId: null, callId: 'peer', users: [{ id: 'peer' }], accepted: false, incoming: null, peers: [] };
  f.live.presentVoice(call);
  assert.equal(f.store.callStatus, 'calling');
  f.live.presentVoice({ ...call, accepted: true, peers: [] });
  assert.equal(f.store.callStatus, 'connected');
  f.live.presentVoice({ ...call, accepted: false, peers: [{ id: 'peer', connection: 'connected' }] });
  assert.equal(f.store.callStatus, 'calling');
  f.live.presentVoice({ channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
  assert.equal(f.store.callStatus, 'idle');
  f.dispose();
});

test('native presentation hook preserves original mic-test JSX, timing and animation code', () => {
  const root = path.resolve('.');
  const file = path.join(root, 'src/renderer/src/components/Settings/MicTestPanel.tsx');
  const original = readFileSync(file, 'utf8').replaceAll('\r\n', '\n');
  const transformed = prototypeBuild(root).transform(original, file).code;
  assert.equal(transformed.slice(transformed.indexOf('  return (')), original.slice(original.indexOf('  return (')));
  assert.ok(transformed.includes('useNativeMicTestPresentation(setStage, setIssue, setDuration, setPosition, setPlaying)'));
  for (const effect of ['springs.press', 'springs.pop', 'duration: 900', 'duration: 760', 'duration-[420ms]']) {
    assert.equal(transformed.split(effect).length, original.split(effect).length);
  }
  for (const file of ['audio-client.ts', 'audio.ts', 'mic-test-presentation.ts']) {
    const source = readFileSync(path.join(root, 'src/renderer/src/hybrid', file), 'utf8');
    assert.ok(!/getUserMedia|new AudioContext|AudioWorklet|MediaRecorder|localStorage|\.pcm/.test(source));
  }
});

test('audio subscribers are bounded and unsubscribe stops further presentation updates', async () => {
  const f = fixture();
  let calls = 0;
  const removed = f.client.subscribeMicTestState(() => calls++);
  removed();
  for (let count = 0; count < 32; count++) f.client.subscribeMicTestState(() => undefined);
  assert.throws(() => f.client.subscribeMicTestState(() => undefined), /audio-subscriber-limit/);
  await f.client.prepareMicTest(); await flush();
  assert.equal(calls, 1);
  await f.dispose();
});

test('native preference edits batch related fields and retain only the latest pending value', async () => {
  const f = fixture();
  const held = deferred();
  let first = true;
  f.handlers.set('patch', () => {
    if (first) { first = false; return held.promise; }
    return { generation: 1, result: { kind: 'applied' } };
  });
  f.client.editPreference('inputVolume', 125);
  f.client.editPreference('inputVolume', 130);
  f.client.editPreference('micThresholdMode', 'manual');
  f.client.editPreference('manualThresholdValue', -35);
  await flush();
  const calls = () => f.calls.filter(call => call.request.kind === 'patch');
  assert.equal(calls().length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(calls()[0].request.edits)), [
    { key: 'inputVolume', value: 130 }, { key: 'micThresholdMode', value: 'manual' }, { key: 'manualThresholdValue', value: -35 }
  ]);
  f.client.editPreference('inputVolume', 140);
  f.client.editPreference('inputVolume', 150);
  f.client.disposeMicTest();
  held.resolve({ generation: 1, result: { kind: 'applied' } });
  await flush();
  assert.equal(calls().length, 2);
  assert.deepEqual(JSON.parse(JSON.stringify(calls()[1].request.edits)), [{ key: 'inputVolume', value: 150 }]);
  assert.equal(f.errors.length, 0);
  await f.dispose();
});

test('failed and retired native preference edits cannot submit a queued old-owner patch', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('patch', () => held.promise);
  f.client.editPreference('inputVolume', 125);
  await flush();
  f.client.editPreference('inputVolume', 150);
  f.context = null;
  assert.equal(f.client.getMicTestDuration(), 0);
  held.resolve({ generation: 1, result: { kind: 'applied' } });
  await flush();
  assert.equal(f.calls.filter(call => call.request.kind === 'patch').length, 1);
  assert.equal(f.errors.length, 0);
  await f.dispose();
});

test('realtime peer volumes are coalesced, bounded and independent of mic-test cancellation', async () => {
  const f = fixture();
  f.handlers.set('peer-volume', () => ({ generation: 1, result: { kind: 'applied' } }));
  f.client.setPeerVolume('owned-peer', 125);
  f.client.setPeerVolume('owned-peer', 150);
  f.client.disposeMicTest();
  await flush();
  const calls = f.calls.filter(call => call.request.kind === 'peer-volume');
  assert.equal(calls.length, 1);
  assert.equal(calls[0].request.volume, 150);
  assert.equal(f.errors.length, 0);
  for (let count = 0; count < 33; count++) f.client.setPeerVolume('peer-' + count, 100);
  assert.equal(f.errors.at(-1), 'audio-preference-edit-failed');
  await f.dispose();
});

test('disabled voice calibration preserves the original fixed-threshold availability contract', () => {
  const root = path.resolve('.');
  const original = readFileSync(path.join(root, 'Legacy/src/renderer/src/services/webrtc.ts'), 'utf8');
  const adapter = readFileSync(path.join(root, 'src/renderer/src/hybrid/webrtc.ts'), 'utf8');
  assert.match(original, /export const VAD_CALIBRATION_ENABLED: boolean = false/);
  assert.match(adapter, /export const VAD_CALIBRATION_ENABLED = false/);
  assert.match(adapter, /isCalibrationAvailable: \(\) => false/);
  assert.match(adapter, /calibrateMic: async \(\) => \{ throw new CalibrationError\('CALIBRATION_ENGINE_UNAVAILABLE'/);
});

test('recordMicTest flushes pending preference edits before preparing and recording', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('patch', () => held.promise);
  f.client.editPreference('smartNoiseModel', 'deepfilter');
  f.client.editPreference('echoCancellation', true);
  await flush();
  const recording = f.client.recordMicTest();
  await flush();
  assert.equal(f.calls.some(call => call.request.kind === 'prepare'), false);
  assert.equal(f.calls.some(call => call.request.kind === 'record'), false);
  held.resolve({ generation: 1, result: { kind: 'applied' } });
  await flush();
  assert.equal(f.calls.filter(call => call.request.kind === 'prepare').length, 1);
  assert.equal(f.calls.filter(call => call.request.kind === 'record').length, 1);
  f.state = ready();
  await f.step(); await f.step();
  await recording;
  const order = f.calls.map(call => call.request.kind).filter(kind => ['patch', 'prepare', 'record'].includes(kind));
  assert.deepEqual(order, ['patch', 'prepare', 'record']);
  await f.dispose();
});

test('joinChannel shows card optimistically, rolls back on rejection and syncs speaking store', async () => {
  const f = userStatePresentationFixture();
  const pending = deferred();
  f.live.voiceAction = () => pending.promise;
  const joining = f.service.joinChannel('channel-1');
  assert.equal(f.store.currentChannelId, 'channel-1');
  assert.equal(f.store.voiceUsers.length, 1);
  assert.equal(f.store.voiceUsers[0].id, 'owned');
  assert.equal(f.store.channelUsersMap['channel-1'][0].id, 'owned');
  assert.equal(f.store.isJoiningChannel, true);
  f.live.applyData({
    user: { id: 'owned', isSpeaking: false, currentChannelId: null, currentCallUserId: null },
    channels: [{ id: 'channel-1', name: 'ch', ownerId: 'owned' }],
    friends: [], requests: [], invites: [], channelUsers: {}
  });
  assert.equal(f.store.currentChannelId, 'channel-1');
  assert.equal(f.store.voiceUsers[0].id, 'owned');
  f.live.presentVoice({ channelId: null, callId: null, users: [], accepted: false, incoming: null, peers: [] });
  assert.equal(f.store.currentChannelId, 'channel-1');
  pending.resolve({ kind: 'rejected', reason: 'full' });
  assert.equal(await joining, 'full');
  assert.equal(f.store.currentChannelId, null);
  assert.equal(f.store.voiceUsers.length, 0);
  assert.equal(f.store.isJoiningChannel, false);

  const ok = deferred();
  f.live.voiceAction = () => ok.promise;
  const accepted = f.service.joinChannel('channel-2');
  assert.equal(f.store.currentChannelId, 'channel-2');
  const voice = {
    channelId: 'channel-2', callId: null, accepted: false, incoming: null, peers: [],
    users: [{ id: 'owned', isSpeaking: true }, { id: 'peer', isSpeaking: false }]
  };
  f.live.presentVoice(voice);
  ok.resolve({ kind: 'joined', id: 'channel-2', users: voice.users });
  assert.equal(await accepted, 'ok');
  assert.equal(f.store.speaking.owned, true);
  assert.equal(f.store.speaking.peer, false);
  f.live.presentVoice({ ...voice, users: [{ id: 'owned', isSpeaking: false }, { id: 'peer', isSpeaking: true }] });
  assert.equal(f.store.speaking.owned, false);
  assert.equal(f.store.speaking.peer, true);
  const leaveTask = f.service.leaveChannel();
  assert.deepEqual(f.store.speaking, {});
  assert.deepEqual(JSON.parse(JSON.stringify(f.store.webrtcConnections)), {});
  f.leave.resolve();
  await leaveTask;
  f.dispose();
});

test('applyNativeVoiceState populates webrtcConnections from connected peers and keeps speaking active on initial channel join', () => {
  const f = userStatePresentationFixture();
  f.live.presentVoice({
    channelId: 'channel-1',
    callId: null,
    accepted: false,
    incoming: null,
    users: [{ id: 'owned', isSpeaking: true }, { id: 'peer', isSpeaking: true }],
    peers: [{ id: 'peer', connection: 'connecting' }],
  });
  assert.deepEqual(JSON.parse(JSON.stringify(f.store.webrtcConnections)), {});
  assert.equal(f.store.speaking.owned, true);
  assert.equal(f.store.speaking.peer, true);
  f.live.presentVoice({
    channelId: 'channel-1',
    callId: null,
    accepted: false,
    incoming: null,
    users: [{ id: 'owned', isSpeaking: true }, { id: 'peer', isSpeaking: true }],
    peers: [{ id: 'peer', connection: 'connected' }],
  });
  assert.deepEqual(JSON.parse(JSON.stringify(f.store.webrtcConnections)), { peer: true });
  f.dispose();
});

test('getDiagnostics is single-flight and validates all native latency fields', async () => {
  const f = fixture();
  const sample = {
    activeProfileUll: true,
    denoiserName: 'ull-fixed',
    transportMode: 'dc-2.5ms',
    aecEnabled: false,
    muted: false,
    deafened: false,
    ullTxActive: true,
    ullRxActive: true,
    captureCategory: 'gamechat',
    capturePeriodMs: 2.67,
    captureMinPeriodMs: 2.0,
    captureQuantumMs: 2.5,
    captureSampleRate: 48000,
    captureResampling: false,
    captureRaw: true,
    captureMmcss: true,
    captureDiscontinuities: 0,
    captureOverruns: 0,
    dspQueueWaitUs: 0,
    dspAlgoDelayMs: 0,
    denoiserP50Us: 12,
    denoiserP99Us: 24,
    denoiserLastUs: 11,
    denoiserMaxUs: 31,
    cpuFallbackCount: 0,
    ullTxFrameMs: 2.5,
    ullTxEncodeUs: 65,
    ullTxQueueMs: 0.5,
    ullTxBufferedBytes: 0,
    ullTxPacketsSent: 120,
    ullTxPacketsDropped: 0,
    ullRxPackets: 118,
    ullRxPlcFrames: 1,
    ullRxFecRecovered: 2,
    ullRxDecodeUs: 42,
    ullP2pRttMs: 12.5,
    ullP2pJitterMs: 1.2,
    ullRouteKind: 'udp-host',
    peerLossPct: 0,
    localRxLossPct: 1,
    jitterTargetMs: 7.5,
    jitterBufferedMs: 5.0,
    mixerQueueMs: 2.5,
    activeVoiceLanes: 1,
    renderCategory: 'gamechat',
    wasapiPeriodMs: 2.67,
    renderMinPeriodMs: 2.0,
    renderPaddingMs: 5.33,
    renderLateWriteMs: 0,
    renderDelayMs: 5,
    renderSampleRate: 48000,
    renderResampling: false,
    rawEnabled: true,
    mmcssActive: true,
    underrunCount: 0,
  };
  const held = deferred();
  f.handlers.set('diagnostics', () => held.promise);
  const a = f.client.getDiagnostics();
  assert.equal(a, f.client.getDiagnostics());
  held.resolve({ generation: 1, result: { kind: 'diagnostics', diagnostics: { ...sample, ignoredField: 999 } } });
  const result = await a;
  assert.deepEqual(JSON.parse(JSON.stringify(result)), sample);
  f.handlers.set('diagnostics', () => ({ generation: 1, result: { kind: 'diagnostics', diagnostics: { ...sample, peerLossPct: 150 } } }));
  await assert.rejects(f.client.getDiagnostics(), /audio-protocol-invalid/);
  await f.dispose();
});

test('toggling ultraLowLatency preserves echoCancellation and noiseSuppression without mutating them', () => {
  const root = path.resolve('.');
  const appSource = readFileSync(path.join(root, 'src/renderer/src/App.tsx'), 'utf8');
  const toggleStart = appSource.indexOf('const handleUltraLowLatencyToggle =');
  const toggleEnd = appSource.indexOf('const closeChangePasswordModal =', toggleStart);
  assert.ok(toggleStart > 0 && toggleEnd > toggleStart);
  const toggleBody = appSource.slice(toggleStart, toggleEnd);
  assert.ok(!toggleBody.includes('setEchoCancellationEnabled'));
  assert.ok(!toggleBody.includes('setNoiseSuppression'));
  assert.ok(!toggleBody.includes('setSpeechAnalyzerEnabled'));
  assert.ok(!toggleBody.includes('zabor_pre_ultra_low_settings'));
  const resetStart = appSource.indexOf('const resetToDefaults =');
  const resetEnd = appSource.indexOf('const applySettings =', resetStart);
  assert.ok(resetStart > 0 && resetEnd > resetStart);
  const resetBody = appSource.slice(resetStart, resetEnd);
  assert.ok(!resetBody.includes('setEchoCancellationEnabled(true)'));
  assert.ok(!resetBody.includes('echoCancellation: true'));
  const applyStart = appSource.indexOf('const applySettings =');
  const applyEnd = appSource.indexOf('const containerElRef =', applyStart);
  assert.ok(applyStart > 0 && applyEnd > applyStart);
  const applyBody = appSource.slice(applyStart, applyEnd);
  assert.ok(!applyBody.includes('zabor_pre_ultra_low_settings'));
  assert.ok(!applyBody.includes('if (effectiveUltraLow)'));
});
