import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { prototypeBuild } from '../scripts/hybrid/prototype-build.mjs';

function deferred() {
  let resolve, reject;
  const promise = new Promise((a, b) => { resolve = a; reject = b; });
  return { promise, resolve, reject };
}

function bootstrap(id = 'owner') {
  const user = { id, username: 'fixture', displayName: 'Fixture', avatarBase64: null, avatarColor: '#123abc', aboutMe: null, isOnline: true, isMuted: false, isDeafened: false, isServerMuted: false, isServerDeafened: false, isSpeaking: false, currentChannelId: null, currentCallUserId: null, lastOnline: null, showLastOnline: null, isStreaming: false, streamQuality: null, allowRemoteControl: false };
  return { user, channels: [{ id: 'channel', name: 'Fixture Channel', ownerId: id, maxUsers: null, createdAt: null }], friends: [{ ...user, id: 'friend' }], requests: [], invites: [], joke: 'fixture joke', channelUsers: {}, callUser: null };
}

function audioSettings(inputVolume = 75) {
  return { inputVolume, outputVolume: 100, selectedInput: 'default', selectedOutput: 'default', noiseSuppression: true,
    userVolumes: { friend: 125 }, language: 'ru', micThresholdMode: 'manual', manualThresholdValue: -35,
    smartNoiseModel: 'rnnoise', speechAnalyzer: false, echoCancellation: true, suppressionStrength: 15, ultraLowLatency: false };
}

function fixture(statusChanged) {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/account-client.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exports = {};
  const achievements = {};
  const achievementSource = readFileSync(new URL('../src/renderer/src/hybrid/achievement-client.ts', import.meta.url), 'utf8');
  vm.runInNewContext(ts.transpileModule(achievementSource, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, { exports: achievements, TextEncoder });
  vm.runInNewContext(compiled, { exports, setTimeout, require: name => { assert.equal(name, './achievement-client'); return achievements; } });
  const handlers = new Map();
  const calls = [], polls = [], applied = [], voices = [];
  const native = async (command, args) => {
    calls.push({ command, args });
    if (command === 'account_events') { const poll = deferred(); polls.push(poll); return poll.promise; }
    if (command === 'account_logout') return handlers.has('logout') ? handlers.get('logout')() : { closed: true };
    const kind = args.request.kind;
    if (handlers.has(kind)) return handlers.get(kind)(args.request);
    if (kind === 'connect') return { generation: 1, result: { kind: 'connected' } };
    if (kind === 'exists') return { generation: 1, result: { kind: 'exists', exists: true } };
    if (kind === 'captcha') return { generation: 1, result: { kind: 'captcha', id: 'challenge', imageBase64: 'image' } };
    if (kind === 'read-settings' || kind === 'save-settings') return { generation: 1, result: { kind: 'settings', settings: args.request.settings ?? audioSettings() } };
    if (kind === 'roster') return { generation: 1, result: args.request.action.kind === 'lookup-user'
      ? { kind: 'user', user: bootstrap().friends[0] } : args.request.action.kind === 'members'
      ? { kind: 'members', members: bootstrap().friends } : { kind: 'roster', data: bootstrap() } };
    if (kind === 'profile') return { generation: 1, result: args.request.action.kind === 'delete-account'
      ? { kind: 'deleted' } : args.request.action.kind === 'change-password'
      ? { kind: 'confirmed' } : { kind: 'roster', data: bootstrap() } };
    if (kind === 'login' || kind === 'register') return { generation: 1, result: { kind: 'signed-in', data: bootstrap() } };
    throw new Error('unexpected fixture command');
  };
  const transport = async (command, args) => {
    const value = await native(command, args);
    return command === 'account_action' ? { eventSequence: 0, ...value } : value;
  };
  const client = new exports.AccountClient(transport, data => applied.push(data), error => `${error.key}:${error.minutes}`, undefined, state => voices.push(state), statusChanged);
  return { client, handlers, calls, polls, applied, voices, decodeSettings: exports.decodeAudioSettings };
}

test('account connection and login remain single-flight and wait for typed terminal results', async () => {
  const f = fixture();
  const connected = deferred();
  f.handlers.set('connect', () => connected.promise);
  const a = f.client.connect(), b = f.client.connect();
  assert.equal(a, b);
  assert.equal(f.client.isConnected(), false);
  connected.resolve({ generation: 1, result: { kind: 'connected' } });
  assert.equal(await a, true);
  assert.equal(f.client.isSessionReady(), false);
  const login = deferred();
  f.handlers.set('login', () => login.promise);
  const first = f.client.login('fixture', 'fixture-only');
  assert.equal(first, f.client.login('fixture', 'fixture-only'));
  assert.equal(f.applied.length, 0);
  login.resolve({ generation: 1, result: { kind: 'signed-in', data: bootstrap() } });
  assert.equal(await first, 'ok');
  assert.equal(f.applied.length, 1);
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(await f.client.getJokeOfTheDay(), 'fixture joke');
  f.client.dispose();
});

test('explicit login and registration publish authenticated stream ownership even when transport is already connected', async () => {
  for (const register of [false, true]) {
    const f = fixture(), contexts = [];
    f.client.onStreamUpdate(value => contexts.push(value));
    await f.client.connect();
    assert.equal(contexts.length, 0);
    if (register) assert.equal(await f.client.register('fixture', 'fixture-only', 'name', null, '#123abc'), true);
    else assert.equal(await f.client.login('fixture', 'fixture-only'), 'ok');
    assert.deepEqual(JSON.parse(JSON.stringify(contexts)), [{ generation: 1, owner: 'owner' }]);
    f.client.dispose();
  }
});

test('reconnected transport waits for terminal native restoration before republishing media ownership', async () => {
  const f = fixture(), contexts = [], restoration = deferred();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.client.onStreamUpdate(value => contexts.push(value));
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'disconnected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.client.audioContext(), null);
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 3, event: { kind: 'snapshot', data: bootstrap() } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.client.isConnected(), true);
  assert.equal(f.client.isSessionReady(), false);
  f.handlers.set('resume-session', () => restoration.promise);
  const pending = f.client.resumeSession();
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(contexts.length, 0);
  restoration.resolve({ generation: 1, eventSequence: 4, result: { kind: 'session-resumed', data: bootstrap() } });
  assert.equal(await pending, 'restored');
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(contexts.length, 1);
  f.client.dispose();
});

test('compact mute and deafen update users in place without reapplying stale channel membership', async () => {
  const statuses = [], f = fixture(status => statuses.push(status)), data = bootstrap();
  data.channelUsers = { channel: [data.user] };
  f.handlers.set('login', () => ({ generation: 1, result: { kind: 'signed-in', data } }));
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const voice = { channelId: 'channel', callId: null, users: [data.user, data.friends[0]], accepted: false, incoming: null, peers: [] };
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 5, event: { kind: 'voice', state: voice } }] });
  await new Promise(resolve => setImmediate(resolve));
  const { id, isOnline, isServerMuted, isServerDeafened, currentCallUserId, lastOnline, isStreaming, streamQuality, allowRemoteControl } = data.user;
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 6, event: { kind: 'user-status', status: {
    id, isOnline, isMuted: true, isDeafened: true, isServerMuted, isServerDeafened, isSpeaking: false,
    currentChannelId: 'channel', currentCallUserId, lastOnline, isStreaming, streamQuality, allowRemoteControl
  } } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.length, 1);
  assert.equal(statuses.length, 1);
  assert.equal(statuses[0].isMuted, true);
  assert.equal(statuses[0].isDeafened, true);
  assert.deepEqual(Array.from(f.voices.at(-1).users, user => user.id), ['owner', 'friend']);
  f.client.dispose();
});

test('a delayed full account snapshot preserves newer native voice membership and local mute without losing roster updates', async () => {
  const f = fixture(), initial = bootstrap();
  initial.channelUsers = { channel: [initial.user] };
  f.handlers.set('login', () => ({ generation: 1, eventSequence: 1, result: { kind: 'signed-in', data: initial } }));
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const local = { ...initial.user, isMuted: true, isDeafened: true, currentChannelId: 'channel' };
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 10, event: { kind: 'voice', state: {
    channelId: 'channel', callId: null, users: [local, initial.friends[0]], accepted: false, incoming: null, peers: []
  } } }] });
  await new Promise(resolve => setImmediate(resolve));
  const delayed = bootstrap();
  delayed.channelUsers = { channel: [delayed.user] };
  delayed.channels[0].name = 'updated roster';
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 8, event: { kind: 'snapshot', data: delayed } }] });
  await new Promise(resolve => setImmediate(resolve));
  const presented = f.applied.at(-1);
  assert.deepEqual(Array.from(presented.channelUsers.channel, user => user.id), ['owner', 'friend']);
  assert.equal(presented.user.isMuted, true);
  assert.equal(presented.user.isDeafened, true);
  assert.equal(presented.user.currentChannelId, 'channel');
  assert.equal(presented.channels[0].name, 'updated roster');
  const authoritative = bootstrap();
  authoritative.channelUsers = { channel: [authoritative.user] };
  f.polls[2].resolve({ generation: 1, events: [{ sequence: 11, event: { kind: 'snapshot', data: authoritative } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(Array.from(f.applied.at(-1).channelUsers.channel, user => user.id), ['owner']);
  f.client.dispose();
});

test('failed native restoration remains unavailable until a successful retry completes', async () => {
  const f = fixture(), contexts = [];
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.client.onStreamUpdate(context => contexts.push(context));
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'disconnected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  f.handlers.set('resume-session', () => { throw { code: 'network', key: 'validation.connectionError' }; });
  assert.equal(await f.client.resumeSession(), 'network');
  assert.equal(f.client.audioContext(), null);
  assert.equal(contexts.length, 0);
  f.handlers.set('resume-session', () => ({ generation: 1, eventSequence: 3, result: { kind: 'session-resumed', data: bootstrap() } }));
  assert.equal(await f.client.resumeSession(), 'restored');
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(contexts.length, 1);
  f.client.dispose();
});

test('delayed account snapshots cannot restore an old call peer or channel after a newer native voice transition', async () => {
  const f = fixture(), initial = bootstrap();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const voice = { channelId: null, callId: 'new-peer', users: [], accepted: true, incoming: null, peers: [] };
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 10, event: { kind: 'voice', state: voice } }] });
  await new Promise(resolve => setImmediate(resolve));
  const delayed = bootstrap();
  delayed.user.currentChannelId = 'channel';
  delayed.channelUsers = { channel: [delayed.user, delayed.friends[0]] };
  delayed.callUser = initial.friends[0];
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 8, event: { kind: 'snapshot', data: delayed } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.at(-1).user.currentChannelId, null);
  assert.equal(f.applied.at(-1).user.currentCallUserId, 'new-peer');
  assert.equal(f.applied.at(-1).callUser, null);
  assert.deepEqual(Array.from(f.applied.at(-1).channelUsers.channel, user => user.id), ['friend']);
  f.client.dispose();
});

test('a newer disconnect before a held resume reply cannot acknowledge a fully restored session', async () => {
  const f = fixture(), resumed = deferred();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'disconnected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  f.handlers.set('resume-session', () => resumed.promise);
  const pending = f.client.resumeSession();
  await new Promise(resolve => setImmediate(resolve));
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 6, event: { kind: 'disconnected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  resumed.resolve({ generation: 1, eventSequence: 5, result: { kind: 'session-resumed', data: bootstrap() } });
  assert.equal(await pending, 'network');
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(f.client.audioContext(), null);
  f.handlers.set('resume-session', () => ({ generation: 1, eventSequence: 7, result: { kind: 'session-resumed', data: bootstrap() } }));
  assert.equal(await f.client.resumeSession(), 'restored');
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('chat event dispatch never consumes roster voice or other-peer presentation watermarks', async () => {
  const f = fixture(), chats = [];
  assert.equal(await f.client.connect(), true);
  assert.equal(await f.client.login('fixture', 'fixture-only'), 'ok');
  const stop = f.client.onChatPresentation((context, data, sequence) => chats.push({ context, data, sequence }));
  f.polls[0].resolve({ generation: 1, events: [
    { sequence: 20, event: { kind: 'snapshot', data: bootstrap() } },
    { sequence: 3, event: { kind: 'chat', data: { fixture: 'peer-a' } } },
    { sequence: 4, event: { kind: 'chat', data: { fixture: 'peer-b' } } }
  ] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(chats.length, 2);
  assert.equal(chats[0].sequence, 3);
  assert.equal(chats[0].context.owner, 'owner');
  assert.equal(f.applied.length, 2);
  assert.equal(f.client.isSessionReady(), true);
  stop(); f.client.dispose();
});

test('compact native status updates preserve avatars and profiles without consuming voice watermarks', async () => {
  const f = fixture();
  const data = bootstrap();
  data.user.avatarBase64 = 'retained-avatar';
  data.channelUsers = { channel: [data.user] };
  f.handlers.set('login', () => ({ generation: 1, result: { kind: 'signed-in', data } }));
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const { id, isOnline, isMuted, isDeafened, isServerMuted, isServerDeafened, currentChannelId,
    currentCallUserId, lastOnline, isStreaming, streamQuality, allowRemoteControl } = data.user;
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'user-status', status: {
    id, isOnline, isMuted, isDeafened, isServerMuted, isServerDeafened, isSpeaking: true, currentChannelId,
    currentCallUserId, lastOnline, isStreaming, streamQuality, allowRemoteControl
  } } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.at(-1).user.isSpeaking, true);
  assert.equal(f.applied.at(-1).user.avatarBase64, 'retained-avatar');
  assert.equal(f.applied.at(-1).channelUsers.channel[0].isSpeaking, true);
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('native stream and RC notifications are owner-derived and cannot revive a logged-out account', async () => {
  const f = fixture(), updates = [], rcUpdates = [];
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const release = f.client.onStreamUpdate(context => updates.push({ generation: context.generation, owner: context.owner }));
  const releaseRc = f.client.onRcUpdate(() => {
    const context = f.client.audioContext();
    rcUpdates.push(context && { generation: context.generation, owner: context.owner });
  });
  const others = Array.from({ length: 3 }, () => f.client.onStreamUpdate(() => {}));
  assert.throws(() => f.client.onStreamUpdate(() => {}), /account-protocol-invalid/);
  for (const [index, revision] of [1, 1, 3, 2].entries()) {
    f.polls[index].resolve({ generation: 1, events: [], streamRevision: revision, ...(index === 1 ? { rcChanged: true } : {}) });
    await new Promise(resolve => setImmediate(resolve));
  }
  assert.deepEqual(updates, [{ generation: 1, owner: 'owner' }, { generation: 1, owner: 'owner' }]);
  await f.client.signOut();
  f.polls[4].resolve({ generation: 1, events: [], streamRevision: 100, rcChanged: true });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(updates.length, 2);
  assert.deepEqual(rcUpdates, [{ generation: 1, owner: 'owner' }]);
  assert.equal(f.client.audioContext(), null);
  release(); releaseRc(); others.forEach(unsubscribe => unsubscribe()); f.client.dispose();
});

test('malformed native stream revision cannot become a source-change or ready notification', async () => {
  for (const revision of [0, -1, 0x100000000, 1.5, '1', null]) {
    const f = fixture(), updates = [];
    await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    f.client.onStreamUpdate(context => updates.push(context));
    f.polls[0].resolve({ generation: 1, events: [], streamRevision: revision });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(updates.length, 0);
    assert.equal(f.client.isSessionReady(), false);
    f.client.dispose();
  }
});

test('file progress polling is independent from full chat and account watermarks and its subscriptions are bounded', async () => {
  const f = fixture(), progress = [], chats = [];
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const stop = f.client.onChatFileProgress((context, data, sequence) => progress.push({ context, data, sequence }));
  const others = Array.from({ length: 3 }, () => f.client.onChatFileProgress(() => undefined));
  assert.throws(() => f.client.onChatFileProgress(() => undefined), /account-protocol-invalid/);
  f.client.onChatPresentation((context, data, sequence) => chats.push(sequence));
  f.polls[0].resolve({ generation: 1, events: [
    { sequence: 100, event: { kind: 'snapshot', data: bootstrap() } },
    { sequence: 30, event: { kind: 'chat-file-progress', data: { progress: 0.5 } } },
    { sequence: 10, event: { kind: 'chat', data: {} } },
  ] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(progress.length, 1);
  assert.equal(progress[0].sequence, 30);
  assert.equal(progress[0].context.owner, 'owner');
  assert.deepEqual(chats, [10]);
  assert.equal(f.applied.length, 2);
  stop(); others.forEach(unsubscribe => unsubscribe()); f.client.dispose();
});

test('native resume is single-flight and sends only generation without credentials or profile paths', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('resume-session', request => {
    assert.deepEqual(Object.keys(request).sort(), ['generation', 'kind']);
    assert.equal(request.generation, null);
    return held.promise;
  });
  const a = f.client.resumeSession(), b = f.client.resumeSession();
  assert.equal(a, b);
  await Promise.resolve();
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(f.applied.length, 0);
  held.resolve({ generation: 7, eventSequence: 2, result: { kind: 'session-resumed', data: bootstrap() } });
  assert.equal(await a, 'restored');
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(f.client.audioContext().generation, 7);
  assert.equal(f.applied.length, 1);
  assert.equal(f.calls.filter(call => call.command === 'account_action').length, 1);
  assert.equal(await f.client.resumeSession(), 'restored');
  assert.equal(f.calls.filter(call => call.command === 'account_action').length, 1);
  f.client.dispose();
});

test('empty native resume does not claim hub connectivity or synthesize login data', async () => {
  const f = fixture();
  f.handlers.set('resume-session', () => ({ generation: 1, result: { kind: 'session-resumed', data: null } }));
  assert.equal(await f.client.resumeSession(), 'empty');
  assert.equal(f.client.isConnected(), false);
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(f.client.audioContext(), null);
  assert.equal(f.applied.length, 0);
  assert.equal(f.polls.length, 0);
  assert.equal(await f.client.connect(), true);
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(await f.client.login('fixture', 'fixture-only'), 'ok');
  f.client.dispose();
});

test('resume preserves storage owner rejection and throttling distinctions without another JS Login', async () => {
  for (const [code, key, expected] of [
    ['session-storage-unavailable', 'validation.sessionSaveError', 'network'],
    ['session-owner-mismatch', 'validation.sessionSaveError', 'network'],
    ['client-rejected', 'main.connection.clientRejectedTitle', 'network'],
    ['throttled', 'validation.authThrottled', 'network'],
    ['invalid-password', 'validation.invalidPassword', 'empty'],
    ['network', 'validation.connectionError', 'network']
  ]) {
    const f = fixture();
    f.handlers.set('resume-session', () => { throw { code, key, minutes: code === 'throttled' ? 3 : null }; });
    assert.equal(await f.client.resumeSession(), expected);
    assert.equal(f.client.lastConnectionError, key);
    assert.equal(f.client.isClientRejected, code === 'client-rejected');
    if (code === 'throttled') assert.equal(f.client.lastAuthThrottleMessage, `${key}:3`);
    assert.equal(f.applied.length, 0);
    assert.equal(f.client.isSessionReady(), false);
    assert.equal(f.calls.filter(call => call.command === 'account_action').length, 1);
    assert.equal(f.calls.filter(call => call.command === 'account_logout').length, 0);
    f.client.dispose();
  }
});

test('resume and connect coordinate in either order without promise wait cycles or overlapping native lanes', async () => {
  for (const first of ['connect', 'resume']) {
    const f = fixture();
    const held = deferred();
    if (first === 'connect') {
      f.handlers.set('connect', () => held.promise);
      f.handlers.set('resume-session', request => {
        assert.equal(request.generation, 1);
        return { generation: 1, result: { kind: 'session-resumed', data: bootstrap() } };
      });
      const connection = f.client.connect();
      const resume = f.client.resumeSession();
      await Promise.resolve();
      assert.equal(f.calls.filter(call => call.command === 'account_action').length, 1);
      held.resolve({ generation: 1, result: { kind: 'connected' } });
      assert.equal(await connection, true);
      assert.equal(await resume, 'restored');
    } else {
      f.handlers.set('resume-session', () => held.promise);
      const resume = f.client.resumeSession();
      const connection = f.client.connect();
      await Promise.resolve();
      assert.equal(f.calls.filter(call => call.command === 'account_action').length, 1);
      held.resolve({ generation: 1, result: { kind: 'session-resumed', data: bootstrap() } });
      assert.equal(await resume, 'restored');
      assert.equal(await connection, true);
      assert.equal(f.calls.filter(call => call.args?.request?.kind === 'connect').length, 0);
    }
    assert.equal(f.client.isSessionReady(), true);
    assert.equal(f.applied.length, 1);
    f.client.dispose();
  }
});

test('resume waits for existing explicit authentication and does not authenticate an already-ready owner again', async () => {
  const f = fixture();
  await f.client.connect();
  const held = deferred();
  f.handlers.set('login', () => held.promise);
  const login = f.client.login('fixture', 'fixture-only');
  const resume = f.client.resumeSession();
  await Promise.resolve();
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'resume-session').length, 0);
  held.resolve({ generation: 1, result: { kind: 'signed-in', data: bootstrap() } });
  assert.equal(await login, 'ok');
  assert.equal(await resume, 'restored');
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'resume-session').length, 0);
  assert.equal(f.applied.length, 1);
  f.client.dispose();
});

test('logout and dispose revoke held resume and late replies cannot restore a retired or replacement owner', async () => {
  for (const action of ['logout', 'dispose', 'replacement']) {
    const f = fixture();
    const held = deferred();
    f.handlers.set('resume-session', () => held.promise);
    const resume = f.client.resumeSession();
    await Promise.resolve();
    if (action === 'dispose') f.client.dispose();
    else await f.client.signOut();
    if (action === 'replacement') {
      await f.client.connect();
      f.handlers.set('login', () => ({ generation: 1, result: { kind: 'signed-in', data: bootstrap('replacement') } }));
      assert.equal(await f.client.login('fixture', 'fixture-only'), 'ok');
    }
    held.resolve({ generation: 1, result: { kind: 'session-resumed', data: bootstrap() } });
    assert.equal(await resume, 'network');
    assert.equal(f.applied.length, action === 'replacement' ? 1 : 0);
    if (action === 'replacement') assert.equal(f.client.audioContext().owner, 'replacement');
    else assert.equal(f.client.isSessionReady(), false);
    f.client.dispose();
  }
});

test('resume after logout waits for cleanup and cannot bootstrap after a failed cleanup', async () => {
  for (const fail of [false, true]) {
    const f = fixture();
    const cleanup = deferred();
    f.handlers.set('logout', () => cleanup.promise);
    f.handlers.set('resume-session', () => ({ generation: 2, result: { kind: 'session-resumed', data: null } }));
    const logout = f.client.signOut();
    const resume = f.client.resumeSession();
    await Promise.resolve();
    assert.equal(f.calls.filter(call => call.command === 'account_action').length, 0);
    cleanup.resolve({ closed: !fail });
    if (fail) await assert.rejects(logout);
    else await logout;
    assert.equal(await resume, fail ? 'network' : 'empty');
    assert.equal(f.calls.filter(call => call.args?.request?.kind === 'resume-session').length, fail ? 0 : 1);
    assert.equal(f.client.isSessionReady(), false);
    f.client.dispose();
  }
});

test('resume rejects malformed terminal payloads and wrong established generations without applying data', async () => {
  for (const reply of [
    { generation: 2, result: { kind: 'session-resumed', data: bootstrap() } },
    { generation: 1, result: { kind: 'session-resumed' } },
    { generation: 1, result: { kind: 'connected' } },
    { generation: 1, result: { kind: 'session-resumed', data: { ...bootstrap(), friends: null } } },
    { generation: 1, eventSequence: -1, result: { kind: 'session-resumed', data: bootstrap() } }
  ]) {
    const f = fixture();
    await f.client.connect();
    f.handlers.set('resume-session', () => reply);
    assert.equal(await f.client.resumeSession(), 'network');
    assert.equal(f.applied.length, 0);
    assert.equal(f.client.isSessionReady(), false);
    assert.ok(f.calls.some(call => call.command === 'account_logout'));
    f.client.dispose();
  }
});

test('resume honors newer native snapshot watermarks but rejects a foreign queued owner', async () => {
  for (const foreign of [false, true]) {
    const f = fixture();
    await f.client.connect();
    const held = deferred();
    f.handlers.set('resume-session', () => held.promise);
    const resume = f.client.resumeSession();
    await Promise.resolve();
    const data = { ...bootstrap(foreign ? 'foreign' : 'owner'), joke: 'new native projection' };
    f.polls[0].resolve({ generation: 1, events: [{ sequence: 5, event: { kind: 'snapshot', data } }] });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(f.applied.length, 0);
    held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'session-resumed', data: bootstrap() } });
    assert.equal(await resume, foreign ? 'network' : 'restored');
    assert.equal(f.applied.length, foreign ? 0 : 1);
    if (!foreign) assert.equal(f.applied[0].joke, 'new native projection');
    f.client.dispose();
  }
});

test('a newer native retirement event arriving before the terminal resume reply cannot revive authentication', async () => {
  for (const kind of ['signed-out', 'force-logout']) {
    const f = fixture();
    await f.client.connect();
    const held = deferred();
    f.handlers.set('resume-session', () => held.promise);
    const resume = f.client.resumeSession();
    await Promise.resolve();
    f.polls[0].resolve({ generation: 1, events: [{ sequence: 5, event: { kind } }] });
    await new Promise(resolve => setImmediate(resolve));
    held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'session-resumed', data: bootstrap() } });
    assert.equal(await resume, 'network');
    assert.equal(f.applied.length, 0);
    assert.equal(f.client.isConnected(), false);
    assert.equal(f.client.isSessionReady(), false);
    assert.equal(f.client.audioContext(), null);
    f.client.dispose();
  }
});

test('exists false differs from a failed check and throttling preserves the original UI message contract', async () => {
  const f = fixture();
  await f.client.connect();
  f.handlers.set('exists', () => ({ generation: 1, result: { kind: 'exists', exists: false } }));
  assert.equal(await f.client.checkUserExists('fixture'), false);
  f.handlers.set('exists', () => { throw { code: 'network', key: 'validation.connectionError' }; });
  await assert.rejects(f.client.checkUserExists('fixture'));
  f.handlers.set('exists', () => { throw { code: 'throttled', key: 'validation.authThrottled', minutes: 3 }; });
  assert.equal(await f.client.checkUserExists('fixture'), false);
  assert.equal(f.client.lastAuthThrottleMessage, 'validation.authThrottled:3');
  f.client.dispose();
});

test('login and registration keep invalid password throttle and all captcha error distinctions', async () => {
  const f = fixture();
  await f.client.connect();
  for (const [code, result] of [['invalid-password', 'invalid'], ['throttled', 'throttled'], ['network', 'network']]) {
    f.handlers.set('login', () => { throw { code, key: 'validation.connectionError', minutes: 1 }; });
    assert.equal(await f.client.login('fixture', 'fixture-only'), result);
  }
  for (const code of ['CAPTCHA_REQUIRED', 'CAPTCHA_INVALID', 'CAPTCHA_EXPIRED']) {
    f.handlers.set('register', () => { throw { code, key: 'validation.invalidCaptcha' }; });
    assert.equal(await f.client.register('fixture', 'fixture-only', 'Fixture', null, '#123abc', 'challenge', '1234'), false);
    assert.equal(f.client.lastRegisterError, code);
  }
  assert.equal(f.applied.length, 0);
  assert.equal((await f.client.getRegistrationCaptcha()).id, 'challenge');
  f.client.dispose();
});

test('logout bypasses a held login and late account and event replies cannot restore its owner', async () => {
  const f = fixture();
  await f.client.connect();
  const held = deferred();
  f.handlers.set('login', () => held.promise);
  const login = f.client.login('fixture', 'fixture-only');
  await f.client.signOut();
  assert.ok(f.calls.some(call => call.command === 'account_logout'));
  held.resolve({ generation: 1, result: { kind: 'signed-in', data: bootstrap() } });
  f.polls[0].resolve({ generation: 1, events: [{ kind: 'snapshot', data: bootstrap() }] });
  assert.equal(await login, 'network');
  await Promise.resolve();
  assert.equal(f.applied.length, 0);
  assert.equal(f.client.isConnected(), false);
  assert.equal(f.client.isSessionReady(), false);
  f.client.dispose();
});

test('wrong reply generations and malformed snapshots fail closed without applying or retaining authentication', async () => {
  for (const response of [
    { generation: 2, result: { kind: 'signed-in', data: bootstrap() } },
    { generation: 1, result: { kind: 'signed-in', data: { ...bootstrap(), friends: null } } },
    { generation: 1, result: { kind: 'exists', exists: true } }
  ]) {
    const f = fixture();
    await f.client.connect();
    f.handlers.set('login', () => response);
    assert.equal(await f.client.login('fixture', 'fixture-only'), 'network');
    assert.equal(f.applied.length, 0);
    assert.equal(f.client.isConnected(), false);
    assert.ok(f.calls.some(call => call.command === 'account_logout'));
    f.client.dispose();
  }
});

test('polling is bounded to one request and overflow or invalid event schemas stop presentation', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  assert.equal(f.polls.length, 1);
  let forced = 0;
  f.client.onForceLogout(() => { forced++; });
  f.polls[0].resolve({ generation: 1, events: Array.from({ length: 33 }, () => ({ kind: 'disconnected' })) });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(forced, 1);
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(f.polls.length, 1);
  f.client.dispose();
});

test('a busy account poll retries and closing the window never requests durable logout', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  let forced = 0;
  f.client.onForceLogout(() => { forced++; void f.client.signOut(); });
  f.polls[0].reject({ code: 'poll-busy', key: 'validation.connectionError' });
  for (let attempt = 0; f.polls.length < 2 && attempt < 20; attempt++) {
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  assert.equal(f.polls.length, 2);
  assert.equal(f.client.isSessionReady(), true);
  f.polls[1].reject({ code: 'closed', key: 'validation.connectionError' });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(forced, 0);
  assert.equal(f.polls.length, 2);
  assert.ok(!f.calls.some(call => call.command === 'account_logout'));
  f.client.dispose();
});

test('terminal reply watermarks prevent queued old logout or snapshot events from overwriting new presentation', async () => {
  const f = fixture();
  const connections = [];
  f.client.onConnectionUpdate(value => connections.push(value));
  f.handlers.set('connect', () => ({ generation: 1, eventSequence: 5, result: { kind: 'connected' } }));
  await f.client.connect();
  f.handlers.set('login', () => ({ generation: 1, eventSequence: 6, result: { kind: 'signed-in', data: bootstrap() } }));
  await f.client.login('fixture', 'fixture-only');
  f.polls[0].resolve({ generation: 1, events: [
    { sequence: 4, event: { kind: 'signed-out' } },
    { sequence: 6, event: { kind: 'snapshot', data: bootstrap('old-owner') } }
  ] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(f.applied.length, 1);
  assert.deepEqual(connections, [false, true]);
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 7, event: { kind: 'disconnected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.client.isConnected(), false);
  assert.deepEqual(connections, [false, true, false]);
  f.client.dispose();
});

test('store projection uses only typed account fields and never creates media or credentials', async () => {
  const f = fixture();
  await f.client.connect();
  const data = bootstrap();
  data.user.password = 'fixture-only';
  data.iceConfig = { credential: 'fixture-only' };
  f.handlers.set('login', () => ({ generation: 1, result: { kind: 'signed-in', data } }));
  assert.equal(await f.client.login('fixture', 'fixture-only'), 'ok');
  const applied = JSON.parse(JSON.stringify(f.applied[0]));
  assert.equal(applied.user.id, 'owner');
  assert.equal(applied.friends[0].id, 'friend');
  assert.equal(applied.channels[0].name, 'Fixture Channel');
  assert.equal(applied.user.password, undefined);
  assert.equal(applied.iceConfig, undefined);
  assert.equal(applied.remoteVideoStreams, undefined);
  f.client.dispose();
});

test('a native retired authenticated owner triggers awaited logout and stops the rest of its event batch', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  let forced = 0;
  f.client.onForceLogout(() => { forced++; void f.client.signOut(); });
  f.polls[0].resolve({ generation: 1, events: [
    { sequence: 1, event: { kind: 'signed-out' } },
    { sequence: 2, event: { kind: 'snapshot', data: bootstrap('retired') } }
  ] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(forced, 1);
  assert.equal(f.applied.length, 1);
  assert.equal(f.client.isSessionReady(), false);
  assert.ok(f.calls.some(call => call.command === 'account_logout'));
  f.client.dispose();
});

test('dispose rejects old terminal replies and bounds connection and logout subscribers', async () => {
  const f = fixture();
  const held = deferred();
  f.handlers.set('connect', () => held.promise);
  const connect = f.client.connect();
  for (let i = 0; i < 64; i++) f.client.onConnectionUpdate(() => {});
  assert.throws(() => f.client.onConnectionUpdate(() => {}));
  f.client.dispose();
  held.resolve({ generation: 1, result: { kind: 'connected' } });
  assert.equal(await connect, false);
  assert.equal(f.polls.length, 0);
});

test('achievement proposals preserve their own watermark and bounded current-owner subscription', async () => {
  const f = fixture();
  await f.client.connect();
  f.handlers.set('login', () => ({ generation: 1, eventSequence: 10, result: { kind: 'signed-in', data: bootstrap() } }));
  await f.client.login('fixture', 'fixture-only');
  const proposals = [];
  const unsubscribe = f.client.onAchievementProposal((context, proposal) => proposals.push({ context, proposal }));
  const release = Array.from({ length: 3 }, () => f.client.onAchievementProposal(() => {}));
  assert.throws(() => f.client.onAchievementProposal(() => {}));
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 5, event: { kind: 'achievement-proposal', proposal: { revision: 1, userId: null, private: 'discarded' } } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(JSON.parse(JSON.stringify(proposals)), [{ context: { generation: 1, owner: 'owner' }, proposal: { revision: 1, userId: null } }]);
  assert.equal(f.applied.length, 1);
  unsubscribe(); release.forEach(callback => callback());
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 11, event: { kind: 'achievement-proposal', proposal: { revision: 2, userId: 'peer' } } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(proposals.length, 1);
  f.client.dispose();
});

test('malformed achievement proposal fails the account event batch and awaits original owner retirement', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.client.onForceLogout(() => { void f.client.signOut(); });
  let proposals = 0;
  f.client.onAchievementProposal(() => { proposals++; });
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 1, event: { kind: 'achievement-proposal', proposal: { revision: 0, userId: null } } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(proposals, 0);
  assert.equal(f.client.isSessionReady(), false);
  assert.ok(f.calls.some(call => call.command === 'account_logout'));
  f.client.dispose();
});

test('native account build preserves JSX and removes legacy credential persistence and unrelated media housekeeping', () => {
  const root = path.resolve(import.meta.dirname, '..');
  const file = path.join(root, 'src/renderer/src/App.tsx');
  const original = readFileSync(file, 'utf8');
  const result = prototypeBuild(root).transform(original, file).code;
  const resolved = prototypeBuild(root).resolveId('./services/signalr', file);
  assert.equal(resolved, path.join(root, 'src/renderer/src/hybrid/signalr.ts').replaceAll('\\', '/'));
  assert.equal(resolved.includes('\\'), false);
  assert.ok(result.includes('const saveLocalCache = useCallback(() => undefined, [])'));
  assert.ok(result.includes('const deepWipeOnLogout = useCallback(async () => undefined, [])'));
  assert.ok(result.includes('if (!isNativeAccount()) webrtc.setNoiseSuppression(true)'));
  assert.ok(result.includes('if (!isNativeAccount()) webrtc.warmUpSmartNoiseSuppression(s.noiseSuppression'));
  assert.doesNotMatch(result, /credentialsRef|cachedCredentials|windowControls\.(loadSession|saveSession|clearSession|wipeAppData)|localStorage|sessionStorage/);
  assert.equal(readFileSync(file, 'utf8'), original);
  const parsed = ts.transpileModule(result, { compilerOptions: { target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX }, reportDiagnostics: true });
  assert.equal(parsed.diagnostics.length, 0);
});

test('account IPC remains feature-admitted local-only bounded and credential-free on return', () => {
  const source = file => readFileSync(new URL('../' + file, import.meta.url), 'utf8');
  const main = source('src-tauri/src/main.rs');
  const bridge = source('src-tauri/src/account_bridge.rs');
  assert.match(main, /account_fixture && \(screen != "login" \|\| receiver\)/);
  assert.match(main, /account_mode\.shutdown\(\)/);
  assert.match(main, /"account-mode-media-unavailable"/);
  assert.match(main, /"ZABOR_HYBRID_FIXTURE_ID"/);
  assert.match(bridge, /MAX_EVENTS: usize = 32/);
  assert.match(bridge, /MAX_EVENT_BYTES: usize = 32 \* 1024 \* 1024/);
  assert.match(bridge, /account_with_ticket/);
  assert.ok(bridge.replace(/\s+/g, '').includes('session.application.shutdown().await'));
  const production = bridge.slice(0, bridge.indexOf('#[cfg(test)]'));
  assert.ok(production.includes('impl Drop for Bridge'));
  assert.doesNotMatch(production, /HubConnection::connect|AuthClient::new|Profile::open|MediaEngine::new/);
  const reply = bridge.slice(bridge.indexOf('enum Reply {'), bridge.indexOf('struct CountWriter'));
  assert.doesNotMatch(reply, /\b(?:password|Credentials|Registration|ice_config|audio_settings|HubEvent)\b/);
});

test('settings read requires authentication and returns only bounded typed preference fields', async () => {
  const f = fixture();
  await assert.rejects(f.client.loadAudioSettings());
  await f.client.connect();
  await assert.rejects(f.client.loadAudioSettings());
  await f.client.login('fixture', 'fixture-only');
  f.handlers.set('read-settings', () => ({ generation: 1, result: { kind: 'settings', settings: { ...audioSettings(), password: 'fixture-only', nativeOnly: { fixture: 'private' }, relayOnly: true } } }));
  const settings = await f.client.loadAudioSettings();
  assert.equal(settings.inputVolume, 75);
  assert.equal(settings.userVolumes.friend, 125);
  assert.equal(settings.nativeOnly, undefined);
  assert.equal(settings.password, undefined);
  assert.equal(settings.relayOnly, undefined);
  assert.throws(() => f.decodeSettings({ ...audioSettings(), inputVolume: NaN }));
  assert.throws(() => f.decodeSettings({ ...audioSettings(), selectedInput: '' }));
  assert.throws(() => f.decodeSettings({ ...audioSettings(), userVolumes: Object.fromEntries(Array.from({ length: 4097 }, (_, id) => [String(id), 100])) }));
  assert.throws(() => f.decodeSettings({ ...audioSettings(), smartNoiseModel: 'other' }));
  f.client.dispose();
});

test('relay privacy is authenticated, strict, single-flight and awaits exact saved policy', async () => {
  const f = fixture(), held = deferred();
  assert.equal(f.client.isRelayOnly(), true);
  await assert.rejects(f.client.getRelayOnly(), /account-privacy-unavailable/);
  assert.equal(f.calls.length, 0);
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.handlers.set('privacy', request => {
    assert.equal(request.generation, 1); assert.equal(request.owner, 'owner');
    return request.action.kind === 'snapshot'
      ? { generation: 1, result: { kind: 'privacy', preferences: { relayOnly: false, appliesTo: 'next-voice-session' } } }
      : held.promise;
  });
  const a = f.client.getRelayOnly();
  assert.equal(a, f.client.getRelayOnly()); assert.equal(await a, false);
  assert.equal(f.client.isRelayOnly(), false);
  const save = f.client.setRelayOnly(true);
  assert.equal(save, f.client.setRelayOnly(true));
  await assert.rejects(f.client.setRelayOnly(false), /account-privacy-busy/);
  let flushed = false;
  const flush = f.client.flushPrivacy().then(() => { flushed = true; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(flushed, false); assert.equal(f.client.isRelayOnly(), false);
  held.resolve({ generation: 1, result: { kind: 'privacy', preferences: { relayOnly: true, appliesTo: 'next-voice-session' } } });
  assert.equal(await save, true); await flush;
  assert.equal(f.client.isRelayOnly(), true);
  assert.equal(f.calls.filter(call => call.args?.request?.action?.kind === 'set-relay-only').length, 1);
  f.client.dispose();
});

test('relay privacy failures, malformed policy, extras and stale generations never confirm or overwrite cache', async () => {
  for (const preferences of [
    { relayOnly: false, appliesTo: 'next-voice-session' },
    { relayOnly: 'true', appliesTo: 'next-voice-session' },
    { relayOnly: true, appliesTo: 'immediate' },
    { relayOnly: true, appliesTo: 'next-voice-session', credential: 'forbidden' }
  ]) {
    const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    f.handlers.set('privacy', () => ({ generation: 1, result: { kind: 'privacy', preferences } }));
    await assert.rejects(f.client.setRelayOnly(true), /account-protocol-invalid/);
    assert.equal(f.client.isRelayOnly(), true); f.client.dispose();
  }
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.handlers.set('privacy', () => ({ generation: 1, result: { kind: 'privacy', preferences: { relayOnly: false, appliesTo: 'next-voice-session' } } }));
  await f.client.getRelayOnly();
  f.handlers.set('privacy', () => { throw { code: 'network', key: 'validation.connectionError' }; });
  await assert.rejects(f.client.setRelayOnly(true)); assert.equal(f.client.isRelayOnly(), false);
  f.handlers.set('privacy', () => ({ generation: 2, result: { kind: 'privacy', preferences: { relayOnly: true, appliesTo: 'next-voice-session' } } }));
  await assert.rejects(f.client.setRelayOnly(true), /account-protocol-invalid/); assert.equal(f.client.isRelayOnly(), false);
  f.client.dispose();
});

test('relay policy reads and writes join original pending audio saves before using the shared account lane', async () => {
  for (const edit of [false, true]) {
    const f = fixture(), held = deferred(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    f.handlers.set('save-settings', () => held.promise);
    f.handlers.set('privacy', () => ({ generation: 1, result: { kind: 'privacy', preferences: { relayOnly: true, appliesTo: 'next-voice-session' } } }));
    const save = f.client.saveAudioSettings(audioSettings());
    const privacy = edit ? f.client.setRelayOnly(true) : f.client.getRelayOnly();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(f.calls.filter(call => call.args?.request?.kind === 'privacy').length, 0);
    held.resolve({ generation: 1, result: { kind: 'settings', settings: audioSettings() } });
    await save; assert.equal(await privacy, true);
    assert.equal(f.calls.filter(call => call.args?.request?.kind === 'privacy').length, 1); f.client.dispose();
  }
});

test('logout and disposal reject held relay receipts and before-quit joins the original privacy operation', async () => {
  for (const dispose of [false, true]) {
    const f = fixture(), held = deferred(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    f.handlers.set('privacy', () => held.promise);
    const save = f.client.setRelayOnly(false);
    const checked = assert.rejects(save, /account-cancelled/);
    await new Promise(resolve => setImmediate(resolve));
    const flush = f.client.flushPrivacy(); const joined = assert.rejects(flush, /account-cancelled/);
    if (dispose) f.client.dispose(); else await f.client.signOut();
    held.resolve({ generation: 1, result: { kind: 'privacy', preferences: { relayOnly: false, appliesTo: 'next-voice-session' } } });
    await checked; await joined; assert.equal(f.client.isRelayOnly(), true); f.client.dispose();
  }
});

test('immutable relay switch publishes only after native completion and retains original restart notice', () => {
  const root = path.resolve('.');
  const original = readFileSync(path.join(root, 'src/renderer/src/App.tsx'), 'utf8');
  const result = prototypeBuild(root).transform(original, path.join(root, 'src/renderer/src/App.tsx')).code;
  assert.match(result, /disabled=\{!nativeRelayPrivacy.available \|\| nativeRelayPrivacy.pending\}/);
  assert.match(result, /if \(!await nativeRelayPrivacy.setEnabled\(v\)\) return;/);
  assert.doesNotMatch(result, /webrtc.setRelayOnlyIce\(v\)/);
  assert.match(result, /toasts.ipPolicyRestart/);
  assert.equal(readFileSync(path.join(root, 'src/renderer/src/App.tsx'), 'utf8'), original);
});

test('settings writes are single-flight latest-only and await both original terminal saves', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  const first = deferred(), last = deferred();
  const sent = [];
  f.handlers.set('save-settings', request => { sent.push(request.settings.inputVolume); return sent.length === 1 ? first.promise : last.promise; });
  const task = f.client.saveAudioSettings(audioSettings(100));
  await new Promise(resolve => setImmediate(resolve));
  for (let value = 101; value <= 150; value++) assert.equal(f.client.saveAudioSettings(audioSettings(value)), task);
  assert.deepEqual(sent, [100]);
  let completed = false;
  void task.then(() => { completed = true; });
  first.resolve({ generation: 1, result: { kind: 'settings', settings: audioSettings(100) } });
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(sent, [100, 150]);
  assert.equal(completed, false);
  last.resolve({ generation: 1, result: { kind: 'settings', settings: audioSettings(150) } });
  await task;
  assert.equal(completed, true);
  f.client.dispose();
});

test('save failure and logout cannot acknowledge or submit pending preferences for a retired owner', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  f.handlers.set('save-settings', () => { throw { code: 'network', key: 'validation.connectionError' }; });
  await assert.rejects(f.client.saveAudioSettings(audioSettings()));
  assert.equal(f.client.lastConnectionError, 'validation.connectionError');
  const held = deferred();
  f.handlers.set('save-settings', () => held.promise);
  const save = f.client.saveAudioSettings(audioSettings(100));
  const rejected = assert.rejects(save, /account-settings-cancelled/);
  await new Promise(resolve => setImmediate(resolve));
  f.client.saveAudioSettings(audioSettings(150));
  const before = f.calls.filter(call => call.args?.request?.kind === 'save-settings').length;
  await f.client.signOut();
  held.resolve({ generation: 1, result: { kind: 'settings', settings: audioSettings(100) } });
  await rejected;
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'save-settings').length, before);
  assert.equal(f.client.isSessionReady(), false);
  f.client.dispose();
});

test('before-quit settings flush awaits the original pending save and propagates failure or retirement', async () => {
  for (const failure of [false, true, 'logout', 'closed']) {
    const f = fixture();
    await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    const held = deferred();
    f.handlers.set('save-settings', () => held.promise);
    const save = f.client.saveAudioSettings(audioSettings());
    void save.catch(() => undefined);
    let finished = false;
    const flush = f.client.flushAudioSettings().then(() => { finished = true; });
    const checked = failure ? assert.rejects(flush, { message: failure === true ? 'account-settings-save-failed' : 'account-settings-cancelled' }) : flush;
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(finished, false);
    if (failure === 'logout') await f.client.signOut();
    if (failure === true) held.reject(new Error('original writer failed'));
    else if (failure === 'closed') held.reject({ code: 'closed', key: 'validation.connectionError' });
    else held.resolve({ generation: 1, result: { kind: 'settings', settings: audioSettings() } });
    await checked;
    assert.equal(finished, !failure);
    if (failure === 'closed') assert.equal(f.client.lastConnectionError, null);
    f.client.dispose();
  }
});

test('immutable App before-quit transform awaits native writer without changing original source', async () => {
  const root = path.resolve(import.meta.dirname, '..');
  const original = readFileSync(path.join(root, 'src/renderer/src/App.tsx'), 'utf8');
  const result = prototypeBuild(root).transform(original, path.join(root, 'src/renderer/src/App.tsx')).code;
  assert.ok(original.includes('const flushSettings = () => {'));
  assert.ok(result.includes('const flushSettings = () => flushNativeAudioSettings(() => {'));
  assert.ok(result.includes('    });\n    const unsub = window.windowControls?.onBeforeQuit?.(flushSettings);'));
});

test('preference presentation is fixture-only and cannot create a second audio or persistence engine', () => {
  const f = fixture();
  const source = readFileSync(new URL('../src/renderer/src/hybrid/audio-preferences.ts', import.meta.url), 'utf8');
  const compiled = ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
  const exports = {};
  class PrototypeOperationError extends Error {}
  vm.runInNewContext(compiled, { exports, require: name => {
    if (name === './account-client') return { decodeAudioSettings: f.decodeSettings };
    if (name === './prototype') return { PrototypeOperationError };
    throw new Error('unexpected preference dependency');
  } });
  assert.equal(exports.audioPreference('speechAnalyzer', false), false);
  assert.throws(() => exports.editAudioPreference('inputVolume', 125), PrototypeOperationError);
  exports.enableAudioPreferences(true);
  const applied = exports.presentAudioSettings({ ...audioSettings(), nativeOnly: 'private' });
  assert.equal(applied.nativeOnly, undefined);
  assert.equal(exports.audioPreference('inputVolume', 100), 75);
  exports.editAudioPreference('inputVolume', 150);
  assert.equal(exports.audioPreference('inputVolume', 100), 150);
  exports.resetAudioPreferences();
  assert.equal(exports.audioPreference('inputVolume', 0), 100);
  exports.enableAudioPreferences(false);
  assert.equal(exports.audioPreference('inputVolume', 75), 75);
  assert.doesNotMatch(source, /AudioContext|MediaStream|navigator|localStorage|invoke\(|fetch\(/);
});

test('roster mutations await native completion and older terminal snapshots cannot overwrite live events', async () => {
  const f = fixture();
  assert.equal(await f.client.rosterAction({ kind: 'refresh' }), false);
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  const held = deferred();
  f.handlers.set('roster', () => held.promise);
  const action = f.client.rosterAction({ kind: 'create-channel', name: 'Native channel' });
  let completed = false;
  void action.then(() => { completed = true; });
  const live = bootstrap();
  live.channels[0].name = 'Newer live channel';
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 3, event: { kind: 'snapshot', data: live } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(completed, false);
  assert.equal(f.applied.at(-1).channels[0].name, 'Newer live channel');
  held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'roster', data: bootstrap() } });
  assert.equal(await action, true);
  assert.equal(f.applied.at(-1).channels[0].name, 'Newer live channel');
  assert.equal(f.applied.length, 2);
  f.client.dispose();
});

test('channel invitation acceptance waits for the original roster reply and never starts or switches voice itself', async () => {
  for (const accepted of [true, false]) {
    const f = fixture();
    const initial = bootstrap();
    initial.user.currentChannelId = 'existing-channel';
    initial.invites = [{ senderId: 'friend', senderName: 'Friend', channelId: 'invited-channel', channelName: 'Invited' }];
    f.handlers.set('login', () => ({ generation: 1, result: { kind: 'signed-in', data: initial } }));
    await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    const held = deferred();
    f.handlers.set('roster', request => {
      assert.equal(request.action.kind, 'accept-invite');
      assert.equal(request.action.id, 'invited-channel');
      return held.promise;
    });
    const before = f.calls.length;
    const task = f.client.rosterAction({ kind: 'accept-invite', id: 'invited-channel' });
    let complete = false; void task.then(() => { complete = true; });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(complete, false);
    assert.equal(f.applied.at(-1).invites.length, 1);
    if (accepted) held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'roster', data: { ...initial, invites: [] } } });
    else held.reject({ code: 'network', key: 'validation.connectionError' });
    assert.equal(await task, accepted);
    assert.equal(f.applied.at(-1).invites.length, accepted ? 0 : 1);
    assert.equal(f.applied.at(-1).user.currentChannelId, 'existing-channel');
    assert.equal(f.client.isSessionReady(), true);
    assert.deepEqual(f.calls.slice(before).filter(call => call.command === 'account_action').map(call => call.args.request.kind), ['roster']);
    f.client.dispose();
  }
  const facade = readFileSync(new URL('../src/renderer/src/hybrid/signalr.ts', import.meta.url), 'utf8');
  assert.match(facade, /acceptChannelInvite: id => client\(\)\.rosterAction\(\{ kind: 'accept-invite', id \}\)/);
  const original = readFileSync(new URL('../src/renderer/src/App.tsx', import.meta.url), 'utf8');
  const handler = original.slice(original.indexOf('const handleAcceptChannelInvite'), original.indexOf('const handleDeclineChannelInvite'));
  assert.match(handler, /const accepted = await signalRService\.acceptChannelInvite\(channelId\)/);
  assert.match(handler, /if \(!accepted\) return/);
  assert.match(handler, /store\.setPendingChannelSwitch\(channelId\)/);
  assert.match(handler, /await signalRService\.joinChannel\(channelId\)/);
});

test('settings and lookup reply watermarks never swallow unpresented roster events', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  f.handlers.set('read-settings', () => ({ generation: 1, eventSequence: 10, result: { kind: 'settings', settings: audioSettings() } }));
  await f.client.loadAudioSettings();
  const live = bootstrap();
  live.friends[0].displayName = 'Live friend';
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 8, event: { kind: 'snapshot', data: live } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.at(-1).friends[0].displayName, 'Live friend');
  f.client.dispose();
});

test('a newer roster event arriving before the login reply remains bounded and is presented after typed authentication', async () => {
  const f = fixture();
  await f.client.connect();
  const held = deferred();
  f.handlers.set('login', () => held.promise);
  const login = f.client.login('fixture', 'fixture-only');
  const live = bootstrap();
  live.friends[0].displayName = 'Authenticated live friend';
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 3, event: { kind: 'snapshot', data: live } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.length, 0);
  assert.equal(f.client.isSessionReady(), false);
  held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'signed-in', data: bootstrap() } });
  assert.equal(await login, 'ok');
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(f.applied.length, 1);
  assert.equal(f.applied[0].friends[0].displayName, 'Authenticated live friend');
  f.client.dispose();
});

test('lookup returns only a typed user and null while roster failures never replace authentication', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  assert.equal((await f.client.getUserByUsername('peer')).id, 'friend');
  f.handlers.set('roster', () => ({ generation: 1, result: { kind: 'user', user: null } }));
  assert.equal(await f.client.getUserByUsername('missing'), null);
  f.handlers.set('roster', () => { throw { code: 'network', key: 'validation.connectionError' }; });
  assert.equal(await f.client.rosterAction({ kind: 'remove-friend', id: 'friend' }), false);
  assert.equal(f.client.lastConnectionError, 'validation.connectionError');
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('retired or mismatched-owner roster replies cannot apply to a new authenticated presentation', async () => {
  const f = fixture();
  await f.client.connect();
  await f.client.login('fixture', 'fixture-only');
  f.handlers.set('roster', () => ({ generation: 1, result: { kind: 'roster', data: bootstrap('other') } }));
  assert.equal(await f.client.rosterAction({ kind: 'refresh' }), false);
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(f.applied.length, 1);
  const next = fixture();
  await next.client.connect();
  await next.client.login('fixture', 'fixture-only');
  const held = deferred();
  next.handlers.set('roster', () => held.promise);
  const request = next.client.rosterAction({ kind: 'create-channel', name: 'Late' });
  await next.client.signOut();
  held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'roster', data: bootstrap() } });
  assert.equal(await request, false);
  assert.equal(next.applied.length, 1);
  f.client.dispose(); next.client.dispose();
});

test('member replies preserve the original nullable list contract and never consume roster event watermarks', async () => {
  const f = fixture();
  assert.equal(await f.client.getChannelMembersList('channel'), null);
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  assert.equal((await f.client.getChannelMembersList('channel'))[0].id, 'friend');
  f.handlers.set('roster', () => ({ generation: 1, eventSequence: 20, result: { kind: 'members', members: bootstrap().friends } }));
  await f.client.getChannelMembersList('channel');
  const live = bootstrap(); live.friends[0].displayName = 'Latest member';
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 10, event: { kind: 'snapshot', data: live } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.at(-1).friends[0].displayName, 'Latest member');
  f.handlers.set('roster', () => { throw { code: 'network', key: 'validation.connectionError' }; });
  assert.equal(await f.client.getChannelMembersList('missing'), null);
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('profile mutations wait for actual snapshots and never apply a foreign authenticated owner', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const held = deferred(); f.handlers.set('profile', () => held.promise);
  const action = f.client.profileAction({ kind: 'update-profile', displayName: 'Updated', avatar: null, color: '#123abc', about: '' });
  let complete = false; void action.then(() => { complete = true; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(complete, false); assert.equal(f.applied.length, 1);
  const data = bootstrap(); data.user.displayName = 'Updated';
  held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'roster', data } });
  assert.equal(await action, true); assert.equal(f.applied.at(-1).user.displayName, 'Updated');
  f.handlers.set('profile', () => ({ generation: 1, result: { kind: 'roster', data: bootstrap('foreign') } }));
  assert.equal(await f.client.profileAction({ kind: 'show-last-online', show: false }), false);
  assert.equal(f.client.isSessionReady(), false);
  f.client.dispose();
});

test('password confirmation exposes no credentials in presentation and failures preserve authentication', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  assert.equal(await f.client.profileAction({ kind: 'change-password', password: 'private-fixture-new' }), true);
  assert.equal(JSON.stringify(f.applied).includes('private-fixture-new'), false);
  f.handlers.set('profile', () => { throw { code: 'validation', key: 'settings.privacy.changePasswordFailed' }; });
  assert.equal(await f.client.profileAction({ kind: 'change-password', password: 'private-fixture-new' }), false);
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('account deletion is acknowledged only after retained native cleanup and cannot revive its owner', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const cleanup = deferred(); f.handlers.set('logout', () => cleanup.promise);
  const deletion = f.client.profileAction({ kind: 'delete-account' });
  let complete = false; void deletion.then(() => { complete = true; });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(complete, false); assert.equal(f.client.isSessionReady(), false);
  cleanup.resolve({ closed: true });
  assert.equal(await deletion, true);
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 20, event: { kind: 'snapshot', data: bootstrap() } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.length, 1); assert.equal(f.client.isSessionReady(), false);
  f.client.dispose();
});

test('a profile reply arriving after logout cannot present or confirm work for the retired session', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const held = deferred(); f.handlers.set('profile', () => held.promise);
  const action = f.client.profileAction({ kind: 'show-last-online', show: false });
  await f.client.signOut();
  held.resolve({ generation: 1, eventSequence: 10, result: { kind: 'roster', data: bootstrap() } });
  assert.equal(await action, false); assert.equal(f.applied.length, 1);
  f.client.dispose();
});

const idleVoice = () => ({ channelId: null, callId: null, users: [], accepted: false, incoming: null });
const channelVoice = () => ({ ...idleVoice(), channelId: 'channel', users: [bootstrap().user] });
const voiceReply = (result, state = idleVoice(), eventSequence = 1) => ({ generation: 1, eventSequence, result: { kind: 'voice', result, state } });

test('voice join waits for correlated native completion without claiming browser media or losing authentication', async () => {
  const f = fixture();
  assert.equal((await f.client.voiceAction({ kind: 'join', id: 'channel' })).kind, 'rejected');
  assert.equal(f.calls.length, 0);
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const held = deferred(); f.handlers.set('voice', () => held.promise);
  const joined = f.client.voiceAction({ kind: 'join', id: 'channel' });
  assert.equal((await f.client.voiceAction({ kind: 'join', id: 'channel' })).kind, 'rejected');
  assert.equal(f.calls.filter(call => call.args?.request?.kind === 'voice').length, 1);
  assert.equal(f.voices.length, 0);
  held.resolve(voiceReply({ kind: 'joined', id: 'channel', users: [bootstrap().user] }, channelVoice()));
  assert.equal((await joined).kind, 'joined');
  assert.equal(f.voices.at(-1).channelId, 'channel');
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(JSON.stringify(f.voices).includes('mediaConnected'), false);
  f.client.dispose();
});

test('leave bypasses a held voice request and queued old presentation without revoking the account', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const held = deferred(), receipt = deferred();
  f.handlers.set('voice', () => held.promise);
  f.handlers.set('leave-voice', () => receipt.promise);
  const joined = f.client.voiceAction({ kind: 'join', id: 'channel' });
  const leave = f.client.leaveVoice();
  assert.equal(leave, f.client.leaveVoice());
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'voice', state: channelVoice() } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, 0);
  receipt.resolve({ generation: 1, eventSequence: 3, result: { kind: 'voice-left', channelHintSent: true, streamHintSent: false, state: idleVoice() } });
  await leave;
  held.resolve(voiceReply({ kind: 'joined', id: 'channel', users: [bootstrap().user] }, channelVoice(), 1));
  assert.equal((await joined).kind, 'rejected');
  assert.equal(f.voices.at(-1).channelId, null);
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(f.calls.some(call => call.command === 'account_logout'), false);
  f.client.dispose();
});

test('voice and roster presentation keep independent watermarks in both terminal and event paths', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.handlers.set('roster', () => ({ generation: 1, eventSequence: 10, result: { kind: 'roster', data: bootstrap() } }));
  await f.client.rosterAction({ kind: 'refresh' });
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 5, event: { kind: 'voice', state: channelVoice() } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).channelId, 'channel');
  f.handlers.set('voice', () => voiceReply({ kind: 'calling', id: 'friend' }, { ...idleVoice(), callId: 'friend', users: bootstrap().friends }, 20));
  assert.equal((await f.client.voiceAction({ kind: 'call', id: 'friend' })).kind, 'calling');
  const data = bootstrap(); data.friends[0].displayName = 'Fresh roster';
  f.polls[1].resolve({ generation: 1, events: [
    { sequence: 15, event: { kind: 'snapshot', data } },
    { sequence: 19, event: { kind: 'voice', state: channelVoice() } }
  ] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.applied.at(-1).friends[0].displayName, 'Fresh roster');
  assert.equal(f.voices.at(-1).callId, 'friend');
  f.client.dispose();
});

test('native voice rejections retain microphone full and network distinctions without signing out', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  for (const reason of ['microphone', 'full', 'network']) {
    f.handlers.set('voice', () => voiceReply({ kind: 'rejected', reason }));
    assert.equal((await f.client.voiceAction({ kind: 'join', id: 'channel' })).reason, reason);
    assert.equal(f.client.isSessionReady(), true);
  }
  f.client.dispose();
});

test('wrong voice generations and malformed native results fail closed while retired replies cannot restore voice', async () => {
  for (const reply of [
    { ...voiceReply({ kind: 'calling', id: 'friend' }), generation: 2 },
    voiceReply({ kind: 'joined', id: 'foreign', users: [] }),
    voiceReply({ kind: 'joined', id: 'channel', users: [] }, { ...channelVoice(), accepted: true }),
    voiceReply({ kind: 'joined', id: 'channel', users: [] }, { ...channelVoice(), users: [bootstrap().user, bootstrap().user] })
  ]) {
    const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    f.handlers.set('voice', () => reply);
    assert.equal((await f.client.voiceAction({ kind: 'join', id: 'channel' })).kind, 'rejected');
    assert.equal(f.client.isSessionReady(), false);
    assert.equal(f.voices.length, 0);
    f.client.dispose();
  }
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const held = deferred(); f.handlers.set('voice', () => held.promise);
  const request = f.client.voiceAction({ kind: 'join', id: 'channel' });
  await f.client.signOut();
  held.resolve(voiceReply({ kind: 'joined', id: 'channel', users: [] }, channelVoice()));
  assert.equal((await request).kind, 'rejected');
  assert.equal(f.voices.length, 0);
  f.client.dispose();
});

test('a native incoming-call event before the login reply stays bounded and waits for authenticated presentation', async () => {
  const f = fixture(); await f.client.connect();
  const held = deferred(); f.handlers.set('login', () => held.promise);
  const login = f.client.login('fixture', 'fixture-only');
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 3, event: { kind: 'voice', state: { ...idleVoice(), incoming: { id: 'friend', name: 'Incoming Friend' } } } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, 0);
  held.resolve({ generation: 1, eventSequence: 2, result: { kind: 'signed-in', data: bootstrap() } });
  assert.equal(await login, 'ok');
  assert.equal(f.voices.at(-1).incoming.id, 'friend');
  assert.equal(f.applied.at(-1).user.id, 'owner');
  f.client.dispose();
});

test('failed native leave never resolves as an acknowledgement and malformed active receipts fail closed', async () => {
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.handlers.set('leave-voice', () => { throw { code: 'cancelled', key: 'validation.connectionError' }; });
  await assert.rejects(f.client.leaveVoice());
  assert.equal(f.client.isSessionReady(), true);
  assert.equal(f.voices.length, 0);
  f.handlers.set('leave-voice', () => ({ generation: 1, result: { kind: 'voice-left', channelHintSent: true, streamHintSent: false, state: channelVoice() } }));
  await assert.rejects(f.client.leaveVoice());
  assert.equal(f.client.isSessionReady(), false);
  assert.equal(f.voices.length, 0);
  f.client.dispose();
});

test('owned native peer metadata uses existing bounded polling and retires a dead connection at the same watermark', async () => {
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const call = { ...idleVoice(), callId: 'friend', accepted: true, users: bootstrap().friends, peers: [] };
  f.handlers.set('voice', () => voiceReply({ kind: 'calling', id: 'friend' }, call, 2));
  await f.client.voiceAction({ kind: 'call', id: 'friend' });
  assert.equal(f.voices.at(-1).peers.length, 0);
  for (const [index, connection] of ['connecting', 'connected'].entries()) {
    f.polls[index].resolve({ generation: 1, events: [{ sequence: index + 3, event: { kind: 'peer-connection', id: 'friend', connection } }],
      voice: { sequence: index + 3, state: { ...call, peers: [{ id: 'friend', connection, nativeOnly: 'excluded' }] } } });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(f.voices.at(-1).peers[0].connection, connection);
    assert.equal('nativeOnly' in f.voices.at(-1).peers[0], false);
  }
  f.polls[2].resolve({ generation: 1, events: [], voice: { sequence: 4, state: call } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).peers.length, 0);
  const count = f.voices.length;
  f.polls[3].resolve({ generation: 1, events: [], voice: { sequence: 4, state: call } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, count);
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('local voice badges accept actual mute changes at the same native snapshot sequence without idle re-presentation', async () => {
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const channel = channelVoice();
  f.polls[0].resolve({ generation: 1, events: [], voice: { sequence: 3, state: channel } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).users[0].isMuted, false);
  const muted = { ...channel, users: [{ ...channel.users[0], isMuted: true }] };
  f.polls[1].resolve({ generation: 1, events: [], voice: { sequence: 3, state: muted } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).users[0].isMuted, true);
  const count = f.voices.length;
  f.polls[2].resolve({ generation: 1, events: [], voice: { sequence: 3, state: muted } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, count);
  f.client.dispose();
});

test('compact native voice heartbeats preserve profile data and do not repeatedly present unchanged state', async () => {
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const streamUpdates = [];
  f.client.onStreamUpdate(context => streamUpdates.push(context));
  const channel = channelVoice();
  channel.users[0].avatarBase64 = 'retained-avatar';
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'voice', state: channel } }] });
  await new Promise(resolve => setImmediate(resolve));
  const { id, isOnline, isMuted, isDeafened, isServerMuted, isServerDeafened, isSpeaking, currentChannelId,
    currentCallUserId, lastOnline, isStreaming, streamQuality, allowRemoteControl } = channel.users[0];
  const heartbeat = { ...channel, users: [{ id, isOnline, isMuted: true, isDeafened, isServerMuted,
    isServerDeafened, isSpeaking, currentChannelId, currentCallUserId, lastOnline, isStreaming, streamQuality, allowRemoteControl }] };
  f.polls[1].resolve({ generation: 1, events: [], voice: { sequence: 2, baseSequence: 2, compact: true, state: heartbeat } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).users[0].isMuted, true);
  assert.equal(f.voices.at(-1).users[0].avatarBase64, 'retained-avatar');
  assert.equal(streamUpdates.length, 1);
  const count = f.voices.length;
  f.polls[2].resolve({ generation: 1, events: [], voice: { sequence: 2, baseSequence: 2, compact: true, state: heartbeat } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, count);
  assert.equal(f.client.isSessionReady(), true);
  f.polls[3].resolve({ generation: 1, events: [], voice: { sequence: 3, baseSequence: 2, compact: true, state: heartbeat } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, count);
  f.client.dispose();
});

test('native Ping metrics stay independent from account watermarks and reset on disconnect', async () => {
  const f = fixture(), pings = [];
  f.client.onPingUpdate(ping => pings.push(ping));
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  for (const [index, milliseconds] of [100, 120, null, null, 90].entries()) {
    f.polls[index].resolve({ generation: 1, events: [{ sequence: index + 1, event: { kind: 'ping', milliseconds } }] });
    await new Promise(resolve => setImmediate(resolve));
  }
  assert.deepEqual(pings, [-1, 100, 120, 120, -1, 100]);
  assert.equal(f.client.getPingStats().loss, 40);
  assert.equal(f.client.isSessionReady(), true);
  await f.client.signOut();
  assert.equal(f.client.getPing(), -1);
  f.client.dispose();
});

test('a compact heartbeat cannot consume a full voice state that is still queued in another bounded batch', async () => {
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const state = channelVoice();
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'voice', state } }] });
  await new Promise(resolve => setImmediate(resolve));
  const changed = { ...state, users: [...state.users, bootstrap().friends[0]] };
  const heartbeat = { ...changed, users: changed.users.map(({ avatarBase64, ...status }) => status) };
  f.polls[1].resolve({ generation: 1, events: [], voice: { sequence: 5, baseSequence: 4, compact: true, state: heartbeat }, streamRevision: 3 });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).users.length, 1);
  assert.equal(f.client.isSessionReady(), true);
  f.polls[2].resolve({ generation: 1, events: [{ sequence: 4, event: { kind: 'voice', state: changed } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).users.length, 2);
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('malformed or foreign native peer metadata cannot claim a connected call or retain authentication', async () => {
  const call = { ...idleVoice(), callId: 'friend', accepted: true, users: bootstrap().friends };
  for (const peers of [[{ id: 'friend', connection: 'accepted' }], [{ id: 'foreign', connection: 'connected' }],
    [{ id: 'friend', connection: 'connected' }, { id: 'friend', connection: 'connected' }],
    Array.from({ length: 129 }, (_, i) => ({ id: 'peer-' + i, connection: 'connected' }))]) {
    const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
    f.polls[0].resolve({ generation: 1, events: [], voice: { sequence: 3, state: { ...call, peers } } });
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(f.client.isSessionReady(), false);
    assert.equal(f.voices.length, 0);
    f.client.dispose();
  }
});

test('a peer heartbeat arriving during tracked Leave cannot resurrect the retired voice presentation', async () => {
  const f = fixture(); await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const held = deferred(); f.handlers.set('leave-voice', () => held.promise);
  const leave = f.client.leaveVoice();
  f.polls[0].resolve({ generation: 1, events: [], voice: { sequence: 2, state: channelVoice() } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.length, 0);
  held.resolve({ generation: 1, eventSequence: 3, result: { kind: 'voice-left', channelHintSent: true, streamHintSent: false, state: idleVoice() } });
  await leave;
  f.polls[1].resolve({ generation: 1, events: [], voice: { sequence: 2, state: channelVoice() } });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.voices.at(-1).channelId, null);
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});

test('concurrent actions serialize FIFO through the shared account lane without busy collisions', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const voiceHeld = deferred();
  const order = [];
  let active = 0;
  let maxActive = 0;
  const track = (label, fn) => async request => {
    active++;
    maxActive = Math.max(maxActive, active);
    order.push(label);
    try { return await fn(request); }
    finally { active--; }
  };
  f.handlers.set('voice', track('voice', () => voiceHeld.promise));
  f.handlers.set('roster', track('roster', request => {
    if (request.action.kind === 'members') return { generation: 1, result: { kind: 'members', members: bootstrap().friends } };
    if (request.action.kind === 'lookup-user') return { generation: 1, result: { kind: 'user', user: bootstrap().friends[0] } };
    return { generation: 1, result: { kind: 'roster', data: bootstrap() } };
  }));
  f.handlers.set('achievements', track('achievements', () => ({ generation: 1, result: { kind: 'achievements', presentation: { revision: 1, userId: null, available: true, data: {} } } })));
  f.handlers.set('chat', track('chat', () => ({ generation: 1, result: { kind: 'chat', data: { peer: 'friend' } } })));
  f.handlers.set('save-settings', track('save-settings', request => ({ generation: 1, result: { kind: 'settings', settings: request.settings } })));

  const joined = f.client.voiceAction({ kind: 'join', id: 'channel' });
  const members = f.client.getChannelMembersList('channel');
  const achievements = f.client.achievementRequest({ kind: 'achievements', generation: 1, revision: 1, userId: null });
  const chat = f.client.chatRequest({ kind: 'chat', generation: 1, owner: 'owner', action: { kind: 'open', peer: 'friend' } });
  const saved = f.client.saveAudioSettings(audioSettings(90));
  const lookup = f.client.getUserByUsername('friend');
  const refresh = f.client.rosterAction({ kind: 'refresh' });

  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(order, ['voice']);
  assert.equal(maxActive, 1);

  voiceHeld.resolve(voiceReply({ kind: 'joined', id: 'channel', users: [bootstrap().user] }, channelVoice(), 2));
  const [joinResult, memberList, achievementReply, chatReply, , lookedUp, refreshed] = await Promise.all([
    joined, members, achievements, chat, saved, lookup, refresh
  ]);

  assert.equal(maxActive, 1);
  assert.deepEqual(order, ['voice', 'roster', 'achievements', 'chat', 'roster', 'roster', 'save-settings']);
  assert.equal(joinResult.kind, 'joined');
  assert.equal(memberList.length, 1);
  assert.equal(achievementReply.kind, 'achievements');
  assert.equal(chatReply.kind, 'chat');
  assert.equal(lookedUp.id, 'friend');
  assert.equal(refreshed, true);
  f.client.dispose();
});

test('priority bypass commands execute during a held lane and close-achievements evicts queued queries', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const voiceHeld = deferred();
  let achievementsDispatched = 0;
  f.handlers.set('voice', () => voiceHeld.promise);
  f.handlers.set('achievements', () => { achievementsDispatched++; return { generation: 1, result: { kind: 'achievements' } }; });
  f.handlers.set('close-achievements', () => ({ generation: 1, result: { kind: 'achievement-closed', closed: false } }));
  f.handlers.set('cancel-file', () => ({ generation: 1, result: { kind: 'file-transfer-cancelled', saved: false, data: {} } }));
  f.handlers.set('leave-voice', () => ({ generation: 1, eventSequence: 3, result: { kind: 'voice-left', channelHintSent: true, streamHintSent: false, state: idleVoice() } }));
  f.handlers.set('chat', () => ({ generation: 1, result: { kind: 'chat', data: { peer: 'friend' } } }));

  const joined = f.client.voiceAction({ kind: 'join', id: 'channel' });
  const queuedAchievement = f.client.achievementRequest({ kind: 'achievements', generation: 1, revision: 4, userId: null });
  const achievementCancelled = assert.rejects(queuedAchievement, /account-cancelled/);
  const queuedChat = f.client.chatRequest({ kind: 'chat', generation: 1, owner: 'owner', action: { kind: 'read', peer: 'friend' } });

  const closed = await f.client.achievementRequest({ kind: 'close-achievements', generation: 1, revision: 4 });
  assert.equal(closed.kind, 'achievement-closed');
  await achievementCancelled;
  assert.equal(achievementsDispatched, 0);

  const cancelled = await f.client.chatRequest({ kind: 'cancel-file', generation: 1, owner: 'owner', peer: 'friend', id: 'msg-1' });
  assert.equal(cancelled.kind, 'file-transfer-cancelled');

  await f.client.leaveVoice();
  voiceHeld.resolve(voiceReply({ kind: 'joined', id: 'channel', users: [bootstrap().user] }, channelVoice(), 1));
  assert.equal((await joined).kind, 'rejected');
  assert.equal((await queuedChat).kind, 'chat');
  assert.equal(achievementsDispatched, 0);
  f.client.dispose();
});

test('transient busy errors retry transparently and logout cancels queued waiters without blocking a new session', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  let attempts = 0;
  f.handlers.set('roster', request => {
    if (request.action.kind === 'members') {
      attempts++;
      if (attempts < 3) throw { code: 'busy', key: 'validation.connectionError' };
      return { generation: 1, result: { kind: 'members', members: bootstrap().friends } };
    }
    return { generation: 1, result: { kind: 'roster', data: bootstrap() } };
  });
  const members = await f.client.getChannelMembersList('channel');
  assert.equal(attempts, 3);
  assert.equal(members.length, 1);

  const held = deferred();
  f.handlers.set('roster', () => held.promise);
  const mutation = f.client.rosterAction({ kind: 'create-channel', name: 'New' });
  const queuedMembers = f.client.getChannelMembersList('channel');
  const queuedSettings = f.client.loadAudioSettings();
  const settingsCancelled = assert.rejects(queuedSettings, /account-cancelled/);

  await f.client.signOut();
  assert.equal(await queuedMembers, null);
  await settingsCancelled;

  f.handlers.delete('roster');
  assert.equal(await f.client.connect(), true);
  held.resolve({ generation: 1, result: { kind: 'roster', data: bootstrap() } });
  assert.equal(await mutation, false);
  f.client.dispose();
});

test('concurrent idempotent reads coalesce onto a single native account action', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const membersHeld = deferred();
  const lookupHeld = deferred();
  const settingsHeld = deferred();
  const refreshHeld = deferred();
  let memberCalls = 0, lookupCalls = 0, settingsCalls = 0, refreshCalls = 0;
  f.handlers.set('roster', request => {
    if (request.action.kind === 'members') { memberCalls++; return membersHeld.promise; }
    if (request.action.kind === 'lookup-user') { lookupCalls++; return lookupHeld.promise; }
    if (request.action.kind === 'refresh') { refreshCalls++; return refreshHeld.promise; }
    return { generation: 1, result: { kind: 'roster', data: bootstrap() } };
  });
  f.handlers.set('read-settings', () => { settingsCalls++; return settingsHeld.promise; });

  const m1 = f.client.getChannelMembersList('channel');
  const m2 = f.client.getChannelMembersList('channel');
  assert.equal(m1, m2);
  const u1 = f.client.getUserByUsername('Friend');
  const u2 = f.client.getUserByUsername(' friend ');
  assert.equal(u1, u2);
  const s1 = f.client.loadAudioSettings();
  const s2 = f.client.loadAudioSettings();
  assert.equal(s1, s2);
  const r1 = f.client.rosterAction({ kind: 'refresh' });
  const r2 = f.client.rosterAction({ kind: 'refresh' });
  assert.equal(r1, r2);

  membersHeld.resolve({ generation: 1, result: { kind: 'members', members: bootstrap().friends } });
  lookupHeld.resolve({ generation: 1, result: { kind: 'user', user: bootstrap().friends[0] } });
  settingsHeld.resolve({ generation: 1, result: { kind: 'settings', settings: audioSettings() } });
  refreshHeld.resolve({ generation: 1, result: { kind: 'roster', data: bootstrap() } });

  const [members, found, settings, refreshed] = await Promise.all([m1, u1, s1, r1]);
  assert.equal(members.length, 1);
  assert.equal(found.id, 'friend');
  assert.equal(settings.inputVolume, 75);
  assert.equal(refreshed, true);
  assert.equal(memberCalls, 1);
  assert.equal(lookupCalls, 1);
  assert.equal(settingsCalls, 1);
  assert.equal(refreshCalls, 1);
  f.client.dispose();
});

test('join after a transiently rejected leave proceeds once the leave finishes while session remains ready', async () => {
  const f = fixture();
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  const heldLeave = deferred();
  f.handlers.set('leave-voice', () => heldLeave.promise);
  f.handlers.set('voice', () => voiceReply({ kind: 'joined', id: 'channel', users: [bootstrap().user] }, channelVoice(), 4));
  const leave = f.client.leaveVoice();
  const joined = f.client.voiceAction({ kind: 'join', id: 'channel' });
  heldLeave.reject({ code: 'cancelled', key: 'validation.connectionError' });
  await assert.rejects(leave);
  const result = await joined;
  assert.equal(result.kind, 'joined');
  assert.equal(result.id, 'channel');
  assert.equal(f.voices.at(-1).channelId, 'channel');
  f.client.dispose();
});

test('native connected event after disconnect notifies connectivity immediately while waiting for resume confirmation', async () => {
  const f = fixture();
  const states = [];
  await f.client.connect(); await f.client.login('fixture', 'fixture-only');
  f.client.onConnectionUpdate(connected => states.push(connected));
  f.polls[0].resolve({ generation: 1, events: [{ sequence: 2, event: { kind: 'disconnected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.client.isConnected(), false);
  assert.equal(f.client.isSessionReady(), false);
  f.polls[1].resolve({ generation: 1, events: [{ sequence: 3, event: { kind: 'connected' } }] });
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.client.isConnected(), true);
  assert.equal(f.client.isSessionReady(), false);
  assert.deepEqual(states.slice(-3), [true, false, true]);
  f.handlers.set('resume-session', () => ({ generation: 1, eventSequence: 4, result: { kind: 'session-resumed', data: bootstrap() } }));
  assert.equal(await f.client.resumeSession(), 'restored');
  assert.equal(f.client.isSessionReady(), true);
  f.client.dispose();
});
