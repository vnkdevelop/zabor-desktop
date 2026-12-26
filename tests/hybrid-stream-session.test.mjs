import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { readStreamFrame, readStreamSnapshot } from '../src/renderer/src/hybrid/stream-contract.ts';
import { StreamSession } from '../src/renderer/src/hybrid/stream-session.ts';

const flush = () => new Promise(resolve => setImmediate(resolve));
const context = () => ({ accountGeneration: 7, viewGeneration: 11, owner: 'owner', voice: { kind: 'channel', id: 'channel' } });
const source = slot => ({ slot, peer: `peer-${slot}`, sourceGeneration: slot + 1, nativeGeneration: '18446744073709551614', sourceEpoch: slot === 1 ? '18446744073709551615' : null });
const snapshot = () => ({ context: context(), revision: 1, sharing: false, sources: [0, 1, 2].map(source) });

function deferred() {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

function packet(c, s, sequence = 1, width = 16, height = 8) {
  const buffer = new ArrayBuffer(64 + width * height * 4);
  const header = new DataView(buffer);
  const generation = BigInt(s.nativeGeneration);
  const epoch = BigInt(s.sourceEpoch ?? '0');
  [0x4653425a, 1, 64, c.accountGeneration, c.viewGeneration, s.slot, s.sourceGeneration, sequence, width, height,
    Number(generation & 0xffffffffn), Number(generation >> 32n), Number(epoch & 0xffffffffn), Number(epoch >> 32n), Number(s.sourceEpoch !== null), 0]
    .forEach((value, index) => header.setUint32(index * 4, value, true));
  return buffer;
}

function harness(options = {}) {
  const scheduled = new Map();
  const reads = [];
  const interests = [];
  const closes = [];
  const errors = [];
  const actions = [];
  let next = 0;
  let hidden = false;
  let current = true;
  const initial = options.snapshot ?? snapshot();
  const session = new StreamSession({
    current: c => current && c.owner === 'owner' && c.accountGeneration === 7 && c.viewGeneration === 11,
    hidden: () => hidden,
    schedule: callback => { scheduled.set(next++, callback); return next - 1; },
    cancel: id => scheduled.delete(id),
    failure: error => errors.push(error),
    invoke: async (command, args) => {
      if (command === 'stream_interest') {
        interests.push(args.interest);
        if (options.interest) return options.interest(args.interest);
        return { context: args.interest.context, revision: args.interest.revision, slots: args.interest.slots };
      }
      if (command === 'stream_close_view') {
        closes.push(args.context);
        return options.close ? options.close(args.context) : { context: args.context, cleanupComplete: true };
      }
      if (command === 'stream_capture') {
        actions.push(args.action);
        if (options.capture) return options.capture(args.action);
        throw new Error('native-stream-capture-hook-required');
      }
      if (command === 'stream_state') return options.state ? options.state(args.context) : snapshot();
      assert.equal(command, 'stream_frame');
      const read = deferred();
      reads.push({ ...args.request, ...read });
      return read.promise;
    }
  }, initial);
  return { session, scheduled, reads, interests, closes, errors, actions,
    hide: value => { hidden = value; session.refreshInterest(); }, retire: () => { current = false; },
    tick: time => { const entry = scheduled.entries().next().value; assert.ok(entry, 'a visible admitted frame callback exists'); scheduled.delete(entry[0]); entry[1](time); } };
}

test('binary stream header retains full native/source u64 ownership without rounded JSON numbers', () => {
  for (const s of snapshot().sources) {
    const bytes = packet(context(), s);
    const frame = readStreamFrame(bytes, context(), s);
    assert.equal(frame.source.nativeGeneration, s.nativeGeneration);
    assert.equal(frame.source.sourceEpoch, s.sourceEpoch);
    assert.equal(frame.rgba.buffer, bytes);
    assert.equal(frame.rgba.byteOffset, 64);
  }
  for (const index of [0, 1, 2, 3, 4, 5, 6, 10, 11, 12, 13, 14, 15]) {
    const s = source(1);
    const bytes = packet(context(), s);
    const header = new DataView(bytes);
    header.setUint32(index * 4, header.getUint32(index * 4, true) + 1, true);
    assert.throws(() => readStreamFrame(bytes, context(), s));
  }
  assert.throws(() => readStreamFrame(packet(context(), source(0), 0), context(), source(0)), /pixels/);
  assert.throws(() => readStreamFrame(packet(context(), source(0), 1, 1921, 1), context(), source(0)), /pixels/);
});

test('version 2 packed I420 binary frames expose zero-copy YUV planes and reject invalid dimensions or header mismatches', () => {
  const s = source(1);
  const width = 16;
  const height = 8;
  const yLen = width * height;
  const uvLen = (width >> 1) * (height >> 1);
  const bytes = new ArrayBuffer(64 + yLen + uvLen * 2);
  const header = new DataView(bytes);
  const generation = BigInt(s.nativeGeneration);
  const epoch = BigInt(s.sourceEpoch ?? '0');
  [0x4653425a, 2, 64, context().accountGeneration, context().viewGeneration, s.slot, s.sourceGeneration, 5, width, height,
    Number(generation & 0xffffffffn), Number(generation >> 32n), Number(epoch & 0xffffffffn), Number(epoch >> 32n), Number(s.sourceEpoch !== null), 1]
    .forEach((value, index) => header.setUint32(index * 4, value, true));
  const frame = readStreamFrame(bytes, context(), s);
  assert.equal(frame.format, 'i420');
  assert.equal(frame.rgba, null);
  assert.equal(frame.y.buffer, bytes);
  assert.equal(frame.y.byteOffset, 64);
  assert.equal(frame.y.byteLength, yLen);
  assert.equal(frame.u.byteOffset, 64 + yLen);
  assert.equal(frame.u.byteLength, uvLen);
  assert.equal(frame.v.byteOffset, 64 + yLen + uvLen);
  assert.equal(frame.v.byteLength, uvLen);
  const badFormat = bytes.slice(0);
  new DataView(badFormat).setUint32(15 * 4, 0, true);
  assert.throws(() => readStreamFrame(badFormat, context(), s), /header/);
  const oddWidth = bytes.slice(0);
  new DataView(oddWidth).setUint32(8 * 4, 15, true);
  assert.throws(() => readStreamFrame(oddWidth, context(), s), /pixels/);
});

test('snapshots reject foreign call peers, duplicate slots, unsafe integers, unknown fields and mutable admission', () => {
  const valid = readStreamSnapshot(snapshot());
  assert.ok(Object.isFrozen(valid.context));
  assert.ok(Object.isFrozen(valid.sources));
  assert.ok(Object.isFrozen(valid.sources[0]));
  for (const edit of [
    v => { v.sources[1].slot = 0; }, v => { v.sources[1].peer = v.sources[0].peer; },
    v => { v.sources[1].sourceGeneration = v.sources[0].sourceGeneration; },
    v => { v.sources[0].nativeGeneration = '18446744073709551616'; },
    v => { v.sources[0].sourceEpoch = '01'; }, v => { v.context.owner = 'owner\n'; },
    v => { v.context.viewGeneration = 0x100000000; }, v => { v.sources[0].track = 'hidden'; },
    v => { v.context.voice = { kind: 'call', id: 'other' }; }
  ]) {
    const value = snapshot();
    edit(value);
    assert.throws(() => readStreamSnapshot(value));
  }
});

test('three bounded latest frames are shared by surfaces, thumbnails stop interest and scheduler', async () => {
  const h = harness();
  const painted = [];
  const shared = [];
  for (const s of snapshot().sources) h.session.subscribe(s.peer, false, frame => { if (frame) painted.push(frame); });
  h.session.subscribe('peer-0', false, frame => { if (frame) shared.push(frame); });
  await flush();
  assert.deepEqual(h.interests.at(-1).slots, [0, 1, 2]);
  h.tick(0);
  assert.equal(h.reads.length, 3);
  assert.equal(h.session.stats().pending, 3);
  for (const read of h.reads) read.resolve(packet(read.context, source(read.slot)));
  await flush();
  assert.equal(painted.length, 3);
  assert.equal(shared[0], painted[0]);
  assert.equal(h.session.stats().cached, 3);
  assert.deepEqual(h.interests.at(-1).slots, []);
  assert.equal(h.scheduled.size, 0);
  await h.session.stop();
  assert.deepEqual(h.errors, []);
});

test('native hide synchronously clears already painted live and thumbnail frames without waiting for an empty-interest receipt', async () => {
  const empty = deferred();
  let hold = true;
  const h = harness({ interest: interest => {
    if (!interest.visible && hold) { hold = false; return empty.promise; }
    return { context: interest.context, revision: interest.revision, slots: interest.slots };
  } });
  const live = [], thumbnail = [];
  h.session.subscribe('peer-0', true, frame => live.push(frame));
  h.session.subscribe('peer-0', false, frame => thumbnail.push(frame));
  await flush();
  h.tick(0);
  h.reads[0].resolve(packet(context(), source(0), 1));
  await flush();
  assert.equal(live.at(-1).sequence, 1);
  assert.equal(thumbnail.at(-1).sequence, 1);
  h.hide(true);
  assert.equal(h.session.stats().cached, 0);
  assert.equal(live.at(-1), null);
  assert.equal(thumbnail.at(-1), null);
  assert.equal(h.scheduled.size, 0);
  const interest = h.interests.at(-1);
  assert.equal(interest.visible, false);
  empty.resolve({ context: interest.context, revision: interest.revision, slots: [] });
  await flush();
  await h.session.stop();
  assert.deepEqual(h.errors, []);
});

test('restoring an idle thumbnail requires a new actual frame and cannot repaint its cached pre-hide pixels', async () => {
  const h = harness(), painted = [];
  h.session.subscribe('peer-0', false, frame => painted.push(frame));
  await flush();
  h.tick(0);
  h.reads[0].resolve(packet(context(), source(0), 1));
  await flush();
  assert.deepEqual(h.interests.at(-1).slots, []);
  h.hide(true);
  await flush();
  h.hide(false);
  await flush();
  assert.equal(painted.at(-1), null);
  assert.deepEqual(h.interests.at(-1).slots, [0]);
  h.tick(40);
  assert.equal(painted.filter(Boolean).length, 1);
  h.reads[1].resolve(packet(context(), source(0), 2));
  await flush();
  assert.equal(painted.at(-1).sequence, 2);
  assert.deepEqual(h.interests.at(-1).slots, []);
  await h.session.stop();
  assert.deepEqual(h.errors, []);
});

test('no frame read occurs before actual interest receipt; latest interests remain one in flight', async () => {
  const pending = [];
  const h = harness({ interest: interest => { const d = deferred(); pending.push({ interest, ...d }); return d.promise; } });
  h.session.subscribe('peer-0', true, () => {});
  h.session.subscribe('peer-1', true, () => {});
  h.session.subscribe('peer-2', true, () => {});
  assert.equal(pending.length, 1);
  assert.equal(h.reads.length, 0);
  assert.equal(h.scheduled.size, 0);
  pending[0].resolve({ context: context(), revision: pending[0].interest.revision, slots: pending[0].interest.slots });
  await flush();
  assert.equal(pending.length, 2);
  assert.deepEqual(pending[1].interest.slots, [0, 1, 2]);
  pending[1].resolve({ context: context(), revision: pending[1].interest.revision, slots: [0, 1, 2] });
  await flush();
  assert.equal(h.scheduled.size, 1);
  const stop = h.session.stop();
  await flush();
  assert.equal(pending.length, 3);
  assert.deepEqual(pending[2].interest.slots, []);
  pending[2].resolve({ context: context(), revision: pending[2].interest.revision, slots: [] });
  await stop;
});

test('empty polls and duplicate sequence never synthesize readiness or frame sequence', async () => {
  const h = harness();
  const painted = [];
  h.session.subscribe('peer-0', true, frame => { if (frame) painted.push(frame); });
  await flush();
  h.tick(0);
  h.reads[0].resolve(new ArrayBuffer(0));
  await flush();
  assert.equal(painted.length, 0);
  h.tick(40);
  h.reads[1].resolve(packet(context(), source(0), 4));
  await flush();
  h.tick(80);
  h.reads[2].resolve(packet(context(), source(0), 4));
  await flush();
  assert.equal(painted.length, 1);
  assert.equal(painted[0].sequence, 4);
  await h.session.stop();
});

test('minimize drops pending drawing, sends empty native interest and resumes only after acknowledgement', async () => {
  const h = harness();
  const painted = [];
  h.session.subscribe('peer-0', true, frame => { if (frame) painted.push(frame); });
  await flush();
  h.tick(0);
  h.hide(true);
  h.reads[0].resolve(packet(context(), source(0)));
  await flush();
  assert.equal(painted.length, 0);
  assert.deepEqual(h.interests.at(-1).slots, []);
  assert.equal(h.interests.at(-1).visible, false);
  assert.equal(h.scheduled.size, 0);
  h.hide(false);
  await flush();
  h.tick(50);
  h.reads[1].resolve(packet(context(), source(0), 2));
  await flush();
  assert.equal(painted.length, 1);
  await h.session.stop();
});

test('source replacement suppresses late old replies and retains the one-read-per-slot limit', async () => {
  const h = harness();
  const painted = [];
  h.session.subscribe('peer-0', true, frame => { if (frame) painted.push(frame); });
  await flush();
  h.tick(0);
  const replacement = snapshot();
  replacement.revision = 2;
  replacement.sources[0].sourceGeneration = 4;
  replacement.sources[0].sourceEpoch = '8';
  assert.equal(h.session.updateSnapshot(replacement), true);
  await flush();
  assert.equal(h.reads.length, 1);
  h.reads[0].resolve(packet(context(), source(0)));
  await flush();
  assert.equal(painted.length, 0);
  h.tick(100);
  h.reads[1].resolve(packet(context(), replacement.sources[0]));
  await flush();
  assert.equal(painted.length, 1);
  assert.equal(painted[0].source.sourceGeneration, 4);
  await h.session.stop();
});

test('native source-revision rejection is retried only after a strictly newer exact snapshot and a new native demand receipt', async () => {
  const next = snapshot(); next.revision = 2; next.sources[0].sourceGeneration = 4;
  let first = true;
  const h = harness({ state: async () => next, interest: async interest => {
    if (first) { first = false; throw new Error('native-stream-sources-changed'); }
    return { context: interest.context, revision: interest.revision, slots: interest.slots };
  } });
  h.session.subscribe('peer-0', true, () => {});
  await flush();
  assert.deepEqual(h.interests.map(interest => interest.stateRevision), [1, 2]);
  assert.deepEqual(h.errors, []);
  assert.equal(h.session.state().revision, 2);
  assert.equal(h.reads.length, 0);
  assert.equal(h.scheduled.size, 1);
  await h.session.stop();
});

test('unchanged snapshots cannot clear native source-revision rejection and manufacture demand success', async () => {
  const h = harness({ state: async () => snapshot(), interest: async () => { throw new Error('native-stream-sources-changed'); } });
  h.session.subscribe('peer-0', true, () => {});
  await flush();
  assert.ok(h.errors.some(error => error.message === 'native-stream-sources-changed'));
  assert.equal(h.reads.length, 0);
  assert.equal(h.scheduled.size, 0);
  await h.session.stop();
});

test('host-hidden rejection does not acknowledge a visible interest and newer hide intent waits for its actual empty native receipt', async () => {
  const held = deferred();
  const h = harness({ interest: async interest => {
    if (interest.visible) return held.promise;
    return { context: interest.context, revision: interest.revision, slots: [] };
  } });
  h.session.subscribe('peer-0', true, () => {});
  h.hide(true);
  held.reject(new Error('native-stream-host-hidden'));
  await flush();
  assert.deepEqual(h.interests.map(interest => interest.visible), [true, false]);
  assert.equal(h.interests.at(-1).slots.length, 0);
  assert.equal(h.reads.length, 0);
  assert.equal(h.scheduled.size, 0);
  assert.deepEqual(h.errors, []);
  await h.session.stop();
});

test('retired account/call ownership cannot update or paint; stop awaits reads and exact native cleanup', async () => {
  const cleanup = deferred();
  const h = harness({ close: () => cleanup.promise });
  const painted = [];
  h.session.subscribe('peer-0', true, frame => { if (frame) painted.push(frame); });
  await flush();
  h.tick(0);
  const other = snapshot();
  other.context.viewGeneration++;
  other.revision++;
  assert.equal(h.session.updateSnapshot(other), false);
  h.retire();
  let settled = false;
  const stop = h.session.stop().then(() => { settled = true; });
  assert.equal(h.session.stop(), h.session.stop());
  await flush();
  assert.equal(h.closes.length, 0);
  assert.equal(settled, false);
  h.reads[0].resolve(packet(context(), source(0)));
  await flush();
  assert.equal(painted.length, 0);
  assert.deepEqual(h.closes, [context()]);
  assert.equal(settled, false);
  cleanup.resolve({ context: context(), cleanupComplete: true });
  await stop;
  assert.equal(settled, true);
  assert.equal(h.session.stats().cached, 0);
  assert.equal(h.session.stats().pending, 0);
});

test('stop ignores stale in-flight reads and stale close view while context retires', async () => {
  const h = harness({ close: async () => { throw new Error('stale-native-stream-context'); } });
  h.session.subscribe('peer-0', true, () => {});
  await flush();
  h.tick(0);
  h.reads[0].reject(new Error('stale-native-stream-context'));
  await flush();
  await h.session.stop();
  assert.equal(h.closes.length, 1);
  assert.deepEqual(h.errors, []);
});

test('unsupported demand/capture/cleanup cannot be reported as successful native operations', async () => {
  const h = harness();
  await assert.rejects(h.session.startCapture('window:owned', 'low', false, false), /capture-hook-required/);
  await assert.rejects(h.session.stopCapture(), /capture-hook-required/);
  assert.equal(h.session.state().sharing, false);
  await h.session.stop();
  const missing = harness({ interest: async () => { throw new Error('native-stream-demand-hook-required'); }, close: async () => { throw new Error('native-stream-cleanup-hook-required'); } });
  missing.session.subscribe('peer-0', true, () => {});
  await flush();
  await assert.rejects(missing.session.stop());
  assert.equal(missing.reads.length, 0);
  assert.equal(missing.scheduled.size, 0);
  assert.ok(missing.errors.some(error => /demand-hook-required/.test(error.message)));
  assert.ok(missing.errors.some(error => /cleanup-hook-required|demand-hook-required/.test(error.message)));
});

test('wrong cleanup and generic capture booleans fail instead of manufacturing a receipt', async () => {
  for (const reply of [true, { kind: 'started', sharing: true }, { context: context(), kind: 'stopped', sharing: false }]) {
    const h = harness({ capture: async () => reply });
    await assert.rejects(h.session.startCapture('window:owned', 'low', false, false), /receipt/);
    await assert.rejects(h.session.stopCapture(), /receipt/);
    await h.session.stop();
  }
  const h = harness({ close: async () => ({ context: { ...context(), viewGeneration: 12 }, cleanupComplete: true }) });
  await assert.rejects(h.session.stop(), /cleanup-receipt/);
});

test('subscription release is idempotent, bounded and cannot remove a replacement surface', async () => {
  const h = harness();
  const release = h.session.subscribe('peer-0', false, () => {});
  release();
  h.session.subscribe('peer-0', false, () => {});
  release();
  assert.equal(h.session.stats().surfaces, 1);
  for (let index = 1; index < 64; index++) h.session.subscribe('peer-0', false, () => {});
  assert.throws(() => h.session.subscribe('peer-0', false, () => {}), /surface-unavailable/);
  await h.session.stop();
});

test('capture UI identity distinguishes a refused start, one retained stop and a subsequent capture in the same view', async () => {
  const receipt = action => ({ context: context(), kind: action.kind === 'start' ? 'started' : 'stopped', sharing: action.kind === 'start', cleanupComplete: action.kind === 'stop' });
  const h = harness({ capture: async action => receipt(action) });
  const first = h.session.startCapture('native-source:11:1:0', 'low', false, false);
  await first;
  assert.equal(h.session.ownsCapture(first), true);
  assert.equal(h.session.captureActive(first), true);
  const refused = h.session.startCapture('native-source:11:1:0', 'low', false, false);
  await assert.rejects(refused, /capture-busy/);
  assert.equal(h.session.ownsCapture(refused), false);
  const stopping = h.session.stopCapture();
  assert.equal(h.session.stopCapture(), stopping);
  assert.equal(h.session.captureActive(first), false);
  await stopping;
  assert.equal(h.session.ownsCaptureStop(stopping), true);
  const next = h.session.startCapture('native-source:11:2:0', 'high', false, false);
  assert.equal(h.session.ownsCapture(first), false);
  assert.equal(h.session.ownsCaptureStop(stopping), false);
  await next;
  assert.equal(h.session.captureActive(next), true);
  assert.deepEqual(h.actions.map(action => action.kind), ['start', 'stop', 'start']);
  await h.session.stop();
});

test('native stream modules contain no browser media/network engine or encoded frame path', () => {
  for (const path of ['stream-contract.ts', 'stream-session.ts', 'stream-adapter.ts', 'stream-surface.tsx']) {
    const text = readFileSync(new URL(`../src/renderer/src/hybrid/${path}`, import.meta.url), 'utf8');
    assert.doesNotMatch(text, /new MediaStream|captureStream|getUserMedia|getDisplayMedia|RTCPeerConnection|AudioContext|toDataURL|toBlob|base64|image\/(png|jpeg)|fetch\(/);
  }
  for (const path of ['stream_bridge.rs', 'stream_packet.rs']) {
    const text = readFileSync(new URL(`../src-tauri/src/${path}`, import.meta.url), 'utf8');
    assert.doesNotMatch(text, /MediaEngine::new|VoiceSession::new|ScreenCapture::start|CameraCapture::start|HubConnection::connect|tokio::spawn|serde_json::to_vec/);
  }
});

test('60Hz rAF ticks with sub-16ms IPC and single empty poll sustain consecutive reads without halving to 30fps', async () => {
  const h = harness();
  const painted = [];
  h.session.subscribe('peer-0', true, frame => { if (frame) painted.push(frame); });
  await flush();
  h.tick(0);
  h.reads[0].resolve(packet(context(), source(0), 1));
  await flush();
  h.tick(16.6);
  assert.equal(h.reads.length, 2);
  h.reads[1].resolve(new ArrayBuffer(0));
  await flush();
  h.tick(33.3);
  assert.equal(h.reads.length, 3);
  h.reads[2].resolve(packet(context(), source(0), 2));
  await flush();
  h.tick(50.0);
  assert.equal(h.reads.length, 4);
  h.reads[3].resolve(packet(context(), source(0), 3));
  await flush();
  h.tick(66.6);
  assert.equal(h.reads.length, 5);
  h.reads[4].resolve(packet(context(), source(0), 4));
  await flush();
  assert.deepEqual(painted.map(frame => frame.sequence), [1, 2, 3, 4]);
  await h.session.stop();
  assert.deepEqual(h.errors, []);
});

test('clearLocalSource synchronously retracts the owner source, clears subscriptions and notifies', async () => {
  const initial = snapshot();
  initial.sources[0] = { ...source(0), peer: 'owner' };
  const h = harness({ snapshot: initial });
  const seen = [];
  let notified = 0;
  h.session.subscribeState(() => {
    notified++;
    seen.push(h.session.has('owner'));
  });
  const painted = [];
  h.session.subscribe('owner', true, frame => painted.push(frame));
  assert.equal(h.session.has('owner'), true);
  const before = notified;
  const paintedBefore = painted.length;
  h.session.clearLocalSource();
  assert.equal(h.session.has('owner'), false);
  assert.ok(notified > before);
  assert.equal(seen.at(-1), false);
  assert.ok(painted.length > paintedBefore && painted.at(-1) === null);
  assert.equal(h.session.state().sources.some(item => item.peer === 'owner'), false);
  assert.equal(h.session.state().sources.some(item => item.peer === 'peer-1'), true);
  await h.session.stop();
});
