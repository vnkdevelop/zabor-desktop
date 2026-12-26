import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { once } from 'node:events';
import test from 'node:test';

const require = createRequire(import.meta.url);
const { createStreamPairServer } = require('../scripts/hybrid/stream-rtp-smoke.cjs');
const WebSocket = require(require.resolve('ws', { paths: [require.resolve('@microsoft/signalr')] }));

async function connect(server) {
  const socket = new WebSocket(server.endpoint.replace('http:', 'ws:') + '?id=owned-unit');
  await once(socket, 'open');
  const messages = [], pending = new Map(); let next = 0;
  socket.on('message', data => {
    for (const line of data.toString().split('\x1e').filter(Boolean)) {
      const value = JSON.parse(line); messages.push(value);
      if (value.invocationId && pending.has(value.invocationId)) { pending.get(value.invocationId)(value.result); pending.delete(value.invocationId); }
    }
  });
  const handshake = once(socket, 'message'); socket.send(JSON.stringify({ protocol: 'json', version: 1 }) + '\x1e'); await handshake;
  const send = (target, args, invocationId) => socket.send(JSON.stringify({ type: 1, target, arguments: args, ...(invocationId ? { invocationId } : {}) }) + '\x1e');
  const invoke = (target, args = []) => new Promise(resolve => { const id = String(++next); pending.set(id, resolve); send(target, args, id); });
  return { socket, messages, send, invoke };
}

test('native stream pair fixture forwards original signaling only between its exact authenticated joined owners', { timeout: 10000 }, async () => {
  const server = await createStreamPairServer(), clients = [];
  try {
    const first = await connect(server), second = await connect(server); clients.push(first, second);
    assert.equal(await first.invoke('CheckUserExists', ['fixture']), true);
    assert.equal((await first.invoke('Login', ['fixture', 'fixture-only'])).id, 'fixture-owner');
    assert.equal((await second.invoke('Login', ['fixture_peer', 'fixture-only'])).id, 'fixture-peer');
    await first.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]);
    await second.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]);
    const offered = once(second.socket, 'message');
    first.send('SendWebRTCOffer', ['fixture-peer', '{"type":"offer","sdp":"m=video owned"}']); await offered;
    assert.deepEqual(second.messages.at(-1), { type: 1, target: 'ReceiveWebRTCOffer', arguments: ['fixture-owner', '{"type":"offer","sdp":"m=video owned"}'] });
    const watching = once(first.socket, 'message'); second.send('SendStreamViewState', ['fixture-owner', 'watching']); await watching;
    assert.deepEqual(first.messages.at(-1), { type: 1, target: 'ReceiveStreamViewState', arguments: ['fixture-peer', 'watching'] });
    assert.deepEqual(server.errors, []);
    const rejected = once(first.socket, 'close'); first.send('SendIceCandidate', ['foreign', 'unchanged']); await rejected;
    assert.deepEqual(server.errors, ['exact-joined-pair-target-required']);
    assert.equal(server.relays.length, 2);
  } finally { for (const client of clients) client.socket.terminate(); await server.close(); }
});

test('held pair StartStream does not broadcast a remote hint or complete before release and voice settings cannot enable personal audio', { timeout: 10000 }, async () => {
  const server = await createStreamPairServer(), clients = [];
  try {
    const first = await connect(server), second = await connect(server); clients.push(first, second);
    await first.invoke('Login', ['fixture', 'fixture-only']); await second.invoke('Login', ['fixture_peer', 'fixture-only']);
    await first.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]); await second.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]);
    const settings = JSON.parse(await first.invoke('GetAudioSettings')); assert.equal(settings.inputVolume, 0); assert.equal(settings.outputVolume, 0);
    server.holdStart(); let completed = false;
    const started = first.invoke('StartStream', ['low']).then(value => { completed = true; return value; });
    await first.invoke('GetChannels');
    assert.equal(server.held(), true); assert.equal(completed, false);
    assert.ok(!second.messages.some(message => message.target === 'UserStartedStreaming'));
    const ready = once(second.socket, 'message'); server.releaseStart(); assert.equal(await started, true); await ready;
    assert.deepEqual(second.messages.at(-1), { type: 1, target: 'UserStartedStreaming', arguments: ['fixture-owner', 'low', false] });
    assert.deepEqual(server.errors, []);
  } finally { for (const client of clients) client.socket.terminate(); await server.close(); }
});

test('unauthed native pair traffic is rejected before signaling relay', { timeout: 10000 }, async () => {
  const server = await createStreamPairServer(); let client;
  try {
    client = await connect(server); const closed = once(client.socket, 'close');
    client.send('SendWebRTCOffer', ['fixture-owner', 'foreign']); await closed;
    assert.deepEqual(server.errors, ['authenticated-pair-source-required']); assert.deepEqual(server.relays, []);
  } finally { client?.socket.terminate(); await server.close(); }
});

test('remote WebView harness keeps debug admission original media authority binary metadata and verified gentle cleanup without another media core', () => {
  const code = readFileSync(new URL('../scripts/hybrid/stream-rtp-smoke.cjs', import.meta.url), 'utf8');
  assert.match(code, /process\.argv\.length !== 2/);
  assert.match(code, /'--stream-fixture'/);
  assert.match(code, /sourceEpoch, null/);
  assert.match(code, /value\.snapshot\?\.context\.owner === receiver\.id/);
  assert.match(code, /fresh\.captures\.length, 0/);
  assert.match(code, /'fixture-control\.py'\), identity\.windowId, identity\.title/);
  assert.match(code, /'stream-fixture-close\.py'\)/);
  assert.doesNotMatch(code, /taskkill|\.kill\(|captureScreenshot|new MediaStream|new RTCPeerConnection|new MediaEngine|probe_start.*then\(\(\)=>true/);
  const native = readFileSync(new URL('../rust/crates/zabor-native/src/shell/account/stream.rs', import.meta.url), 'utf8');
  const retirement = native.slice(native.indexOf('async fn synchronize('), native.indexOf('impl Work'));
  assert.match(retirement, /receiver\.wait_for_subscription_cleanup\(\)/);
  assert.doesNotMatch(retirement, /receiver\.wait_for_cleanup\(\)/);
  const shell = readFileSync(new URL('../rust/crates/zabor-native/src/shell.rs', import.meta.url), 'utf8');
  const remoteStop = shell.slice(shell.indexOf('if event.target == "UserStoppedStreaming"'), shell.indexOf('if event.target == "UserStartedStreaming"'));
  assert.match(remoteStop, /receiver\.stop\(\);\s+drop\(receiver\)/);
  assert.doesNotMatch(remoteStop, /install_video|invalidate\(|disconnect_peer|take_voice/);
  assert.match(code, /remote\.sources\[0\]\.sourceGeneration > report\.cycles\[cycle - 1\]\.remoteSource\.sourceGeneration/);
  assert.match(code, /'original-voice-peers-preserved-after-stop'/);
});

test('channel reconnect stream pair fixture broadcasts mute updates, preserves state across rejoin, and holds audio settings', { timeout: 10000 }, async () => {
  const server = await createStreamPairServer({ reconnect: 'channel' }), clients = [];
  try {
    let first = await connect(server), second = await connect(server); clients.push(first, second);
    await first.invoke('Login', ['fixture', 'fixture-only']);
    await second.invoke('Login', ['fixture_peer', 'fixture-only']);
    await first.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]);
    await second.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]);
    const stateChanged = once(first.socket, 'message');
    second.send('UpdateUserState', [{ userId: 'fixture-peer', isMuted: true, isDeafened: false }]);
    await stateChanged;
    assert.deepEqual(first.messages.at(-1), { type: 1, target: 'UserStateChanged', arguments: [{ userId: 'fixture-peer', isMuted: true, isDeafened: false }] });
    const left = once(first.socket, 'message');
    await server.disconnect('fixture-peer');
    await left;
    assert.deepEqual(first.messages.at(-1), { type: 1, target: 'UserLeftChannel', arguments: ['fixture-peer', 'fixture-channel'] });
    server.holdSettings('fixture-peer');
    second = await connect(server); clients.push(second);
    const resumed = await second.invoke('Login', ['fixture_peer', 'fixture-only']);
    assert.equal(resumed.isMuted, true); assert.equal(resumed.isDeafened, false);
    let settingsDone = false;
    const settingsPromise = second.invoke('GetAudioSettings').then(value => { settingsDone = true; return JSON.parse(value); });
    await second.invoke('GetChannels');
    assert.equal(server.settingsHeld(), true); assert.equal(settingsDone, false);
    server.releaseSettings();
    const loaded = await settingsPromise;
    assert.equal(loaded.manualThresholdValue, -32);
    const joined = await second.invoke('JoinChannel', [{ channelId: 'fixture-channel' }]);
    assert.equal(joined.users.find(u => u.id === 'fixture-peer').isMuted, true);
    assert.deepEqual(server.errors, []);
  } finally { for (const client of clients) client.socket.terminate(); await server.close(); }
});

test('call reconnect stream pair fixture suspends active calls, verifies LoginAndResume call id, and resumes peers', { timeout: 10000 }, async () => {
  const server = await createStreamPairServer({ reconnect: 'call' }), clients = [];
  try {
    const first = await connect(server); let second = await connect(server); clients.push(first, second);
    await first.invoke('Login', ['fixture', 'fixture-only']);
    await second.invoke('Login', ['fixture_peer', 'fixture-only']);
    await first.invoke('EnableCallResume');
    await second.invoke('EnableCallResume');
    const incoming = once(second.socket, 'message');
    assert.equal(await first.invoke('StartCall', ['fixture-peer']), true);
    await incoming;
    assert.equal(second.messages.at(-1).target, 'IncomingCall');
    const callerEvents = new Promise(resolve => {
      first.socket.on('message', function listener(data) {
        if (data.toString().includes('CallSession')) { first.socket.off('message', listener); resolve(); }
      });
    });
    assert.equal(await second.invoke('AcceptCall', ['fixture-owner']), true);
    await callerEvents;
    const callId = server.callId();
    assert.match(callId, /^[0-9a-f]{32}$/);
    const suspended = once(first.socket, 'message');
    await server.disconnect('fixture-peer');
    await suspended;
    assert.deepEqual(first.messages.at(-1), { type: 1, target: 'CallSuspended', arguments: [callId, 45000] });
    second = await connect(server); clients.push(second);
    const login = await second.invoke('LoginAndResume', ['fixture_peer', 'fixture-only', callId]);
    assert.equal(login.id, 'fixture-peer');
    const resumedEvent = once(first.socket, 'message');
    const resumedReply = await second.invoke('ResumeCall', [callId]);
    assert.equal(resumedReply.state, 'resumed'); assert.equal(resumedReply.peer.id, 'fixture-owner');
    await resumedEvent;
    assert.equal(first.messages.at(-1).target, 'CallResumed');
    const delivered = once(second.socket, 'message');
    first.send('SendWebRTCOffer', ['fixture-peer', '{"type":"offer","sdp":"m=video call-resumed"}']);
    await delivered;
    assert.equal(second.messages.at(-1).target, 'ReceiveWebRTCOffer');
    assert.deepEqual(server.errors, []);
  } finally { for (const client of clients) client.socket.terminate(); await server.close(); }
});
