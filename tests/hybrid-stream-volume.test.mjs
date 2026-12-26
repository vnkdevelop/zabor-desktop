import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { StreamSession } from '../src/renderer/src/hybrid/stream-session.ts';

const context = () => ({ accountGeneration: 7, viewGeneration: 11, owner: 'owner', voice: { kind: 'channel', id: 'channel' } });
const source = (slot = 0, sourceGeneration = 1) => ({ slot, peer: `peer-${slot}`, sourceGeneration, nativeGeneration: '18446744073709551615', sourceEpoch: null });
const snapshot = () => ({ context: context(), revision: 1, sharing: false, sources: [source(), source(1, 2)] });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const flush = () => new Promise(resolve => setImmediate(resolve));
const receipt = (request, selected = source(request.slot, request.slot + 1)) => ({ context: request.context, source: selected, volume: request.volume, configured: true });

function harness(handler = request => receipt(request), volume) {
  let current = true;
  const calls = [], errors = [];
  const session = new StreamSession({ current: () => current, hidden: () => false, volume,
    schedule: () => 1, cancel: () => {}, failure: error => errors.push(error),
    invoke: async (command, args) => {
      calls.push({ command, args });
      if (command === 'stream_volume') return handler(args.request);
      if (command === 'stream_interest') return { context: args.interest.context, revision: args.interest.revision, slots: args.interest.slots };
      if (command === 'stream_close_view') return { context: args.context, cleanupComplete: true };
      throw new Error(command);
    }
  }, snapshot());
  return { session, calls, errors, retire: () => { current = false; } };
}

test('stream slider is bounded single-flight latest-per-source and waits for actual exact configured replies', async () => {
  const held = deferred(); let first = true;
  const h = harness(request => { if (first) { first = false; return held.promise; } return receipt(request); });
  const pending = h.session.setVolume('peer-0', 10);
  assert.equal(h.session.setVolume('peer-0', 20), pending);
  assert.equal(h.session.setVolume('peer-1', 30), pending);
  assert.equal(h.session.setVolume('peer-0', 40), pending);
  assert.equal(h.calls.length, 1);
  assert.deepEqual(h.calls[0].args.request, { context: context(), slot: 0, sourceGeneration: 1, volume: 10 });
  held.resolve(receipt(h.calls[0].args.request)); await pending;
  assert.deepEqual(h.calls.map(call => [call.args.request.slot, call.args.request.volume]), [[0, 10], [0, 40], [1, 30]]);
  await h.session.setVolume('peer-0', 0); await h.session.setVolume('peer-0', 200);
  await h.session.stop();
});

test('stream volume rejects invalid input and missing or own source without IPC', async () => {
  const h = harness();
  for (const volume of [-1, 201, 0.5, NaN, Infinity, '50']) await assert.rejects(h.session.setVolume('peer-0', volume), /invalid-native-stream-request/);
  for (const peer of ['foreign', '', 'owner']) await assert.rejects(h.session.setVolume(peer, 50), /stale-native-stream-source/);
  assert.equal(h.calls.length, 0);
  h.retire(); await assert.rejects(h.session.setVolume('peer-0', 50), /stale-native-stream-context/);
  assert.equal(h.calls.length, 0); await h.session.stop();
});

test('queued submission false or malformed stale extra source replies never qualify as volume configuration', async () => {
  for (const alter of [value => ({ ...value, configured: false }), value => ({ ...value, configured: 'true' }),
    value => ({ ...value, submitted: true }), value => ({ ...value, volume: 100 }),
    value => ({ ...value, context: { ...value.context, viewGeneration: 12 } }),
    value => ({ ...value, source: { ...value.source, sourceGeneration: 2 } }),
    value => ({ ...value, source: { ...value.source, nativeGeneration: '1' } }),
    value => ({ ...value, source: { ...value.source, sourceEpoch: '1' } }),
    value => ({ ...value, source: { ...value.source, path: 'unqualified' } }), () => null]) {
    const h = harness(request => alter(receipt(request)));
    await assert.rejects(h.session.setVolume('peer-0', 50), /invalid-native-stream-volume-receipt/);
    assert.notEqual(h.session.state(), null);
    await h.session.stop();
  }
});

test('view cleanup joins held original volume while queued edits and late configuration are revoked', async () => {
  const held = deferred(); const h = harness(() => held.promise);
  const pending = h.session.setVolume('peer-0', 50), observed = pending.catch(error => error);
  h.session.setVolume('peer-1', 80);
  let closed = false; const closing = h.session.stop().then(() => { closed = true; });
  await flush(); assert.equal(closed, false);
  assert.equal(h.calls.some(call => call.command === 'stream_close_view'), false);
  held.resolve(receipt(h.calls[0].args.request));
  assert.match((await observed).message, /stale-native-stream-source/);
  await closing;
  assert.equal(h.calls.filter(call => call.command === 'stream_volume').length, 1);
  assert.equal(h.calls.at(-1).command, 'stream_close_view');
});

test('same peer source or account replacement cannot redirect a queued slider value or accept a late result', async () => {
  for (const replace of [h => h.retire(), h => h.session.updateSnapshot({ ...snapshot(), revision: 2, sources: [source(0, 3), source(1, 2)] })]) {
    const held = deferred(), h = harness(() => held.promise);
    const pending = h.session.setVolume('peer-0', 50), observed = pending.catch(error => error);
    h.session.setVolume('peer-0', 90); replace(h);
    held.resolve(receipt(h.calls[0].args.request));
    assert.match((await observed).message, /stale-native-stream-source/);
    assert.equal(h.calls.filter(call => call.command === 'stream_volume').length, 1);
    await h.session.stop();
  }
});

test('failed original volume clears queued edits but does not fabricate success or poison stream cleanup', async () => {
  const held = deferred(), h = harness(() => held.promise);
  const pending = h.session.setVolume('peer-0', 50), checked = assert.rejects(pending, /native-stream-unavailable/);
  h.session.setVolume('peer-0', 80); held.reject(new Error('native-stream-unavailable'));
  await checked; assert.equal(h.calls.length, 1); assert.notEqual(h.session.state(), null);
  await h.session.stop(); assert.equal(h.calls.at(-1).command, 'stream_close_view');
});

test('restored original UI volumes configure new exact sources without replaying queued values against replacements', async () => {
  const held = deferred(); let currentSource = source(); let first = true;
  const h = harness(request => { if (first) { first = false; return held.promise; } return receipt(request, currentSource); }, peer => peer === 'peer-0' ? 35 : 80);
  const pending = h.session.setVolume('peer-0', 50), observed = pending.catch(error => error);
  h.session.setVolume('peer-0', 90);
  currentSource = source(0, 3);
  h.session.updateSnapshot({ ...snapshot(), revision: 2, sources: [currentSource] });
  held.resolve(receipt(h.calls[0].args.request));
  assert.match((await observed).message, /stale-native-stream-source/);
  await flush();
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_volume').map(call => [call.args.request.sourceGeneration, call.args.request.volume]), [[1, 50], [3, 35]]);
  await h.session.stop();
});

test('installed volume restore uses only current registered remote sources and does not repeat on unrelated revisions', async () => {
  const h = harness(request => receipt(request), peer => peer === 'peer-0' ? 25 : 75);
  h.session.restoreVolumes(); await flush();
  assert.deepEqual(h.calls.map(call => call.args.request.volume), [25, 75]);
  h.session.updateSnapshot({ ...snapshot(), revision: 2, sharing: true }); await flush();
  assert.equal(h.calls.filter(call => call.command === 'stream_volume').length, 2);
  await h.session.stop();
});

test('rapid source metadata restores stay one retained task with only newest exact slot sources', async () => {
  const held = deferred(); let selected = source(), first = true;
  const h = harness(request => { if (first) { first = false; return held.promise; } return receipt(request, selected); }, () => 65);
  h.session.restoreVolumes([selected]);
  await flush();
  for (let generation = 3; generation <= 50; generation++) {
    selected = source(0, generation);
    h.session.updateSnapshot({ ...snapshot(), revision: generation, sources: [selected] });
  }
  assert.equal(h.calls.filter(call => call.command === 'stream_volume').length, 1);
  held.resolve(receipt(h.calls[0].args.request)); await flush();
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_volume').map(call => call.args.request.sourceGeneration), [1, 50]);
  await h.session.stop();
});

test('original UI stream controls bind only distinct native gain and stream volume IPC remains local main authorized', () => {
  const read = path => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
  const facade = read('src/renderer/src/hybrid/webrtc.ts');
  assert.match(facade, /setStreamVolumeRealtime:.*setNativeStreamVolume/);
  assert.match(facade, /updateRemoteStreamVolume:[\s\S]*?streamVolumes\[id\] \?\? 100/);
  assert.match(read('src-tauri/src/main.rs'), /async fn stream_volume[\s\S]*?authorize\(&window\)\?/);
  assert.match(read('src-tauri/build.rs'), /"stream_volume"/);
  assert.match(read('src-tauri/capabilities/prototype.json'), /"allow-stream-volume"/);
  const work = read('rust/crates/zabor-native/src/shell/account/stream.rs');
  assert.match(work, /commit_peer_resource\(self.voice_ticket, &lifetime/);
  assert.match(work, /source\.lease\.is_same\(&receiver\.source_lease\(\)\)/);
  assert.doesNotMatch(work.slice(work.indexOf('pub(crate) fn volume'), work.indexOf('fn admit')), /persist|save_settings|StreamOperation::Focus|StartStream/);
});
