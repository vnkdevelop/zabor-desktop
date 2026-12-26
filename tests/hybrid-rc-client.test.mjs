import assert from 'node:assert/strict';
import test from 'node:test';
import { readRcProjection, readRcSubmission, validRcInput } from '../src/renderer/src/hybrid/rc-contract.ts';
import { RcClient } from '../src/renderer/src/hybrid/rc-client.ts';

const flush = () => new Promise(resolve => setImmediate(resolve));
const reference = n => ({ handle: n.toString(16).padStart(32, '0'), sourceHandle: (n + 100).toString(16).padStart(32, '0'), peer: 'peer' });
const projection = (phase = 'inactive', revision = 1) => ({ context: { accountGeneration: 7, viewGeneration: 11, owner: 'owner' }, revision,
  target: reference(1), phase, hostActive: false, confined: phase === 'ready', cleanup: 'pending', host: null });
const receipt = action => ({ context: action.context, handle: action.handle, sourceHandle: action.sourceHandle, sequence: action.sequence, kind: 'submitted' });
function deferred() { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; }
function harness(initial = projection(), respond = action => receipt(action)) {
  const calls = [], states = [], failures = [];
  let current = true;
  const client = new RcClient({ current: () => current, project: value => states.push(value), failure: error => failures.push(error),
    invoke: async (command, args) => { calls.push({ command, args }); return command === 'rc_action' ? respond(args.action) : command === 'rc_close_view' ? { context: args.context, cleanupComplete: true } : undefined; } }, initial);
  return { client, calls, states, failures, retire: () => { current = false; } };
}

test('native projections freeze ownership and reject synthetic handles, unknown fields and unsafe generations', () => {
  const valid = readRcProjection(projection());
  assert.ok(Object.isFrozen(valid)); assert.ok(Object.isFrozen(valid.context)); assert.ok(Object.isFrozen(valid.target));
  for (const edit of [v => { v.target.handle = 'peer'; }, v => { v.target.sourceHandle = v.target.handle; }, v => { v.context.accountGeneration = 2 ** 32; },
    v => { v.target.peer = 'owner'; }, v => { v.nativeWindow = 123; }, v => { v.confined = true; }, v => { v.host = reference(2); }]) {
    const value = projection(); edit(value); assert.throws(() => readRcProjection(value));
  }
});

test('submission is not accept or ready and input cannot renew decoded-frame freshness', async () => {
  const h = harness();
  h.client.operation('peer', { kind: 'start' }); await flush();
  assert.equal(h.states.at(-1).phase, 'inactive');
  h.client.input('peer', { kind: 'move', x: 0.5, y: 0.5 }); assert.equal(h.calls.length, 1);
  h.client.accept(projection('accepted', 2)); h.client.input('peer', { kind: 'mouse', button: 0, down: false }); assert.equal(h.calls.length, 1);
  h.client.accept(projection('ready', 3)); h.client.input('peer', { kind: 'move', x: 0.5, y: 0.5 }); await flush();
  assert.equal(h.calls.length, 2); assert.deepEqual(Object.keys(h.calls[1].args.action).sort(), ['context', 'handle', 'operation', 'sequence', 'sourceHandle']);
  assert.equal(h.states.length, 3);
});

test('host activity allows held releases only, never new input or frontend host input owners', async () => {
  const initial = projection('ready'); initial.hostActive = true;
  const h = harness(initial);
  for (const input of [{ kind: 'move', x: 0.5, y: 0.5 }, { kind: 'key', vk: 65, down: true, modifiers: 0 }, { kind: 'wheel', vertical: 120, horizontal: 0 }]) h.client.input('peer', input);
  assert.equal(h.calls.length, 0);
  h.client.input('peer', { kind: 'key', vk: 65, down: false, modifiers: 8 }); await flush(); assert.equal(h.calls.length, 1);
});

test('move coalescing never reorders key, mouse-down or wheel events', async () => {
  const pending = [];
  const h = harness(projection('ready'), action => { const d = deferred(); pending.push({ ...d, action }); return d.promise; });
  h.client.input('peer', { kind: 'move', x: 0.1, y: 0.1 });
  h.client.input('peer', { kind: 'move', x: 0.2, y: 0.2 });
  h.client.input('peer', { kind: 'move', x: 0.3, y: 0.3 });
  h.client.input('peer', { kind: 'key', vk: 65, down: true, modifiers: 0 });
  h.client.input('peer', { kind: 'move', x: 0.4, y: 0.4 });
  h.client.input('peer', { kind: 'wheel', vertical: 120, horizontal: 0 });
  for (let index = 0; index < 5; index++) { pending[index].resolve(receipt(pending[index].action)); await flush(); }
  const actions = h.calls.map(call => call.args.action);
  assert.deepEqual(actions.map(action => action.sequence), [1, 3, 4, 5, 6]);
  assert.deepEqual(actions.map(action => action.operation.input.kind), ['move', 'move', 'key', 'move', 'wheel']);
  assert.equal(actions[1].operation.input.x, 0.3); assert.deepEqual(h.failures, []);
});

test('bounded queues drop only moves and critical overflow closes the exact native view', async () => {
  const pending = deferred();
  const h = harness(projection('ready'), () => pending.promise);
  for (let index = 0; index < 34; index++) h.client.input('peer', { kind: 'key', vk: 65, down: index % 2 === 0, modifiers: 0 });
  await flush();
  assert.equal(h.failures.length, 1); assert.match(h.failures[0].message, /queue-full/);
  assert.equal(h.calls.at(-1).command, 'rc_close_view'); assert.deepEqual(h.calls.at(-1).args.context, projection().context);
  pending.resolve({}); await flush(); assert.equal(h.calls.filter(call => call.command === 'rc_action').length, 1);
});

test('native move queue-full is droppable while key/down/wheel queue-full fails closed', async () => {
  const move = harness(projection('ready'), () => { throw new Error('rc-queue-full'); });
  move.client.input('peer', { kind: 'move', x: 0.2, y: 0.3 }); await flush(); assert.deepEqual(move.failures, []);
  for (const input of [{ kind: 'key', vk: 65, down: false, modifiers: 0 }, { kind: 'mouse', button: 0, down: true }, { kind: 'wheel', vertical: 120, horizontal: 0 }]) {
    const h = harness(projection('ready'), () => { throw new Error('rc-queue-full'); });
    h.client.input('peer', input); await flush(); assert.equal(h.failures.length, 1); assert.equal(h.calls.at(-1).command, 'rc_close_view');
  }
});

test('same-peer replacement ignores stale completion and clears unsent original input', async () => {
  const d = deferred(); const h = harness(projection('ready'), () => d.promise);
  h.client.input('peer', { kind: 'key', vk: 65, down: true, modifiers: 0 });
  h.client.input('peer', { kind: 'key', vk: 65, down: false, modifiers: 0 });
  const next = projection('inactive', 2); next.target = reference(2); h.client.accept(next);
  d.resolve({ malformed: 'old-request' }); await flush();
  assert.equal(h.calls.length, 1); assert.equal(h.failures.length, 0); assert.equal(h.states.at(-1).target.handle, reference(2).handle);
  assert.equal(h.client.accept(projection('ready', 1)), false);
});

test('foreign owner/view events and retired account cannot start or send input', () => {
  const h = harness(); const next = projection('ready', 2); next.context.viewGeneration++;
  assert.equal(h.client.accept(next), false); assert.throws(() => h.client.operation('foreign-peer', { kind: 'start' }));
  h.retire(); assert.throws(() => h.client.operation('peer', { kind: 'start' })); assert.equal(h.calls.length, 0);
});

test('surface geometry is only an untrusted hint, not a ready/consent/frame grant', async () => {
  const h = harness(); await h.client.hints('peer', [10, 20, 300, 200], false);
  assert.equal(h.states.length, 1); assert.equal(h.states[0].phase, 'inactive');
  assert.deepEqual(Object.keys(h.calls[0].args).sort(), ['blocked', 'bounds', 'context', 'sourceHandle']);
  assert.throws(() => h.client.hints('peer', [NaN, 0, 1, 1], false));
});

test('stop immediately bypasses queued input and uses retained native view cleanup without inventing a permission transition', async () => {
    const h = harness(projection('ready'));
  h.client.operation('peer', { kind: 'stop' }); await h.client.stop();
  assert.deepEqual(h.calls.map(call => call.command), ['rc_close_view']);
  assert.deepEqual(h.calls[0].args.context, projection().context);
  assert.equal(h.states.length, 1);
});

test('repeated cleanup retains the exact native request and cannot acknowledge while original input is still pending', async () => {
  const input = deferred(), cleanup = deferred(), calls = [], failures = [];
  const client = new RcClient({ current: () => true, project: () => {}, failure: error => failures.push(error),
    invoke: (command, args) => { calls.push({ command, args }); return command === 'rc_action' ? input.promise : cleanup.promise; } }, projection('ready'));
  client.input('peer', { kind: 'key', vk: 65, down: true, modifiers: 0 });
  const first = client.stop(), second = client.stop();
  assert.strictEqual(first, second);
  let completed = false;
  void first.then(() => { completed = true; });
  cleanup.resolve({ context: projection().context, cleanupComplete: true }); await flush();
  assert.equal(completed, false);
  input.resolve(receipt(calls[0].args.action)); await first;
  assert.equal(completed, true);
  assert.equal(calls.filter(call => call.command === 'rc_close_view').length, 1);
  assert.deepEqual(failures, []);
});

test('failed emergency cleanup stays failed on every later stop and joins the outstanding original input', async () => {
  const input = deferred(), cleanup = deferred(), calls = [], failures = [];
  const client = new RcClient({ current: () => true, project: () => {}, failure: error => failures.push(error),
    invoke: (command, args) => { calls.push({ command, args }); return command === 'rc_action' ? input.promise : cleanup.promise; } }, projection('ready'));
  for (let index = 0; index < 34; index++) client.input('peer', { kind: 'key', vk: 65, down: index % 2 === 0, modifiers: 0 });
  const failure = new Error('native-rc-cleanup-failed');
  cleanup.reject(failure); await flush();
  const stopped = client.stop();
  let settled = false;
  void stopped.then(() => { settled = true; }, () => { settled = true; });
  await flush(); assert.equal(settled, false);
  input.resolve({});
  await assert.rejects(stopped, error => error === failure);
  await assert.rejects(client.stop(), error => error === failure);
  assert.equal(calls.filter(call => call.command === 'rc_close_view').length, 1);
  assert.equal(failures.length, 2);
});

test('invalid native receipts fail closed and cannot substitute peer/source/sequence', async () => {
  for (const field of ['handle', 'sourceHandle', 'sequence', 'kind']) {
    const h = harness(projection(), action => ({ ...receipt(action), [field]: 'foreign' }));
    h.client.operation('peer', { kind: 'start' }); await flush(); assert.equal(h.failures.length, 1); assert.equal(h.calls.at(-1).command, 'rc_close_view');
  }
  const action = { context: projection().context, ...reference(1), sequence: 1, operation: { kind: 'start' } };
  assert.throws(() => readRcSubmission({ ...receipt(action), frameTime: Date.now() }, action));
});

test('input contracts reject nonfinite, out-of-range, fractional and unsafe modifier values', () => {
  for (const input of [{ kind: 'move', x: Infinity, y: 0 }, { kind: 'move', x: -1, y: 0 }, { kind: 'mouse', button: 3, down: true },
    { kind: 'wheel', vertical: 32768, horizontal: 0 }, { kind: 'key', vk: 65.5, down: true, modifiers: 0 }, { kind: 'key', vk: 65, down: false, modifiers: 16 }]) assert.equal(validRcInput(input), false);
});

test('strict close receipt rejects missing, foreign, incomplete or extra capability fields and failure remains retained', async () => {
  for (const receipt of [undefined, { context: projection().context, cleanupComplete: false },
    { context: { ...projection().context, owner: 'foreign' }, cleanupComplete: true },
    { context: projection().context, cleanupComplete: true, nativeWindow: 123 }]) {
    const calls = [];
    const client = new RcClient({ current: () => true, project: () => {}, failure: () => {},
      invoke: async command => { calls.push(command); return receipt; } }, projection());
    await assert.rejects(client.stop(), /invalid-native-rc-cleanup-receipt/);
    await assert.rejects(client.stop(), /invalid-native-rc-cleanup-receipt/);
    assert.deepEqual(calls, ['rc_close_view']);
  }
});

test('metadata refresh is single-flight and stop joins the original pending poll without accepting late readiness', async () => {
  const poll = deferred(), calls = [], states = [];
  const client = new RcClient({ current: () => true, project: value => states.push(value), failure: () => {},
    invoke: async (command, args) => { calls.push(command); return command === 'rc_state' ? poll.promise : { context: args.context, cleanupComplete: true }; } }, projection());
  const first = client.refresh(); assert.strictEqual(first, client.refresh());
  const stopped = client.stop(); let settled = false;
  void stopped.then(() => { settled = true; }); await flush();
  assert.equal(settled, false); assert.deepEqual(calls, ['rc_state', 'rc_close_view']);
  poll.resolve(projection('ready', 2)); await stopped;
  assert.equal(states.length, 1);
});

test('stop also joins one retained native surface hint instead of releasing renderer ownership early', async () => {
  const hints = deferred(), calls = [];
  const client = new RcClient({ current: () => true, project: () => {}, failure: () => {},
    invoke: async (command, args) => { calls.push(command); return command === 'rc_surface_hints' ? hints.promise : { context: args.context, cleanupComplete: true }; } }, projection());
  const first = client.hints('peer', [0, 0, 300, 200], false);
  assert.strictEqual(first, client.hints('peer', [0, 0, 300, 200], false));
  const stopped = client.stop(); let settled = false;
  void stopped.then(() => { settled = true; }); await flush();
  assert.equal(settled, false); assert.deepEqual(calls, ['rc_surface_hints', 'rc_close_view']);
  hints.resolve(); await stopped;
});

test('retired native metadata denial during stop is not a cleanup failure but never substitutes the exact close receipt', async () => {
  for (const validCleanup of [true, false]) {
    const poll = deferred(), hints = deferred(), failures = [];
    const client = new RcClient({ current: () => true, project: () => {}, failure: error => failures.push(error),
      invoke: async (command, args) => command === 'rc_state' ? poll.promise : command === 'rc_surface_hints' ? hints.promise
        : { context: args.context, cleanupComplete: validCleanup } }, projection());
    void client.refresh(); void client.hints('peer', [0, 0, 300, 200], false);
    const stopped = client.stop();
    poll.reject('rc-stale'); hints.reject(new Error('rc-stale'));
    if (validCleanup) await stopped;
    else await assert.rejects(stopped, /invalid-native-rc-cleanup-receipt/);
    assert.deepEqual(failures, []);
  }
});
