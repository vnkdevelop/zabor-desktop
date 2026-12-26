const assert = require('node:assert/strict');
const { spawn, spawnSync } = require('node:child_process');
const { randomBytes } = require('node:crypto');
const { once } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const net = require('node:net');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');
const { Server: WebSocketServer } = require(require.resolve('ws', { paths: [require.resolve('@microsoft/signalr')] }));

const root = path.resolve(__dirname, '../..');
const executable = path.join(root, 'rust/target/debug/zabor-hybrid-prototype.exe');
const tempRoot = path.join(process.env.LOCALAPPDATA, 'Temp');
const strings = require('../../src/renderer/src/locales/ru.json');
const scenarios = ['login-logout', 'registration', 'roster', 'profile-members', 'close-profile-mutation', 'close-roster-mutation', 'close-settings-save', 'close-active', 'achievements', 'achievement-close', 'achievement-logout'];
const achievementScenarios = ['achievements', 'achievement-close', 'achievement-logout'];
const audioScenarios = ['audio-mic-test', 'audio-close-recording', 'audio-logout-recording', 'audio-dsp-settings', 'audio-device-settings'];
const voiceScenarios = ['voice-channel', 'voice-call', 'voice-close-join', 'voice-mute-failure', 'voice-invite'];
const audioAdmission = process.argv.length === 3 && process.argv[2] === '--audio';
const fileAdmission = process.argv.length === 3 && process.argv[2] === '--files';
const persistentAdmission = process.argv.length === 3 && (process.argv[2] === '--persistent' || fileAdmission);
const mediaAdmission = process.argv.length === 3 && process.argv[2] === '--voice-media';
const pairAdmission = process.argv.length === 3 && (process.argv[2] === '--voice-pair' || mediaAdmission);
const voiceAdmission = process.argv.length === 3 && (process.argv[2] === '--voice' || pairAdmission);
const selectedScenario = process.env.ZABOR_HYBRID_ACCOUNT_SMOKE_CASE;
if (process.argv.length !== 2 && !audioAdmission && !voiceAdmission && !persistentAdmission) throw new Error('Account smoke only accepts explicit --audio, --voice, --voice-pair, --voice-media, --persistent or --files admission');
const admittedScenarios = persistentAdmission ? ['persistent-restart'] : mediaAdmission ? ['voice-media'] : pairAdmission ? ['voice-pair'] : voiceAdmission ? voiceScenarios : audioAdmission ? audioScenarios : scenarios;
if (selectedScenario && !admittedScenarios.includes(selectedScenario)) throw new Error('Unknown owned account smoke case');

async function until(check, description, milliseconds = 15000) {
  const deadline = Date.now() + milliseconds;
  while (Date.now() < deadline) { const value = await check(); if (value) return value; await delay(50); }
  throw new Error('Account fixture timed out: ' + description);
}

async function port() {
  const server = net.createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const value = server.address().port;
  await new Promise(resolve => server.close(resolve));
  return value;
}

async function signalrFixture() {
  const methods = [], errors = [];
  let registered = false, hold = null, held = false, heldSocket = null, reject = null, password = 'fixture-only', deleted = false;
  let savedProfile = {};
  let userStates = [];
  let heldAchievements = [];
  const hiddenDefinition = (id, title) => ({ id, icon: 'x', maxValue: 1, statKey: 'hiddenStat', titleRu: title, descriptionRu: 'Synthetic owned metadata', titleEn: title, descriptionEn: 'Synthetic owned metadata' });
  const initialAchievements = () => ({ own: JSON.stringify({ stats: { channelsCreated: 1, hiddenStat: 1 }, unlockedIds: ['first_channel', 'hidden-owner-fixture'], visitedChannelIds: ['fixture-channel'], totalHiddenCount: 2, unlockedHiddenDefs: [hiddenDefinition('hidden-owner-fixture', 'Hidden Owner Fixture')] }),
    peer: JSON.stringify({ stats: { hiddenStat: 1 }, unlockedIds: ['hidden-peer-fixture'], visitedChannelIds: [], totalHiddenCount: 2, unlockedHiddenDefs: [hiddenDefinition('hidden-peer-fixture', 'Hidden Peer Fixture')] }) });
  let achievementPayloads = initialAchievements();
  const peerSockets = new Map(), joined = new Map();
  const peerEvent = (target, args, except) => {
    for (const [id, socket] of peerSockets) {
      if (id !== except && socket.readyState === 1) socket.send(JSON.stringify({ type: 1, target, arguments: args }) + '\x1e');
    }
  };
  const user = (username = 'fixture', name = 'Fixture Profile') => ({ id: username === 'fixture' ? 'fixture-owner' : username === 'new_fixture' ? 'fixture-new-owner' : 'fixture-' + username, username, displayName: name, avatarColor: '#123abc', isOnline: true, privateNative: 'fixture-private', ...(username === 'fixture' ? savedProfile : {}) });
  const initialRoster = () => ({ channels: [{ id: 'fixture-channel', name: 'Fixture Channel', ownerId: 'fixture-owner', maxUsers: 8 }], friends: [{ ...user('fixture_friend', 'Fixture Friend'), isOnline: false }], requests: [], invites: [], members: [user('fixture_member', 'Fixture Member')] });
  let roster = initialRoster(), created = 0;
  const upsert = (rows, value, key = 'id') => {
    const index = rows.findIndex(row => row[key] === value[key]);
    if (index < 0) rows.push(value); else rows[index] = value;
  };
  const initialSettings = () => ({ inputVolume: 75, outputVolume: 100, speechAnalyzer: false, nativeOnly: 'fixture-private' });
  let persistedSettings = initialSettings();
  const server = http.createServer((request, response) => {
    if (request.method !== 'POST' || !request.url.startsWith('/zabor_v3/negotiate?')) { response.writeHead(404).end(); return; }
    response.setHeader('Content-Type', 'application/json');
    response.end(JSON.stringify({ connectionToken: 'owned-account-fixture', negotiateVersion: 1, availableTransports: [{ transport: 'WebSockets', transferFormats: ['Text'] }] }));
  });
  const sockets = new WebSocketServer({ noServer: true, maxPayload: 8 * 1024 * 1024 });
  server.on('upgrade', (request, socket, head) => {
    if (!request.url.startsWith('/zabor_v3?id=')) { socket.destroy(); return; }
    sockets.handleUpgrade(request, socket, head, socket => sockets.emit('connection', socket));
  });
  sockets.on('connection', socket => {
    let handshaken = false;
    let socketUser = null;
    socket.on('close', () => {
      if (socketUser && peerSockets.get(socketUser.id) === socket) {
        peerSockets.delete(socketUser.id);
        if (joined.delete(socketUser.id)) peerEvent('UserLeftChannel', [socketUser.id, 'fixture-channel'], socketUser.id);
      }
    });
    socket.on('message', bytes => {
      try {
        for (const record of bytes.toString().split('\x1e').filter(Boolean)) {
          const request = JSON.parse(record);
          if (!handshaken) {
            assert.ok(request.protocol === 'json' && request.version === 1);
            handshaken = true;
            socket.send('{}\x1e');
            continue;
          }
          if (request.type === 6) continue;
          const method = request.target;
          methods.push(method);
          if (method === hold) {
            held = true;
            heldSocket = socket;
            if (['GetMyAchievements', 'GetUserAchievements'].includes(method)) heldAchievements.push({ socket, request });
            continue;
          }
          const args = request.arguments;
          let result, error;
          if (method === 'CheckUserExists') result = (!deleted && args[0] === 'fixture') || (registered && args[0] === 'new_fixture') || (pairAdmission && args[0] === 'fixture_peer');
          else if (method === 'Login') {
            result = args[1] === password && !deleted ? user(args[0], pairAdmission && args[0] === 'fixture_peer' ? 'Fixture Voice Peer' : undefined) : null;
            if (pairAdmission && result) { socketUser = result; peerSockets.set(result.id, socket); }
          }
          else if (method === 'Register') {
            assert.ok(args.length === 7 && args[0] === 'new_fixture');
            if (args[6] !== '1234') error = 'CAPTCHA_INVALID';
            else { registered = true; result = user(args[0], args[2]); }
           } else if (method === 'GetRegistrationCaptcha') result = { id: 'challenge', imageBase64: 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Wl6jBoAAAAASUVORK5CYII=' };
           else if (method === 'Ping') { assert.deepEqual(args, []); result = 0; }
           else if (method === 'EnableCallResume') result = true;
           else if (method === 'GetChannels') result = roster.channels;
           else if (method === 'GetFriends') result = roster.friends;
           else if (method === 'GetFriendRequests') result = roster.requests;
           else if (method === 'GetChannelInvites') result = roster.invites;
           else if (method === 'GetUserByUsername') result = args[0] === 'missing' ? null : user(args[0], 'Lookup Peer');
           else if (method === 'CreateChannel') {
             assert.equal(args.length, 1);
             result = { id: 'fixture-created-' + ++created, name: args[0], ownerId: 'fixture-owner', privateNative: 'fixture-private' };
             roster.channels.push(result);
           } else if (method === 'UpdateChannel') {
             assert.equal(args.length, 1);
             const channel = roster.channels.find(channel => channel.id === args[0].channelId);
             assert.ok(channel);
             channel.name = args[0].name; result = true;
           } else if (method === 'QuitAccessChannel') { roster.channels = roster.channels.filter(channel => channel.id !== args[0]); result = null; }
           else if (method === 'SendFriendRequest') { assert.equal(args[0], 'lookup_peer'); result = true; }
           else if (method === 'AcceptFriendRequest' || method === 'DeclineFriendRequest') {
             const request = roster.requests.find(user => user.id === args[0]);
             assert.ok(request);
             roster.requests = roster.requests.filter(user => user.id !== args[0]);
             if (method === 'AcceptFriendRequest') upsert(roster.friends, request);
             result = null;
            } else if (method === 'RemoveFriend') { roster.friends = roster.friends.filter(user => user.id !== args[0]); result = true; }
             else if (method === 'DeclineChannelInvite') { roster.invites = roster.invites.filter(invite => invite.channelId !== args[0]); result = null; }
             else if (method === 'AcceptChannelInvite') {
               assert.equal(args.length, 1);
               const invite = roster.invites.find(invite => invite.channelId === args[0]);
               assert.ok(invite);
               if (reject === method) { reject = null; result = false; }
               else {
                 upsert(roster.channels, { id: invite.channelId, name: invite.channelName, ownerId: invite.senderId, maxUsers: 8 });
                 roster.invites = roster.invites.filter(invite => invite.channelId !== args[0]);
                 result = null;
               }
             }
          else if (method === 'GetChannelMembersList') result = roster.members;
          else if (method === 'KickFromChannel') { assert.equal(args[0], 'fixture-channel'); roster.members = roster.members.filter(user => user.id !== args[1]); result = true; }
          else if (method === 'UpdateProfile') { assert.equal(args.length, 4); Object.assign(savedProfile, { displayName: args[0], avatarBase64: args[1], avatarColor: args[2], aboutMe: args[3] }); result = null; }
          else if (method === 'SetShowLastOnline') {
            if (reject === method) { reject = null; result = false; }
            else { savedProfile.showLastOnline = args[0]; result = null; }
          }
          else if (method === 'UpdateUserPassword') { password = args[0]; result = true; }
          else if (method === 'DeleteMyAccount') { deleted = true; result = true; }
          else if (method === 'GetAudioSettings') result = JSON.stringify(persistedSettings);
          else if (method === 'SaveAudioSettings') {
            assert.equal(args.length, 1);
            const settings = JSON.parse(args[0]);
            assert.equal(settings.nativeOnly, 'fixture-private');
            assert.ok(!['password', 'credentials', 'nativeDesktop', 'nativeAudioSync'].some(key => key in settings));
            persistedSettings = settings;
            result = true;
          }
           else if (method === 'GetJokeOfTheDay') result = 'fixture joke';
           else if (persistentAdmission && method === 'SendChatRelay') {
             assert.equal(request.invocationId, undefined);
             assert.equal(args.length, 2);
             assert.equal(args[0], 'fixture-fixture_friend');
             assert.equal(typeof args[1], 'string');
              assert.equal(JSON.parse(args[1]).type, 'key');
              continue;
            }
            else if (persistentAdmission && ['SendWebRTCOffer', 'SendIceCandidate'].includes(method)) {
              assert.equal(request.invocationId, undefined);
              assert.equal(args.length, 2);
              assert.equal(args[0], 'fixture-fixture_friend');
              assert.equal(typeof args[1], 'string');
              assert.ok(args[1].startsWith('zabor-chat:') && args[1].length <= 8 * 1024 * 1024);
              continue;
            }
          else if (method === 'GetMyAchievements') { assert.deepEqual(args, []); result = achievementPayloads.own; }
          else if (method === 'GetUserAchievements') { assert.deepEqual(args, ['fixture-fixture_friend']); result = achievementPayloads.peer; }
           else if (method === 'GetIceServers') result = { iceServers: [], nativeOnly: 'fixture-private' };
             else if (voiceAdmission && method === 'JoinChannel') {
                const channel = roster.channels.find(channel => channel.id === args[0]?.channelId);
                assert.ok(channel);
                assert.deepEqual(args, [{ channelId: channel.id }]);
                if (reject === method) {
                  reject = null;
                  error = "An unexpected error occurred invoking 'JoinChannel' on the server. HubException: ZABOR_AUTH_THROTTLED:60";
                } else if (pairAdmission) {
                 assert.equal(channel.id, 'fixture-channel');
                assert.ok(socketUser && peerSockets.get(socketUser.id) === socket);
                const member = { ...socketUser, currentChannelId: 'fixture-channel' };
                joined.set(member.id, member);
                result = { channel: roster.channels[0], users: [...joined.values()] };
                peerEvent('UserJoinedChannel', [member, 'fixture-channel'], member.id);
               } else result = { channel, users: [{ ...user(), currentChannelId: channel.id }] };
            }
             else if (pairAdmission && ['SendWebRTCOffer', 'SendWebRTCAnswer', 'SendIceCandidate'].includes(method)) {
               assert.equal(request.invocationId, undefined);
               assert.ok(socketUser && peerSockets.get(socketUser.id) === socket);
               assert.ok(args.length === 2 && typeof args[1] === 'string' && args[1].length <= 8 * 1024 * 1024);
               const target = peerSockets.get(args[0]);
               if (!joined.has(socketUser.id) || !joined.has(args[0]) || target?.readyState !== 1) continue;
               target.send(JSON.stringify({ type: 1, target: { SendWebRTCOffer: 'ReceiveWebRTCOffer', SendWebRTCAnswer: 'ReceiveWebRTCAnswer', SendIceCandidate: 'ReceiveIceCandidate' }[method], arguments: [socketUser.id, args[1]] }) + '\x1e');
              continue;
            }
           else if (voiceAdmission && (method === 'StartCall' || method === 'AcceptCall')) {
             assert.deepEqual(args, ['fixture-fixture_friend']); result = true;
           }
            else if (voiceAdmission && ['LeaveChannel', 'EndCall', 'StopStream', 'DeclineCall', 'UpdateUserState', 'SetSpeakingState'].includes(method)) {
              if (method !== 'LeaveChannel') assert.equal(request.invocationId, undefined);
             if (method === 'DeclineCall') assert.deepEqual(args, ['fixture-fixture_friend']);
             else if (['LeaveChannel', 'EndCall', 'StopStream'].includes(method)) assert.deepEqual(args, []);
             else if (method === 'UpdateUserState') {
                assert.equal(args.length, 1);
                const { userId, isMuted, isDeafened } = args[0];
                assert.equal(userId, pairAdmission ? socketUser.id : 'fixture-owner');
                assert.equal(typeof isMuted, 'boolean');
                assert.equal(typeof isDeafened, 'boolean');
                const status = { userId, isMuted, isDeafened };
                userStates.push(status);
                if (pairAdmission && joined.has(userId)) {
                  assert.equal(peerSockets.get(userId), socket);
                  Object.assign(joined.get(userId), { isMuted, isDeafened });
                  peerEvent('UserStateChanged', [status], userId);
                }
              }
              if (pairAdmission && method === 'LeaveChannel' && joined.delete(socketUser.id)) peerEvent('UserLeftChannel', [socketUser.id, 'fixture-channel'], socketUser.id);
              if (request.invocationId === undefined) continue;
              result = null;
           }
          else throw new Error('unexpected fixture method');
          socket.send(JSON.stringify({ type: 3, invocationId: request.invocationId, ...(error ? { error } : { result }) }) + '\x1e');
        }
      } catch { errors.push('invalid fixture request'); socket.close(); }
    });
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    endpoint: 'http://127.0.0.1:' + server.address().port + '/zabor_v3', methods, errors,
    hold: method => { hold = method; held = false; heldSocket = null; }, isHeld: () => held,
    dropHeld: async (method, next = null) => {
      assert.ok(((persistentAdmission && ['Login', 'GetAudioSettings'].includes(method)) || (voiceAdmission && method === 'JoinChannel'))
        && hold === method && held && heldSocket);
      assert.ok(next === null || (persistentAdmission && ['Login', 'GetAudioSettings'].includes(next)));
      const socket = heldSocket, closed = once(socket, 'close');
      hold = next; held = false; heldSocket = null;
      socket.terminate(); await closed;
    },
    dropPeer: async id => {
      const socket = peerSockets.get(id);
      assert.ok(pairAdmission && joined.has(id) && socket?.readyState === 1);
      const closed = once(socket, 'close');
      socket.terminate(); await closed;
    },
    reset: () => { hold = null; held = false; heldSocket = null; reject = null; heldAchievements = []; achievementPayloads = initialAchievements(); persistedSettings = initialSettings(); savedProfile = {}; userStates = []; peerSockets.clear(); joined.clear(); roster = initialRoster(); created = 0; password = 'fixture-only'; deleted = false; },
    achievements: (target, value) => { assert.ok(['own', 'peer'].includes(target)); achievementPayloads[target] = value; },
    releaseAchievements: () => {
      hold = null;
      for (const { socket, request } of heldAchievements) if (socket.readyState === 1) socket.send(JSON.stringify({ type: 3, invocationId: request.invocationId, result: achievementPayloads[request.target === 'GetMyAchievements' ? 'own' : 'peer'] }) + '\x1e');
      heldAchievements = [];
    },
    lastUserState: userId => userId ? userStates.findLast(state => state.userId === userId) : userStates.at(-1),
    rejectNext: method => { assert.ok(['SetShowLastOnline', 'AcceptChannelInvite', 'JoinChannel'].includes(method)); reject = method; },
    profile: () => ({ ...savedProfile }),
    passwordChanged: () => password === 'changed-fixture',
    deleted: () => deleted,
    emit: async (target, args) => {
      assert.ok(['FriendRequestReceived', 'ReceiveChannelInvite', 'UserUpdated', 'UserJoined', 'UserLeft', 'SyncFullChannelState', 'UserJoinedChannel', 'UserLeftChannel', 'ChannelDeleted'].includes(target)
        || voiceAdmission && ['IncomingCall', 'CallStarted', 'CallDeclined', 'UserSpeaking'].includes(target));
      assert.ok(sockets.clients.size === 1);
      if (target === 'FriendRequestReceived') upsert(roster.requests, args[0]);
      else if (target === 'ReceiveChannelInvite') upsert(roster.invites, args[0], 'channelId');
      else if (target === 'UserUpdated' || target === 'UserJoined') {
        for (const rows of [roster.friends, roster.requests]) {
          const index = rows.findIndex(user => user.id === args[0].id);
          if (index >= 0) rows[index] = { ...args[0], ...(target === 'UserJoined' ? { isOnline: true } : {}) };
        }
      } else if (target === 'UserLeft') {
        for (const row of [...roster.friends, ...roster.requests].filter(user => user.id === args[0])) Object.assign(row, { isOnline: false, lastOnline: args[1] });
      } else if (target === 'ChannelDeleted') roster.channels = roster.channels.filter(channel => channel.id !== args[0]);
      await Promise.all([...sockets.clients].map(socket => new Promise((resolve, reject) => socket.send(JSON.stringify({ type: 1, target, arguments: args }) + '\x1e', error => error ? reject(error) : resolve()))));
    },
    savedInput: () => persistedSettings.inputVolume,
    active: () => sockets.clients.size,
    singleConnection: () => {
      assert.equal(sockets.clients.size, 1);
      return sockets.clients.values().next().value;
    },
    close: async () => {
      for (const socket of sockets.clients) socket.terminate();
      await new Promise(resolve => sockets.close(resolve));
      await new Promise(resolve => server.close(resolve));
    }
  };
}

async function cdp(url) {
  const socket = new WebSocket(url);
  await once(socket, 'open');
  const pending = new Map(), errors = [];
  let sequence = 0;
  socket.addEventListener('message', event => {
    const message = JSON.parse(event.data);
    if (message.id) {
      const task = pending.get(message.id);
      if (!task) return;
      pending.delete(message.id); clearTimeout(task.timer);
      if (message.error) task.reject(new Error('account CDP error')); else task.resolve(message.result);
    } else if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description || message.params.exceptionDetails.text);
  });
  socket.addEventListener('close', () => { for (const task of pending.values()) { clearTimeout(task.timer); task.reject(new Error('account window closed')); } pending.clear(); });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    if (socket.readyState !== WebSocket.OPEN) { reject(new Error('account CDP is not open')); return; }
    const id = ++sequence;
    const timer = setTimeout(() => { pending.delete(id); reject(new Error('account CDP timeout')); }, 15000);
    pending.set(id, { resolve, reject, timer }); socket.send(JSON.stringify({ id, method, params }));
  });
  await call('Runtime.enable');
  const evaluate = async expression => {
    const value = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (value.exceptionDetails) throw new Error(value.exceptionDetails.exception?.description || value.exceptionDetails.text);
    return value.result.value;
  };
  const input = async (index, value) => {
    await evaluate(`(()=>{const input=[...document.querySelectorAll('.glass-modal input:not([type=file])')][${index}];Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,${JSON.stringify(value)});input.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await delay(50);
  };
  const button = value => evaluate(`[...document.querySelectorAll('button')].find(button=>button.innerText===${JSON.stringify(value)}).click()`);
  const modalButton = (value, contains) => evaluate(`(()=>{const modal=[...document.querySelectorAll('.glass-modal')].find(modal=>modal.querySelector(${JSON.stringify(contains)}));[...modal.querySelectorAll('button')].find(button=>button.innerText===${JSON.stringify(value)}).click();})()`);
  const slider = async (label, value) => {
    const selector = 'input[type=range][aria-label=' + JSON.stringify(label) + ']';
    await evaluate(`(()=>{const input=document.querySelector(${JSON.stringify(selector)});Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(input,${value});input.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await delay(50);
    await evaluate(`document.querySelector(${JSON.stringify(selector)}).dispatchEvent(new MouseEvent('mouseup',{bubbles:true}))`);
  };
  const title = value => evaluate(`document.querySelector(${JSON.stringify('button[title=' + JSON.stringify(value) + ']')}).click()`);
  const closeWindow = async () => {
    try { await title(strings.titlebar.close); }
    catch (error) { if (error.message !== 'account window closed') throw error; }
  };
  const textarea = async value => {
    await evaluate(`(()=>{const input=document.querySelector('.glass-modal textarea');Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(input,${JSON.stringify(value)});input.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await delay(50);
  };
  const context = async (name, channel = true) => {
    const canceled = await evaluate(`(()=>{const element=[...document.querySelectorAll(${JSON.stringify(channel ? '[role="button"]' : '.px-3.py-2.cursor-pointer')})].find(element=>${channel ? 'element.innerText' : 'element.querySelector("span")?.innerText'}===${JSON.stringify(name)});const box=element.getBoundingClientRect();return !element.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true,button:2,clientX:box.x+20,clientY:box.y+20}));})()`);
    assert.equal(canceled, true);
    await until(() => evaluate('!!document.querySelector("[data-ctx-row]")'), 'original context menu');
  };
  return { call, evaluate, input, button, modalButton, slider, textarea, title, context, errors, closeWindow, close: () => socket.close() };
}

async function profileCase(fixture, client, report, closeHeld) {
  await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
  await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'profile Bootstrap');
  if (closeHeld) fixture.hold('UpdateProfile');
  if (!closeHeld) {
    await client.title(strings.common.channelMembers);
    await until(() => client.evaluate('!![...document.querySelectorAll(".glass-modal span")].find(span=>span.innerText==="Fixture Member")'), 'original native member listing');
    await client.evaluate('(()=>{const row=[...document.querySelectorAll(".glass-modal .glass-row.cursor-pointer")].find(row=>row.innerText.includes("Fixture Member"));const box=row.getBoundingClientRect();row.dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:box.x+20,clientY:box.y+20}));})()');
    await until(() => client.evaluate('!!document.querySelector("[data-ctx-row]")'), 'original member context menu');
    await client.button(strings.contextMenu.kick); await client.button(strings.modals.kick.submit);
    await until(() => client.evaluate('document.querySelectorAll(".glass-modal").length===1 && !document.body.innerText.includes("Fixture Member")'), 'confirmed native kick and member refresh');
    await client.evaluate('document.querySelector(".glass-modal button.group").click()');
    await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'member modal exit');
  }
  await client.evaluate('document.querySelector(".glass-slab > div.cursor-pointer").click()');
  await until(() => client.evaluate('document.querySelectorAll(".glass-modal").length===1 && document.querySelector(".glass-modal h2")?.innerText==="Fixture Profile"'), 'original self profile');
  await client.title(strings.profile.editTitle);
  await until(() => client.evaluate('!!document.querySelector(".glass-modal textarea")'), 'original profile editing');
  await client.input(0, 'Saved Fixture'); await client.textarea('native profile about'); await client.button(strings.common.save);
  if (closeHeld) {
    await until(() => fixture.isHeld(), 'held original UpdateProfile');
    report.profileMutationHeld = true;
    return;
  }
  await until(() => fixture.profile().displayName === 'Saved Fixture', 'native profile server completion');
  await until(() => client.evaluate('document.querySelector(".glass-modal h2")?.innerText==="Saved Fixture"'), 'native profile snapshot original UI');
  await client.evaluate('document.querySelector(".glass-modal button.absolute.top-4.right-4").click()');
  await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'self-profile dismissal');
  await client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
  await until(() => client.evaluate('!!document.querySelector(".glass-modal h2")'), 'profile settings');
  await client.button(strings.settings.tabs.privacy);
  fixture.rejectNext('SetShowLastOnline');
  const beforeRejectedPrivacy = fixture.methods.length;
  await client.evaluate(`(()=>{const span=[...document.querySelectorAll('.glass-modal span')].find(span=>span.innerText===${JSON.stringify(strings.settings.privacy.showLastOnline)});span.closest('.glass-row').querySelector('button').click();})()`);
  await until(() => fixture.methods.slice(beforeRejectedPrivacy).includes('GetChannelInvites'), 'failed privacy authoritative roster refresh');
  await until(() => client.evaluate(`(()=>{const span=[...document.querySelectorAll('.glass-modal span')].find(span=>span.innerText===${JSON.stringify(strings.settings.privacy.showLastOnline)});return span.closest('.glass-row').querySelector('button')?.getAttribute('aria-checked')==='true';})()`), 'failed privacy original switch restored');
  assert.equal(fixture.profile().showLastOnline, undefined);
  await client.evaluate(`(()=>{const span=[...document.querySelectorAll('.glass-modal span')].find(span=>span.innerText===${JSON.stringify(strings.settings.privacy.showLastOnline)});span.closest('.glass-row').querySelector('button').click();})()`);
  await until(() => fixture.profile().showLastOnline === false, 'native privacy flag completion');
  await client.button('аккаунт'); await client.button(strings.settings.privacy.changePasswordTitle);
  await until(() => client.evaluate('!!document.querySelector(".glass-modal input[type=password]")'), 'original password-change modal');
  await client.input(0, 'changed-fixture'); await client.modalButton(strings.settings.privacy.changePassword, 'input[type=password]');
  await until(() => client.evaluate('[...document.querySelectorAll(".glass-modal button")].some(button=>button.innerText===' + JSON.stringify(strings.settings.privacy.confirmButton) + ')'), 'original password-change confirmation');
  await client.button(strings.settings.privacy.confirmButton);
  await until(() => fixture.passwordChanged(), 'native password-change completion');
  await until(() => client.evaluate('!document.querySelector(".glass-modal input[type=password]")'), 'password modal completed');
  await client.button(strings.settings.privacy.logout);
  await until(() => client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'profile logout');
  await until(() => fixture.active() === 0, 'profile runtime cleanup');
  await client.input(0, 'fixture'); await client.input(1, 'changed-fixture'); await client.button(strings.auth.continue);
  await until(() => client.evaluate('document.body.innerText.includes("Saved Fixture") && !document.querySelector(".glass-modal input[type=password]")'), 'changed password and saved profile replacement login');
  await client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
  await until(() => client.evaluate('!!document.querySelector(".glass-modal h2")'), 'delete-account settings');
  await client.button('аккаунт'); await client.button(strings.settings.privacy.deleteAccount);
  await until(() => client.evaluate('!!document.querySelector(".glass-modal input[type=text]")'), 'original delete confirmation');
  await client.input(0, strings.settings.privacy.deleteAccountConfirmWord); await client.button(strings.settings.privacy.deleteAccountConfirmBtn);
  await until(() => fixture.deleted() && fixture.active() === 0, 'native deletion and awaited original application cleanup');
  await until(() => client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'original login after deletion');
  report.profile = { nativeMembers: true, nativeKick: true, nativeProfileSave: true, privacyFlag: true, rejectedPrivacyRestored: true, passwordChanged: true, replacementLogin: true, deleted: true, awaitedCleanup: true, syntheticAccountsOnly: true };
}

async function rosterCase(fixture, client, report, closeHeld) {
  await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
  await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'roster Bootstrap');
  if (closeHeld) fixture.hold('CreateChannel');
  await client.title(strings.modals.createChannel.title);
  await until(() => client.evaluate('!!document.querySelector(".glass-modal input")'), 'original create-channel modal');
  await client.input(0, 'Native Channel'); await client.button(strings.modals.createChannel.submit);
  if (closeHeld) {
    await until(() => fixture.isHeld(), 'held original Rust CreateChannel');
    assert.equal(await client.evaluate('document.body.innerText.includes("Native Channel")'), false);
    report.rosterMutationHeld = true;
    return;
  }
  await until(() => client.evaluate('document.body.innerText.includes("Native Channel")'), 'confirmed native create');
  await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'original create-modal exit animation');
  await client.context('Native Channel'); await client.button(strings.contextMenu.rename);
  await until(() => client.evaluate('document.querySelectorAll(".glass-modal").length===1 && document.querySelector(".glass-modal h2")?.innerText===' + JSON.stringify(strings.modals.renameChannel.title) + ' && document.querySelector(".glass-modal input")?.value==="Native Channel"'), 'original rename-channel modal');
  await client.input(0, 'Renamed Channel'); await client.button(strings.modals.renameChannel.submit);
  await until(() => client.evaluate('document.body.innerText.includes("Renamed Channel")'), 'confirmed native rename');
  await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'original rename-modal exit animation');
  await client.context('Renamed Channel'); await client.button(strings.contextMenu.leaveChannel);
  await until(() => client.evaluate('!document.body.innerText.includes("Renamed Channel")'), 'confirmed native quit-access');
  await client.button(strings.main.tabs.friends);
  await client.title(strings.modals.addFriend.title);
  await until(() => client.evaluate('!!document.querySelector(".glass-modal input")'), 'original lookup modal');
  await client.input(0, 'missing'); await client.button(strings.modals.addFriend.submit);
  await until(() => client.evaluate('document.body.innerText.includes(' + JSON.stringify(strings.modals.addFriend.errorNotFound) + ')'), 'nullable native lookup');
  await client.input(0, 'lookup_peer'); await client.button(strings.modals.addFriend.submit);
  await until(() => client.evaluate('document.querySelectorAll(".glass-modal").length===1 && document.querySelector(".glass-modal h2")?.innerText==="Lookup Peer"'), 'typed native lookup original profile');
  await client.evaluate(`document.querySelector(${JSON.stringify('.glass-modal button[title=' + JSON.stringify(strings.modals.addFriend.title) + ']')}).click()`);
  await until(() => client.evaluate('!!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.modals.addFriend.sent) + ']') + ')'), 'confirmed native outgoing friend request');
  await client.evaluate('document.querySelector(".glass-modal button.absolute.top-4.right-4").click()');
  await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'original profile dismissal');
  const peer = { id: 'incoming-peer', username: 'incoming_peer', displayName: 'Incoming Peer', avatarColor: '#123abc', isOnline: false, privateNative: 'fixture-private' };
  await fixture.emit('FriendRequestReceived', [peer]);
  await client.evaluate('document.querySelector("button.w-14.h-14").click()');
  await until(() => client.evaluate('document.body.innerText.includes("Incoming Peer")'), 'incoming original request panel');
  await client.button(strings.main.notifications.accept);
  await until(() => client.evaluate('!![...document.querySelectorAll(".px-3.py-2.cursor-pointer span")].find(span=>span.innerText==="Incoming Peer") && !document.body.innerText.includes(' + JSON.stringify(strings.main.notifications.title) + ')'), 'confirmed native friend acceptance');
  await client.context('Incoming Peer', false); await client.button(strings.contextMenu.remove);
  await until(() => client.evaluate('!document.body.innerText.includes("Incoming Peer")'), 'confirmed native friend removal');
  await fixture.emit('FriendRequestReceived', [{ ...peer, id: 'declined-peer', displayName: 'Declined Peer' }]);
  await client.evaluate('document.querySelector("button.w-14.h-14").click()');
  await until(() => client.evaluate('document.body.innerText.includes("Declined Peer")'), 'incoming decline panel');
  await client.button(strings.main.notifications.decline);
  await until(() => client.evaluate('!document.body.innerText.includes("Declined Peer")'), 'confirmed native friend decline');
  await fixture.emit('ReceiveChannelInvite', [{ senderId: 'invite-peer', senderName: 'Invite Peer', channelId: 'invited-channel', channelName: 'Invited Channel', privateNative: 'fixture-private' }]);
  await client.evaluate('document.querySelector("button.w-14.h-14").click()');
  await until(() => client.evaluate('document.body.innerText.includes("Invited Channel")'), 'incoming original channel invite panel');
  await client.button(strings.main.notifications.decline);
  await until(() => client.evaluate('!document.body.innerText.includes("Invited Channel")'), 'confirmed native invite decline');
  const friend = { ...peer, id: 'fixture-fixture_friend', username: 'fixture_friend', displayName: 'Updated Friend' };
  await fixture.emit('UserUpdated', [friend]);
  await until(() => client.evaluate('document.body.innerText.includes("Updated Friend")'), 'server profile event');
  const online = expected => client.evaluate(`(()=>{const span=[...document.querySelectorAll('.px-3.py-2.cursor-pointer span')].find(span=>span.innerText==='Updated Friend');return span?.closest('.px-3.py-2')?.querySelector(${JSON.stringify(expected ? '.bg-success' : '.bg-gray-500')})!=null;})()`);
  await fixture.emit('UserJoined', [friend]); await until(() => online(true), 'server online event');
  await fixture.emit('UserLeft', [friend.id, '2026-11-14T10:00:00Z']); await until(() => online(false), 'server offline event');
  await client.button(strings.main.tabs.channels);
  const member = { ...peer, id: 'map-peer', username: 'map_peer', displayName: 'Map Peer' };
  await fixture.emit('SyncFullChannelState', [{ 'fixture-channel': [member] }]);
  await until(() => client.evaluate('!!document.querySelector(\'div[title="Map Peer"]\')'), 'server full-channel-state original avatars');
  await fixture.emit('UserLeftChannel', [member.id, 'fixture-channel']);
  await until(() => client.evaluate('!document.querySelector(\'div[title="Map Peer"]\')'), 'server member-left original avatars');
  await fixture.emit('UserJoinedChannel', [member, 'fixture-channel']);
  await until(() => client.evaluate('!!document.querySelector(\'div[title="Map Peer"]\')'), 'server member-joined original avatars');
  const snapshot = await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"roster",action:{kind:"refresh"}}})');
  assert.equal(snapshot.result.kind, 'roster');
  assert.equal(snapshot.result.data.channelUsers['fixture-channel'][0].currentChannelId, 'fixture-channel');
  assert.equal(JSON.stringify(snapshot).includes('fixture-private'), false);
  await fixture.emit('ChannelDeleted', ['fixture-channel']);
  await until(() => client.evaluate('!document.body.innerText.includes("Fixture Channel") && !document.querySelector(\'div[title="Map Peer"]\')'), 'server channel-deleted card and avatar cleanup');
  report.roster = { create: true, rename: true, quitAccess: true, nullableLookup: true, sendRequest: true, acceptRequest: true, declineRequest: true, removeFriend: true, declineInvite: true, serverEvents: ['UserUpdated', 'UserJoined', 'UserLeft', 'SyncFullChannelState', 'UserLeftChannel', 'UserJoinedChannel', 'ChannelDeleted'], nativeExtrasExcluded: true, voice: false, chat: false };
}

async function audioDspCase(fixture, client, report, state) {
  const settings = () => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value.result.settings,error=>error.code==="busy" ? null : Promise.reject(error))');
  const selector = 'input[type=range][aria-label=' + JSON.stringify(strings.settings.audio.inputVolume) + ']';
  await client.evaluate('(()=>{const input=document.querySelector(' + JSON.stringify(selector) + ');Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value").set.call(input,125);input.dispatchEvent(new Event("input",{bubbles:true}))})()');
  await until(async () => (await settings())?.inputVolume === 125, 'native realtime input gain before drag commit');
  await client.evaluate('document.querySelector(' + JSON.stringify(selector) + ').dispatchEvent(new MouseEvent("mouseup",{bubbles:true}))');
  await until(() => fixture.savedInput() === 125, 'original native asynchronous preference persistence');
  const toggle = async (label, enabled) => {
    await client.evaluate('(()=>{const label=[...document.querySelectorAll(".glass-modal section span,.glass-modal section div")].find(node=>node.childElementCount===0 && node.innerText===' + JSON.stringify(label) + ');const button=label.closest("section").querySelector("button[role=switch]");if(button.getAttribute("aria-checked")!==' + JSON.stringify(String(enabled)) + ')button.click()})()');
  };
  const clips = [];
  report.audio = { nativeRealtimeVolume: true, nativePersistence: true, clips, recordings: false, networkMediaPeers: 0 };
  for (const mode of [
    { name: 'rnnoise-manual', model: 'rnnoise', threshold: 'manual', analyzer: false, echo: false },
    { name: 'deepfilter-smart', model: 'deepfilter', threshold: 'auto', analyzer: false, echo: false },
    { name: 'rnnoise-silero-aec', model: 'rnnoise', threshold: 'auto', analyzer: true, echo: true }
  ]) {
    if (mode.threshold === 'auto') await client.button(strings.settings.audio.smartMode);
    await client.button(mode.model === 'deepfilter' ? strings.settings.audio.model1 : strings.settings.audio.model2);
    if (mode.threshold === 'manual') await client.button(strings.settings.audio.manualMode);
    if (mode.threshold === 'auto') await toggle(strings.settings.audio.speechAnalyzer, mode.analyzer);
    await toggle(strings.settings.audio.echoCancellation, mode.echo);
    await until(async () => {
      const current = await settings();
      return current && current.smartNoiseModel === mode.model && current.micThresholdMode === mode.threshold && current.speechAnalyzer === mode.analyzer && current.echoCancellation === mode.echo;
    }, 'original UI edits reach the existing native processor');
    if (mode.model === 'deepfilter') await client.slider(strings.settings.audio.suppressionStrength, 20);
    if (mode.threshold === 'manual') await client.slider(strings.settings.audio.thresholdLabel, -35);
    await delay(500);
    await client.evaluate('(()=>{const button=[...document.querySelectorAll("button")].find(button=>button.innerText===' + JSON.stringify(strings.settings.audio.micTestRetake) + ' || button.innerText===' + JSON.stringify(strings.settings.audio.micTestListen) + ');button.click()})()');
    await until(async () => {
      const snapshot = await state();
      if (snapshot.issue === 'failed') throw new Error('Native DSP recording failed: ' + mode.name);
      return snapshot.stage === 'recording' && snapshot.capturedSamples > 0;
    }, 'native DSP actual recording ' + mode.name, 45000);
    const clip = await until(async () => {
      const snapshot = await state();
      if (snapshot.issue === 'failed') throw new Error('Native DSP clip failed: ' + mode.name);
      return snapshot.stage === 'ready' ? snapshot : false;
    }, 'native DSP five-second clip ' + mode.name, 45000);
    assert.equal(clip.storedSamples, 240000);
    assert.equal(clip.durationSeconds, 5);
    assert.ok(Number.isFinite(clip.peakDb));
    clips.push({ mode: mode.name, storedSamples: clip.storedSamples, durationSeconds: clip.durationSeconds, peakDb: clip.peakDb, silent: clip.issue === 'silent' });
    await until(() => client.evaluate('!!document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPause) + ']') + ')'), 'native DSP autoplay original button');
    await client.evaluate('document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPause) + ']') + ').click()');
    await until(async () => !(await state()).playing, 'native DSP pause');
  }
  await toggle(strings.settings.audio.ultraLowLatency, true);
  await until(async () => {
    const current = await settings();
    return current && current.ultraLowLatency && !current.noiseSuppression && !current.echoCancellation && !current.speechAnalyzer;
  }, 'original ultra-low-latency mode disables native heavy filters');
  await until(async () => { const snapshot = await state(); return !snapshot.visible && !snapshot.playing && snapshot.storedSamples === 0; }, 'disabled original mic-test removes native clip/demand');
  await toggle(strings.settings.audio.ultraLowLatency, false);
  await until(async () => {
    const current = await settings();
    return current && !current.ultraLowLatency && current.noiseSuppression && current.echoCancellation && current.speechAnalyzer;
  }, 'original pre-ultra filter preferences restored natively');
  assert.equal(await client.evaluate('window.__hybridBrowserAudioCalls'), 0);
  report.audio = { nativeRealtimeVolume: true, nativePersistence: true, clips, ultraDisablesHeavyFilters: true, ultraClearsTestDemand: true, originalFilterRestore: true, browserAudioCalls: 0, recordings: false, networkMediaPeers: 0, acousticQualityAccepted: false };
}

async function audioDeviceCase(client, report, state, devices) {
  const settings = () => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value.result.settings,error=>error.code==="busy" ? null : Promise.reject(error))');
  const select = async (label, index) => {
    const parent = '(()=>[...document.querySelectorAll(".glass-modal label")].find(node=>node.innerText===' + JSON.stringify(label) + ').parentElement)()';
    await client.evaluate(parent + '.querySelector("button[aria-haspopup=listbox]").click()');
    await until(() => client.evaluate(parent + '.querySelector("button[aria-haspopup=listbox]").getAttribute("aria-expanded")==="true"'), 'original device selector opened');
    await client.evaluate(parent + '.querySelectorAll("button[role=option]")[' + index + '].click()');
    await until(() => client.evaluate(parent + '.querySelector("button[aria-haspopup=listbox]").getAttribute("aria-expanded")==="false"'), 'original device selector closed');
  };
  const clips = [];
  report.audio = { nativeEndpointPreferences: true, clips, physicalHotplug: false, recordings: false, networkMediaPeers: 0 };
  for (const nativeEndpoints of [true, false]) {
    const selectedInput = nativeEndpoints ? devices.inputs[0].deviceId : 'default';
    const selectedOutput = nativeEndpoints ? devices.outputs[0].deviceId : 'default';
    await select(strings.settings.audio.inputDevice, nativeEndpoints ? 1 : 0);
    await select(strings.settings.audio.outputDevice, nativeEndpoints ? 1 : 0);
    await until(async () => {
      const current = await settings();
      return current && current.selectedInput === selectedInput && current.selectedOutput === selectedOutput;
    }, 'original device selection reached native preferences');
    await until(async () => (await state()).prepared, 'native device preparation after selection', 45000);
    await client.evaluate('(()=>{const button=[...document.querySelectorAll("button")].find(button=>button.innerText===' + JSON.stringify(strings.settings.audio.micTestRetake) + ' || button.innerText===' + JSON.stringify(strings.settings.audio.micTestListen) + ');button.click()})()');
    await until(async () => {
      const snapshot = await state();
      if (snapshot.issue === 'failed') throw new Error('Native selected-device recording failed');
      return snapshot.stage === 'recording' && snapshot.capturedSamples > 0;
    }, 'native selected-device actual recording', 45000);
    const clip = await until(async () => {
      const snapshot = await state();
      if (snapshot.issue === 'failed') throw new Error('Native selected-device clip failed');
      return snapshot.stage === 'ready' ? snapshot : false;
    }, 'native selected-device five-second clip', 45000);
    assert.equal(clip.storedSamples, 240000);
    assert.equal(clip.durationSeconds, 5);
    assert.ok(Number.isFinite(clip.peakDb) && Number.isFinite(clip.meterDb));
    await until(() => client.evaluate('!!document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPause) + ']') + ')'), 'selected-device native autoplay shown');
    await client.evaluate('document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPause) + ']') + ').click()');
    await until(async () => !(await state()).playing, 'selected-device native pause');
    clips.push({ selection: nativeEndpoints ? 'enumerated-native-endpoints' : 'default-restored', storedSamples: clip.storedSamples, durationSeconds: clip.durationSeconds, peakDb: clip.peakDb });
  }
  assert.equal(await client.evaluate('window.__hybridBrowserAudioCalls'), 0);
  Object.assign(report.audio, { originalSelectors: true, defaultRestored: true, browserAudioCalls: 0, acousticQualityAccepted: false });
}

async function audioCase(fixture, client, report, scenario) {
  const info = await client.evaluate('window.__TAURI__.core.invoke("probe_info")');
  assert.equal(info.audioFixture, true);
  assert.equal(info.neuralDsp, true);
  assert.equal(await client.evaluate('window.__TAURI__.core.invoke("audio_action",{generation:1,request:{kind:"prepare"}}).then(()=>false,()=>true)'), true);
  await client.evaluate('(()=>{window.__hybridBrowserAudioCalls=0;const denied=()=>{window.__hybridBrowserAudioCalls++;throw new Error("browser audio forbidden in native fixture")};navigator.mediaDevices.getUserMedia=denied;window.AudioContext=denied;window.webkitAudioContext=denied})()');
  await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
  await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'audio owned Bootstrap');
  const signed = await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}})');
  const generation = signed.generation;
  const native = request => client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation, request }) + ')');
  const state = async () => (await native({ kind: 'snapshot' })).result.snapshot;
  const devices = (await native({ kind: 'devices' })).result.devices;
  assert.ok(devices.inputs.length > 0 && devices.outputs.length > 0);
  assert.ok(devices.inputs.every(device => Object.keys(device).sort().join(',') === 'deviceId,label'));
  assert.equal(await client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation: generation + 1, request: { kind: 'record' } }) + ').then(()=>false,()=>true)'), true);
  await client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
  await until(() => client.evaluate('!!document.querySelector(".glass-modal h2")'), 'audio original settings');
  await client.button(strings.settings.tabs.audio);
  await until(() => client.evaluate('[...document.querySelectorAll("button")].some(button=>button.innerText===' + JSON.stringify(strings.settings.audio.micTestListen) + ' && button.tabIndex===0)'), 'original visible mic-test');
  await until(async () => (await state()).prepared, 'original shared audio preparation', 45000);
  if (scenario === 'audio-dsp-settings') { await audioDspCase(fixture, client, report, state); return; }
  if (scenario === 'audio-device-settings') { await audioDeviceCase(client, report, state, devices); return; }
  await client.button(strings.settings.audio.micTestListen);
  const recording = await until(async () => {
    const snapshot = await state();
    if (snapshot.issue === 'failed') throw new Error('Native UI recording failed');
    return snapshot.stage === 'recording' && snapshot.capturedSamples > 0 ? snapshot : false;
  }, 'actual native recording stage', 45000);
  assert.equal(await client.evaluate('document.body.innerText.includes(' + JSON.stringify(strings.settings.audio.micTestTalk) + ')'), true);
  report.audio = { nativeDevices: true, recordingStageObserved: true, captureSamplesObserved: recording.capturedSamples, recordings: false, networkMediaPeers: 0, neuralModel: 'rnnoise', speechAnalyzer: false };
  if (scenario === 'audio-close-recording') { report.audio.closeDuringCapture = true; return; }
  if (scenario === 'audio-logout-recording') {
    await client.button(strings.settings.tabs.account); await client.button(strings.settings.privacy.logout);
    await until(() => client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'audio logout original login');
    await until(() => fixture.active() === 0, 'audio logout awaited hub cleanup');
    assert.equal(await client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation, request: { kind: 'snapshot' } }) + ').then(()=>false,()=>true)'), true);
    await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
    await until(() => client.evaluate('!document.querySelector(".glass-modal input[type=password]") && document.body.innerText.includes("Fixture Profile")'), 'audio replacement original UI');
    const next = await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}})');
    assert.ok(next.generation > generation);
    const cleared = await client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation: next.generation, request: { kind: 'snapshot' } }) + ')');
    assert.equal(cleared.result.snapshot.storedSamples, 0);
    assert.equal(cleared.result.snapshot.capturedSamples, 0);
    assert.equal(cleared.result.snapshot.playing, false);
    report.audio.logoutDuringCapture = true;
    report.audio.replacementClipEmpty = true;
    return;
  }
  const clip = await until(async () => {
    const snapshot = await state();
    if (snapshot.issue === 'failed') throw new Error('Native UI clip failed');
    return snapshot.stage === 'ready' ? snapshot : false;
  }, 'actual five-second Rust RAM clip', 45000);
  assert.equal(clip.storedSamples, 240000);
  assert.equal(clip.durationSeconds, 5);
  assert.equal(clip.playing, true);
  await until(() => client.evaluate('!!document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPause) + ']') + ')'), 'native autoplay shown by original UI');
  await client.evaluate('document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPause) + ']') + ').click()');
  const paused = await until(async () => { const snapshot = await state(); return !snapshot.playing ? snapshot : false; }, 'native pause from original UI');
  await delay(150);
  assert.equal((await state()).positionSeconds, paused.positionSeconds);
  const selector = '[role=slider][aria-label=' + JSON.stringify(strings.settings.audio.micTestSeek) + ']';
  await client.evaluate('document.querySelector(' + JSON.stringify(selector) + ').dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowRight",bubbles:true}))');
  const sought = await until(async () => { const snapshot = await state(); return snapshot.positionSeconds > paused.positionSeconds ? snapshot : false; }, 'original keyboard seek applied natively');
  assert.ok(Math.abs(sought.positionSeconds - paused.positionSeconds - 0.5) < 0.051);
  await client.evaluate('document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPlay) + ']') + ').click()');
  await until(async () => (await state()).playing, 'native replay from original UI');
  await client.evaluate('window.__TAURI__.core.invoke("window_action",{action:"minimize"})');
  await until(async () => !(await state()).visible && !(await state()).playing, 'minimized native playback demand revoked');
  await client.evaluate('window.__TAURI__.core.invoke("window_action",{action:"toggle-maximize"})');
  await until(async () => (await state()).visible, 'native audio view resumed');
  await until(() => client.evaluate('!!document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPlay) + ']') + ')'), 'authoritative pause shown after restore');
  await client.evaluate('document.querySelector(' + JSON.stringify('button[aria-label=' + JSON.stringify(strings.settings.audio.micTestPlay) + ']') + ').click()');
  await until(async () => { const snapshot = await state(); return !snapshot.playing && snapshot.positionSeconds === 5; }, 'native playback EOF', 15000);
  await until(() => client.evaluate('document.querySelector(' + JSON.stringify(selector) + ')?.getAttribute("aria-valuenow")==="5"'), 'original UI native EOF position');
  assert.equal(await client.evaluate('window.__hybridBrowserAudioCalls'), 0);
  assert.ok(!Object.keys(clip).some(key => /pcm|buffer|recordingData/i.test(key)));
  Object.assign(report.audio, { storedSamples: clip.storedSamples, durationSeconds: clip.durationSeconds, peakDb: clip.peakDb, nativeAutoPlay: true, pauseStable: true, keyboardSeek: true, minimizeResume: true, nativeEof: true, browserAudioCalls: 0, pcmInRustOnly: true });
}

async function voicePairCase(fixture, first, report, firstGeneration) {
  const fixtureId = randomBytes(16).toString('hex');
  const profilePrefix = 'zabor-hybrid-account-' + fixtureId + '-';
  const debuggingPort = await port();
  const env = { ...process.env, ZABOR_HYBRID_TEST_SERVER_URL: fixture.endpoint, ZABOR_HYBRID_FIXTURE_ID: fixtureId,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + debuggingPort + ' --remote-debugging-address=127.0.0.1' };
  delete env.ZABOR_CLIENT_SECRET; delete env.ZABOR_CLIENT_CHANNEL;
  const child = spawn('cmd.exe', ['/d', '/c', executable, '--ui-prototype', '--screen=login', '--account-fixture', '--audio-fixture'], { cwd: root, env, stdio: ['ignore', 'ignore', 'pipe'] });
  const exited = once(child, 'exit');
  let second, failed = false, output = '';
  child.stderr.on('data', bytes => { output = (output + bytes).slice(-2000); });
  try {
    const target = await until(async () => {
      if (child.exitCode !== null) throw new Error('Second owned voice client startup failed');
      try { const response = await fetch('http://127.0.0.1:' + debuggingPort + '/json/list', { signal: AbortSignal.timeout(1000) }); return (await response.json()).find(target => target.url.startsWith('http://tauri.localhost/')); } catch { return false; }
    }, 'second owned WebView2 voice target');
    second = await cdp(target.webSocketDebuggerUrl);
    await until(() => second.evaluate('document.querySelectorAll(".glass-modal input").length>=2'), 'second original login');
    await second.evaluate('(()=>{window.__hybridBrowserMediaCalls=0;const denied=()=>{window.__hybridBrowserMediaCalls++;throw new Error("browser media forbidden in owned native pair")};navigator.mediaDevices.getUserMedia=denied;window.AudioContext=denied;window.webkitAudioContext=denied;window.RTCPeerConnection=denied})()');
    await second.input(0, 'fixture_peer'); await second.input(1, 'fixture-only'); await second.button(strings.auth.continue);
    await until(() => second.evaluate('!document.querySelector(".glass-modal input[type=password]") && document.body.innerText.includes("Fixture Channel")'), 'second native authenticated bootstrap');
    const settings = await until(() => second.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value,()=>false)'), 'second native account generation');
    const clients = [{ client: first, generation: firstGeneration, peer: 'fixture-fixture_peer' }, { client: second, generation: settings.generation, peer: 'fixture-owner' }];
    const state = entry => entry.client.evaluate('window.__TAURI__.core.invoke("account_action",' + JSON.stringify({ request: { kind: 'voice-state', generation: entry.generation } }) + ').then(value=>value.result.state,()=>null)');
    const media = async entry => {
      const value = await entry.client.evaluate('window.__TAURI__.core.invoke("account_action",' + JSON.stringify({ request: { kind: 'voice-evidence', generation: entry.generation, id: entry.peer } }) + ').then(value=>({ok:true,evidence:value.result.evidence}),error=>({ok:false,code:error.code}))');
      if (value.ok) return value.evidence;
      if (value.code === 'busy') return null;
      const code = ['network', 'cancelled', 'timeout', 'stale-session', 'application-unavailable', 'queue-full', 'events-overflow', 'events-unavailable', 'not-authenticated', 'closed', 'session-closed'].includes(value.code) ? value.code : 'unexpected-code';
      const cycle = report.voice.pair.cycles.at(-1);
      if (cycle?.media) {
        cycle.media.nativeReadFailures ??= [];
        if (cycle.media.nativeReadFailures.length < 8) cycle.media.nativeReadFailures.push({ peer: entry.peer, code });
      }
      throw new Error('native audio evidence failed for ' + entry.peer + ': ' + code);
    };
    const retiredMedia = async entry => {
      const result = await entry.client.evaluate('window.__TAURI__.core.invoke("account_action",' + JSON.stringify({ request: { kind: 'voice-evidence', generation: entry.generation, id: entry.peer } }) + ').then(()=>"accepted",error=>error.code)');
      if (result === 'busy') return false;
      assert.equal(result, 'network', 'retired original peer cannot supply media evidence');
      return true;
    };
    for (const entry of clients) {
      const edits = [{ key: 'outputVolume', value: 0 }];
      if (!mediaAdmission) edits.push({ key: 'inputVolume', value: 0 });
      const applied = await entry.client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation: entry.generation, request: { kind: 'patch', edits } }) + ')');
      assert.deepEqual(applied.result, { kind: 'applied' });
      const read = 'window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value,error=>error.code==="busy" ? null : Promise.reject(error))';
      const current = await until(() => entry.client.evaluate(read), 'effective native voice gains');
      assert.equal(current.generation, entry.generation);
      for (const { key, value } of edits) assert.equal(current.result.settings[key], value);
    }
    report.voice.pair = { nativeApplications: 2, syntheticAccountsOnly: true, playbackGainZero: true, inputGainZero: !mediaAdmission, recordings: false, bidirectionalAudioAccepted: false, cycles: [] };
    const verifyRosterStatus = async () => {
      const track = (name, retain = false) => `(()=>{
        const cards=[...document.querySelectorAll('.animate-avatar-in')].filter(node=>[...node.querySelectorAll('span.truncate')].some(label=>label.textContent===${JSON.stringify(name)}));
        const avatars=[...document.querySelectorAll('.animate-avatar-in[title]')].filter(node=>node.title===${JSON.stringify(name)});
        if(cards.length!==1||avatars.length!==1)return null;
        const [card]=cards,[avatar]=avatars;
        if(${retain}) {
          const check={card,avatar,removed:false};
          const observer=new MutationObserver(records=>{
            check.removed ||= records.some(record=>[...record.removedNodes].some(node=>node.contains(card)||node.contains(avatar)));
          });
          observer.observe(document.body,{childList:true,subtree:true});
          window.__ownedVoiceRoster={...check, get removed(){return check.removed}, stop:()=>observer.disconnect()};
        }
        const owned=window.__ownedVoiceRoster;
        return {sameCard:owned?.card===card,sameAvatar:owned?.avatar===avatar,removed:owned?.removed,icons:card.querySelectorAll('svg.text-danger.shrink-0').length};
      })()`;
      const controls = '(()=>[...document.querySelectorAll("button")].find(b=>b.innerText===' + JSON.stringify(strings.main.voice.endCall) + ')?.parentElement.querySelectorAll("button"))()';
      const flags = (muted, deafened) => {
        const status = fixture.lastUserState('fixture-owner');
        return status?.isMuted === muted && status?.isDeafened === deafened;
      };
      const name = 'Fixture Profile';
      await until(() => second.evaluate(track(name, true)), 'original remote voice card and channel avatar');
      try {
        assert.equal(await first.evaluate(controls + '?.[2]?.title'), strings.stream.startHint);
        await until(() => flags(false, false), 'initial native voice flags');
        assert.deepEqual(await second.evaluate(track(name)), {sameCard: true, sameAvatar: true, removed: false, icons: 0});
        const statuses = [];
        for (const [button, muted, deafened] of [[0, true, false], [1, true, true], [1, true, false], [0, false, false]]) {
          await first.evaluate(controls + `[${button}].click()`);
          await until(() => flags(muted, deafened), 'original mute/deafen action reaches loopback');
          const expected = {sameCard: true, sameAvatar: true, removed: false, icons: Number(muted) + Number(deafened)};
          await until(async () => {
            const actual = await second.evaluate(track(name));
            assert.ok(actual?.sameCard && actual.sameAvatar && !actual.removed, 'mute/deafen must not remove or replace the participant DOM');
            return actual.icons === expected.icons;
          }, 'remote compact mute/deafen updates original DOM icons');
          statuses.push({ muted, deafened });
        }
        report.voice.pair.rosterStatus = { statuses, sameVoiceCard: true, sameChannelAvatar: true, removals: 0 };
      } finally { await second.evaluate('window.__ownedVoiceRoster?.stop()'); }
    };
    const join = entry => entry.client.evaluate('[...document.querySelectorAll("[role=button]")].find(node=>node.innerText.includes("Fixture Channel")).click()');
    await join(clients[0]);
    await until(async () => (await state(clients[0]))?.channelId === 'fixture-channel', 'first original native channel Join', 45000);
    await join(clients[1]);
    for (let cycle = 0; cycle < (mediaAdmission ? 2 : 3); cycle++) {
      const connected = await until(async () => {
        const snapshots = await Promise.all(clients.map(state));
        return snapshots.every((snapshot, index) => snapshot?.peers.some(peer => peer.id === clients[index].peer && peer.connection === 'connected')) ? snapshots : false;
      }, 'two original Rust voice peers connected, cycle ' + cycle, 60000);
      report.voice.pair.cycles.push({ nativePeers: connected.map(snapshot => snapshot.peers), nativeConnection: true, rtpAudioAccepted: false });
      if (cycle === 0 && !mediaAdmission) await verifyRosterStatus();
      if (mediaAdmission) {
        const cycleReport = { nativeAudioEvidence: [], audibleSpeechAccepted: false, recordings: false };
        report.voice.pair.cycles.at(-1).media = cycleReport;
        const initial = await until(async () => {
          const evidence = await Promise.all(clients.map(media));
          cycleReport.nativeAudioEvidence = evidence;
          return evidence.every((value, index) => value?.id === clients[index].peer && value.rtp.packetsSent > 0 && value.rtp.packetsReceived > 0 && value.rtp.bytesSent > 0 && value.rtp.bytesReceived > 0
            && value.rtp.samplesReceived > 0 && value.rtp.jitterBufferEmittedSamples > 0
            && value.playback?.decodedSamples > 0 && value.playback.mixedSamples > 0 && value.sharedOutput?.submittedFrames > 0) ? evidence : false;
        }, 'bidirectional native audio RTP, decoding and mixer consumption, cycle ' + cycle, 60000);
        for (const value of initial) {
          assert.equal(value.rtp.inboundTracks, 1); assert.equal(value.rtp.outboundTracks, 1);
          assert.equal(value.sharedOutput.submittedNonzeroFrames, 0, 'gain zero must reach the native output device');
          assert.deepEqual(Object.keys(value).sort(), ['id', 'playback', 'rtp', 'sharedOutput']);
          for (const group of [value.rtp, value.playback, value.sharedOutput]) for (const counter of Object.values(group)) assert.ok(Number.isSafeInteger(counter) && counter >= 0);
          assert.ok(value.playback.decodedNonzeroSamples <= value.playback.decodedSamples);
          assert.ok(value.sharedOutput.submittedNonzeroFrames <= value.sharedOutput.submittedFrames);
        }
        const advancing = await until(async () => {
          const evidence = await Promise.all(clients.map(media));
          return evidence.every((value, index) => value && value.rtp.packetsSent > initial[index].rtp.packetsSent && value.rtp.packetsReceived > initial[index].rtp.packetsReceived
            && value.rtp.bytesSent > initial[index].rtp.bytesSent && value.rtp.bytesReceived > initial[index].rtp.bytesReceived
            && value.rtp.samplesReceived > initial[index].rtp.samplesReceived && value.rtp.jitterBufferEmittedSamples > initial[index].rtp.jitterBufferEmittedSamples
            && value.playback?.decodedSamples > initial[index].playback.decodedSamples && value.playback.mixedSamples > initial[index].playback.mixedSamples
            && value.sharedOutput.submittedFrames > initial[index].sharedOutput.submittedFrames) ? evidence : false;
        }, 'independent RTP, decode and device counters advance on both native clients', 15000);
        cycleReport.nativeAudioEvidence = advancing;
        cycleReport.audioRtpAdvances = true;
        cycleReport.nativeReceiverSamplesAdvance = true;
        cycleReport.nativeDecodeAdvances = true;
        cycleReport.nativeMixerAdvances = true;
        cycleReport.silentDeviceSubmissions = advancing.every(value => value.sharedOutput.submittedNonzeroFrames === 0);
        assert.equal(cycleReport.silentDeviceSubmissions, true);
        if (cycle === 0) {
          const controls = '(()=>[...document.querySelectorAll("button")].find(button=>button.innerText===' + JSON.stringify(strings.main.voice.endCall) + ').parentElement.querySelectorAll("button"))()';
          assert.equal(await first.evaluate(controls + '.length'), 4);
          assert.equal(await first.evaluate(controls + '[2].title'), strings.stream.startHint);
          await first.evaluate(controls + '[1].click()');
          const flags = () => first.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation: firstGeneration, request: { kind: 'user-state' } }) + ').then(value=>value.result.state)');
          await until(async () => { const state = await flags(); return state.muted && state.deafened; }, 'native original deafen during actual audio RTP');
          const deafened = await until(() => media(clients[0]), 'deafened native media evidence');
          const held = await until(async () => {
            const value = await media(clients[0]);
            return value && value.rtp.packetsReceived > deafened.rtp.packetsReceived && value.playback?.decodedSamples > deafened.playback.decodedSamples ? value : false;
          }, 'native deafen retains advancing RTP and audio decoding', 15000);
          assert.equal(held.playback.mixedSamples, deafened.playback.mixedSamples);
          assert.ok(held.playback.decodedSamples > deafened.playback.decodedSamples);
          assert.equal(held.sharedOutput.submittedNonzeroFrames, 0);
          await first.evaluate(controls + '[1].click()');
          await until(async () => { const state = await flags(); return state.muted && !state.deafened; }, 'undeafen keeps actual native mute');
          await first.evaluate(controls + '[0].click()');
          await until(async () => { const state = await flags(); return !state.muted && !state.deafened; }, 'explicit native unmute after media deafen');
          await until(async () => (await media(clients[0]))?.playback?.mixedSamples > held.playback.mixedSamples, 'native mixer resumes after undeafen');
          cycleReport.originalDeafenStopsMixing = true;
          cycleReport.nativeRtpDecodeSurvivesDeafen = true;
          cycleReport.undeafenKeepsMute = true;
          cycleReport.explicitUnmute = true;
        }
      }
      if (cycle === 0) {
        await first.button(strings.main.voice.endCall);
        await until(async () => {
          const snapshots = await Promise.all(clients.map(state));
          return snapshots[0]?.channelId === null && snapshots[1]?.channelId === 'fixture-channel' && snapshots[1].peers.length === 0;
        }, 'tracked Leave retires original peer but preserves second channel and account');
        if (mediaAdmission) {
          for (const entry of clients) await until(() => retiredMedia(entry), 'retired original peer evidence rejected, not queue-busy');
        }
        await join(clients[0]);
      } else if (cycle === 1 && !mediaAdmission) {
        const beforeDrop = fixture.methods.length;
        await fixture.dropPeer(clients[1].peer);
        await until(() => fixture.methods.slice(beforeDrop).includes('JoinChannel'), 'automatic native channel rejoin after signaling disconnect', 45000);
      }
    }
    assert.equal(await second.evaluate('window.__hybridBrowserMediaCalls'), 0);
    await second.closeWindow();
    second.close();
    const [code] = await Promise.race([exited, delay(15000).then(() => { throw new Error('Second native voice close did not drain'); })]);
    assert.equal(code, 0);
    await until(async () => (await state(clients[0]))?.peers.length === 0, 'closing second client invalidates original peer metadata');
    if (mediaAdmission) await until(() => retiredMedia(clients[0]), 'closed peer evidence rejected by original native resources');
    await first.button(strings.main.voice.endCall);
    await until(async () => (await state(clients[0]))?.channelId === null, 'first native voice resources retired');
    const remaining = await until(() => first.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value,error=>error.code==="busy" ? null : Promise.reject(error.code))'), 'original authenticated owner retained after native media cleanup');
    assert.equal(remaining.generation, firstGeneration);
    assert.equal(await first.evaluate('window.__hybridBrowserMediaCalls'), 0);
    assert.equal(second.errors.length, 0);
    report.voice.pair.secondCleanup = fs.readdirSync(tempRoot).every(name => !name.startsWith(profilePrefix));
    assert.equal(report.voice.pair.secondCleanup, true);
    Object.assign(report.voice, { twoClientPeerConnection: true, peerReplacement: true, peerCloseRetirement: true, browserMediaCalls: 0, ownerPreserved: true });
  } catch (error) {
    failed = true;
    console.error(JSON.stringify({ scenario: 'second-voice-client', failure: error.message, exitCode: child.exitCode, nativeOutput: output.trim() }));
    throw error;
  } finally {
    if (child.exitCode === null) {
      try { await second?.evaluate('window.windowControls.close()'); await Promise.race([exited, delay(5000)]); } catch {}
      if (child.exitCode === null) spawnSync('cmd.exe', ['/d', '/c', 'taskkill', '/pid', String(child.pid), '/t', '/f'], { stdio: 'ignore' });
    }
    second?.close();
    try {
      for (const name of fs.readdirSync(tempRoot).filter(name => name.startsWith(profilePrefix))) fs.rmSync(path.join(tempRoot, name), { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    } catch (error) {
      if (!failed) throw error;
      console.error('Owned failed-smoke second voice profile cleanup remains incomplete');
    }
  }
}

async function voiceCase(fixture, client, report, scenario) {
  const firstMethod = fixture.methods.length;
  const methods = () => fixture.methods.slice(firstMethod);
  const info = await client.evaluate('window.__TAURI__.core.invoke("probe_info")');
  assert.equal(info.audioFixture, true);
  await client.evaluate('(()=>{window.__hybridBrowserMediaCalls=0;const denied=()=>{window.__hybridBrowserMediaCalls++;throw new Error("browser media forbidden in native voice fixture")};navigator.mediaDevices.getUserMedia=denied;window.AudioContext=denied;window.webkitAudioContext=denied;window.RTCPeerConnection=denied})()');
  await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
  await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'voice owned Bootstrap');
  const read = () => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value,error=>error.code==="busy" ? null : Promise.reject(error))');
  const initial = await until(read, 'voice native settings owner');
  const generation = initial.generation;
  const action = request => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:' + JSON.stringify({ ...request, generation }) + '})');
  const endVisible = () => client.evaluate('[...document.querySelectorAll("button")].some(button=>button.innerText===' + JSON.stringify(strings.main.voice.endCall) + ')');
  report.voice = { nativeWorker: true, originalUi: true, microphoneAdmitted: true, connectedMediaAccepted: false, recordings: false };
  if (scenario === 'voice-pair' || scenario === 'voice-media') {
    await voicePairCase(fixture, client, report, generation);
    return;
  }
  if (scenario === 'voice-invite') {
    const roster = () => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"roster",action:{kind:"refresh"}}}).then(value=>value.result.data,error=>error.code==="busy" ? null : Promise.reject(error.code))');
    const voice = () => client.evaluate('window.__TAURI__.core.invoke("account_action",' + JSON.stringify({ request: { kind: 'voice-state', generation } }) + ').then(value=>value.result.state,error=>error.code==="busy" ? null : Promise.reject(error.code))');
    const invite = async (id, name) => {
      await fixture.emit('ReceiveChannelInvite', [{ senderId: 'invite-peer', senderName: 'Invite Peer', channelId: id, channelName: name }]);
      await client.evaluate('document.querySelector("button.w-14.h-14").click()');
      await until(() => client.evaluate('document.body.innerText.includes(' + JSON.stringify(name) + ')'), 'original invite panel ' + name);
    };
    await invite('invited-channel', 'Invited Channel');
    fixture.rejectNext('AcceptChannelInvite');
    await client.button(strings.main.notifications.join);
    await until(() => methods().includes('AcceptChannelInvite'), 'original invite rejection completion');
    const rejected = await until(roster, 'authoritative invite after native rejection');
    assert.equal(rejected.invites.some(invite => invite.channelId === 'invited-channel'), true);
    assert.equal((await until(voice, 'native voice after rejected invitation')).channelId, null);
    assert.equal(methods().includes('JoinChannel'), false);
    await client.evaluate('document.querySelector("button.w-14.h-14").click()');
    await until(() => client.evaluate('document.body.innerText.includes("Invited Channel")'), 'rejected invite can be retried');
    await client.button(strings.main.notifications.join);
    await until(async () => (await voice())?.channelId === 'invited-channel', 'original App joins only after confirmed invite', 45000);
    assert.equal(methods().filter(method => method === 'AcceptChannelInvite').length, 2);
    assert.equal(methods().filter(method => method === 'JoinChannel').length, 1);
    const accepted = await until(roster, 'accepted native invite roster');
    assert.equal(accepted.invites.length, 0);
    assert.equal(accepted.channels.some(channel => channel.id === 'invited-channel'), true);
    await invite('switch-invited-channel', 'Switch Invited Channel');
    const beforeSwitchInvite = fixture.methods.length;
    await client.button(strings.main.notifications.join);
    await until(() => client.evaluate('!![...document.querySelectorAll(".glass-modal h2")].find(node=>node.innerText===' + JSON.stringify(strings.modals.switchChannel.title) + ')'), 'original invite switch confirmation');
    assert.equal(fixture.methods.slice(beforeSwitchInvite).includes('AcceptChannelInvite'), true);
    assert.equal(fixture.methods.slice(beforeSwitchInvite).includes('JoinChannel'), false);
    assert.equal((await until(voice, 'voice retained before invite switch confirmation')).channelId, 'invited-channel');
    await client.button(strings.modals.switchChannel.stay);
    await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'original switch cancellation');
    assert.equal((await until(voice, 'voice retained after switch cancellation')).channelId, 'invited-channel');
    assert.equal(fixture.methods.slice(beforeSwitchInvite).includes('JoinChannel'), false);
    await client.evaluate('[...document.querySelectorAll("[role=button]")].find(node=>node.innerText.includes("Switch Invited Channel")).click()');
    await until(() => client.evaluate('!!document.querySelector(".glass-modal")'), 'original confirmed switch dialog');
    await client.button(strings.modals.switchChannel.switch);
    await until(async () => (await voice())?.channelId === 'switch-invited-channel', 'original terminal native channel switch', 45000);
    assert.equal(methods().filter(method => method === 'JoinChannel').length, 2);
    assert.equal((await until(read, 'native owner retained across invite and switch')).generation, generation);
    await client.button(strings.main.voice.endCall);
    await until(async () => (await voice())?.channelId === null, 'invited channel native Leave cleanup');
    assert.equal(await client.evaluate('window.__hybridBrowserMediaCalls'), 0);
    Object.assign(report.voice, { inviteAcceptance: true, nativeRejectPreservesInvite: true, originalAutoJoinAfterAccept: true, noAutoSwitch: true, cancelSwitch: true, confirmedSwitch: true, ownerPreserved: true, browserMediaCalls: 0 });
    return;
  }
  assert.equal(await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:' + JSON.stringify({ kind: 'voice', generation: generation + 1, action: { kind: 'join', id: 'fixture-channel' } }) + '}).then(()=>false,()=>true)'), true);
  if (scenario === 'voice-channel' || scenario === 'voice-close-join' || scenario === 'voice-mute-failure') {
    const join = () => client.evaluate('[...document.querySelectorAll("[role=button]")].find(node=>node.innerText.includes("Fixture Channel")).click()');
    const voice = () => client.evaluate('window.__TAURI__.core.invoke("account_action",' + JSON.stringify({ request: { kind: 'voice-state', generation } }) + ').then(value=>value.result.state,error=>{if(error.code==="busy")return null;throw new Error(error.code)})');
    if (scenario !== 'voice-mute-failure') fixture.hold('JoinChannel');
    await join();
    if (scenario === 'voice-close-join') {
      await until(() => fixture.isHeld(), 'held original JoinChannel after native microphone preparation', 45000);
      report.voice.closeDuringOriginalJoin = true;
      return;
    }
    if (scenario === 'voice-channel') {
      await until(() => fixture.isHeld(), 'original pending channel admission', 45000);
      await fixture.dropHeld('JoinChannel');
      await until(async () => !(await endVisible()), 'interrupted join rolls back optimistic voice controls');
      await until(() => methods().filter(method => method === 'GetAudioSettings').length >= 2, 'reauthenticated native account after interrupted join', 45000);
      await until(async () => (await voice())?.channelId === null, 'failed admission leaves no confirmed membership');
      assert.equal(await client.evaluate('document.querySelector(".glass-modal input[type=password]") === null'), true);
      const connection = fixture.singleConnection();
      fixture.rejectNext('JoinChannel');
      await join();
      await until(() => methods().filter(method => method === 'JoinChannel').length === 2, 'server rejected the second join by rate limit', 45000);
      await until(async () => !(await endVisible()) && (await voice())?.channelId === null, 'throttled join rolls back optimistic voice controls');
      assert.ok(fixture.singleConnection() === connection, 'rate-limited join must preserve the original socket');
      await join();
      await until(async () => (await voice())?.channelId === 'fixture-channel', 'confirmed native channel admission after rate limit', 45000);
      assert.ok(fixture.singleConnection() === connection, 'retry must use the original socket');
      assert.equal(methods().filter(method => method === 'Login').length, 2);
      report.voice.interruptedJoinRetried = true;
      report.voice.throttledJoinKeepsConnection = true;
    } else {
      await until(async () => (await voice())?.channelId === 'fixture-channel', 'confirmed native channel admission', 45000);
    }
    await until(endVisible, 'original channel voice controls after native completion');
    assert.ok(methods().includes('JoinChannel'));
    assert.ok(!methods().includes('StartCall'));
    const unchanged = await until(read, 'account stays authenticated after voice join');
    assert.equal(unchanged.generation, generation);
    const controls = '(()=>[...document.querySelectorAll("button")].find(button=>button.innerText===' + JSON.stringify(strings.main.voice.endCall) + ').parentElement.querySelectorAll("button"))()';
    assert.equal(await client.evaluate(controls + '.length'), 4);
    assert.equal(await client.evaluate(controls + '[2].title'), strings.stream.startHint);
    if (scenario === 'voice-mute-failure') {
      assert.equal(await client.evaluate('(()=>{const original=window.__TAURI__;window.__hybridInjectedUserStateFailures=0;const injected={...original,core:{...original.core,invoke:function(command,args){if(command==="audio_action" && args?.request?.kind==="set-user-state"){window.__hybridInjectedUserStateFailures++;window.__TAURI__=original;return Promise.reject({code:"injected-user-state-failure"})}return original.core.invoke(command,args)}}};window.__TAURI__=injected;if(window.__TAURI__!==injected)throw new Error("owned IPC fault injection was not installed");return true})()'), true);
      await client.evaluate(controls + '[0].click()');
      await until(() => client.evaluate('window.__hybridInjectedUserStateFailures===1'), 'exactly one owned mute IPC failure consumed');
      await until(async () => !(await endVisible()), 'failed mute quarantined native voice rather than keeping optimistic silence');
      await until(() => methods().includes('LeaveChannel'), 'failed mute priority native Leave hint');
      const state = await client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation, request: { kind: 'user-state' } }) + ')');
      assert.equal(state.result.state.muted, false); assert.equal(state.result.state.deafened, false);
      assert.equal((await until(read, 'native owner preserved after mute quarantine')).generation, generation);
      assert.equal(await client.evaluate('window.__hybridBrowserMediaCalls'), 0);
      assert.equal(await client.evaluate('window.__hybridInjectedUserStateFailures'), 1);
      Object.assign(report.voice, { injectedIpcFailure: true, safeNativeLeave: true, restoredActualUserState: true, ownerPreserved: true, browserMediaCalls: 0 });
      return;
    }
    report.voice.userControlSteps = [];
    for (const [step, button, muted, deafened] of [['mute', 0, true, false], ['unmute', 0, false, false], ['deafen', 1, true, true], ['undeafen', 1, true, false], ['explicit-unmute', 0, false, false]]) {
      const evidence = { step, expected: { muted, deafened }, actual: null, nativeApplied: false, hintSent: false };
      report.voice.userControlSteps.push(evidence);
      await client.evaluate(controls + '[' + button + '].click()');
      await until(async () => {
        const reply = await client.evaluate('window.__TAURI__.core.invoke("audio_action",' + JSON.stringify({ generation, request: { kind: 'user-state' } }) + ')');
        const state = reply.result.state;
        evidence.actual = state;
        assert.equal(state.serverMuted, false); assert.equal(state.serverDeafened, false);
        return state.muted === muted && state.deafened === deafened;
      }, 'native controls ' + step + ' expected (' + muted + ',' + deafened + ')');
      evidence.nativeApplied = true;
      await until(() => fixture.lastUserState()?.isMuted === muted && fixture.lastUserState()?.isDeafened === deafened,
        'original worker ' + step + ' native user state one-way hint');
      evidence.hintSent = true;
      await fixture.emit('UserSpeaking', ['fixture-owner', false]);
      await delay(150);
      await until(() => client.evaluate(controls + '[0].classList.contains("bg-[#2B2D31]")===' + muted + ' && ' + controls + '[1].classList.contains("bg-[#2B2D31]")===' + deafened),
        'original ' + step + ' UI flags survive late speaking snapshot');
      evidence.uiStableAfterSpeakingSnapshot = true;
    }
    report.voice.originalMuteDeafen = true;
    report.voice.undeafenKeepsMute = true;
    report.voice.nativeUserStateHints = true;
    await client.button(strings.main.voice.endCall);
    await until(async () => !(await endVisible()), 'original leave controls cleared by native receipt');
     await until(() => methods().includes('LeaveChannel'), 'original LeaveChannel invocation');
    const after = await until(read, 'native owner survives tracked Leave');
    assert.equal(after.generation, generation);
    report.voice.channelJoin = true;
    report.voice.trackedLeave = true;
    report.voice.ownerPreserved = true;
  } else {
    await fixture.emit('IncomingCall', [{ callerId: 'fixture-fixture_friend', callerName: 'Fixture Friend' }]);
    await until(() => client.evaluate('!!document.querySelector(".glass-modal h2") && document.querySelector(".glass-modal h2").innerText==="Fixture Friend"'), 'original incoming-call modal from native event');
    const declined = await action({ kind: 'voice', action: { kind: 'answer', id: 'fixture-fixture_friend', accept: false } });
    assert.equal(declined.result.result.kind, 'declined');
    await until(() => client.evaluate('!document.querySelector(".glass-modal h2")'), 'native decline dismissed original incoming modal');
    const called = await action({ kind: 'voice', action: { kind: 'call', id: 'fixture-fixture_friend' } });
    assert.equal(called.result.result.kind, 'calling');
    assert.equal(called.result.state.accepted, false);
    await until(endVisible, 'original native calling controls', 45000);
    const left = await action({ kind: 'leave-voice' });
    assert.equal(left.result.kind, 'voice-left');
    assert.equal(left.result.channelHintSent, true);
    await until(async () => !(await endVisible()), 'calling cancelled without logging out');
    await fixture.emit('IncomingCall', [{ callerId: 'fixture-fixture_friend', callerName: 'Fixture Friend' }]);
    await until(() => client.evaluate('document.querySelector(".glass-modal h2")?.innerText==="Fixture Friend"'), 'second native incoming modal');
    const accepted = await action({ kind: 'voice', action: { kind: 'answer', id: 'fixture-fixture_friend', accept: true } });
    assert.equal(accepted.result.result.kind, 'calling');
    await fixture.emit('CallStarted', [{ id: 'fixture-fixture_friend', username: 'fixture_friend', displayName: 'Fixture Friend', isOnline: true, avatarColor: '#123abc' }]);
    await until(endVisible, 'original accepted-call presentation');
    await action({ kind: 'leave-voice' });
    await until(async () => !(await endVisible()), 'accepted call leave cleared original controls');
    assert.equal((await until(read, 'authenticated owner after call lifecycle')).generation, generation);
    Object.assign(report.voice, { incoming: true, declined: true, calling: true, acceptedSignalling: true, endCall: true, ownerPreserved: true });
  }
  assert.equal(await client.evaluate('window.__hybridBrowserMediaCalls'), 0);
  report.voice.browserMediaCalls = 0;
}

async function achievementCase(fixture, client, report, scenario, profilePrefix) {
  await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
  await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'achievement native Bootstrap');
  await client.evaluate(`(()=>{
    window.__hybridAchievementActions=[];window.__hybridAchievementStorageCalls=0;window.__hybridHoldAchievementAck=false;
    const original=window.__TAURI__;
    const injected={...original,core:{...original.core,invoke:(command,args)=>{
      const request=args?.request;
      if(command==='account_action' && ['achievements','acknowledge-achievements','close-achievements'].includes(request?.kind)) {
        window.__hybridAchievementActions.push({kind:request.kind,generation:request.generation,revision:request.revision,accept:request.accept,userId:request.userId});
        if(request.kind==='acknowledge-achievements' && request.accept && window.__hybridHoldAchievementAck) return new Promise(resolve=>{window.__hybridReleaseAchievementAck=resolve;}).then(()=>original.core.invoke(command,args));
      }
      return original.core.invoke(command,args);
    }}};
    window.__TAURI__=injected;
    if(window.__TAURI__!==injected)throw new Error('Owned achievement ACK injection was not installed');
    for(const method of ['getItem','setItem']) { const original=Storage.prototype[method];Storage.prototype[method]=function(key,...args){if(key==='zabor_unlocked_hidden_achievements_v1')window.__hybridAchievementStorageCalls++;return original.call(this,key,...args);}; }
  })()`);
  const open = async (peer = false) => {
    if (peer) {
      await client.button(strings.main.tabs.friends);
      await client.context('Fixture Friend', false);
      await client.button(strings.contextMenu.profile);
    } else await client.evaluate('document.querySelector(".glass-slab > div.cursor-pointer").click()');
    await until(() => client.evaluate('!!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.achievements.title) + ']') + ')'), 'original profile achievement button');
    await client.title(strings.achievements.title);
    await until(() => client.evaluate('[...document.querySelectorAll(".glass-modal h2")].some(node=>node.innerText===' + JSON.stringify(peer ? strings.achievements.title : strings.achievements.myTitle) + ')'), 'original achievement modal');
  };
  const close = async () => {
    await client.evaluate('[...document.querySelectorAll(".glass-modal")].find(node=>node.querySelector("h2")?.innerText===' + JSON.stringify(strings.achievements.myTitle) + '||node.querySelector("h2")?.innerText===' + JSON.stringify(strings.achievements.title) + ').querySelector("button.group").click()');
    await until(() => client.evaluate('!document.querySelector(".glass-modal")'), 'original achievement close animation');
  };
  const contains = title => client.evaluate('document.body.innerText.includes(' + JSON.stringify(title) + ')');
  const ownerAlive = async () => {
    const read = await until(() => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value,error=>error.code==="busy"?null:Promise.reject(error.code))'), 'account remains authenticated after achievement cancellation');
    assert.equal(read.result.kind, 'settings');
    return read.generation;
  };
  const catalogues = () => {
    const output = [];
    for (const directory of fs.readdirSync(tempRoot).filter(name => name.startsWith(profilePrefix))) {
      const base = path.join(tempRoot, directory, 'native-achievements-fixture');
      if (!fs.existsSync(base)) continue;
      for (const generation of fs.readdirSync(base)) {
        const directory = path.join(base, generation, 'achievements');
        if (!fs.existsSync(directory)) continue;
        for (const file of fs.readdirSync(directory).filter(file => file.endsWith('.json'))) output.push(fs.readFileSync(path.join(directory, file), 'utf8'));
      }
    }
    return output.sort();
  };
  const generation = await ownerAlive();
  if (scenario === 'achievements') {
    await open();
    await until(() => contains('Hidden Owner Fixture'), 'original own hidden achievement after native IO ACK');
    assert.equal(await client.evaluate('[...document.querySelectorAll(".glass-modal .blur-sm")].length'), 1);
    await until(() => catalogues().some(source => source.includes('hidden-owner-fixture')), 'original HiddenStore durable catalogue');
    await close();
    fixture.achievements('own', JSON.stringify({ stats: { hiddenStat: 1 }, unlockedIds: ['hidden-owner-fixture'], visitedChannelIds: [], totalHiddenCount: 2, unlockedHiddenDefs: [] }));
    await open();
    await until(() => contains('Hidden Owner Fixture'), 'native owner-scoped durable hidden definition on reopen');
    await close();
    await open(true);
    await until(() => contains('Hidden Peer Fixture'), 'original peer hidden achievement');
    assert.equal(await contains('Hidden Owner Fixture'), false);
    assert.equal(await client.evaluate('[...document.querySelectorAll(".glass-modal .blur-sm")].length'), 0);
    assert.equal(catalogues().some(source => source.includes('hidden-peer-fixture')), false);
    await close();
    for (const malformed of [null, '[]']) {
      fixture.achievements('own', malformed);
      await open();
      await until(() => client.evaluate('document.body.innerText.includes(' + JSON.stringify(strings.validation.connectionError) + ')'), 'unavailable achievement error instead of fabricated empty success');
      assert.equal(await contains('Hidden Owner Fixture'), false);
      await ownerAlive();
      await close();
    }
    report.achievements = { originalUi: true, originalIoAck: true, durableOwnerReopen: true, peerPrivacy: true, failedResponseNoSuccess: true, browserPersistence: false };
  } else {
    await client.evaluate('window.__hybridHoldAchievementAck=true');
    await open();
    await until(() => client.evaluate('window.__hybridAchievementActions.some(request=>request.kind==="acknowledge-achievements"&&request.accept)'), 'held current-UI achievement ACK');
    const previous = catalogues();
    assert.equal(previous.some(source => source.includes('hidden-owner-fixture')), true);
    assert.equal(await contains('Hidden Owner Fixture'), false);
    if (scenario === 'achievement-logout') {
      assert.equal((await client.evaluate('window.__TAURI__.core.invoke("account_logout")')).closed, true);
      await until(() => client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'original forced logout presentation after native achievement retirement');
      await client.evaluate('window.__hybridHoldAchievementAck=false;window.__hybridReleaseAchievementAck()');
      await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
      await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'replacement achievement owner');
      assert.ok(await ownerAlive() > generation);
      assert.equal(await contains('Hidden Owner Fixture'), false);
      report.achievements = { originalUi: true, logoutDuringOriginalIoAck: true, awaitedCleanup: true, replacementNoStaleData: true, browserPersistence: false };
    } else {
      await close();
      assert.equal(await ownerAlive(), generation);
      assert.equal(catalogues().some(source => source.includes('hidden-owner-fixture')), false);
      await client.evaluate('window.__hybridHoldAchievementAck=false;window.__hybridReleaseAchievementAck()');
      fixture.hold('GetMyAchievements');
      await open();
      await until(() => fixture.isHeld(), 'held native achievement protocol reply');
      await close();
      assert.equal(await ownerAlive(), generation);
      fixture.releaseAchievements();
      await delay(300);
      assert.equal(await client.evaluate('!!document.querySelector(".glass-modal")'), false);
      await open();
      await until(() => contains('Hidden Owner Fixture'), 'achievement close/reopen after retained protocol reply');
      report.achievements = { originalUi: true, closeDuringOriginalIoAck: true, rollback: true, exactReadCancellation: true, closeDuringProtocolReply: true, lateReplyNoModalRevival: true, ownerPreserved: true, reopen: true, browserPersistence: false };
    }
  }
  assert.equal(await client.evaluate('window.__hybridAchievementStorageCalls'), 0);
  assert.equal(client.errors.length, 0);
}

async function windowCase(fixture, scenario) {
  fixture.reset();
  const fixtureId = randomBytes(16).toString('hex');
  const profilePrefix = 'zabor-hybrid-account-' + fixtureId + '-';
  const debuggingPort = await port();
  const env = { ...process.env, ZABOR_HYBRID_TEST_SERVER_URL: fixture.endpoint, ZABOR_HYBRID_FIXTURE_ID: fixtureId, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + debuggingPort + ' --remote-debugging-address=127.0.0.1' };
  delete env.ZABOR_CLIENT_SECRET;
  delete env.ZABOR_CLIENT_CHANNEL;
  const child = spawn('cmd.exe', ['/d', '/c', executable, '--ui-prototype', '--screen=login', '--account-fixture', ...(achievementScenarios.includes(scenario) ? ['--achievement-fixture'] : []), ...(audioAdmission || voiceAdmission ? ['--audio-fixture'] : [])], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] });
  const exited = once(child, 'exit');
  let output = '';
  child.stdout.on('data', bytes => { output += bytes; });
  child.stderr.on('data', bytes => { output += bytes; });
  let client, failed = false;
  const report = { scenario, errors: [], cleanup: false };
  try {
    const target = await until(async () => {
      if (child.exitCode !== null) throw new Error('Account fixture startup failed');
      try { const response = await fetch('http://127.0.0.1:' + debuggingPort + '/json/list', { signal: AbortSignal.timeout(1000) }); return (await response.json()).find(target => target.url.startsWith('http://tauri.localhost/')); } catch { return false; }
    }, 'WebView2 target');
    client = await cdp(target.webSocketDebuggerUrl);
    await until(() => client.evaluate('!!document.querySelector("[data-hybrid-prototype]") && document.querySelectorAll(".glass-modal input").length>=2'), 'original login screen');
    if (scenario === 'roster') {
      const point = await client.evaluate(`(() => {
        const input = document.querySelector('.glass-modal input');
        window.addEventListener('contextmenu', event => {
          window.__accountSmokeContextMenu = event.isTrusted && event.target === input && event.defaultPrevented;
        }, { once: true });
        const rect = input.getBoundingClientRect();
        return { x: rect.x + rect.width / 2, y: rect.y + rect.height / 2 };
      })()`);
      await client.call('Input.dispatchMouseEvent', { ...point, type: 'mousePressed', button: 'right', buttons: 2, clickCount: 1 });
      await client.call('Input.dispatchMouseEvent', { ...point, type: 'mouseReleased', button: 'right', buttons: 0, clickCount: 1 });
      await until(() => client.evaluate('window.__accountSmokeContextMenu === true'), 'trusted right click canceled by original renderer');
    }
    assert.equal((await client.evaluate('window.__TAURI__.core.invoke("probe_info")')).accountFixture, true);
    assert.equal(await client.evaluate('window.__TAURI__.core.invoke("probe_start",{width:640,height:360}).then(()=>false,()=>true)'), true);
    assert.equal(fixture.active(), 0);
    if (achievementScenarios.includes(scenario)) {
      await achievementCase(fixture, client, report, scenario, profilePrefix);
    } else if (voiceScenarios.includes(scenario) || scenario === 'voice-pair' || scenario === 'voice-media') {
      await voiceCase(fixture, client, report, scenario);
    } else if (audioScenarios.includes(scenario)) {
      await audioCase(fixture, client, report, scenario);
    } else if (scenario === 'login-logout') {
      const emptyResume = await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"resume-session",generation:null}})');
      assert.equal(emptyResume.result.kind, 'session-resumed');
      assert.equal(emptyResume.result.data, null);
      assert.equal(emptyResume.eventSequence, 0);
      assert.equal(fixture.active(), 0);
      assert.equal(fixture.methods.length, 0);
      await client.input(0, 'fixture'); await client.input(1, 'invalid'); await client.button(strings.auth.continue);
      await until(() => client.evaluate('document.body.innerText.includes(' + JSON.stringify(strings.validation.invalidPassword) + ')'), 'invalid password result');
      await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
      await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'Bootstrap channels');
      const loginsBeforeResume = fixture.methods.filter(method => method === 'Login').length;
      const restoredResume = await until(() => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"resume-session",generation:' + emptyResume.generation + '}}).then(value=>value,error=>error.code==="busy" ? null : Promise.reject(error))'), 'current original owner resume receipt');
      assert.equal(restoredResume.result.kind, 'session-resumed');
      assert.equal(restoredResume.result.data.user.id, 'fixture-owner');
      assert.equal(JSON.stringify(restoredResume).includes('fixture-private'), false);
      assert.equal(JSON.stringify(restoredResume).includes('password'), false);
      assert.equal(fixture.methods.filter(method => method === 'Login').length, loginsBeforeResume);
      assert.equal(await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"resume-session",generation:' + (emptyResume.generation + 1) + '}}).then(()=>false,error=>error.code==="stale-session")'), true);
      report.sessionResume = { emptyWithoutNetwork: true, nativeOwnerReceipt: true, noDuplicateLogin: true, wrongGenerationRejected: true, savedCredentialsInWebView: false, persistentRestartAccepted: false };
      await client.button(strings.main.friends || 'друзья');
      await until(() => client.evaluate('document.body.innerText.includes("Fixture Friend")'), 'Bootstrap friends');
      await client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
      await until(() => client.evaluate('!!document.querySelector(".glass-modal h2")'), 'settings');
      await client.button('звук');
      await until(() => client.evaluate('document.querySelector(".glass-modal input[type=range]")?.value==="75"'), 'original UI effective Rust settings');
      const read = await client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}})');
      assert.equal(read.result.settings.inputVolume, 75);
      assert.equal(read.result.settings.nativeOnly, undefined);
      assert.equal(read.result.settings.relayOnly, undefined);
      await delay(1100);
      await client.slider(strings.settings.audio.inputVolume, 125);
      await until(() => fixture.savedInput() === 125, 'original Rust remote settings completion');
      const saved = await until(() => client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}}).then(value=>value.result.settings.inputVolume===125 ? value : false,()=>false)'), 'awaited IPC settings completion');
      assert.equal(saved.result.settings.inputVolume, 125);
      report.settings = { restoredInput: 75, savedInput: 125, nativeExtrasExcluded: true, realAudio: false };
      await client.button('аккаунт'); await client.button(strings.settings.privacy.logout);
      await until(() => client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'original logout login screen');
      await until(() => fixture.active() === 0, 'awaited native hub shutdown');
      await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
      await until(() => client.evaluate('!document.querySelector(".glass-modal input[type=password]") && document.body.innerText.includes("Fixture Profile")'), 'replacement Bootstrap');
      await client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
      await until(() => client.evaluate('!!document.querySelector(".glass-modal h2")'), 'replacement settings');
      await client.button('звук');
      await until(() => client.evaluate('document.querySelector(".glass-modal input[type=range]")?.value==="125"'), 'server settings restored in replacement original UI');
      report.settings.replacementRestored = true;
    } else if (scenario === 'registration') {
      await client.input(0, 'new_fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
      await until(() => client.evaluate('document.body.innerText.includes(' + JSON.stringify(strings.auth.accountNotFound) + ')'), 'missing account confirmation');
      await client.button(strings.auth.yes);
      await until(() => client.evaluate('!!document.querySelector(".glass-modal img")'), 'captcha');
      await client.input(1, 'BAD'); await client.button(strings.auth.create);
      await until(() => client.evaluate('document.body.innerText.includes(' + JSON.stringify(strings.validation.invalidCaptcha) + ')'), 'captcha error');
      await until(() => client.evaluate('[...document.querySelectorAll(".glass-modal button")].some(button=>button.innerText===' + JSON.stringify(strings.auth.create) + ' && !button.disabled) && document.querySelector(".glass-modal img")?.className.includes("opacity-100")'), 'captcha refresh completion');
      await client.input(1, '1234'); await client.button(strings.auth.create);
      await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'registered Bootstrap');
    } else if (scenario === 'profile-members' || scenario === 'close-profile-mutation') {
      await profileCase(fixture, client, report, scenario === 'close-profile-mutation');
    } else if (scenario === 'roster' || scenario === 'close-roster-mutation') {
      await rosterCase(fixture, client, report, scenario === 'close-roster-mutation');
    } else if (scenario === 'close-settings-save') {
      fixture.hold('SaveAudioSettings');
      await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
      await until(() => client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'settings-save Bootstrap');
      await client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
      await until(() => client.evaluate('!!document.querySelector(".glass-modal h2")'), 'settings-save modal');
      await client.button('звук');
      await until(() => client.evaluate('document.querySelector(".glass-modal input[type=range]")?.value==="75"'), 'settings-save preferences loaded');
      await delay(1100);
      await client.slider(strings.settings.audio.inputVolume, 150);
      await until(() => fixture.isHeld(), 'held original Rust SaveAudioSettings');
      report.settingsSaveHeld = true;
    } else {
      fixture.hold('Login');
      await client.input(0, 'fixture'); await client.input(1, 'fixture-only'); await client.button(strings.auth.continue);
      await until(() => fixture.isHeld(), 'held actual native Login');
    }
    assert.equal(await client.evaluate('Object.keys(localStorage).some(key=>/session|password|credential/i.test(key))'), false);
    assert.equal(await client.evaluate('window.__TAURI__.core.invoke("plugin:fs|read_file",{path:"forbidden"}).then(()=>false,()=>true)'), true);
    assert.equal(client.errors.length, 0);
    report.errors = client.errors;
    await client.closeWindow();
    client.close();
    const [code] = await Promise.race([exited, delay(15000).then(() => { throw new Error('Account close did not drain'); })]);
    assert.equal(code, 0);
    await until(() => fixture.active() === 0, 'closed account fixture peers');
    report.cleanup = fs.readdirSync(tempRoot).every(name => !name.startsWith(profilePrefix));
    assert.equal(report.cleanup, true);
    assert.equal(fixture.errors.length, 0);
    return report;
  } catch (error) {
    failed = true;
    report.errors.push(error.message);
    const state = await client?.evaluate('({text:document.body.innerText,buttons:[...document.querySelectorAll("button")].map(button=>({text:button.innerText,disabled:button.disabled}))})').catch(() => null);
    console.error(JSON.stringify({ scenario, failure: error.message, exitCode: child.exitCode, nativeOutput: output.trim().slice(-2000), methods: fixture.methods, errors: fixture.errors, state, report }));
    throw error;
  } finally {
    if (child.exitCode === null) {
      try { await client?.evaluate('window.windowControls.close()'); await Promise.race([exited, delay(5000)]); } catch {}
      if (child.exitCode === null) spawnSync('cmd.exe', ['/d', '/c', 'taskkill', '/pid', String(child.pid), '/t', '/f'], { stdio: 'ignore' });
    }
    client?.close();
    try {
      for (const name of fs.readdirSync(tempRoot).filter(name => name.startsWith(profilePrefix))) fs.rmSync(path.join(tempRoot, name), { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
    } catch (error) {
      if (!failed) throw error;
      console.error('Owned failed-smoke profile cleanup remains incomplete');
    }
    if (output && child.exitCode !== 0) console.error('Owned account process failed');
  }
}

async function persistentCase(fixture) {
  const fixtureId = randomBytes(16).toString('hex');
  const ownedRoot = path.join(tempRoot, 'zabor-hybrid-persistent-' + fixtureId);
  fs.mkdirSync(ownedRoot);
  fs.writeFileSync(path.join(ownedRoot, 'owned.fixture'), fixtureId, { flag: 'wx' });
  const namespace = 'zabor-desktop-hybrid-private';
  const nativeRoot = path.join(ownedRoot, 'roaming', namespace, 'native-profile');
  const webviewRoot = path.join(ownedRoot, 'local', namespace, 'webview');
  const sessionFile = path.join(nativeRoot, 'session.enc');
  const report = { scenario: fileAdmission ? 'persistent-native-files' : 'persistent-restart', errors: [], cleanup: false, windows: [] };
  const launches = [];
  const loginCount = () => fixture.methods.filter(method => method === 'Login').length;
  const launch = async () => {
    const debuggingPort = await port();
    const env = { ...process.env, ZABOR_HYBRID_TEST_SERVER_URL: fixture.endpoint, ZABOR_HYBRID_FIXTURE_ID: fixtureId,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + debuggingPort + ' --remote-debugging-address=127.0.0.1' };
    delete env.ZABOR_CLIENT_SECRET;
    delete env.ZABOR_CLIENT_CHANNEL;
    const argv = ['/d', '/c', executable, '--ui-prototype', '--screen=login', '--account-fixture', '--persistent-fixture'];
    const child = spawn('cmd.exe', argv, { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] });
    const state = { child, env, argv, exited: once(child, 'exit'), client: null, output: '' };
    launches.push(state);
    child.stdout.on('data', bytes => { state.output += bytes; });
    child.stderr.on('data', bytes => { state.output += bytes; });
    const target = await until(async () => {
      if (child.exitCode !== null) throw new Error('Owned persistent startup failed');
      try { const response = await fetch('http://127.0.0.1:' + debuggingPort + '/json/list', { signal: AbortSignal.timeout(1000) }); return (await response.json()).find(target => target.url.startsWith('http://tauri.localhost/')); } catch { return false; }
    }, 'owned persistent WebView2 target');
    state.client = await cdp(target.webSocketDebuggerUrl);
    await until(() => state.client.evaluate('!!document.querySelector("[data-hybrid-prototype]")'), 'owned persistent React startup');
    assert.equal((await state.client.evaluate('window.__TAURI__.core.invoke("probe_info")')).persistentFixture, true);
    return state;
  };
  const close = async (state, phase) => {
    assert.equal(state.client.errors.length, 0);
    await state.client.closeWindow();
    const [code] = await Promise.race([state.exited, delay(15000).then(() => { throw new Error('Owned persistent close did not drain'); })]);
    state.client.close();
    assert.equal(code, 0);
    assert.deepEqual(state.client.errors, []);
    await until(() => fixture.active() === 0, 'owned persistent native shutdown');
    report.windows.push({ phase, exitCode: code, errors: [] });
  };
  const noCredentials = async client => {
    assert.equal(await client.evaluate('Object.keys(localStorage).some(key=>/session|password|credential/i.test(key))'), false);
    assert.equal(await client.evaluate('Object.values(localStorage).some(value=>value.includes("fixture-only"))'), false);
    assert.equal(await client.evaluate('window.__TAURI__.core.invoke("plugin:fs|read_file",{path:"forbidden"}).then(()=>false,()=>true)'), true);
  };
  const openChat = async client => {
    await client.button(strings.main.tabs.friends);
    await until(() => client.evaluate('!![...document.querySelectorAll(".px-3.py-2.cursor-pointer")].find(row=>row.querySelector("span")?.innerText==="Fixture Friend")'), 'owned original friend row');
    await client.evaluate('[...document.querySelectorAll(".px-3.py-2.cursor-pointer")].find(row=>row.querySelector("span")?.innerText==="Fixture Friend").click()');
    await until(() => client.evaluate('!!document.querySelector(".chat-scroll")'), 'owned original ChatPanel');
  };
  const dialogControl = (state, action) => {
    const result = spawnSync('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'file-dialog-control.py'), action, String(state.child.pid), fixtureId], { cwd: root, encoding: 'utf8', timeout: 10000 });
    if (result.status !== 0) throw new Error('Owned native dialog control failed: ' + result.stderr.trim());
    return JSON.parse(result.stdout);
  };
  const waitDialog = async (state, present) => until(() => {
    const result = dialogControl(state, 'inspect');
    return result.dialogPresent === present && result.ownerDisabled === present;
  }, present ? 'actual parented native dialog' : 'actual native dialog dismissal and owner recovery');
  const fileLifecycle = async state => {
    const bytes = Buffer.from('owned native dialog fixture');
    const source = path.join(ownedRoot, 'owned-source.bin'), destination = path.join(ownedRoot, 'owned-target.bin');
    fs.writeFileSync(source, bytes, { flag: 'wx' });
    await state.client.title(strings.chat.attach);
    await waitDialog(state, true);
    assert.equal(await state.client.evaluate('document.querySelectorAll("[data-bubble]").length'), 1);
    dialogControl(state, 'cancel');
    await waitDialog(state, false);
    await state.client.title(strings.chat.attach);
    await waitDialog(state, true);
    dialogControl(state, 'select-source');
    await waitDialog(state, false);
    await until(() => state.client.evaluate('document.querySelectorAll("[data-bubble]").length===2 && document.querySelector(".chat-scroll").innerText.includes("owned-source.bin")'), 'original picker stage and SQLite file message');
    await state.client.title(strings.chat.download);
    await waitDialog(state, true);
    assert.equal(fs.existsSync(destination), false);
    dialogControl(state, 'cancel');
    await waitDialog(state, false);
    assert.equal(fs.existsSync(destination), false);
    await state.client.title(strings.chat.download);
    await waitDialog(state, true);
    dialogControl(state, 'select-destination');
    await waitDialog(state, false);
    await until(() => state.client.evaluate('!!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.openFile) + ']') + ')'), 'original verified save and terminal saved-path metadata');
    const saved = dialogControl(state, 'inspect').savedDestinations;
    assert.deepEqual(saved, [{ insideOwnedRoot: true, expectedDestination: true, sourceDestination: false }]);
    assert.deepEqual(fs.readFileSync(destination), bytes);
    assert.deepEqual(fs.readFileSync(source), bytes);
    await state.client.evaluate('(()=>{const bubble=[...document.querySelectorAll("[data-bubble]")].find(bubble=>bubble.innerText.includes("owned-source.bin"));const rect=bubble.getBoundingClientRect();bubble.dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:rect.x+5,clientY:rect.y+5}));})()');
    await state.client.button(strings.chat.clearFile);
    await until(() => state.client.evaluate('!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.openFile) + ']') + ') && document.querySelector(".chat-scroll").innerText.includes(' + JSON.stringify(strings.chat.file.deletedByYou) + ')'), 'original cache clear and terminal metadata');
    assert.deepEqual(fs.readFileSync(destination), bytes);
    assert.deepEqual(fs.readFileSync(source), bytes);
    await state.client.evaluate('(()=>{const bubble=[...document.querySelectorAll("[data-bubble]")].find(bubble=>bubble.innerText.includes("owned-source.bin"));const rect=bubble.getBoundingClientRect();bubble.dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:rect.x+5,clientY:rect.y+5}));})()');
    await state.client.button(strings.chat.deleteMessage);
    await until(() => state.client.evaluate('document.querySelectorAll("[data-bubble]").length===1'), 'original file-message deletion');
    await state.client.title(strings.chat.attach);
    await waitDialog(state, true);
    await state.client.button(strings.main.tabs.channels);
    await state.client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
    await until(() => state.client.evaluate('!!document.querySelector(".glass-modal h2")'), 'original settings during held native picker');
    await state.client.button('аккаунт');
    await state.client.button(strings.settings.privacy.logout);
    await until(() => state.client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'original logout drains held native picker');
    await waitDialog(state, false);
    await until(() => fixture.active() === 0, 'original held-picker logout cleanup');
    assert.equal(fs.existsSync(sessionFile), false);
    await state.client.input(0, 'fixture'); await state.client.input(1, 'fixture-only'); await state.client.button(strings.auth.continue);
    await until(() => state.client.evaluate('document.body.innerText.includes("Fixture Channel") && !document.querySelector(".glass-modal input[type=password]")'), 'replacement original Application after held picker');
    await openChat(state.client);
    await until(() => state.client.evaluate('document.querySelectorAll("[data-bubble]").length===1'), 'replacement has only original SQLite text without stale file message');
    await state.client.title(strings.chat.attach);
    await waitDialog(state, true);
    dialogControl(state, 'cancel');
    await waitDialog(state, false);
    report.files = { actualWebViewOwner: true, originalChatPanel: true, actualNativeSourceTyping: true, originalStageAndSqlite: true,
      pickerCancelWithoutMessage: true, saveCancelWithoutBytes: true, verifiedSaveAndMetadata: true, cacheClearPreservesSourceAndSavedFile: true,
      originalUiLogoutDrainsHeldPicker: true, replacementApplicationOpensFreshPicker: true,
      controllerWritesFileBytes: false, browserPathsOrBytesAuthority: false, peerDeliveryAck: false, incomingTransfers: false, revealVisibility: false, nestedWarningCancellation: false };
  };
  try {
    fixture.reset();
    const first = await launch();
    await until(() => first.client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'persistent empty original login');
    assert.equal(fixture.active(), 0);
    assert.equal(fixture.methods.length, 0);
    await first.client.evaluate('localStorage.setItem("owned-restart-probe","preserved")');
    const contention = spawnSync('cmd.exe', first.argv, { cwd: root, env: first.env, encoding: 'utf8', timeout: 15000 });
    assert.equal(contention.status, 1);
    assert.ok((contention.stdout + contention.stderr).includes('private-hybrid-profile-in-use'));
    assert.equal(fixture.methods.length, 0);
    await first.client.input(0, 'fixture'); await first.client.input(1, 'fixture-only'); await first.client.button(strings.auth.continue);
    await until(() => first.client.evaluate('document.body.innerText.includes("Fixture Channel") && !document.querySelector(".glass-modal input[type=password]")'), 'persistent original explicit login');
    await until(() => fs.existsSync(sessionFile), 'original DPAPI session commit');
    assert.equal(fs.readFileSync(sessionFile).includes(Buffer.from('fixture-only')), false);
    await openChat(first.client);
    const ownedText = 'owned native persistent chat fixture';
    const textareaSelector = 'textarea[placeholder=' + JSON.stringify(strings.chat.placeholder) + ']';
    await first.client.evaluate(`(()=>{const input=document.querySelector(${JSON.stringify(textareaSelector)});Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype,'value').set.call(input,${JSON.stringify(ownedText)});input.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await delay(100);
    await first.client.evaluate(`document.querySelector(${JSON.stringify(textareaSelector)}).dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',bubbles:true}))`);
    await until(() => first.client.evaluate(`document.querySelector('.chat-scroll')?.innerText.includes(${JSON.stringify(ownedText)}) && document.querySelector('.chat-scroll')?.innerText.includes(${JSON.stringify(strings.chat.delivery.pending)})`), 'original local pending chat completion');
    assert.equal(await first.client.evaluate(`document.querySelector(${JSON.stringify(textareaSelector)}).value`), '');
    assert.equal(await first.client.evaluate('document.querySelectorAll("[data-bubble]").length'), 1);
    assert.equal(await first.client.evaluate('indexedDB.databases().then(databases=>databases.some(database=>/chat/i.test(database.name??"")))'), false);
    if (fileAdmission) await fileLifecycle(first);
    await first.client.button(strings.main.tabs.channels);
    await first.client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
    await until(() => first.client.evaluate('!!document.querySelector(".glass-modal h2")'), 'persistent settings');
    await first.client.button(strings.settings.tabs.audio);
    await until(() => first.client.evaluate('document.querySelector(".glass-modal input[type=range]")?.value==="75"'), 'persistent original audio preferences');
    await delay(1100);
    await first.client.slider(strings.settings.audio.inputVolume, 125);
    await until(() => fixture.savedInput() === 125, 'persistent original settings commit');
    await noCredentials(first.client);
    await close(first, 'signed-in-close');
    const encrypted = fs.readFileSync(sessionFile);
    assert.ok(fs.existsSync(webviewRoot));
    const beforeRestore = loginCount();
    const second = await launch();
    await until(() => second.client.evaluate('document.body.innerText.includes("Fixture Channel") && !document.querySelector(".glass-modal input[type=password]")'), 'automatic native saved-session restoration');
    assert.equal(loginCount(), beforeRestore + 1);
    const resumed = await until(() => second.client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"resume-session",generation:null}}).then(value=>value,error=>error.code==="busy" ? null : Promise.reject(error))'), 'ready original native resume');
    assert.equal(resumed.result.data.user.id, 'fixture-owner');
    assert.equal(JSON.stringify(resumed).includes('password'), false);
    assert.equal(loginCount(), beforeRestore + 1);
    assert.equal(await second.client.evaluate('localStorage.getItem("owned-restart-probe")'), 'preserved');
    assert.deepEqual(fs.readFileSync(sessionFile), encrypted);
    await openChat(second.client);
    await until(() => second.client.evaluate(`document.querySelector('.chat-scroll')?.innerText.includes(${JSON.stringify(ownedText)})`), 'restored original SQLite history in ChatPanel');
    const nativeChat = await until(() => second.client.evaluate(`window.__TAURI__.core.invoke('account_action',{request:{kind:'chat',generation:${resumed.generation},owner:'fixture-owner',action:{kind:'read',peer:'fixture-fixture_friend'}}}).then(value=>value,error=>error.code==='busy' ? null : Promise.reject(error))`), 'original terminal native history');
    assert.equal(nativeChat.result.data.messages.length, 1);
    assert.equal(nativeChat.result.data.messages[0].delivery, 'pending');
    assert.equal(nativeChat.result.data.connected, false);
    await second.client.evaluate('(()=>{const bubble=document.querySelector("[data-bubble]");const rect=bubble.getBoundingClientRect();bubble.dispatchEvent(new MouseEvent("contextmenu",{bubbles:true,clientX:rect.x+5,clientY:rect.y+5}));})()');
    await second.client.button(strings.chat.deleteMessage);
    await until(() => second.client.evaluate('document.querySelectorAll("[data-bubble]").length===0'), 'actual original chat deletion');
    await second.client.button(strings.main.tabs.channels);
    await second.client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
    await until(() => second.client.evaluate('!!document.querySelector(".glass-modal h2")'), 'restored original settings');
    await second.client.button(strings.settings.tabs.audio);
    await until(() => second.client.evaluate('document.querySelector(".glass-modal input[type=range]")?.value==="125"'), 'restored native preferences in original UI');
    await noCredentials(second.client);
    fixture.hold('SaveAudioSettings');
    await second.client.slider(strings.settings.audio.outputVolume, 150);
    await until(() => fixture.isHeld(), 'held settings save in restored session');
    await second.client.evaluate(`(() => {
      const observer = new MutationObserver(() => {
        if (document.querySelector('.glass-modal input[type=password]')) throw new Error('Close showed the sign-in form');
        if (document.body.innerText.includes(${JSON.stringify(strings.validation.sessionSaveError)})) throw new Error('Close showed a saved-session warning');
      });
      observer.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true, attributeFilter: ['type'] });
    })()`);
    await close(second, 'held-settings-save-close');
    assert.deepEqual(fs.readFileSync(sessionFile), encrypted);
    fixture.hold('Login');
    const third = await launch();
    await until(() => fixture.isHeld(), 'held original saved Login');
    assert.equal(await third.client.evaluate('document.body.innerText.includes("Fixture Channel")'), false);
    await close(third, 'held-resume-close');
    assert.deepEqual(fs.readFileSync(sessionFile), encrypted);
    fixture.hold('Login');
    const beforeFinalRestore = loginCount();
    const fourth = await launch();
    const loading = () => fourth.client.evaluate('!![...document.querySelectorAll("h1")].find(node=>node.textContent==="ZABOR" && node.closest(".opacity-100"))');
    const loginVisible = () => fourth.client.evaluate(`(()=>{const input=document.querySelector('.glass-modal input[type=password]');if(!input)return false;const r=input.getBoundingClientRect();return document.elementFromPoint(r.x+r.width/2,r.y+r.height/2)===input;})()`);
    report.reconnect = { dropped: [], restored: false };
    for (const [method, next] of [['Login', 'GetAudioSettings'], ['GetAudioSettings', 'GetAudioSettings'], ['GetAudioSettings', null]]) {
      await until(() => fixture.isHeld(), 'held original startup ' + method, 45000);
      assert.equal(await loading(), true, 'loading remains visible during held ' + method);
      assert.equal(await loginVisible(), false, 'saved owner is not replaced by the sign-in form');
      await fixture.dropHeld(method, next);
      report.reconnect.dropped.push(method);
    }
    await until(async () => !await loading() && !await loginVisible()
      && await fourth.client.evaluate('document.body.innerText.includes("Fixture Channel")'), 'restored owner after repeated startup disconnects', 60000);
    assert.ok(loginCount() >= beforeFinalRestore + 4);
    assert.ok(fs.existsSync(sessionFile));
    report.reconnect.restored = true;
    await fourth.client.evaluate('[...document.querySelectorAll("button")].at(-1).click()');
    await until(() => fourth.client.evaluate('!!document.querySelector(".glass-modal h2")'), 'reconnected original settings');
    await fourth.client.button(strings.settings.tabs.audio);
    await until(() => fourth.client.evaluate('document.querySelector(".glass-modal input[type=range]")?.value==="125"'), 'reconnected current-owner settings');
    report.reconnect.currentOwnerSettings = true;
    await until(() => fourth.client.evaluate('!!document.querySelector(".glass-modal h2")'), 'durable logout settings');
    await fourth.client.button('аккаунт'); await fourth.client.button(strings.settings.privacy.logout);
    await until(() => fourth.client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'original durable sign-out');
    assert.equal(fs.existsSync(sessionFile), false);
    assert.equal(await fourth.client.evaluate('localStorage.getItem("owned-restart-probe")'), 'preserved');
    await noCredentials(fourth.client);
    await close(fourth, 'explicit-logout-close');
    const beforeEmpty = fixture.methods.length;
    const fifth = await launch();
    await until(() => fifth.client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'empty restart after durable sign-out');
    assert.equal(fixture.active(), 0);
    assert.equal(fixture.methods.length, beforeEmpty);
    assert.equal(fs.existsSync(sessionFile), false);
    assert.equal(await fifth.client.evaluate('localStorage.getItem("owned-restart-probe")'), 'preserved');
    await noCredentials(fifth.client);
    await close(fifth, 'signed-out-empty-restart');
    if (fileAdmission) {
      const sixth = await launch();
      await until(() => sixth.client.evaluate('document.querySelectorAll(".glass-modal input[type=password]").length===1'), 'owned picker-close original login');
      await sixth.client.input(0, 'fixture'); await sixth.client.input(1, 'fixture-only'); await sixth.client.button(strings.auth.continue);
      await until(() => sixth.client.evaluate('document.body.innerText.includes("Fixture Channel") && !document.querySelector(".glass-modal input[type=password]")'), 'owned picker-close original Application');
      await openChat(sixth.client);
      await sixth.client.title(strings.chat.attach);
      await waitDialog(sixth, true);
      await close(sixth, 'active-native-picker-close');
      report.files.windowCloseDrainsHeldPicker = true;
    }
    assert.equal(fixture.errors.length, 0);
    report.persistent = { ownedTemporaryRootOnly: true, originalProfile: true, originalReactUi: true, pairedLockContention: true,
      automaticNativeResume: true, noDuplicateLogin: true, heldSettingsSaveClosePreservesSession: true,
      heldResumeClosePreservesSession: true, explicitLogoutDurableClear: true,
      sameWebviewCacheRetained: true, savedCredentialsInWebView: false, installedCrashAcceptance: false, physicalMedia: false };
    report.chat = { originalChatPanel: true, originalSqliteRestart: true, localPendingOnly: true, originalDelete: true, browserChatDatabase: false, peerDeliveryAck: false, fileActions: fileAdmission };
  } catch (error) {
    console.error(JSON.stringify({ scenario: report.scenario, error: error.message, windows: report.windows, methods: fixture.methods,
      children: launches.map(state => ({ pid: state.child.pid, exitCode: state.child.exitCode, errors: state.client?.errors ?? [] })) }));
    throw error;
  } finally {
    for (const state of launches) {
      if (state.child.exitCode === null) {
        try { await state.client?.evaluate('window.windowControls.close()'); await Promise.race([state.exited, delay(15000)]); } catch {}
      }
      state.client?.close();
    }
    if (launches.some(state => state.child.exitCode === null)) throw new Error('Owned persistent window did not close; profile retained rather than force-deleted');
    await until(() => {
      if (!fs.existsSync(ownedRoot)) return true;
      try { fs.rmSync(ownedRoot, { recursive: true, force: false }); return true; }
      catch (error) { if (['EPERM', 'EBUSY', 'ENOTEMPTY'].includes(error.code)) return false; throw error; }
    }, 'owned persistent WebView cache release', 15000);
    report.cleanup = !fs.existsSync(ownedRoot);
  }
  assert.equal(report.cleanup, true);
  return report;
}

async function main() {
  assert.ok(fs.existsSync(executable));
  const fixture = await signalrFixture();
  try {
    const reports = [];
    for (const scenario of selectedScenario ? [selectedScenario] : admittedScenarios) reports.push(persistentAdmission ? await persistentCase(fixture) : await windowCase(fixture, scenario));
    console.log(JSON.stringify({ reports, methods: fixture.methods, productionServer: false, profiles: persistentAdmission ? 'owned temporary persistent restart only' : 'owned ephemeral only', recordings: false }, null, 2));
  } finally { await fixture.close(); }
}

void main().catch(error => { console.error(error.message); process.exitCode = 1; });
