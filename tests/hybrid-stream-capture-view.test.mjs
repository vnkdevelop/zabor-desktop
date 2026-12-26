import assert from 'node:assert/strict';
import test from 'node:test';
import { presentPickerCapture, presentCaptureStop, StreamCaptureCleanupError } from '../src/renderer/src/hybrid/stream-capture-presentation.ts';

const context = () => ({ accountGeneration: 7, viewGeneration: 11, owner: 'owner', voice: { kind: 'channel', id: 'channel' } });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const flush = async () => { for (let index = 0; index < 12; index++) await Promise.resolve(); };
const selection = { source: 'native-source:11:1:0', quality: 'low', includeAudio: false, allowRemoteControl: false };

function harness(options = {}) {
  const native = deferred(), cleanup = deferred();
  let state = { context: context() }, owner = 'owner', capture = null, stopping = null;
  const calls = [], ui = [];
  const session = {
    state: () => state,
    startCapture: (...args) => { calls.push(['start', args]); if (options.busy) return Promise.reject(new Error('native-stream-capture-busy')); capture = native.promise; return capture; },
    ownsCapture: request => capture === request,
    captureActive: request => capture === request && stopping === null && !!state,
    confirmCapture: quality => { calls.push(['confirm', quality]); return capture; },
    stopCapture: () => { calls.push(['stop']); stopping = cleanup.promise; return stopping; },
    ownsCaptureStop: request => stopping === request,
    stop: () => { calls.push(['close']); return cleanup.promise; }
  };
  const presentation = { current: id => owner === id, started: (id, quality) => ui.push(['started', id, quality]), stopped: id => ui.push(['stopped', id]), failed: id => ui.push(['failed', id]) };
  return { session, presentation, calls, ui, native, cleanup,
    retire: () => { state = null; owner = 'replacement'; },
    replaceCapture: () => { capture = Promise.resolve(true); stopping = null; } };
}

test('picker start UI is unchanged until original native start and confirmation have completed', async () => {
  const h = harness();
  const started = presentPickerCapture(h.session, selection, h.presentation);
  await flush();
  assert.deepEqual(h.ui, []);
  h.native.resolve(true);
  await started;
  assert.deepEqual(h.calls.map(call => call[0]), ['start', 'confirm']);
  assert.deepEqual(h.ui, [['started', 'owner', 'low']]);
});

test('failed picker start awaits the same original stop before showing failure or clearing sharing', async () => {
  const h = harness();
  const failure = new Error('native-start-failed');
  const started = presentPickerCapture(h.session, selection, h.presentation);
  const observed = started.catch(error => error);
  h.native.reject(failure);
  await flush();
  assert.deepEqual(h.calls.map(call => call[0]), ['start', 'stop']);
  assert.deepEqual(h.ui, []);
  h.cleanup.resolve();
  assert.equal(await observed, failure);
  assert.deepEqual(h.ui, [['stopped', 'owner'], ['failed', 'owner']]);
});

test('failed capture cleanup never paints stopped success and retains both failures', async () => {
  const h = harness();
  const started = presentPickerCapture(h.session, selection, h.presentation);
  const observed = started.catch(error => error);
  const failure = new Error('start'), cleanup = new Error('cleanup');
  h.native.reject(failure);
  await flush();
  h.cleanup.reject(cleanup);
  const error = await observed;
  assert.ok(error instanceof StreamCaptureCleanupError);
  assert.deepEqual(error.errors, [failure, cleanup]);
  assert.deepEqual(h.ui, [['failed', 'owner']]);
});

test('late native start after account replacement joins only the retired view and cannot mutate the replacement UI', async () => {
  const h = harness();
  const started = presentPickerCapture(h.session, selection, h.presentation);
  const observed = started.catch(error => error);
  h.retire();
  h.native.resolve(true);
  await flush();
  assert.deepEqual(h.calls.map(call => call[0]), ['start', 'confirm', 'close']);
  assert.deepEqual(h.ui, []);
  h.cleanup.resolve();
  assert.match((await observed).message, /stale-native-stream-context/);
  assert.deepEqual(h.ui, []);
});

test('Busy before capture admission cannot stop an already active native capture', async () => {
  const h = harness({ busy: true });
  await assert.rejects(presentPickerCapture(h.session, selection, h.presentation), /capture-busy/);
  assert.deepEqual(h.calls.map(call => call[0]), ['start']);
  assert.deepEqual(h.ui, []);
});

test('replacement capture in the same view is not confirmed, stopped or presented by an old picker continuation', async () => {
  const h = harness();
  const started = presentPickerCapture(h.session, selection, h.presentation);
  const observed = started.catch(error => error);
  h.replaceCapture();
  h.native.resolve(true);
  assert.match((await observed).message, /stale-native-stream-capture/);
  assert.deepEqual(h.calls.map(call => call[0]), ['start']);
  assert.deepEqual(h.ui, []);
});

test('native stop clears UI only after the exact receipt and cannot clear a replacement owner', async () => {
  for (const replaced of [false, true]) {
    const h = harness();
    const stopped = presentCaptureStop(h.session, h.presentation);
    const observed = stopped.catch(error => error);
    assert.deepEqual(h.ui, []);
    if (replaced) h.retire();
    h.cleanup.resolve();
    const error = await observed;
    if (replaced) {
      assert.match(error.message, /stale-native-stream-context/);
      assert.deepEqual(h.calls.map(call => call[0]), ['stop', 'close']);
      assert.deepEqual(h.ui, []);
    } else assert.deepEqual(h.ui, [['stopped', 'owner']]);
  }
});

test('late original stop cannot clear the UI of a new capture started within the same voice view', async () => {
  const h = harness();
  const stopped = presentCaptureStop(h.session, h.presentation);
  const observed = stopped.catch(error => error);
  h.replaceCapture();
  h.cleanup.resolve();
  assert.match((await observed).message, /stale-native-stream-context/);
  assert.deepEqual(h.ui, []);
  assert.deepEqual(h.calls.map(call => call[0]), ['stop']);
});
