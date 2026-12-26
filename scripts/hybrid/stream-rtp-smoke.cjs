const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const net = require('node:net');
const { randomBytes, createHash } = require('node:crypto');
const { spawn, spawnSync } = require('node:child_process');
const { once } = require('node:events');
const { setTimeout: delay } = require('node:timers/promises');
const { Server: WebSocketServer } = require(require.resolve('ws', { paths: [require.resolve('@microsoft/signalr')] }));

const root = path.resolve(__dirname, '../..');
const temporary = path.join(process.env.LOCALAPPDATA, 'Temp');
const executable = path.join(root, 'rust/target/debug/zabor-hybrid-prototype.exe');
const strings = require('../../src/renderer/src/locales/ru.json');
const user = (id, username, displayName) => ({ id, username, displayName, avatarColor: '#123abc', isOnline: true, isMuted: true, isDeafened: true, isServerMuted: true, isServerDeafened: true });
const sender = user('fixture-owner', 'fixture', 'Fixture Sender');
const receiver = user('fixture-peer', 'fixture_peer', 'Fixture Receiver');
const seal = () => { const bytes = fs.readFileSync(executable); return { bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') }; };

async function createStreamPairServer({ remoteControl = false, reconnect = null, activeStreamRejoin = false, channelSwitch = false } = {}) {
  assert.ok([null, 'channel', 'call'].includes(reconnect) && !(reconnect && remoteControl));
  const methods = [], errors = [], peers = new Map(), joined = new Map(), relays = [], userStates = [];
  const accounts = new Map([sender, receiver].map(entry => [entry.id, { ...entry }]));
  const enabled = new Set(), recovered = new Set();
  let held = null, holding = false, holdSettingsFor = null, heldSettings = null, recovery = null, call = null;
  let finishLeave = null;
  const channel = { id: 'fixture-channel', name: 'Fixture Channel', ownerId: sender.id, maxUsers: 8 };
  const channels = channelSwitch ? [channel, ...['B', 'C'].map(letter => ({
    ...channel, id: `fixture-channel-${letter.toLowerCase()}`, name: `Fixture Room ${letter}`,
  }))] : [channel];
  const other = id => id === sender.id ? receiver.id : sender.id;
  const member = id => ({ ...accounts.get(id), ...(joined.get(id) ?? {}),
    ...(call?.accepted && !call.suspended ? { currentCallUserId: other(id) } : {}) });
  const settings = id => ({ inputVolume: 0, outputVolume: 0, speechAnalyzer: false, noiseSuppression: false, nativeOnly: 'fixture-private',
    ...(reconnect ? { manualThresholdValue: id === sender.id ? (recovered.has(id) ? -38 : -44) : (recovered.has(id) ? -32 : -47) } : {}) });
  const paired = id => joined.has(id) || Boolean(call?.accepted && !call.suspended && peers.get(id)?.readyState === 1);
  const sameRoom = (left, right) => paired(left) && paired(right)
    && joined.get(left)?.currentChannelId === joined.get(right)?.currentChannelId;
  const server = http.createServer((request, response) => {
    if (request.method !== 'POST' || !request.url.startsWith('/zabor_v3/negotiate?')) { response.writeHead(404).end(); return; }
    response.setHeader('Content-Type', 'application/json');
    response.end(JSON.stringify({ connectionToken: 'owned-stream-pair-' + randomBytes(16).toString('hex'), negotiateVersion: 1, availableTransports: [{ transport: 'WebSockets', transferFormats: ['Text'] }] }));
  });
  const sockets = new WebSocketServer({ noServer: true, maxPayload: 8 * 1024 * 1024 });
  server.on('upgrade', (request, socket, head) => {
    if (!request.url.startsWith('/zabor_v3?id=')) { socket.destroy(); return; }
    sockets.handleUpgrade(request, socket, head, socket => sockets.emit('connection', socket));
  });
  const event = (socket, target, args) => { if (socket.readyState === 1) socket.send(JSON.stringify({ type: 1, target, arguments: args }) + '\x1e'); };
  const broadcast = (origin, target, args) => { for (const [id, socket] of peers) if (id !== origin && paired(id)) event(socket, target, args); };
  const setStreaming = (id, active) => {
    const state = accounts.get(id);
    state.isStreaming = active;
    state.streamQuality = active ? (remoteControl ? 'medium' : 'low') : null;
    state.allowRemoteControl = active && remoteControl;
    if (joined.has(id)) Object.assign(joined.get(id), { isStreaming: state.isStreaming, streamQuality: state.streamQuality, allowRemoteControl: state.allowRemoteControl });
    for (const [peer, socket] of peers) if (peer !== id && sameRoom(id, peer)) {
      event(socket, active ? 'UserStartedStreaming' : 'UserStoppedStreaming', active ? [id, state.streamQuality, remoteControl] : [id]);
    }
  };
  const finish = current => {
    const { socket, request, result, origin, after } = current;
    assert.equal(typeof request.invocationId, 'string');
    if (origin) assert.equal(peers.get(origin), socket);
    else assert.equal(request.target, 'CheckUserExists');
    if (request.target === 'StartStream') setStreaming(origin, true);
    if (request.target === 'StopStream') setStreaming(origin, false);
    socket.send(JSON.stringify({ type: 3, invocationId: request.invocationId, result }) + '\x1e');
    if (after) after();
  };
  sockets.on('connection', socket => {
    let handshake = false, identity = null;
    socket.on('message', bytes => {
      try {
        for (const item of bytes.toString().split('\x1e').filter(Boolean)) {
          const request = JSON.parse(item);
          if (!handshake) { assert.deepEqual(request, { protocol: 'json', version: 1 }); handshake = true; socket.send('{}\x1e'); continue; }
          if (request.type === 6) continue;
          assert.equal(request.type, 1);
          const args = request.arguments;
          assert.ok(Array.isArray(args));
          const method = request.target;
          if (!['CheckUserExists', 'Login', 'LoginAndResume'].includes(method)) assert.ok(identity && peers.get(identity.id) === socket, 'authenticated-pair-source-required');
          let result, after;
          if (method === 'Login' || method === 'LoginAndResume') {
            assert.equal(identity, null);
            assert.equal(args[1], 'fixture-only');
            identity = [sender, receiver].find(user => user.username === args[0]);
            assert.ok(identity && !peers.has(identity.id), 'unique-owned-pair-account-required');
            if (method === 'LoginAndResume') {
              assert.equal(reconnect, 'call'); assert.equal(args.length, 3);
              assert.ok(call?.suspended && recovery?.owner === identity.id && Date.now() < call.deadline);
              assert.equal(args[2], call.id);
            } else {
              assert.equal(args.length, 2);
              assert.ok(!call?.suspended || recovery?.owner !== identity.id);
            }
            peers.set(identity.id, socket);
            result = member(identity.id);
          }
          methods.push({ method, owner: identity?.id ?? null, terminal: request.invocationId !== undefined,
            ...(channelSwitch && (method === 'JoinChannel' || method === 'StartStream') ? { channel: args[0]?.channelId ?? joined.get(identity.id)?.currentChannelId } : {}) });
          switch (method) {
            case 'CheckUserExists': assert.equal(args.length, 1); result = [sender.username, receiver.username].includes(args[0]); break;
            case 'Login': case 'LoginAndResume': break;
            case 'EnableCallResume': enabled.add(identity.id); result = true; break;
            case 'Ping': assert.deepEqual(args, []); result = 0; break;
            case 'GetChannels': result = channels; break;
            case 'GetFriends': result = reconnect === 'call' ? [member(other(identity.id))] : []; break;
            case 'GetFriendRequests': case 'GetChannelInvites': result = []; break;
            case 'GetJokeOfTheDay': result = 'fixture joke'; break;
            case 'GetIceServers': result = { iceServers: [] }; break;
            case 'GetAudioSettings': result = JSON.stringify(settings(identity.id)); break;
            case 'SaveAudioSettings': {
              const value = JSON.parse(args[0]); assert.equal(value.outputVolume, 0); assert.equal(value.inputVolume, 0); result = true; break;
            }
            case 'JoinChannel': {
              const target = channels.find(room => room.id === args[0]?.channelId);
              assert.ok(target); assert.deepEqual(args, [{ channelId: target.id }]);
              const previous = joined.get(identity.id);
              assert.ok(channelSwitch || !previous);
              if (previous && previous.currentChannelId !== target.id) {
                if (previous.isStreaming) setStreaming(identity.id, false);
                broadcast(identity.id, 'UserLeftChannel', [identity.id, previous.currentChannelId]);
              }
              const current = { ...accounts.get(identity.id), currentChannelId: target.id };
              joined.set(identity.id, current);
              result = { channel: target, users: [...joined.values()].filter(user => user.currentChannelId === target.id) };
              if (previous?.currentChannelId !== target.id) broadcast(identity.id, 'UserJoinedChannel', [current, target.id]);
              break;
            }
            case 'StartCall': {
              assert.equal(reconnect, 'call');
              assert.deepEqual(args, [other(identity.id)]);
              assert.equal(call, null);
              const peer = peers.get(args[0]); assert.ok(peer && peer.readyState === 1);
              call = { id: randomBytes(16).toString('hex'), caller: identity.id, callee: args[0], accepted: false, suspended: false, deadline: 0 };
              result = true;
              after = () => event(peer, 'IncomingCall', [{ callerId: identity.id, callerName: identity.displayName }]);
              break;
            }
            case 'AcceptCall': {
              assert.equal(reconnect, 'call');
              assert.ok(call && !call.accepted && args.length === 1 && args[0] === call.caller && identity.id === call.callee);
              call.accepted = true;
              result = true;
              after = () => {
                const callerSocket = peers.get(call.caller);
                if (callerSocket) {
                  event(callerSocket, 'CallAccepted', [member(call.callee)]);
                  if (enabled.has(call.caller)) event(callerSocket, 'CallSession', [call.id]);
                }
                event(socket, 'CallStarted', [member(call.caller)]);
                if (enabled.has(call.callee)) event(socket, 'CallSession', [call.id]);
              };
              break;
            }
            case 'ResumeCall': {
              assert.equal(reconnect, 'call');
              assert.ok(call && args.length === 1 && args[0] === call.id);
              const peerId = other(identity.id);
              const peerSocket = peers.get(peerId);
              if (call.suspended && Date.now() < call.deadline && peerSocket?.readyState === 1) {
                call.suspended = false; call.deadline = 0; recovery = null;
                result = { state: 'resumed', peer: member(peerId) };
                after = () => event(peerSocket, 'CallResumed', [member(identity.id), call.id]);
              } else if (!call.suspended && call.accepted && peerSocket?.readyState === 1) {
                result = { state: 'resumed', peer: member(peerId) };
              } else if (call.suspended && Date.now() < call.deadline) {
                result = { state: 'pending' };
              } else {
                call = null; recovery = null;
                result = { state: 'ended' };
              }
              break;
            }
            case 'SendWebRTCOffer': case 'SendWebRTCAnswer': case 'SendIceCandidate': case 'SendStreamViewState': {
              assert.equal(request.invocationId, undefined);
              assert.equal(args.length, 2);
              if (reconnect === 'call' && call?.accepted && call.suspended && [call.caller, call.callee].includes(identity.id) && args[0] === other(identity.id)) continue;
              assert.ok(args[0] === other(identity.id), 'exact-joined-pair-target-required');
              if (!sameRoom(identity.id, args[0])) continue;
              assert.equal(typeof args[1], 'string'); assert.ok(args[1].length <= 8 * 1024 * 1024);
              if (method === 'SendStreamViewState') assert.ok(['preview', 'watching'].includes(args[1]));
              const target = peers.get(args[0]); assert.ok(target && target.readyState === 1);
              const destination = { SendWebRTCOffer: 'ReceiveWebRTCOffer', SendWebRTCAnswer: 'ReceiveWebRTCAnswer', SendIceCandidate: 'ReceiveIceCandidate', SendStreamViewState: 'ReceiveStreamViewState' }[method];
              relays.push({ method, from: identity.id, to: args[0], hasVideo: method !== 'SendStreamViewState' && /m=video/.test(args[1]), ...(method === 'SendStreamViewState' ? { state: args[1] } : {}) });
              event(target, destination, [identity.id, args[1]]); continue;
            }
            case 'StartStream': assert.equal(identity.id, sender.id); assert.ok(paired(identity.id)); assert.deepEqual(args, [remoteControl ? 'medium' : 'low']); result = true; break;
            case 'StopStream': assert.equal(identity.id, sender.id); assert.deepEqual(args, []); result = true; break;
            case 'SfuUnsubscribe': {
              assert.equal(request.invocationId, undefined); assert.equal(identity.id, receiver.id);
              assert.deepEqual(args, [sender.id]);
              continue;
            }
            case 'LeaveChannel': {
              assert.deepEqual(args, []);
              const leave = () => {
                if (accounts.get(identity.id).isStreaming) setStreaming(identity.id, false);
                const previous = joined.get(identity.id);
                if (joined.delete(identity.id)) broadcast(identity.id, 'UserLeftChannel', [identity.id, previous.currentChannelId]);
                if (request.invocationId !== undefined) finish({ socket, request, result: null, origin: identity.id });
              };
              if (activeStreamRejoin) {
                assert.equal(finishLeave, null);
                finishLeave = leave;
              } else leave();
              continue;
            }
            case 'EndCall': {
              assert.deepEqual(args, []); assert.equal(request.invocationId, undefined);
              if (call) {
                const old = call; call = null; recovery = null;
                const target = peers.get(other(identity.id));
                if (target) event(target, 'CallEnded', [old.id]);
              }
              continue;
            }
            case 'UpdateUserState': {
              assert.equal(request.invocationId, undefined);
              assert.equal(args.length, 1);
              const { userId, isMuted, isDeafened } = args[0];
              assert.equal(userId, identity.id);
              assert.equal(typeof isMuted, 'boolean'); assert.equal(typeof isDeafened, 'boolean');
              Object.assign(accounts.get(identity.id), { isMuted, isDeafened });
              if (joined.has(identity.id)) Object.assign(joined.get(identity.id), { isMuted, isDeafened });
              userStates.push({ userId, isMuted, isDeafened });
              broadcast(identity.id, 'UserStateChanged', [{ userId, isMuted, isDeafened }]);
              continue;
            }
            case 'SetSpeakingState': assert.equal(request.invocationId, undefined); continue;
            default: throw new Error('unexpected-owned-pair-method');
          }
          if (method === 'StartStream' && holding) { assert.equal(held, null); held = { socket, request, result, origin: identity.id }; continue; }
          if (method === 'GetAudioSettings' && holdSettingsFor === identity.id) { assert.equal(heldSettings, null); heldSettings = { socket, request, result, origin: identity.id }; continue; }
          if (request.invocationId !== undefined) finish({ socket, request, result, origin: identity?.id, after });
          else {
            assert.equal(method, 'StopStream');
            if (paired(identity.id)) setStreaming(identity.id, false);
          }
        }
      } catch (error) {
        errors.push(error.message === 'authenticated-pair-source-required' || error.message === 'exact-joined-pair-target-required' ? error.message : 'invalid-owned-pair-request');
        socket.close();
      }
    });
    socket.on('close', () => {
      if (!identity || peers.get(identity.id) !== socket) return;
      peers.delete(identity.id);
      Object.assign(accounts.get(identity.id), { isStreaming: false, streamQuality: null, allowRemoteControl: false });
      const previous = joined.get(identity.id);
      if (joined.delete(identity.id)) broadcast(identity.id, 'UserLeftChannel', [identity.id, previous.currentChannelId]);
      if (reconnect === 'call' && call?.accepted) {
        const fresh = !call.suspended;
        call.suspended = true;
        call.deadline = Date.now() + 45_000;
        recovery = { owner: identity.id };
        const peerSocket = peers.get(other(identity.id));
        if (fresh && peerSocket) event(peerSocket, 'CallSuspended', [call.id, 45_000]);
      }
    });
  });
  server.listen(0, '127.0.0.1'); await once(server, 'listening');
  return { endpoint: 'http://127.0.0.1:' + server.address().port + '/zabor_v3', methods, errors, relays, userStates,
    holdStart: () => { assert.equal(held, null); holding = true; }, held: () => held !== null,
    releaseStart: () => { assert.ok(held); const current = held; held = null; holding = false; finish(current); },
    leaveHeld: () => finishLeave !== null,
    releaseLeave: () => { assert.ok(finishLeave); const leave = finishLeave; finishLeave = null; leave(); },
    holdSettings: id => { assert.equal(heldSettings, null); holdSettingsFor = id; },
    settingsHeld: () => heldSettings !== null,
    releaseSettings: () => { assert.ok(heldSettings); const current = heldSettings; heldSettings = null; holdSettingsFor = null; finish(current); },
    disconnect: async id => {
      const target = peers.get(id); assert.ok(target);
      recovered.add(id);
      if (reconnect === 'channel') recovery = { owner: id };
      const closed = once(target, 'close');
      target.terminate();
      await closed;
    },
    callId: () => call?.id ?? null,
    callSuspended: () => Boolean(call?.suspended),
    close: async () => { for (const socket of sockets.clients) socket.terminate(); await new Promise(resolve => sockets.close(resolve)); await new Promise(resolve => server.close(resolve)); } };
}

async function availablePort() {
  const server = net.createServer().listen(0, '127.0.0.1'); await once(server, 'listening');
  const port = server.address().port; await new Promise(resolve => server.close(resolve)); return port;
}

async function connectPage(url, report) {
  const socket = new WebSocket(url); await once(socket, 'open');
  const pending = new Map(), errors = []; let next = 0;
  socket.addEventListener('message', event => {
    const message = JSON.parse(event.data);
    if (message.id) {
      const task = pending.get(message.id); if (!task) return;
      pending.delete(message.id); clearTimeout(task.timer);
      if (message.error) task.reject(new Error('stream-pair-cdp-error')); else task.resolve(message.result);
    } else if (message.method === 'Runtime.exceptionThrown') errors.push('webview-runtime-exception');
  });
  socket.addEventListener('close', () => { for (const task of pending.values()) { clearTimeout(task.timer); task.reject(new Error('stream-pair-cdp-closed')); } pending.clear(); });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++next, timer = setTimeout(() => { pending.delete(id); reject(new Error('stream-pair-cdp-timeout')); }, 15000);
    pending.set(id, { resolve, reject, timer }); socket.send(JSON.stringify({ id, method, params }));
  });
  await call('Runtime.enable');
  const evaluate = async expression => {
    const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (result.exceptionDetails) {
      const description = result.exceptionDetails.exception?.description ?? result.exceptionDetails.text ?? '';
      const safe = description.match(/rc-projection-rejected:[a-z0-9-]+|rc-[a-z0-9-]+/);
      throw new Error('stream-pair-evaluation-failed:' + report.stage + (safe ? ':' + safe[0] : ''));
    }
    return result.result.value;
  };
  const close = async () => {
    if (socket.readyState === WebSocket.CLOSED) return;
    const closed = once(socket, 'close', { signal: AbortSignal.timeout(3000) });
    socket.close();
    await closed;
  };
  return { evaluate, errors, close,
    labelButton: text => evaluate(`document.querySelector(${JSON.stringify('button[aria-label=' + JSON.stringify(text) + ']')}).click()`),
    button: text => evaluate(`[...document.querySelectorAll('button')].find(b=>b.innerText===${JSON.stringify(text)}).click()`),
    titleButton: text => evaluate(`document.querySelector(${JSON.stringify('button[title=' + JSON.stringify(text) + ']')}).click()`),
    input: (index, value) => evaluate(`(()=>{const e=[...document.querySelectorAll('.glass-modal input')][${index}];Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(e,${JSON.stringify(value)});e.dispatchEvent(new Event('input',{bubbles:true}));})()`) };
}

const observer = `(()=>{
  const original=window.__TAURI__, invoke=original.core.invoke;
  window.__streamPair={snapshot:null,captures:[],closes:[],interests:[],frames:{},failures:[],frameReplies:0,browserMediaCalls:0,rc:null,rcStarts:0,rcSelection:null,rcCleanup:null,rcFailure:null,status:[],voiceStatus:null,resumes:[],readSettings:[]};
  const streamStatus=({id,isStreaming,streamQuality,allowRemoteControl})=>({id,isStreaming,streamQuality,allowRemoteControl});
  window.__TAURI__={...original,core:{...original.core,invoke:(command,args)=>{
    const pending=invoke(command,args),trace=window.__streamPair;
    if(command==='account_action'&&['resume-session','read-settings'].includes(args?.request?.kind))void pending.then(value=>{
      if(args.request.kind==='resume-session')trace.resumes.push({generation:value.generation,eventSequence:value.eventSequence,hasData:Boolean(value.result?.data)});
      if(args.request.kind==='read-settings')trace.readSettings.push({generation:value.generation,manualThresholdValue:value.result?.settings?.manualThresholdValue??null});
    },()=>{});
    if(command==='account_events')void pending.then(batch=>{
      for(const {sequence,event} of batch?.events??[])if(event.kind==='user-status'){
        trace.status.push({sequence,...streamStatus(event.status)});if(trace.status.length>16)trace.status.shift();
      }
      if(batch?.voice)trace.voiceStatus={sequence:batch.voice.sequence,users:batch.voice.state.users.map(streamStatus)};
    },()=>{});
    if(['rc_state','rc_select','rc_action','rc_close_view'].includes(command))void pending.then(value=>{
      if(command==='rc_state')trace.rc=value;
      if(command==='rc_select')trace.rcSelection={context:args.context,request:args.request,reference:value};
      if(command==='rc_action'&&args.action.operation.kind==='start'&&value?.kind==='submitted')trace.rcStarts++;
      if(command==='rc_close_view')trace.rcCleanup=value;
    },error=>{if(command!=='rc_state'){const code=error instanceof Error?error.message:error;trace.rcFailure={command,code:/^rc-[a-z-]+$/.test(code)?code:'unclassified'};}});
    if(['stream_state','stream_capture','stream_interest','stream_close_view','stream_frame','stream_picker_list','stream_picker_pause'].includes(command))void pending.then(value=>{
      if(command==='stream_state')trace.snapshot=value;
      if(command==='stream_capture'){trace.captures.push({action:args.action,receipt:value});if(trace.captures.length>8)trace.captures.shift();}
      if(command==='stream_close_view'){trace.closes.push(value);if(trace.closes.length>16)trace.closes.shift();}
      if(command==='stream_interest'){trace.interests.push({interest:args.interest,receipt:value});if(trace.interests.length>32)trace.interests.shift();}
      if(command==='stream_frame'&&value instanceof ArrayBuffer&&value.byteLength>=64){const h=new DataView(value),f=i=>h.getUint32(i*4,true);trace.frameReplies++;trace.frames[f(5)]={sequence:f(7),sourceGeneration:f(6),width:f(8),height:f(9)};}
    },error=>{const codes=['invalid-native-stream-request','stale-native-stream-context','native-stream-busy','native-stream-unavailable','native-stream-generation-exhausted','native-stream-demand-hook-required','native-stream-capture-hook-required','native-stream-cleanup-hook-required','native-stream-timeout','native-stream-cleanup-incomplete','native-stream-sources-changed','native-stream-host-hidden'];const code=error instanceof Error?error.message:error;trace.failures.push({command,code:codes.includes(code)?code:'unclassified'});if(trace.failures.length>32)trace.failures.shift();});
    return pending;
  }}};
  if(window.__TAURI__.core.invoke===invoke)throw new Error('stream-pair-observer-unavailable');
  const denied=()=>{window.__streamPair.browserMediaCalls++;throw new Error('browser-media-forbidden')};
  navigator.mediaDevices.getUserMedia=denied;navigator.mediaDevices.enumerateDevices=denied;
  window.AudioContext=denied;window.webkitAudioContext=denied;window.RTCPeerConnection=denied;window.MediaStream=denied;
})()`;

const pixels = (owner, mode, after = null) => `(()=>{const c=document.querySelector('canvas[data-native-stream-owner="${owner}"][data-native-stream-mode="${mode}"]');return c ? window.__streamPairPixels(c,${JSON.stringify(after)}) : null;})()`;

function observeStreamPixels() {
  const latest = new WeakMap(), pending = new WeakMap();
  const sample = (canvas, backend, read) => {
    if (!(canvas instanceof HTMLCanvasElement) || !canvas.dataset.nativeStreamOwner || canvas.width < 16 || canvas.height < 8) return;
    const { width, height } = canvas;
    const left = 0, top = Math.max(0, Math.floor(height * 0.12) - 4), band = 8;
    const data = read(left, top, width, band), colors = new Set();
    let checksum = 0;
    for (let i = 0; i < data.length; i += 4) {
      const value = data[i] + data[i + 1] * 256 + data[i + 2] * 65536;
      if (colors.size < 64) colors.add(value);
      checksum = (Math.imul(checksum, 31) + value) >>> 0;
    }
    return { width, height, colors: colors.size, checksum, backend };
  };
  const onDraw = (canvas, backend, read) => {
    if (!canvas.dataset.nativeStreamOwner) return;
    const waiter = pending.get(canvas);
    const previous = latest.get(canvas);
    if (!waiter && previous && previous.width === canvas.width && previous.height === canvas.height) return;
    const value = sample(canvas, backend, read) ?? null;
    if (value) latest.set(canvas, value);
    if (waiter && value && (waiter.after === null || value.checksum !== waiter.after) && value.colors > 4) {
      pending.delete(canvas);
      waiter.resolve(value);
    }
  };
  const draw = WebGLRenderingContext.prototype.drawArrays;
  WebGLRenderingContext.prototype.drawArrays = function (...args) {
    draw.apply(this, args);
    onDraw(this.canvas, 'webgl1', (x, y, width, height) => {
      const data = new Uint8Array(width * height * 4);
      this.readPixels(x, this.drawingBufferHeight - y - height, width, height, this.RGBA, this.UNSIGNED_BYTE, data);
      return data;
    });
  };
  const put = CanvasRenderingContext2D.prototype.putImageData;
  CanvasRenderingContext2D.prototype.putImageData = function (image, ...args) {
    put.call(this, image, ...args);
    onDraw(this.canvas, '2d', (_x, y, width, height) => image.data.subarray(y * width * 4, (y + height) * width * 4));
  };
  window.__streamPairPixels = (canvas, after) => {
    if (!canvas.isConnected || pending.has(canvas)) return null;
    const previous = latest.get(canvas);
    if (after === null && previous?.colors > 4 && previous.width === canvas.width && previous.height === canvas.height) return previous;
    return new Promise(resolve => {
      let timer;
      const state = { after, resolve: value => { clearTimeout(timer); resolve(value); } };
      pending.set(canvas, state);
      timer = setTimeout(() => { if (pending.get(canvas) === state) pending.delete(canvas); resolve(null); }, 600);
    });
  };
}

async function main() {
  const args = process.argv.slice(2);
  const manualFocus = args[0] === '--local-rc-acceptance' && args[1] === '--manual-focus' && args.length === 2;
  const rcAcceptance = manualFocus || (args.length === 1 && args[0] === '--local-rc-acceptance');
  const reconnectMode = (args.length === 1 || (args.length === 2 && args[1] === '--no-wgc')) && args[0] === '--reconnect-channel'
    ? 'channel'
    : (args.length === 1 || (args.length === 2 && args[1] === '--no-wgc')) && args[0] === '--reconnect-call'
      ? 'call'
      : null;
  const noWgc = Boolean(reconnectMode && args[1] === '--no-wgc');
  const activeStreamRejoin = args.length === 1 && args[0] === '--active-stream-rejoin';
  const channelSwitch = args.length === 1 && args[0] === '--rapid-channel-switch';
  if (process.argv.length !== 2 && !rcAcceptance && !reconnectMode && !activeStreamRejoin && !channelSwitch) throw new Error('stream-rtp-smoke-arguments-rejected');
  const artifacts = fs.mkdtempSync(path.join(temporary, 'zabor-hybrid-media-rtp-'));
  const id = randomBytes(16).toString('hex'), title = 'zabor-hybrid-capture-' + id;
  const env = { ...process.env, PATH: path.join(root, 'rust/target/onnxruntime-win-x64-1.31.1/native') + path.delimiter + process.env.PATH, ZABOR_CAPTURE_FIXTURE_PROFILE: path.join(artifacts, 'fixture-profile') };
  delete env.ELECTRON_RUN_AS_NODE; delete env.ZABOR_CLIENT_SECRET; delete env.ZABOR_CLIENT_CHANNEL;
  const report = { scope: noWgc
    ? 'isolated sandbox non-WGC live WebView2 disconnect/reconnect, held GetAudioSettings, offline stream_close_view, view rebind, mute/deafen without card flicker, and picker connectivity verification; not WGC RTP pixels, RC, WAN, or installed acceptance'
    : 'actual owned-window ScreenCapture through two original native WebRTC peers and remote original-worker receiver into fixture-labelled React/WebView; not camera, SFU, WAN, production or installed acceptance', artifacts, fixtureId: id, checks: [], cycles: [], errors: [], cleanup: false };
  const clients = []; let capture, captureExit, identity, transport;
  const until = async (check, name, timeout = 15000) => {
    report.stage = name; const deadline = Date.now() + timeout;
    while (Date.now() < deadline) { const value = await check(); if (value) return value; await delay(50); }
    throw new Error('stream-pair-timeout:' + name);
  };
  const trace = entry => entry.page.evaluate('window.__streamPair');
  const nativeWindow = (entry, action) => {
    const result = spawnSync('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'rc-owned-window-control.py'), 'zabor-hybrid-stream-client-' + entry.fixtureId, action], { cwd: root, encoding: 'utf8', windowsHide: true, timeout: 10000 });
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  };
  const voice = async entry => {
    const reply = await entry.page.evaluate(`window.__TAURI__.core.invoke('account_action',{request:{kind:'voice-state',generation:${entry.generation}}}).then(value=>({state:value.result.state}),error=>({code:/^[a-z-]{1,64}$/.test(error?.code)?error.code:'invalid-reply'}))`);
    if (reply.code === 'busy') return null;
    if (reply.code) throw new Error('native-voice-state-unavailable:' + entry.user.id + ':' + reply.code);
    return reply.state;
  };
  const clickChannel = async (entry, name, switching = true) => {
    await entry.page.evaluate(`[...document.querySelectorAll('[role=button]')].find(e=>e.firstElementChild?.innerText===${JSON.stringify(name)}||e.innerText===${JSON.stringify(name)}).click()`);
    if (switching) await entry.page.button(strings.modals.switchChannel.switch);
  };
  const join = async (entry, name = 'Fixture Channel', id = 'fixture-channel') => {
    const previous = (await voice(entry))?.channelId;
    if (previous === id) return;
    await clickChannel(entry, name, Boolean(previous));
    await until(async () => (await voice(entry))?.channelId === id, 'native-channel-' + entry.user.id + '-' + id, 45000);
  };
  const launch = async account => {
    const fixtureId = randomBytes(16).toString('hex'), port = await availablePort();
    const child = spawn('cmd.exe', ['/d', '/c', executable, '--ui-prototype', '--screen=login', '--account-fixture', '--audio-fixture', '--stream-fixture', '--fixture-window=' + identity.windowId, '--fixture-title=' + title],
      { cwd: root, env: { ...env, ZABOR_HYBRID_FIXTURE_ID: fixtureId, ZABOR_HYBRID_TEST_SERVER_URL: transport.endpoint, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + port + ' --remote-debugging-address=127.0.0.1' }, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
    const entry = { child, exited: once(child, 'exit'), fixtureId, user: account, nativeErrors: [], page: null };
    clients.push(entry); child.stdout.resume(); let nativeOutput = '';
    child.stderr.on('data', bytes => {
      const lines = (nativeOutput + bytes.toString()).slice(-8192).split(/\r?\n/); nativeOutput = lines.pop();
      for (const line of lines) {
        if (/^[a-z][a-z0-9-]+$/.test(line)) entry.nativeErrors.push(line);
        const panic = line.match(/panicked at ([a-zA-Z0-9_ .:\/\\-]+:\d+:\d+):/); if (panic) entry.nativeErrors.push('panic:' + panic[1]);
      }
    });
    const target = await until(async () => {
      if (child.exitCode !== null) throw new Error('owned-stream-pair-early-exit');
      try { return (await (await fetch('http://127.0.0.1:' + port + '/json/list', { signal: AbortSignal.timeout(1000) })).json()).find(t => t.type === 'page' && t.url.startsWith('http://tauri.localhost/')); } catch { return null; }
    }, 'native-webview-' + account.id);
    entry.page = await connectPage(target.webSocketDebuggerUrl, report);
    await until(() => entry.page.evaluate('!!document.querySelector("[data-hybrid-prototype]") && document.querySelectorAll(".glass-modal input").length>=2'), 'original-login-' + account.id);
    const info = await entry.page.evaluate('window.__TAURI__.core.invoke("probe_info")');
    assert.equal(info.mode, 'ui-prototype'); assert.equal(info.streamFixture, true); assert.equal(info.audioFixture, true); assert.equal(info.accountFixture, true);
    assert.equal(await entry.page.evaluate('window.__TAURI__.core.invoke("probe_start",{width:640,height:360}).then(()=>false,()=>true)'), true);
    await entry.page.evaluate(observer);
    await entry.page.evaluate(`(${observeStreamPixels.toString()})()`);
    await entry.page.input(0, account.username); await entry.page.input(1, 'fixture-only'); await entry.page.button(strings.auth.continue);
    await until(() => entry.page.evaluate('!document.querySelector(".glass-modal input[type=password]") && document.body.innerText.includes("Fixture Channel")'), 'authenticated-native-owner-' + account.id);
    const settings = await entry.page.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"read-settings"}})'); entry.generation = settings.generation;
    const applied = await entry.page.evaluate(`window.__TAURI__.core.invoke('audio_action',{generation:${entry.generation},request:{kind:'set-user-state',muted:true,deafened:true}})`);
    assert.equal(applied.result.state.muted, true); assert.equal(applied.result.state.deafened, true);
    return entry;
  };
  const openPicker = async entry => {
    await until(() => entry.page.evaluate(`!!document.querySelector(${JSON.stringify('button[title=' + JSON.stringify(strings.stream.startHint) + ']')})`), 'original-start-stream-button');
    await entry.page.titleButton(strings.stream.startHint);
    await until(() => entry.page.evaluate(`document.querySelector('.glass-modal h2')?.innerText===${JSON.stringify(strings.stream.pickerTitle)}`), 'original-stream-picker');
    assert.equal(await entry.page.evaluate('document.querySelectorAll("canvas[data-native-picker-source]").length'), 0);
    await entry.page.button(strings.stream.apps);
    await until(() => entry.page.evaluate('document.querySelectorAll("canvas[data-native-picker-source]").length===1'), 'exact-owned-source');
    assert.equal(await entry.page.evaluate('document.querySelector("canvas[data-native-picker-source]").getAttribute("aria-label")'), title);
    await until(() => entry.page.evaluate('document.querySelector("canvas[data-native-picker-source]").width>1'), 'real-owned-preview');
    await entry.page.evaluate('document.querySelector("canvas[data-native-picker-source]").closest("button").click()');
    await until(() => entry.page.evaluate('document.querySelectorAll(".glass-modal input[type=checkbox]").length===2'), 'source-options');
    await entry.page.evaluate('(()=>{for(const e of document.querySelectorAll(".glass-modal input[type=checkbox]"))if(e.checked)e.click()})()');
    assert.equal(await entry.page.evaluate('[...document.querySelectorAll(".glass-modal input[type=checkbox]")].some(e=>e.checked)'), false);
    if (rcAcceptance) {
      await entry.page.evaluate('(()=>{const e=[...document.querySelectorAll(".glass-modal input[type=checkbox]")].at(-1);if(e.disabled)throw new Error("host-consent-unavailable");e.click();})()');
      assert.deepEqual(await entry.page.evaluate('[...document.querySelectorAll(".glass-modal input[type=checkbox]")].map(e=>e.checked)'), [false, true]);
    }
  };
  const pickerHasNoConnectivityError = async entry => {
    const messages = [strings.main.connection.noConnection, strings.main.connection.reconnecting, strings.main.connection.clientRejectedTitle, strings.validation.connectionError, strings.toasts.streamStartFailed];
    const visible = await entry.page.evaluate(`(()=>{const text=document.body.innerText;return ${JSON.stringify(messages)}.some(message=>text.includes(message));})()`);
    assert.equal(visible, false, 'unexpected-picker-connection-or-start-error');
  };
  try {
    report.executable = seal();
    capture = spawn('cmd.exe', ['/d', '/c', require('electron'), path.join(__dirname, 'capture-fixture.cjs'), '--capture-fixture=' + id, '--fixture-size=1280x720', '--fixture-borderless', '--fixture-unthrottled', '--fixture-no-cadence'], { cwd: root, env, stdio: ['pipe', 'pipe', 'pipe'] });
    captureExit = once(capture, 'exit'); capture.stdin.on('error', () => {}); capture.stderr.resume();
    identity = await new Promise((resolve, reject) => {
      let buffer = ''; const timer = setTimeout(() => reject(new Error('owned-rtp-capture-startup-timeout')), 15000);
      capture.stdout.on('data', bytes => {
        const lines = (buffer + bytes.toString()).split('\n'); buffer = lines.pop();
        for (const line of lines) if (line.startsWith('{')) { try { const value = JSON.parse(line); if (value.state === 'capture-fixture-ready') { clearTimeout(timer); resolve(value); } } catch {} }
      });
      capture.once('exit', () => { clearTimeout(timer); reject(new Error('owned-rtp-capture-early-exit')); });
    });
    assert.equal(identity.title, title); assert.match(identity.windowId, /^[1-9]\d*$/);
    transport = await createStreamPairServer({ remoteControl: rcAcceptance, reconnect: reconnectMode, activeStreamRejoin, channelSwitch });
    const first = await launch(sender), second = await launch(receiver);
    if (channelSwitch) {
      await join(first); await join(second);
      await until(async () => (await trace(first)).snapshot?.context.voice.id === 'fixture-channel', 'initial-channel-stream-view');
      await openPicker(first);
      await first.page.button(strings.stream.confirm);
      const original = await until(async () => (await trace(first)).captures.find(row => row.receipt.kind === 'started'), 'initial-channel-stream-start');
      await until(() => second.page.evaluate(pixels(sender.id, 'thumbnail')), 'initial-channel-stream-pixels');
      const rooms = [['Fixture Channel', 'fixture-channel'], ['Fixture Room B', 'fixture-channel-b'], ['Fixture Room C', 'fixture-channel-c']];
      const switches = [[1, 2, 1], [0, 1, 2]];
      let previous = original.receipt.context;
      for (const [cycle, sequence] of switches.entries()) {
        const [name, id] = rooms[sequence.at(-1)];
        for (const index of sequence.slice(0, -1)) await join(first, ...rooms[index]);
        const originalStarts = (await trace(first)).captures.filter(row => row.receipt.kind === 'started').length;
        const originalStops = (await trace(first)).captures.filter(row => row.receipt.kind === 'stopped').length;
        await join(second, name, id);
        const began = Date.now();
        await clickChannel(first, name);
        await openPicker(first);
        await pickerHasNoConnectivityError(first);
        await first.page.button(strings.stream.confirm);
        const started = await until(async () => {
          const value = await trace(first); report.lastSender = value;
          const starts = value.captures.filter(row => row.receipt.kind === 'started');
          return starts.length > originalStarts ? starts.at(-1) : null;
        }, 'start-stream-after-channel-hops-' + cycle);
        const switchToStreamMs = Date.now() - began;
        assert.equal(started.receipt.context.voice.id, id);
        assert.ok(started.receipt.context.viewGeneration > previous.viewGeneration);
        previous = started.receipt.context;
        const remote = await until(async () => {
          const value = await trace(second); report.lastRemote = value;
          return value.snapshot?.context.voice.id === id && value.snapshot.sources.some(source => source.peer === sender.id)
            && second.page.evaluate(pixels(sender.id, 'thumbnail'));
        }, 'destination-channel-stream-pixels-' + cycle);
        assert.ok(remote.colors > 4);
        await first.page.titleButton(strings.stream.stopHint);
        await until(async () => (await trace(first)).captures.filter(row => row.receipt.kind === 'stopped').length > originalStops, 'stop-stream-after-channel-hops-' + cycle);
        await until(async () => (await trace(second)).snapshot?.sources.length === 0, 'destination-channel-stream-retired-' + cycle);
        report.cycles.push({ destination: id, switchToStreamMs, viewGeneration: previous.viewGeneration });
      }
      assert.deepEqual(transport.methods.filter(row => row.method === 'StartStream').map(row => row.channel), ['fixture-channel', 'fixture-channel-b', 'fixture-channel-c']);
      assert.deepEqual(transport.errors, []);
      for (const entry of clients) {
        assert.deepEqual(entry.page.errors, []);
        assert.deepEqual(entry.nativeErrors, []);
      }
      report.checks.push('two destination channels: real picker, terminal start/stop receipts, and decoded peer video after rapid switches');
    } else if (reconnectMode) {
      report.reconnectMode = reconnectMode;
      report.noWgc = noWgc;
      const loading = entry => entry.page.evaluate('!![...document.querySelectorAll("h1")].find(node=>node.textContent==="ZABOR" && node.closest(".opacity-100"))');
      const verifyPickerNoConnectivityError = async entry => {
        await entry.page.titleButton(strings.stream.startHint);
        await until(() => entry.page.evaluate(`document.querySelector('.glass-modal h2')?.innerText===${JSON.stringify(strings.stream.pickerTitle)}`), 'original-stream-picker');
        await entry.page.button(strings.stream.apps);
        await until(() => entry.page.evaluate('document.querySelectorAll("canvas[data-native-picker-source]").length===1'), 'exact-owned-source');
        assert.equal(await entry.page.evaluate('document.querySelector("canvas[data-native-picker-source]").getAttribute("aria-label")'), title);
        await pickerHasNoConnectivityError(entry);
        await entry.page.evaluate('document.querySelector(".glass-modal h2").parentElement.querySelector("button").click()');
        await until(() => entry.page.evaluate('!document.querySelector(".glass-modal h2")'), 'picker-closed');
      };
      const startAndWatch = async (cycleLabel, focusReceiver = true) => {
        await openPicker(first);
        await pickerHasNoConnectivityError(first);
        await first.page.button(strings.stream.confirm);
        await until(async () => {
          const value = await trace(first);
          const failure = value.failures.find(row => row.command === 'stream_capture');
          if (failure) throw new Error('original-native-capture-refused:' + failure.code);
          return first.page.evaluate('!document.querySelector(".glass-modal h2")')
            .then(closed => closed && value.snapshot?.sharing ? value.snapshot : null);
        }, 'sender-started-' + cycleLabel);
        const remote = await until(async () => {
          const value = await trace(second); report.lastRemote = value;
          return value.snapshot?.context.owner === receiver.id && value.snapshot.sources.length === 1 && value.snapshot.sources[0].peer === sender.id ? value.snapshot : null;
        }, 'remote-registered-' + cycleLabel);
        const thumbnail = await until(() => second.page.evaluate(pixels(sender.id, 'thumbnail')), 'remote-thumbnail-' + cycleLabel);
        assert.ok(thumbnail.colors > 4);
        if (focusReceiver) {
          await second.page.evaluate(`document.querySelector('canvas[data-native-stream-owner="${sender.id}"][data-native-stream-mode=thumbnail]').closest('div.cursor-pointer').click()`);
          const live = await until(() => second.page.evaluate(pixels(sender.id, 'live')), 'remote-live-' + cycleLabel);
          assert.ok(live.colors > 4);
          await until(() => second.page.evaluate(pixels(sender.id, 'live', live.checksum)), 'remote-live-changing-' + cycleLabel);
        }
        return remote;
      };
      const verifyRecoveredPeers = async (label, expectedCallId = null) => until(async () => {
        const states = await Promise.all(clients.map(voice)); report.lastVoice = states;
        return states.every((s, i) => (expectedCallId ? s?.callId === clients[1 - i].user.id && s.accepted === true : s?.channelId === 'fixture-channel')
          && s.peers.some(p => p.id === clients[1 - i].user.id && p.connection === 'connected')) ? states : null;
      }, label, 60000);
      if (reconnectMode === 'channel') {
        await join(first); await join(second);
        await verifyRecoveredPeers('initial-channel-peers-connected');
        await until(() => first.page.evaluate('document.body.innerText.includes("Fixture Receiver")'), 'sender-sees-receiver-card');
        await first.page.evaluate(`(()=>{window.__peerDisappeared=false;window.__peerObserver=new MutationObserver(()=>{if(!document.body.innerText.includes("Fixture Receiver"))window.__peerDisappeared=true;});window.__peerObserver.observe(document.body,{childList:true,subtree:true,characterData:true});})()`);
        for (const muted of [true, false, true]) {
          const statesBefore = transport.userStates.length;
          const toggle = await second.page.evaluate(`window.__TAURI__.core.invoke('audio_action',{generation:${second.generation},request:{kind:'set-user-state',muted:${muted},deafened:false}})`);
          assert.equal(toggle.result.state.muted, muted); assert.equal(toggle.result.state.deafened, false);
          await until(() => transport.userStates.slice(statesBefore).some(s => s.userId === receiver.id && s.isMuted === muted && s.isDeafened === false), 'receiver-mute-toggles-sent-to-hub');
        }
        assert.equal(await first.page.evaluate('window.__peerObserver?.disconnect();window.__peerDisappeared'), false);
        if (noWgc) {
          const initialFirstView = await until(async () => {
            const value = await trace(first);
            return value.snapshot?.context.owner === sender.id && value.snapshot.context.viewGeneration >= 1 ? value.snapshot : null;
          }, 'initial-sender-view-channel');
          const initialRemote = await until(async () => {
            const value = await trace(second);
            return value.snapshot?.context.owner === receiver.id && value.snapshot.context.viewGeneration >= 1 ? value.snapshot : null;
          }, 'initial-receiver-view-channel');
          await verifyPickerNoConnectivityError(first);
          const closesBeforeReceiver = (await trace(second)).closes.length;
          const readsBeforeReceiver = (await trace(second)).readSettings.length;
          transport.holdSettings(receiver.id);
          await transport.disconnect(receiver.id);
          await until(() => loading(second), 'receiver-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(second);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'stream-close-view-must-not-fail-on-disconnect');
            return value.closes.length > closesBeforeReceiver && value.closes.at(-1)?.cleanupComplete === true;
          }, 'receiver-offline-stream-close-view-cleanup');
          await until(transport.settingsHeld, 'receiver-held-get-audio-settings-during-reconnect', 20000);
          assert.equal(await loading(second), true);
          transport.releaseSettings();
          await until(async () => !(await loading(second)) && await second.page.evaluate('document.body.innerText.includes("Fixture Channel")'), 'receiver-loading-hidden-after-settings', 20000);
          await until(async () => (await trace(second)).readSettings.length > readsBeforeReceiver, 'receiver-post-reconnect-read-settings');
          assert.equal((await trace(second)).readSettings.at(-1).manualThresholdValue, -32);
          const receiverUserState = await second.page.evaluate(`window.__TAURI__.core.invoke('audio_action',{generation:${second.generation},request:{kind:'user-state'}})`);
          assert.equal(receiverUserState.result.state.muted, true); assert.equal(receiverUserState.result.state.deafened, false);
          await verifyRecoveredPeers('channel-peers-reconnected-after-receiver-drop');
          const reboundRemote = await until(async () => {
            const value = await trace(second);
            return value.snapshot?.context.viewGeneration > initialRemote.context.viewGeneration ? value.snapshot : null;
          }, 'receiver-rebound-stream-view-after-channel-reconnect');
          const closesBeforeSender = (await trace(first)).closes.length;
          const readsBeforeSender = (await trace(first)).readSettings.length;
          transport.holdSettings(sender.id);
          await transport.disconnect(sender.id);
          await until(() => loading(first), 'sender-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(first);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'sender-stream-close-view-must-not-fail');
            return value.closes.length > closesBeforeSender && value.closes.at(-1)?.cleanupComplete === true;
          }, 'sender-offline-view-close');
          await until(transport.settingsHeld, 'sender-held-get-audio-settings-during-reconnect', 20000);
          assert.equal(await loading(first), true);
          transport.releaseSettings();
          await until(async () => !(await loading(first)) && await first.page.evaluate('document.body.innerText.includes("Fixture Channel")'), 'sender-loading-hidden-after-settings', 20000);
          await until(async () => (await trace(first)).readSettings.length > readsBeforeSender, 'sender-post-reconnect-read-settings');
          assert.equal((await trace(first)).readSettings.at(-1).manualThresholdValue, -38);
          await verifyRecoveredPeers('channel-peers-reconnected-after-sender-drop');
          const reboundSender = await until(async () => {
            const value = await trace(first);
            return value.snapshot?.context.viewGeneration > initialFirstView.context.viewGeneration ? value.snapshot : null;
          }, 'sender-rebound-stream-view-after-channel-reconnect');
          await verifyPickerNoConnectivityError(first);
          report.cycles.push({ noWgc: true, peerMuteNoFlicker: true, pickerConnectivityOk: true, receiverInitialView: initialRemote.context, receiverReboundView: reboundRemote.context, senderInitialView: initialFirstView.context, senderReboundView: reboundSender.context, cleanupAfterDisconnect: true });
        } else {
          const initialRemote = await startAndWatch('before-channel-disconnect');
          const closesBeforeReceiver = (await trace(second)).closes.length;
          const readsBeforeReceiver = (await trace(second)).readSettings.length;
          transport.holdSettings(receiver.id);
          await transport.disconnect(receiver.id);
          await until(() => loading(second), 'receiver-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(second);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'stream-close-view-must-not-fail-on-disconnect');
            return value.closes.length > closesBeforeReceiver && value.closes.at(-1)?.cleanupComplete === true;
          }, 'receiver-offline-stream-close-view-cleanup');
          await until(transport.settingsHeld, 'receiver-held-get-audio-settings-during-reconnect', 20000);
          assert.equal(await loading(second), true);
          transport.releaseSettings();
          await until(async () => !(await loading(second)) && await second.page.evaluate('document.body.innerText.includes("Fixture Channel")'), 'receiver-loading-hidden-after-settings', 20000);
          await until(async () => (await trace(second)).readSettings.length > readsBeforeReceiver, 'receiver-post-reconnect-read-settings');
          assert.equal((await trace(second)).readSettings.at(-1).manualThresholdValue, -32);
          const receiverUserState = await second.page.evaluate(`window.__TAURI__.core.invoke('audio_action',{generation:${second.generation},request:{kind:'user-state'}})`);
          assert.equal(receiverUserState.result.state.muted, true); assert.equal(receiverUserState.result.state.deafened, false);
          await verifyRecoveredPeers('channel-peers-reconnected-after-receiver-drop');
          const reboundRemote = await until(async () => {
            const value = await trace(second);
            return value.snapshot?.context.viewGeneration > initialRemote.context.viewGeneration ? value.snapshot : null;
          }, 'receiver-rebound-stream-view-after-channel-reconnect');
          assert.equal((await trace(second)).failures.some(f => f.command === 'stream_close_view'), false);
          const closesBeforeSender = (await trace(first)).closes.length;
          const readsBeforeSender = (await trace(first)).readSettings.length;
          transport.holdSettings(sender.id);
          await transport.disconnect(sender.id);
          await until(() => loading(first), 'sender-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(first);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'sender-stream-close-view-must-not-fail-while-sharing');
            return value.closes.length > closesBeforeSender && value.closes.at(-1)?.cleanupComplete === true;
          }, 'sender-offline-capture-stop-and-view-close');
          await until(transport.settingsHeld, 'sender-held-get-audio-settings-during-reconnect', 20000);
          assert.equal(await loading(first), true);
          transport.releaseSettings();
          await until(async () => !(await loading(first)) && await first.page.evaluate('document.body.innerText.includes("Fixture Channel")'), 'sender-loading-hidden-after-settings', 20000);
          await until(async () => (await trace(first)).readSettings.length > readsBeforeSender, 'sender-post-reconnect-read-settings');
          assert.equal((await trace(first)).readSettings.at(-1).manualThresholdValue, -38);
          await verifyRecoveredPeers('channel-peers-reconnected-after-sender-drop');
          const finalRemote = await startAndWatch('after-channel-reconnect');
          assert.ok(finalRemote.context.viewGeneration >= reboundRemote.context.viewGeneration);
          const capturesBeforeStop = (await trace(first)).captures.length;
          await first.page.titleButton(strings.stream.stopHint);
          await until(async () => (await trace(first)).captures.length > capturesBeforeStop && (await trace(first)).captures.at(-1).receipt.kind === 'stopped', 'channel-reconnect-terminal-stop');
          await until(async () => (await trace(second)).snapshot?.sources.length === 0, 'channel-reconnect-remote-retired');
          await verifyRecoveredPeers('channel-peers-preserved-after-stop');
          report.cycles.push({ receiverInitialView: initialRemote.context, receiverReboundView: reboundRemote.context, finalRemoteView: finalRemote.context, cleanupAfterDisconnect: true });
        }
      } else {
        const started = await first.page.evaluate(`window.__TAURI__.core.invoke('account_action',{request:{kind:'voice',generation:${first.generation},action:{kind:'call',id:${JSON.stringify(receiver.id)}}}})`);
        assert.equal(started.result.result.kind, 'calling');
        await until(() => second.page.evaluate(`document.querySelector('.glass-modal h2')?.innerText===${JSON.stringify(sender.displayName)}`), 'receiver-incoming-call-modal');
        const accepted = await second.page.evaluate(`window.__TAURI__.core.invoke('account_action',{request:{kind:'voice',generation:${second.generation},action:{kind:'answer',id:${JSON.stringify(sender.id)},accept:true}}})`);
        assert.equal(accepted.result.result.kind, 'calling');
        await verifyRecoveredPeers('initial-call-peers-connected', true);
        const activeCallId = transport.callId();
        assert.match(activeCallId, /^[0-9a-f]{32}$/);
        if (noWgc) {
          const initialFirstView = await until(async () => {
            const value = await trace(first);
            return value.snapshot?.context.owner === sender.id && value.snapshot.context.viewGeneration >= 1 ? value.snapshot : null;
          }, 'initial-sender-view-call');
          const initialRemote = await until(async () => {
            const value = await trace(second);
            return value.snapshot?.context.owner === receiver.id && value.snapshot.context.viewGeneration >= 1 ? value.snapshot : null;
          }, 'initial-receiver-view-call');
          await verifyPickerNoConnectivityError(first);
          const closesBeforeReceiver = (await trace(second)).closes.length;
          const readsBeforeReceiver = (await trace(second)).readSettings.length;
          transport.holdSettings(receiver.id);
          await transport.disconnect(receiver.id);
          await until(() => loading(second), 'receiver-call-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(second);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'call-receiver-stream-close-view-must-not-fail');
            return value.closes.length > closesBeforeReceiver && value.closes.at(-1)?.cleanupComplete === true;
          }, 'call-receiver-offline-stream-close-view-cleanup');
          await until(transport.settingsHeld, 'receiver-call-held-get-audio-settings', 20000);
          assert.equal(await loading(second), true);
          assert.ok(transport.methods.some(m => m.method === 'LoginAndResume' && m.owner === receiver.id));
          transport.releaseSettings();
          await until(async () => !(await loading(second)), 'receiver-call-loading-hidden', 20000);
          await until(async () => (await trace(second)).readSettings.length > readsBeforeReceiver, 'receiver-call-post-reconnect-read-settings');
          assert.equal((await trace(second)).readSettings.at(-1).manualThresholdValue, -32);
          await verifyRecoveredPeers('call-peers-reconnected-after-receiver-drop', true);
          const resumesAfterReceiver = await until(() => !transport.callSuspended() && transport.methods.filter(m => m.method === 'ResumeCall').length, 'call-resumed-after-receiver-drop');
          assert.ok(resumesAfterReceiver > 0);
          const reboundRemote = await until(async () => {
            const value = await trace(second);
            return value.snapshot?.context.viewGeneration > initialRemote.context.viewGeneration ? value.snapshot : null;
          }, 'receiver-rebound-stream-view-after-call-reconnect');
          const closesBeforeSender = (await trace(first)).closes.length;
          const readsBeforeSender = (await trace(first)).readSettings.length;
          transport.holdSettings(sender.id);
          await transport.disconnect(sender.id);
          await until(() => loading(first), 'sender-call-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(first);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'call-sender-stream-close-view-must-not-fail');
            return value.closes.length > closesBeforeSender && value.closes.at(-1)?.cleanupComplete === true;
          }, 'call-sender-offline-view-close');
          await until(transport.settingsHeld, 'sender-call-held-get-audio-settings', 20000);
          assert.equal(await loading(first), true);
          assert.ok(transport.methods.some(m => m.method === 'LoginAndResume' && m.owner === sender.id));
          transport.releaseSettings();
          await until(async () => !(await loading(first)), 'sender-call-loading-hidden', 20000);
          await until(async () => (await trace(first)).readSettings.length > readsBeforeSender, 'sender-call-post-reconnect-read-settings');
          assert.equal((await trace(first)).readSettings.at(-1).manualThresholdValue, -38);
          await verifyRecoveredPeers('call-peers-reconnected-after-sender-drop', true);
          await until(() => !transport.callSuspended() && transport.methods.filter(m => m.method === 'ResumeCall').length > resumesAfterReceiver, 'call-resumed-after-sender-drop');
          const reboundSender = await until(async () => {
            const value = await trace(first);
            return value.snapshot?.context.viewGeneration > initialFirstView.context.viewGeneration ? value.snapshot : null;
          }, 'sender-rebound-stream-view-after-call-reconnect');
          await verifyPickerNoConnectivityError(first);
          report.cycles.push({ noWgc: true, pickerConnectivityOk: true, callId: activeCallId, receiverInitialView: initialRemote.context, receiverReboundView: reboundRemote.context, senderInitialView: initialFirstView.context, senderReboundView: reboundSender.context, cleanupAfterDisconnect: true });
        } else {
          const initialRemote = await startAndWatch('before-call-disconnect');
          const closesBeforeReceiver = (await trace(second)).closes.length;
          const readsBeforeReceiver = (await trace(second)).readSettings.length;
          transport.holdSettings(receiver.id);
          await transport.disconnect(receiver.id);
          await until(() => loading(second), 'receiver-call-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(second);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'call-receiver-stream-close-view-must-not-fail');
            return value.closes.length > closesBeforeReceiver && value.closes.at(-1)?.cleanupComplete === true;
          }, 'call-receiver-offline-stream-close-view-cleanup');
          await until(transport.settingsHeld, 'receiver-call-held-get-audio-settings', 20000);
          assert.equal(await loading(second), true);
          assert.ok(transport.methods.some(m => m.method === 'LoginAndResume' && m.owner === receiver.id));
          transport.releaseSettings();
          await until(async () => !(await loading(second)), 'receiver-call-loading-hidden', 20000);
          await until(async () => (await trace(second)).readSettings.length > readsBeforeReceiver, 'receiver-call-post-reconnect-read-settings');
          assert.equal((await trace(second)).readSettings.at(-1).manualThresholdValue, -32);
          await verifyRecoveredPeers('call-peers-reconnected-after-receiver-drop', true);
          const resumesAfterReceiver = await until(() => !transport.callSuspended() && transport.methods.filter(m => m.method === 'ResumeCall').length, 'call-resumed-after-receiver-drop');
          assert.ok(resumesAfterReceiver > 0);
          const reboundRemote = await until(async () => {
            const value = await trace(second);
            return value.snapshot?.context.viewGeneration > initialRemote.context.viewGeneration ? value.snapshot : null;
          }, 'receiver-rebound-stream-view-after-call-reconnect');
          const closesBeforeSender = (await trace(first)).closes.length;
          const readsBeforeSender = (await trace(first)).readSettings.length;
          transport.holdSettings(sender.id);
          await transport.disconnect(sender.id);
          await until(() => loading(first), 'sender-call-loading-overlay-on-disconnect');
          await until(async () => {
            const value = await trace(first);
            assert.equal(value.failures.some(f => f.command === 'stream_close_view'), false, 'call-sender-stream-close-view-must-not-fail-while-sharing');
            return value.closes.length > closesBeforeSender && value.closes.at(-1)?.cleanupComplete === true;
          }, 'call-sender-offline-capture-stop-and-view-close');
          await until(transport.settingsHeld, 'sender-call-held-get-audio-settings', 20000);
          assert.equal(await loading(first), true);
          assert.ok(transport.methods.some(m => m.method === 'LoginAndResume' && m.owner === sender.id));
          transport.releaseSettings();
          await until(async () => !(await loading(first)), 'sender-call-loading-hidden', 20000);
          await until(async () => (await trace(first)).readSettings.length > readsBeforeSender, 'sender-call-post-reconnect-read-settings');
          assert.equal((await trace(first)).readSettings.at(-1).manualThresholdValue, -38);
          await verifyRecoveredPeers('call-peers-reconnected-after-sender-drop', true);
          await until(() => !transport.callSuspended() && transport.methods.filter(m => m.method === 'ResumeCall').length > resumesAfterReceiver, 'call-resumed-after-sender-drop');
          const finalRemote = await startAndWatch('after-call-reconnect');
          assert.ok(finalRemote.context.viewGeneration >= reboundRemote.context.viewGeneration);
          const capturesBeforeStop = (await trace(first)).captures.length;
          await first.page.titleButton(strings.stream.stopHint);
          await until(async () => (await trace(first)).captures.length > capturesBeforeStop && (await trace(first)).captures.at(-1).receipt.kind === 'stopped', 'call-reconnect-terminal-stop');
          await until(async () => (await trace(second)).snapshot?.sources.length === 0, 'call-reconnect-remote-retired');
          await verifyRecoveredPeers('call-peers-preserved-after-stop', true);
          report.cycles.push({ callId: activeCallId, receiverInitialView: initialRemote.context, receiverReboundView: reboundRemote.context, finalRemoteView: finalRemote.context, cleanupAfterDisconnect: true });
        }
      }
      for (const entry of clients) {
        const value = await trace(entry);
        assert.equal(value.browserMediaCalls, 0);
        assert.equal(value.failures.some(f => f.command === 'stream_close_view' || f.code === 'native-stream-unavailable'), false);
        assert.deepEqual(entry.page.errors, []);
        assert.deepEqual(entry.nativeErrors, []);
      }
      assert.deepEqual(transport.errors, []);
      report.checks.push('verified live disconnect/loading-screen reconnect/settings/stream-rebind for ' + reconnectMode);
    } else {
    await join(first); await join(second);
    await until(async () => {
      const states = await Promise.all(clients.map(voice)); report.lastVoice = states;
      return states.every((s, i) => s?.peers.some(p => p.id === clients[1 - i].user.id && p.connection === 'connected'));
    }, 'two-original-native-peers-connected', 60000);
    report.checks.push('two isolated native owners; original authenticated channel/peer connection; muted/deafened voice, zero input/output gain; no browser media');
    for (let cycle = 0; cycle < (activeStreamRejoin ? 1 : 2); cycle++) {
      await openPicker(first); if (cycle === 0) transport.holdStart();
      await pickerHasNoConnectivityError(first);
      await first.page.button(strings.stream.confirm);
      if (cycle === 0) {
        await until(transport.held, 'held-original-native-start');
        await pickerHasNoConnectivityError(first);
        assert.equal(await first.page.evaluate('!!document.querySelector(".glass-modal h2")'), true);
        assert.equal((await trace(first)).captures.length, 0);
        assert.equal((await trace(second)).snapshot?.sources.length ?? 0, 0);
        transport.releaseStart(); report.checks.push('held StartStream cannot fabricate sender completion or remote source readiness');
      }
      await until(async () => {
        const failure = (await trace(first)).failures.find(row => row.command === 'stream_capture');
        if (failure) throw new Error('original-native-capture-refused:' + failure.code);
        return first.page.evaluate('!document.querySelector(".glass-modal h2")');
      }, 'terminal-picker-close');
      await pickerHasNoConnectivityError(first);
      const started = (await trace(first)).captures.at(-1);
      assert.equal(started.action.kind, 'start'); assert.deepEqual(started.receipt, { context: started.action.context, kind: 'started', sharing: true, cleanupComplete: false });
      assert.equal(started.action.allowRemoteControl, rcAcceptance);
      assert.equal(started.action.quality, rcAcceptance ? 'medium' : 'low');
      assert.equal(started.action.includeAudio, false);
      if (activeStreamRejoin) {
        const initial = await until(() => second.page.evaluate(pixels(sender.id, 'thumbnail')), 'active-stream-pixels-before-viewer-leave');
        const immediatelyRejoin = async entry => {
          const before = transport.methods.filter(row => row.owner === entry.user.id && row.method === 'JoinChannel').length;
          await entry.page.button(strings.main.voice.endCall);
          await until(transport.leaveHeld, 'active-stream-leave-arrived-' + entry.user.id);
          await until(async () => (await voice(entry))?.channelId === null, 'local-leave-visible-' + entry.user.id);
          const started = Date.now();
          await entry.page.evaluate('[...document.querySelectorAll("[role=button]")].find(e=>e.innerText==="Fixture Channel").click()');
          await until(() => entry.page.evaluate(`!![...document.querySelectorAll('button')].find(b=>b.innerText===${JSON.stringify(strings.main.voice.endCall)})`), 'optimistic-rejoin-visible-' + entry.user.id);
          await delay(250);
          assert.equal(transport.methods.filter(row => row.owner === entry.user.id && row.method === 'JoinChannel').length, before);
          transport.releaseLeave();
          await until(async () => (await voice(entry))?.channelId === 'fixture-channel', 'first-rejoin-succeeded-' + entry.user.id);
          assert.equal(transport.methods.filter(row => row.owner === entry.user.id && row.method === 'JoinChannel').length, before + 1);
          await pickerHasNoConnectivityError(entry);
          return Date.now() - started;
        };
        const viewerRejoinMs = await immediatelyRejoin(second);
        await until(() => second.page.evaluate(pixels(sender.id, 'thumbnail', initial.checksum)), 'active-stream-pixels-after-viewer-rejoin');
        assert.equal((await trace(first)).captures.length, 1);
        const streamerRejoinMs = await immediatelyRejoin(first);
        await until(async () => (await trace(second)).snapshot?.sources.length === 0, 'former-stream-retired-on-streamer-rejoin');
        await until(async () => {
          const states = await Promise.all(clients.map(voice));
          return states.every((state, index) => state?.peers.some(peer => peer.id === clients[1 - index].user.id && peer.connection === 'connected'));
        }, 'original-voice-peers-reconnected-after-streamer-rejoin');
        report.checks.push({ viewerRejoinMs, streamerRejoinMs, retainedStreamPixels: true, firstAttemptSucceededForBoth: true });
        break;
      }
      const remote = await until(async () => {
        const value = await trace(second); report.lastRemote = value;
        return value.snapshot?.context.owner === receiver.id && value.snapshot.sources.length === 1 && value.snapshot.sources[0].peer === sender.id ? value.snapshot : null;
      }, 'original-remote-source-registration');
      assert.equal(remote.sharing, false); assert.equal(remote.sources[0].sourceEpoch, null);
      if (cycle > 0) {
        assert.deepEqual(remote.context, report.cycles[cycle - 1].remoteContext);
        assert.ok(remote.sources[0].sourceGeneration > report.cycles[cycle - 1].remoteSource.sourceGeneration);
      }
      const thumbnail = await until(() => second.page.evaluate(pixels(sender.id, 'thumbnail')), 'remote-native-thumbnail');
      report.lastThumbnail = thumbnail; assert.ok(thumbnail.colors > 4);
      await second.page.evaluate(`document.querySelector('canvas[data-native-stream-owner="${sender.id}"][data-native-stream-mode=thumbnail]').closest('div.cursor-pointer').click()`);
      const live = await until(() => second.page.evaluate(pixels(sender.id, 'live')), 'remote-focused-native-canvas');
      report.lastLive = live; assert.ok(live.colors > 4);
      const changing = await until(() => second.page.evaluate(pixels(sender.id, 'live', live.checksum)), 'time-changing-remote-native-pixels');
      const fresh = await trace(second); assert.equal(fresh.captures.length, 0); assert.ok(fresh.frameReplies > 1);
      assert.ok(fresh.interests.some(row => row.interest.visible && row.interest.focus === remote.sources[0].slot && row.receipt.revision === row.interest.revision));
      report.cycles.push({ remoteContext: remote.context, remoteSource: remote.sources[0],
        picker: { quality: started.action.quality, hostConsent: started.action.allowRemoteControl, connectivityErrorObserved: false },
        thumbnail: { width: thumbnail.width, height: thumbnail.height, colors: thumbnail.colors, backend: thumbnail.backend },
        live: { width: changing.width, height: changing.height, colors: changing.colors, backend: changing.backend }, actualRemotePixelsChange: true });
      if (rcAcceptance) {
        const evidence = report.cycles[cycle].rc = { focus: [], hostInputApplied: false };
        const buttonSelector = label => 'button[aria-label=' + JSON.stringify(label) + ']';
        const button = label => second.page.evaluate(`!!document.querySelector(${JSON.stringify(buttonSelector(label))})`);
        await second.page.labelButton(strings.stream.fullscreenHint);
        await until(() => button(strings.stream.exitFullscreenHint), 'original-fullscreen-entered');
        evidence.fullscreenEntered = true;
        await until(async () => {
          const { status, voiceStatus } = await trace(second);
          evidence.status = status.filter(row => row.id === sender.id);
          evidence.voiceStatus = voiceStatus?.users.find(row => row.id === sender.id) ?? null;
          return button(strings.stream.remoteControlCapture);
        }, 'original-fullscreen-rc-toolbar');
        evidence.toolbarAvailable = true;
        const focus = async (entry, stage) => {
          const focusEvidence = { owner: entry.user.id, stage };
          evidence.focus.push(focusEvidence);
          const initial = nativeWindow(entry, 'inspect');
          focusEvidence.native = initial;
          if (!initial.inputDesktopMatches) throw new Error('owned-rc-interactive-desktop-unavailable');
          if (manualFocus) {
            if (!initial.foreground || !(await entry.page.evaluate('document.hasFocus()'))) {
              process.stderr.write(`RC fixture: focus ${entry.user.displayName} (zabor-hybrid-stream-client-${entry.fixtureId}) within 45 seconds.\n`);
            }
          } else {
            await entry.page.evaluate('window.__TAURI__.core.invoke("window_action",{action:"fixture-focus"})');
            if (!nativeWindow(entry, 'inspect').foreground) focusEvidence.native = nativeWindow(entry, 'focus');
          }
          return until(async () => {
            const { foreground, visible, minimized, enabled, inputDesktopMatches } = nativeWindow(entry, 'inspect');
            const webviewFocused = await entry.page.evaluate('document.hasFocus()');
            Object.assign(focusEvidence, { foreground, visible, minimized, enabled, inputDesktopMatches, webviewFocused });
            return foreground && visible && !minimized && enabled && inputDesktopMatches && webviewFocused;
          }, stage, manualFocus ? 45000 : 15000);
        };
        await focus(second, 'owned-viewer-native-and-webview-foreground');
        const baseline = nativeWindow(second, 'inspect');
        assert.ok(baseline.foreground && baseline.indicators.length === 0);
        assert.deepEqual(nativeWindow(first, 'inspect').indicators, []);
        const rcTrace = async () => {
          const value = await trace(second);
          report.lastRemote = value;
          if (value.rcFailure) throw new Error(`original-toolbar-rc-refused:${value.rcFailure.command}:${value.rcFailure.code}`);
          return value;
        };
        const assertViewerFocused = async () => {
          const { foreground, visible, minimized, enabled, inputDesktopMatches } = nativeWindow(second, 'inspect');
          assert.ok(foreground && visible && !minimized && enabled && inputDesktopMatches);
          assert.equal(await second.page.evaluate('document.hasFocus()'), true);
        };
        await focus(first, 'owned-sender-foreground-before-rc');
        await until(() => second.page.evaluate('!document.hasFocus()'), 'idle-rc-viewer-blur');
        await focus(second, 'owned-viewer-foreground-after-idle-blur');
        const startFromToolbar = async () => {
          const before = await until(async () => {
            const value = await rcTrace();
            return value.rc?.phase === 'inactive' && !value.rc.target ? value : null;
          }, 'native-view-ready-for-explicit-toolbar-start');
          await assertViewerFocused();
          await second.page.labelButton(strings.stream.remoteControlCapture);
          const value = await until(async () => {
            const value = await rcTrace();
            return value.rcStarts === before.rcStarts + 1 && value.rc?.phase === 'ready' && await button(strings.stream.remoteControlRelease) ? value : null;
          }, 'original-toolbar-rc-ack-fresh-p2p-frame');
          assert.deepEqual(value.rcSelection.request, { context: remote.context, slot: remote.sources[0].slot, sourceGeneration: remote.sources[0].sourceGeneration });
          assert.deepEqual(value.rc.context, value.rcSelection.context);
          assert.deepEqual(value.rc.target, value.rcSelection.reference);
          if (before.rcCleanup) assert.notDeepEqual(value.rc.context, before.rcCleanup.context);
          return value.rc;
        };
        const waitRelease = async ready => {
          const receipt = await until(async () => {
            const value = await rcTrace();
            return value.rcCleanup?.context.viewGeneration === ready.context.viewGeneration ? value.rcCleanup : null;
          }, 'original-rc-exact-cleanup-receipt');
          assert.deepEqual(receipt, { context: ready.context, cleanupComplete: true });
          await until(() => {
            const value = nativeWindow(second, 'inspect');
            return value.clipRect.join(',') === baseline.clipRect.join(',') && nativeWindow(first, 'inspect').indicators.length === 0;
          }, 'native-rc-clip-restored-indicator-destroyed');
          return receipt;
        };
        const ready = await startFromToolbar();
        evidence.originalAckAndCurrentP2pFrame = ready.phase;
        await until(() => nativeWindow(first, 'inspect').indicators.some(row => row.title === receiver.id && row.visible), 'native-host-rc-indicator');
        evidence.nativeIndicatorPresented = true;
        const confined = await until(() => { const value = nativeWindow(second, 'inspect'); return value.clipRect.join(',') !== baseline.clipRect.join(',') ? value : null; }, 'native-viewer-cursor-confined');
        evidence.nativeCursorConfined = confined.clipRect;
        await assertViewerFocused();
        await second.page.labelButton(strings.stream.remoteControlRelease);
        evidence.exactToolbarCleanup = await waitRelease(ready);
        const restarted = await startFromToolbar();
        evidence.explicitRestart = true;
        const starts = (await rcTrace()).rcStarts;
        const hostIndicator = await until(() => nativeWindow(first, 'inspect').indicators.find(row => row.title === receiver.id && row.visible), 'native-host-indicator-before-host-minimize');
        await first.page.evaluate('window.windowControls.minimize()');
        await until(() => nativeWindow(first, 'inspect').minimized, 'controlled-client-native-minimized');
        await assertViewerFocused();
        await until(() => second.page.evaluate(pixels(sender.id, 'live', changing.checksum)), 'fresh-remote-pixels-with-host-minimized');
        const hostMinimizedUntil = Date.now() + 1000;
        do {
          const view = await rcTrace();
          assert.equal(view.rcStarts, starts);
          assert.deepEqual(view.rc?.context, restarted.context);
          assert.deepEqual(view.rc?.target, restarted.target);
          assert.equal(view.rc?.phase, 'ready', 'host minimize released the active viewer');
          assert.deepEqual(nativeWindow(first, 'inspect').indicators, [hostIndicator]);
          await delay(50);
        } while (Date.now() < hostMinimizedUntil);
        evidence.hostMinimizePreservesControlAndIndicator = true;
        await focus(first, 'owned-sender-foreground-to-retire-rc');
        await until(() => second.page.evaluate('!document.hasFocus()'), 'active-rc-viewer-blur');
        evidence.blurCleanup = await waitRelease(restarted);
        await focus(second, 'owned-viewer-foreground-after-rc-cleanup');
        await until(async () => (await rcTrace()).rc?.phase === 'inactive' && await button(strings.stream.remoteControlCapture), 'refocused-viewer-remains-inactive');
        const deadline = Date.now() + 1000;
        do {
          const value = await rcTrace();
          assert.equal(value.rcStarts, starts);
          assert.equal(value.rc?.phase, 'inactive');
          assert.equal(value.rc?.target, null);
          await delay(50);
        } while (Date.now() < deadline);
        evidence.refocusDoesNotRestart = true;
        const beforeMinimize = await startFromToolbar();
        await second.page.evaluate('window.windowControls.minimize()');
        await until(() => second.page.evaluate('window.__TAURI__.core.invoke("probe_info").then(i=>i.minimized)'), 'active-rc-viewer-minimized');
        evidence.minimizeCleanup = await waitRelease(beforeMinimize);
        await focus(second, 'owned-viewer-restored-after-active-rc');
        await until(() => second.page.evaluate(pixels(sender.id, 'live', changing.checksum)), 'fresh-remote-pixels-after-active-rc-restore');
        const recaptured = await startFromToolbar();
        evidence.recapturedAfterMinimize = recaptured.phase;
        await second.page.labelButton(strings.stream.remoteControlRelease);
        await waitRelease(recaptured);
        evidence.sameDesktopForegroundFence = 'viewer focused; host input not exercised';
        await second.page.labelButton(strings.stream.exitFullscreenHint);
      }
      if (cycle === 0) {
        const count = await second.page.evaluate('document.querySelectorAll("canvas[data-native-stream-owner]").length'); assert.ok(count > 0);
        await second.page.evaluate('window.windowControls.minimize()');
        await until(() => second.page.evaluate('window.__TAURI__.core.invoke("probe_info").then(i=>i.minimized)'), 'receiver-native-minimize');
        await until(() => second.page.evaluate(`document.querySelectorAll('canvas[data-native-stream-owner]').length===${count} && [...document.querySelectorAll('canvas[data-native-stream-owner]')].every(c=>c.width===1)`), 'receiver-hidden-pixels-cleared');
        await second.page.evaluate('window.__TAURI__.core.invoke("window_action",{action:"toggle-maximize"})');
        await until(() => second.page.evaluate('window.__TAURI__.core.invoke("probe_info").then(i=>!i.minimized)'), 'receiver-native-restore');
        await until(() => second.page.evaluate(pixels(sender.id, 'live')), 'fresh-remote-pixels-after-restore');
        report.checks.push('receiver native hide clears remote canvas; restore needs fresh original native demand');
      }
      report.beforeStop = await Promise.all(clients.map(async entry => {
        const value = await trace(entry);
        return { owner: entry.user.id, snapshot: value.snapshot, captures: value.captures, failures: value.failures, frameReplies: value.frameReplies };
      }));
      await first.page.titleButton(strings.stream.stopHint);
      await until(async () => {
        const value = await trace(first); report.lastSender = { snapshot: value.snapshot, captures: value.captures, failures: value.failures };
        const failure = value.failures.find(row => row.command === 'stream_capture');
        if (failure) throw new Error('original-native-capture-refused:' + failure.code);
        return value.captures.length === (cycle + 1) * 2;
      }, 'original-terminal-stop-receipt');
      const stopped = (await trace(first)).captures.at(-1);
      assert.equal(stopped.action.kind, 'stop'); assert.deepEqual(stopped.receipt, { context: started.action.context, kind: 'stopped', sharing: false, cleanupComplete: true });
      await until(async () => { const value = await trace(second); report.lastRemote = value; return value.snapshot?.sources.length === 0; }, 'stopped-remote-source-retired');
      await until(() => second.page.evaluate('document.querySelectorAll("canvas[data-native-stream-owner]").length===0'), 'stopped-remote-canvas-retired');
      const peersAfterStop = await until(async () => {
        const states = await Promise.all(clients.map(voice));
        return states.every((s, i) => s?.channelId === 'fixture-channel' && s.peers.some(p => p.id === clients[1 - i].user.id && p.connection === 'connected')) ? states : null;
      }, 'original-voice-peers-preserved-after-stop');
      report.cycles[cycle].terminalStop = { senderReceipt: stopped.receipt, remoteSourcesEmpty: true, remoteCanvasesEmpty: true, voicePeerConnections: peersAfterStop.map(state => state.peers[0].connection) };
    }
    for (const entry of clients) { assert.equal((await trace(entry)).browserMediaCalls, 0); assert.deepEqual(entry.page.errors, []); assert.deepEqual(entry.nativeErrors, []); }
    assert.deepEqual(transport.errors, []);
    assert.ok(transport.relays.some(row => row.from === sender.id && row.hasVideo));
    if (!activeStreamRejoin) assert.ok(transport.relays.some(row => row.from === receiver.id && row.method === 'SendStreamViewState' && row.state === 'watching'));
    report.signaling = transport.relays;
    if (!activeStreamRejoin) report.checks.push('two real sender capture/terminal Stop cycles with exact remote native-source registration, focused pixels and retirement; no receiver capture or synthetic frame fallback');
    }
  } catch (error) { report.errors.push(error.message); process.exitCode = 1; }
  finally {
    const errors = [];
    report.signaling = transport?.relays.slice(-64) ?? [];
    report.methods = transport?.methods.slice(-64) ?? [];
    report.serverErrors = transport?.errors ?? [];
    for (const entry of [...clients].reverse()) {
      try { await entry.page?.close(); } catch { errors.push('owned-rtp-client-cdp-close-failed'); }
      if (entry.child.exitCode === null) {
        const close = spawnSync('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'stream-fixture-close.py'), 'zabor-hybrid-stream-client-' + entry.fixtureId], { cwd: root, stdio: 'ignore', timeout: 15000 });
        if (close.status !== 0) errors.push('owned-rtp-client-close-request-failed');
        try { await Promise.race([entry.exited, delay(15000, undefined, { ref: false }).then(() => { throw new Error('owned-rtp-client-cleanup-timeout'); })]); } catch (error) { errors.push(error.message); }
      }
    }
    if (capture?.exitCode === null) {
      capture.stdin.end('stop\n');
      await Promise.race([captureExit, delay(3000, undefined, { ref: false })]);
      if (capture.exitCode === null && identity) spawnSync('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'fixture-control.py'), identity.windowId, identity.title], { cwd: root, stdio: 'ignore', timeout: 15000 });
      try { await Promise.race([captureExit, delay(15000, undefined, { ref: false }).then(() => { throw new Error('owned-rtp-capture-cleanup-timeout'); })]); } catch (error) { errors.push(error.message); }
    }
    await transport?.close();
    report.clients = clients.map(entry => ({ owner: entry.user.id, fixtureId: entry.fixtureId, exit: entry.child.exitCode, nativeErrors: entry.nativeErrors }));
    report.captureExit = capture?.exitCode ?? null;
    try {
      assert.ok(clients.every(entry => entry.child.exitCode !== null) && capture?.exitCode !== null, 'owned-rtp-process-still-running-artifacts-retained');
      assert.equal(fs.lstatSync(artifacts).isSymbolicLink(), false); await fs.promises.rm(artifacts, { recursive: true, force: false, maxRetries: 20, retryDelay: 100 });
      assert.deepEqual(errors, []); assert.ok(clients.every(entry => entry.child.exitCode === 0)); assert.equal(capture?.exitCode ?? 0, 0);
      assert.ok(clients.every(entry => !fs.readdirSync(temporary).some(name => name.startsWith('zabor-hybrid-account-' + entry.fixtureId + '-'))));
      assert.deepEqual(seal(), report.executable); report.cleanup = true;
    } catch (error) { report.errors.push(...errors, error.message); process.exitCode = 1; }
    console.log(JSON.stringify(report, null, 2));
  }
}

module.exports = { createStreamPairServer };
if (require.main === module) void main().catch(error => { console.error(error.message); process.exitCode = 1; });
