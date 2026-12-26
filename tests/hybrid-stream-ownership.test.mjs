import assert from 'node:assert/strict';
import test from 'node:test';
import { connectNativeStreams } from '../src/renderer/src/hybrid/stream-connection.ts';

const context = (viewGeneration = 1) => ({ accountGeneration: 7, viewGeneration, owner: 'owner', voice: { kind: 'channel', id: `channel-${viewGeneration}` } });
const snapshot = (viewGeneration = 1) => ({ context: context(viewGeneration), revision: 1, sharing: false, sources: [] });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const flush = async () => { for (let index = 0; index < 12; index++) await Promise.resolve(); };
const adapter = index => import(`../src/renderer/src/hybrid/stream-adapter.ts?ownership=${index}`);

test('stream adapter keeps the exact failed owner and one sticky native cleanup rather than releasing it in finally', async () => {
  const native = await adapter(1);
  let calls = 0;
  const failure = new Error('native-stream-cleanup-incomplete');
  const session = { state: () => ({}), subscribeState: () => () => {}, stop: () => { calls++; return Promise.reject(failure); } };
  const release = native.installStreamAdapter(session);
  const cleanup = release();
  await assert.rejects(cleanup, error => error === failure);
  assert.equal(release(), cleanup);
  assert.equal(calls, 1);
  assert.equal(native.currentStreamSession(), session);
  assert.throws(() => native.installStreamAdapter({ ...session }), /adapter-unavailable/);
});

test('stream adapter releases its owner only after the held original cleanup succeeds', async () => {
  const native = await adapter(2);
  const held = deferred();
  const session = { state: () => ({}), subscribeState: () => () => {}, stop: () => held.promise };
  const release = native.installStreamAdapter(session);
  const cleanup = release();
  assert.equal(native.currentStreamSession(), session);
  assert.throws(() => native.installStreamAdapter({ ...session }), /adapter-unavailable/);
  held.resolve();
  await cleanup;
  assert.equal(native.currentStreamSession(), null);
});

test('native source context replacement retires the old view without issuing demand against its stale ticket', async () => {
  let value = snapshot();
  const installed = [];
  const closed = [];
  const interests = [];
  const connection = await connectNativeStreams({
    account: () => ({ generation: 7, owner: 'owner' }),
    listen: async () => () => {}, hidden: () => false,
    schedule: () => 1, cancel: () => {}, failure: error => { throw error; },
    invoke: async (command, args) => {
      if (command === 'stream_state') return value;
      if (command === 'stream_interest') { interests.push(args.interest); throw new Error('stale-native-stream-context'); }
      if (command === 'stream_close_view') { closed.push(args.context); return { context: args.context, cleanupComplete: true }; }
      throw new Error(command);
    },
    install: session => { installed.push(session); return () => session.stop(); }
  });
  value = snapshot(2);
  await connection.resync();
  assert.equal(installed.length, 2);
  assert.deepEqual(closed, [context()]);
  assert.equal(interests.length, 0);
  assert.equal(installed[0].state(), null);
  await connection.close();
  assert.deepEqual(closed, [context(), context(2)]);
});

test('stream connection still joins original view cleanup when a pending native resync rejects', async () => {
  const held = deferred();
  let value = snapshot();
  let closes = 0;
  const connection = await connectNativeStreams({
    account: () => ({ generation: 7, owner: 'owner' }), listen: async () => () => {},
    hidden: () => false, schedule: () => 1, cancel: () => {}, failure: () => {},
    invoke: async (command, args) => {
      if (command === 'stream_state') return value;
      if (command === 'stream_close_view') { closes++; return { context: args.context, cleanupComplete: true }; }
      throw new Error(command);
    }, install: session => () => session.stop()
  });
  value = held.promise;
  const pending = connection.resync();
  const observed = pending.catch(error => error);
  const closing = connection.close();
  held.reject(new Error('native-stream-unavailable'));
  await observed;
  await assert.rejects(closing, /native-stream-unavailable/);
  await flush();
  assert.equal(closes, 1);
  assert.equal(connection.close(), closing);
});

test('transient stale-native-stream-context on stream_state clears current view without failure and resyncs cleanly', async () => {
  let mode = 'stale';
  const errors = [];
  const installed = [];
  const connection = await connectNativeStreams({
    account: () => ({ generation: 7, owner: 'owner' }),
    listen: async () => () => {}, hidden: () => false,
    schedule: () => 1, cancel: () => {}, failure: error => errors.push(error),
    invoke: async (command, args) => {
      if (command === 'stream_state') {
        if (mode === 'stale') throw new Error('stale-native-stream-context');
        return snapshot(2);
      }
      if (command === 'stream_close_view') return { context: args.context, cleanupComplete: true };
      throw new Error(command);
    },
    install: session => { installed.push(session); return () => session.stop(); }
  });
  assert.deepEqual(errors, []);
  assert.equal(installed.length, 0);
  mode = 'ok';
  await connection.resync();
  assert.equal(installed.length, 1);
  assert.deepEqual(errors, []);
  await connection.close();
});
