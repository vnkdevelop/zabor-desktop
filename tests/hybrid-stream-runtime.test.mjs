import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const runtime = index => import(`../src/renderer/src/hybrid/stream-runtime.ts?runtime=${index}`);
const context = (viewGeneration = 1) => ({ accountGeneration: 7, viewGeneration, owner: 'owner', voice: { kind: 'channel', id: `channel-${viewGeneration}` } });
const snapshot = (viewGeneration = 1, revision = 1) => ({ context: context(viewGeneration), revision, sharing: false, sources: [] });
const deferred = () => { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const flush = async () => { for (let index = 0; index < 24; index++) await Promise.resolve(); };

function harness(options = {}) {
  let owner = options.owner ?? null, value = snapshot(), hidden = false;
  let accountChanged, visibilityChanged;
  const calls = [], installed = [], failures = [];
  const released = { account: 0, visibility: 0 };
  const dependencies = {
    account: () => owner,
    hidden: () => hidden,
    schedule: () => { throw new Error('no-source runtime must not read frames'); }, cancel: () => {},
    failure: error => failures.push(error),
    listenAccount: callback => { accountChanged = callback; return () => { released.account++; }; },
    listenVisibility: callback => { visibilityChanged = callback; return () => { released.visibility++; }; },
    install: session => { installed.push(session); if (options.install) return options.install(session); return () => session.stop(); },
    invoke: async (command, args) => {
      calls.push({ command, args });
      if (command === 'stream_state') return value;
      if (command === 'stream_interest') return { context: args.interest.context, revision: args.interest.revision, slots: args.interest.slots };
      if (command === 'stream_close_view') return options.close ? options.close(args.context) : { context: args.context, cleanupComplete: true };
      throw new Error(command);
    }
  };
  return { dependencies, calls, installed, failures, released, setOwner: next => { owner = next; }, setState: next => { value = next; },
    changed: () => accountChanged(), hide: next => { hidden = next; visibilityChanged(); } };
}

test('installed runtime stays idle before authentication and native source changes update one exact account-owned session', async () => {
  const { installStreamRuntime } = await runtime(1), h = harness();
  const dispose = await installStreamRuntime(h.dependencies);
  assert.equal(h.calls.length, 0);
  h.setOwner({ generation: 7, owner: 'owner' }); h.changed();
  await flush();
  assert.equal(h.installed.length, 1);
  assert.equal(h.installed[0].state().revision, 1);
  h.setState(snapshot(1, 2)); h.changed();
  await flush();
  assert.equal(h.installed.length, 1);
  assert.equal(h.installed[0].state().revision, 2);
  await dispose();
  assert.deepEqual(h.released, { account: 1, visibility: 1 });
  assert.equal(h.calls.filter(call => call.command === 'stream_close_view').length, 1);
});

test('runtime has one installation owner and retains its exact cleanup promise until native close completes', async () => {
  const { installStreamRuntime } = await runtime(2), held = deferred();
  const h = harness({ owner: { generation: 7, owner: 'owner' }, close: () => held.promise });
  const dispose = await installStreamRuntime(h.dependencies);
  const closing = dispose();
  assert.equal(dispose(), closing);
  await assert.rejects(installStreamRuntime(h.dependencies), /runtime-unavailable/);
  held.resolve({ context: context(), cleanupComplete: true });
  await closing;
  assert.deepEqual(h.released, { account: 1, visibility: 1 });
});

test('logout releases only the installed original view and prevents late renderer source registration', async () => {
  const { installStreamRuntime } = await runtime(3), h = harness({ owner: { generation: 7, owner: 'owner' } });
  const dispose = await installStreamRuntime(h.dependencies);
  h.setOwner(null); h.changed();
  await flush();
  assert.equal(h.installed[0].state(), null);
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_close_view').map(call => call.args.context), [context()]);
  await dispose();
  assert.equal(h.installed.length, 1);
});

test('repeated account recovery retires each disconnected stream view and rebinds only the current channel or call', async () => {
  const { installStreamRuntime } = await runtime('reconnect'), h = harness({ owner: { generation: 7, owner: 'owner' } });
  const dispose = await installStreamRuntime(h.dependencies);
  for (const generation of [2, 3, 4]) {
    h.setOwner(null); h.changed();
    await flush();
    assert.equal(h.installed.at(-1).state(), null);
    const queries = h.calls.filter(call => call.command === 'stream_state').length;
    h.changed();
    await flush();
    assert.equal(h.calls.filter(call => call.command === 'stream_state').length, queries);
    const next = snapshot(generation);
    if (generation === 3) next.context.voice = { kind: 'call', id: 'friend' };
    h.setState(next);
    h.setOwner({ generation: 7, owner: 'owner' }); h.changed();
    await flush();
    assert.deepEqual(h.installed.at(-1).state().context, next.context);
    assert.equal(h.installed.length, generation);
  }
  await dispose();
  assert.equal(h.calls.filter(call => call.command === 'stream_close_view').length, 4);
  assert.deepEqual(h.failures, []);
  assert.deepEqual(h.released, { account: 1, visibility: 1 });
});

test('close during held replacement metadata also joins the new native view that has not reached the renderer', async () => {
  const { installStreamRuntime } = await runtime(4), h = harness({ owner: { generation: 7, owner: 'owner' } }), held = deferred();
  const dispose = await installStreamRuntime(h.dependencies);
  h.setState(held.promise); h.changed();
  await flush();
  const closing = dispose();
  held.resolve(snapshot(2));
  await closing;
  assert.equal(h.installed.length, 1);
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_close_view').map(call => call.args.context), [context(2), context()]);
});

test('failed runtime cleanup keeps installation closed to a replacement and never treats a wrong receipt as success', async () => {
  const { installStreamRuntime } = await runtime(5), h = harness({ owner: { generation: 7, owner: 'owner' }, close: async () => ({ context: context(2), cleanupComplete: true }) });
  const dispose = await installStreamRuntime(h.dependencies);
  const closing = dispose();
  await assert.rejects(closing, /cleanup-receipt/);
  assert.equal(dispose(), closing);
  await assert.rejects(installStreamRuntime(h.dependencies), /runtime-unavailable/);
  assert.equal(h.calls.filter(call => call.command === 'stream_close_view').length, 1);
});

test('failed adapter installation still closes the original native view and removes account listener without synthetic state', async () => {
  const { installStreamRuntime } = await runtime(6), h = harness({ owner: { generation: 7, owner: 'owner' }, install: () => { throw new Error('adapter-install-failed'); } });
  await assert.rejects(installStreamRuntime(h.dependencies), /adapter-install-failed/);
  assert.equal(h.released.account, 1);
  assert.equal(h.released.visibility, 0);
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_close_view').map(call => call.args.context), [context()]);
});

test('native runtime visibility uses the original session and refreshes metadata without registering a browser media owner', async () => {
  const { installStreamRuntime } = await runtime(7), h = harness({ owner: { generation: 7, owner: 'owner' } });
  const dispose = await installStreamRuntime(h.dependencies);
  h.hide(true);
  await flush();
  assert.equal(h.installed.length, 1);
  assert.ok(h.calls.some(call => call.command === 'stream_interest' && !call.args.interest.visible && call.args.interest.slots.length === 0));
  h.hide(false);
  await flush();
  assert.ok(h.calls.some(call => call.command === 'stream_interest' && call.args.interest.visible));
  assert.deepEqual(h.failures, []);
  await dispose();
});

test('shutdown during held original adapter retirement also closes the replacement metadata view before completing', async () => {
  const { installStreamRuntime } = await runtime(8), retired = deferred(), replacement = deferred();
  const h = harness({ owner: { generation: 7, owner: 'owner' }, install: session => async () => {
    await session.stop();
    if (session === h.installed[0]) await retired.promise;
  }, close: current => current.viewGeneration === 2 ? replacement.promise : { context: current, cleanupComplete: true } });
  const dispose = await installStreamRuntime(h.dependencies);
  h.setState(snapshot(2)); h.changed();
  await flush();
  assert.equal(h.calls.filter(call => call.command === 'stream_close_view').length, 1);
  let finished = false;
  const closing = dispose().then(() => { finished = true; });
  retired.resolve();
  await flush();
  const closed = h.calls.filter(call => call.command === 'stream_close_view').map(call => call.args.context);
  const pending = !finished;
  replacement.resolve({ context: context(2), cleanupComplete: true });
  await closing;
  assert.deepEqual(closed, [context(), context(2)]);
  assert.equal(pending, true);
  assert.equal(h.installed.length, 1);
});

test('logout during held original adapter retirement cannot install the replacement native snapshot under a lost account', async () => {
  const { installStreamRuntime } = await runtime(9), retired = deferred();
  const h = harness({ owner: { generation: 7, owner: 'owner' }, install: session => async () => {
    await session.stop();
    if (session === h.installed[0]) await retired.promise;
  } });
  const dispose = await installStreamRuntime(h.dependencies);
  h.setState(snapshot(2)); h.changed();
  await flush();
  h.setOwner(null); h.changed();
  retired.resolve();
  await flush();
  await new Promise(resolve => setImmediate(resolve));
  const installations = h.installed.length;
  await dispose();
  assert.equal(installations, 1);
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_close_view').map(call => call.args.context), [context(), context(2)]);
  assert.deepEqual(h.failures, []);
});

test('failed original adapter retirement still closes the uninstalled replacement but keeps runtime cleanup failed', async () => {
  const { installStreamRuntime } = await runtime(10), retired = deferred();
  const failure = new Error('original-adapter-cleanup-failed');
  const h = harness({ owner: { generation: 7, owner: 'owner' }, install: session => async () => {
    await session.stop();
    if (session === h.installed[0]) await retired.promise;
  } });
  const dispose = await installStreamRuntime(h.dependencies);
  h.setState(snapshot(2)); h.changed();
  await flush();
  const closing = dispose();
  const observed = closing.catch(error => error);
  retired.reject(failure);
  assert.equal(await observed, failure);
  assert.equal(dispose(), closing);
  assert.equal(h.installed.length, 1);
  assert.deepEqual(h.calls.filter(call => call.command === 'stream_close_view').map(call => call.args.context), [context(), context(2)]);
  await assert.rejects(installStreamRuntime(h.dependencies), /runtime-unavailable/);
});

test('runtime installation belongs to private-native startup or explicitly isolated fixture and consumes native account notifications rather than frame-driven authority', () => {
  const main = readFileSync(new URL('../src/renderer/src/hybrid/main.tsx', import.meta.url), 'utf8');
  const split = main.indexOf('const info = contract as ProbeInfo');
  assert.match(main.slice(0, split), /return installStreamRuntime\(/);
  assert.match(main.slice(0, split), /await installNativeStreamConnection\(/);
  assert.match(main.slice(0, split), /listenAccount: subscribeNativeStreams/);
  assert.doesNotMatch(main.slice(split), /installStreamRuntime\(/);
  assert.match(main.slice(split), /if \(info\.streamFixture && \(!info\.accountFixture \|\| !info\.audioFixture \|\| info\.persistentFixture \|\| screen !== 'login'\)\)/);
  assert.match(main.slice(split), /if \(info\.streamFixture\) \{\s+try \{\s+setPrivateNativePresentation\(true\);\s+disposeStreams = await installNativeStreamConnection\(\)/);
  const code = readFileSync(new URL('../src/renderer/src/hybrid/stream-runtime.ts', import.meta.url), 'utf8');
  assert.doesNotMatch(code, /setInterval|setTimeout|MediaEngine|new MediaStream|RTCPeerConnection|AudioContext|captureStream|getUserMedia/);
  const bridge = readFileSync(new URL('../src-tauri/src/account_bridge.rs', import.meta.url), 'utf8');
  assert.match(bridge, /stream_revision: if session\.mailbox\.authenticated_owner/);
  assert.match(bridge, /session\.streams\.set_visible\(visible\)/);
  assert.match(bridge, /session\.streams\.bind\(&stream_owner\).*\n\s+session\.rc\.bind\(&stream_owner\).*\n\s+session\.streams\.set_visible\(self\.visible\.load\(std::sync::atomic::Ordering::Acquire\)\)/);
  const native = readFileSync(new URL('../rust/crates/zabor-native/src/shell/voice_work.rs', import.meta.url), 'utf8');
  assert.match(native, /installed\.filter\(\|installed\| \*installed\)\.and\(replaced\);\s+if installed\.is_some\(\) \{ self\.publish\(UiEvent::StreamSourcesChanged\)/);
  assert.match(native, /taken\.as_ref\(\)\.is_some_and\(Option::is_some\).*self\.publish\(UiEvent::StreamSourcesChanged\)/);
  assert.match(native, /retired\.as_ref\(\)\.is_some_and\(\|retired\| !retired\.is_empty\(\)\).*self\.publish\(UiEvent::StreamSourcesChanged\)/);
  const build = readFileSync(new URL('../src-tauri/build.rs', import.meta.url), 'utf8');
  const capability = JSON.parse(readFileSync(new URL('../src-tauri/capabilities/prototype.json', import.meta.url), 'utf8'));
  assert.deepEqual(capability.windows, ['main']);
  assert.equal(capability.local, true);
  assert.equal(capability.remote, undefined);
  for (const command of ['stream_state', 'stream_interest', 'stream_frame', 'stream_close_view', 'stream_picker_list', 'stream_picker_frame', 'stream_picker_pause', 'stream_capture']) {
    assert.ok(build.includes(`"${command}"`));
    assert.ok(capability.permissions.includes('allow-' + command.replaceAll('_', '-')));
  }
});
