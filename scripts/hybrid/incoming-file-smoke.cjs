const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { randomBytes, createHash } = require('node:crypto');
const { once } = require('node:events');
const fs = require('node:fs');
const http = require('node:http');
const net = require('node:net');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');
const WebSocket = require(require.resolve('ws', { paths: [require.resolve('@microsoft/signalr')] }));
const WebSocketServer = WebSocket.Server;

const retryAdmission = process.argv.length === 3 && process.argv[2] === '--retry';
const heldMetadataAdmission = process.argv.length === 3 && process.argv[2] === '--held-metadata';
if (process.argv.length !== 2 && !retryAdmission && !heldMetadataAdmission) throw new Error('Owned incoming file fixture accepts only explicit --retry or --held-metadata');
const root = path.resolve(__dirname, '../..');
const executable = path.join(root, 'rust/target/debug/zabor-hybrid-prototype.exe');
const tempRoot = path.join(process.env.LOCALAPPDATA, 'Temp');
const strings = require('../../src/renderer/src/locales/ru.json');
const bytes = Buffer.alloc(16 * 1024 * 1024, 97);
const owners = ['fixture-owner', 'fixture-fixture_peer'];
const user = index => ({ id: owners[index], username: index ? 'fixture_peer' : 'fixture', displayName: index ? 'Fixture Receiver' : 'Fixture Sender', isOnline: true, avatarColor: '#123abc' });

async function until(check, name, milliseconds = 15000) {
  const deadline = Date.now() + milliseconds;
  while (Date.now() < deadline) { const result = await check(); if (result) return result; await delay(30); }
  throw new Error('Owned incoming fixture timed out: ' + name);
}

async function within(promise, milliseconds, name) {
  let timer;
  try {
    return await Promise.race([promise, new Promise((resolve, reject) => { timer = setTimeout(() => reject(new Error('Owned incoming deadline: ' + name)), milliseconds); })]);
  } finally { clearTimeout(timer); }
}

function parseNativeFileWork(line) {
  const prefix = 'zabor-native-chat-file-work=';
  if (!line.startsWith(prefix)) return null;
  try {
    const value = JSON.parse(line.slice(prefix.length));
    const phases = ['binary', 'receive', 'append', 'cache-flush', 'cache-metadata', 'projection', 'account-read', 'account-action', 'continuation', 'session', 'idle'];
    const actions = ['ready', 'read', 'open', 'send-text', 'mark-read', 'delete', 'clear', 'idle'];
    const steps = ['admission', 'native', 'network', 'projection', 'connection', 'view-clone', 'publication', 'reply', 'idle'];
    const keys = ['active', 'parent', 'action', 'step', 'elapsedMs', 'samples', 'maxUs', 'totalUs', 'projectionSamples', 'projectionMaxUs', 'projectionTotalUs', 'saturated'];
    const bounded = value => Number.isSafeInteger(value) && value >= 0;
    const counters = (value, length) => Array.isArray(value) && value.length === length && value.every(bounded);
    if (!value || Array.isArray(value) || typeof value !== 'object' || Object.keys(value).length !== keys.length
      || Object.keys(value).some(key => !keys.includes(key)) || !phases.includes(value.active) || !phases.includes(value.parent)
      || !actions.includes(value.action) || !steps.includes(value.step)
      || !bounded(value.elapsedMs) || !counters(value.samples, 10) || !counters(value.maxUs, 10) || !counters(value.totalUs, 10)
      || !counters(value.projectionSamples, 3) || !counters(value.projectionMaxUs, 3) || !counters(value.projectionTotalUs, 3)
      || typeof value.saturated !== 'boolean') return null;
    return { active: value.active, parent: value.parent, action: value.action, step: value.step, elapsedMs: value.elapsedMs, samples: value.samples.slice(),
      maxUs: value.maxUs.slice(), totalUs: value.totalUs.slice(), projectionSamples: value.projectionSamples.slice(),
      projectionMaxUs: value.projectionMaxUs.slice(), projectionTotalUs: value.projectionTotalUs.slice(), saturated: value.saturated };
  } catch { return null; }
}

async function port() {
  const server = net.createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const value = server.address().port;
  await new Promise(resolve => server.close(resolve));
  return value;
}

async function hub() {
  const routes = new Map(), methods = [], errors = [];
  const server = http.createServer((request, response) => {
    if (request.method !== 'POST' || !request.url.startsWith('/zabor_v3/negotiate?')) { response.writeHead(404).end(); return; }
    response.setHeader('Content-Type', 'application/json');
    response.end(JSON.stringify({ connectionToken: 'owned-incoming', negotiateVersion: 1, availableTransports: [{ transport: 'WebSockets', transferFormats: ['Text'] }] }));
  });
  const sockets = new WebSocketServer({ noServer: true, maxPayload: 8 * 1024 * 1024 });
  server.on('upgrade', (request, socket, head) => {
    if (!request.url.startsWith('/zabor_v3?id=')) { socket.destroy(); return; }
    sockets.handleUpgrade(request, socket, head, socket => sockets.emit('connection', socket));
  });
  sockets.on('connection', socket => {
    let handshaken = false, actor = null;
    socket.on('close', () => { if (actor && routes.get(actor.id) === socket) routes.delete(actor.id); });
    socket.on('message', data => {
      try {
        for (const record of data.toString().split('\x1e').filter(Boolean)) {
          const request = JSON.parse(record);
          if (!handshaken) { assert.equal(request.protocol, 'json'); assert.equal(request.version, 1); handshaken = true; socket.send('{}\x1e'); continue; }
          if (request.type === 6) continue;
          const method = request.target, args = request.arguments;
          methods.push(method);
          let result;
          if (method === 'CheckUserExists') result = ['fixture', 'fixture_peer'].includes(args[0]);
          else if (method === 'Login') {
            assert.equal(args[1], 'fixture-only');
            assert.ok(['fixture', 'fixture_peer'].includes(args[0]));
            actor = user(args[0] === 'fixture' ? 0 : 1);
            assert.equal(routes.has(actor.id), false); routes.set(actor.id, socket); result = actor;
          } else if (['SendChatRelay', 'SendWebRTCOffer', 'SendWebRTCAnswer', 'SendIceCandidate'].includes(method)) {
            assert.ok(actor && routes.get(actor.id) === socket);
            assert.equal(request.invocationId, undefined);
            assert.equal(args.length, 2); assert.ok(owners.includes(args[0]) && args[0] !== actor.id);
            assert.ok(typeof args[1] === 'string' && args[1].length <= 8 * 1024 * 1024);
            if (method !== 'SendChatRelay') assert.ok(args[1].startsWith('zabor-chat:'));
            const target = { SendChatRelay: 'ReceiveChatRelay', SendWebRTCOffer: 'ReceiveWebRTCOffer', SendWebRTCAnswer: 'ReceiveWebRTCAnswer', SendIceCandidate: 'ReceiveIceCandidate' }[method];
            const destination = routes.get(args[0]);
            if (destination?.readyState === 1) destination.send(JSON.stringify({ type: 1, target, arguments: [actor.id, args[1]] }) + '\x1e');
            continue;
          } else if (['LeaveChannel', 'EndCall', 'StopStream'].includes(method)) {
            assert.deepEqual(args, []);
            if (method !== 'LeaveChannel') assert.equal(request.invocationId, undefined);
            if (request.invocationId === undefined) continue;
            result = null;
          }
          else if (method === 'EnableCallResume') result = true;
          else if (method === 'GetFriends') { assert.ok(actor); result = [user(actor.id === owners[0] ? 1 : 0)]; }
          else if (['GetChannels', 'GetFriendRequests', 'GetChannelInvites'].includes(method)) result = [];
          else if (method === 'GetAudioSettings') result = JSON.stringify({ inputVolume: 75, outputVolume: 100, speechAnalyzer: false });
          else if (method === 'GetJokeOfTheDay') result = 'owned incoming fixture';
          else if (method === 'GetIceServers') result = { iceServers: [] };
          else throw new Error('Unexpected owned incoming method');
          socket.send(JSON.stringify({ type: 3, invocationId: request.invocationId, result }) + '\x1e');
        }
      } catch { errors.push('invalid owned incoming request'); socket.close(); }
    });
  });
  const heartbeat = setInterval(() => { for (const socket of sockets.clients) if (socket.readyState === 1) socket.send('{"type":6}\x1e'); }, 5000);
  server.listen(0, '127.0.0.1'); await once(server, 'listening');
  return { endpoint: 'http://127.0.0.1:' + server.address().port + '/zabor_v3', errors, methods,
    active: () => routes.size,
    close: async () => { clearInterval(heartbeat); for (const socket of sockets.clients) socket.terminate(); await new Promise(resolve => sockets.close(resolve)); await new Promise(resolve => server.close(resolve)); } };
}

async function cdp(url) {
  const socket = new WebSocket(url, { handshakeTimeout: 5000 }); await once(socket, 'open');
  const pending = new Map(), errors = []; let sequence = 0;
  socket.on('message', data => {
    const message = JSON.parse(data);
    if (message.id) { const task = pending.get(message.id); if (!task) return; pending.delete(message.id); clearTimeout(task.timer); if (message.error) task.reject(new Error('Owned CDP command failed')); else task.resolve(message.result); }
    else if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails.exception?.description ?? message.params.exceptionDetails.text);
  });
  socket.on('close', () => { for (const task of pending.values()) { clearTimeout(task.timer); task.reject(new Error('Owned CDP closed')); } pending.clear(); });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    if (socket.readyState !== 1) { reject(new Error('Owned CDP closed')); return; }
    const id = ++sequence, timer = setTimeout(() => { pending.delete(id); reject(new Error('Owned CDP timed out')); }, 15000);
    pending.set(id, { resolve, reject, timer }); socket.send(JSON.stringify({ id, method, params }));
  });
  await call('Runtime.enable');
  const evaluate = async expression => {
    const value = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (value.exceptionDetails) throw new Error(value.exceptionDetails.exception?.description ?? 'Owned evaluation failed');
    return value.result.value;
  };
  return { evaluate, errors, connected: () => socket.readyState === 1, close: () => socket.terminate() };
}

async function main() {
  assert.ok(fs.existsSync(executable));
  const fixture = await hub(), launches = [], metadataHolders = [], controllers = new Set();
  const report = { scenario: 'owned-incoming-webview', errors: [], cleanup: false, productionServer: false, recordings: false };
  let phase = 'launch';
  const started = Date.now();
  const setPhase = value => { phase = value; console.error(JSON.stringify({ event: 'owned-phase', mode: retryAdmission ? 'retry' : heldMetadataAdmission ? 'held-metadata' : 'fresh', phase, elapsedMs: Date.now() - started })); };
  const launch = async index => {
    const fixtureId = randomBytes(16).toString('hex'), ownedRoot = path.join(tempRoot, 'zabor-hybrid-persistent-' + fixtureId);
    fs.mkdirSync(ownedRoot); fs.writeFileSync(path.join(ownedRoot, 'owned.fixture'), fixtureId, { flag: 'wx' });
    const debuggingPort = await port(), env = { ...process.env, ZABOR_HYBRID_TEST_SERVER_URL: fixture.endpoint, ZABOR_HYBRID_FIXTURE_ID: fixtureId,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + debuggingPort + ' --remote-debugging-address=127.0.0.1' };
    delete env.ZABOR_CLIENT_SECRET; delete env.ZABOR_CLIENT_CHANNEL;
    const child = spawn('cmd.exe', ['/d', '/c', executable, '--ui-prototype', '--screen=login', '--account-fixture', '--persistent-fixture'], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] });
    const state = { child, exited: once(child, 'exit'), drained: once(child, 'close'), fixtureId, ownedRoot, index, debuggingPort, client: null, transportFailures: [], fileWorkDiagnostics: [], nativeStderr: '' };
    launches.push(state); child.stdout.resume();
    child.stderr.on('data', data => {
      state.nativeStderr = (state.nativeStderr + data.toString()).slice(-65536);
      for (;;) {
        const end = state.nativeStderr.indexOf('\n'); if (end < 0) break;
        const line = state.nativeStderr.slice(0, end); state.nativeStderr = state.nativeStderr.slice(end + 1);
        const admitted = state.transportFailures.length + state.fileWorkDiagnostics.length < 64;
        const failure = line.match(/^zabor-native-chat-transport-failure=(file-queue-full|control-queue-full|queue-closed|file-channel-closed|control-channel-closed)\r?$/)?.[1];
        if (failure && state.transportFailures.length < 64 && admitted) { const observed = { failure, phase, elapsedMs: Date.now() - started }; state.transportFailures.push(observed); console.error(JSON.stringify({ event: 'owned-native-transport-failure', index, failure, phase, elapsedMs: observed.elapsedMs })); }
        const work = admitted ? parseNativeFileWork(line) : null;
        if (work) { const observed = { work, phase, elapsedMs: Date.now() - started }; state.fileWorkDiagnostics.push(observed); console.error(JSON.stringify({ event: 'owned-native-file-work', index, ...observed })); }
      }
    });
    console.error(JSON.stringify({ event: 'owned-launch', index, pid: child.pid, fixtureId, debuggingPort }));
    const target = await until(async () => {
      if (child.exitCode !== null) throw new Error('Owned incoming startup failed');
      try { return (await (await fetch('http://127.0.0.1:' + debuggingPort + '/json/list', { signal: AbortSignal.timeout(1000) })).json()).find(target => target.url.startsWith('http://tauri.localhost/')); } catch { return false; }
    }, 'WebView target');
    state.client = await cdp(target.webSocketDebuggerUrl);
    await until(() => state.client.evaluate('!!document.querySelector("[data-hybrid-prototype]") && !!document.querySelector(".glass-modal input[type=password]")'), 'original login');
    const info = await state.client.evaluate('window.__TAURI__.core.invoke("probe_info")');
    assert.equal(info.persistentFixture, true); assert.equal(info.audioFixture, false);
    await state.client.evaluate(`(()=>{const inputs=[...document.querySelectorAll('.glass-modal input:not([type=file])')];for(const [index,value] of [[0,${JSON.stringify(user(index).username)}],[1,'fixture-only']]){Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(inputs[index],value);inputs[index].dispatchEvent(new Event('input',{bubbles:true}));}})()`);
    await delay(50);
    await state.client.evaluate(`[...document.querySelectorAll('button')].find(button=>button.innerText===${JSON.stringify(strings.auth.continue)}).click()`);
    await until(() => state.client.evaluate(`!document.querySelector('.glass-modal input[type=password]') && document.body.innerText.includes(${JSON.stringify(user(index).displayName)})`), 'original authentication');
    const resumed = await until(() => state.client.evaluate('window.__TAURI__.core.invoke("account_action",{request:{kind:"resume-session",generation:null}}).then(value=>value,error=>error.code==="busy"?null:Promise.reject(error))'), 'native current owner');
    assert.equal(resumed.result.data.user.id, owners[index]); state.generation = resumed.generation;
    await state.client.evaluate(`(()=>{
      window.__fileCalls=[];window.__fileReplies=[];window.__holdCancelReply=false;window.__fileProgress=[];
      window.__chatActions={'ready':0,'read':0,'open':0,'send-text':0,'mark-read':0,'delete':0};
      const original=window.__TAURI__;
      window.__TAURI__={...original,core:{...original.core,invoke:(command,args)=>{
        const request=args?.request;
        if(command==='account_action'&&request?.kind==='chat'&&Object.hasOwn(window.__chatActions,request.action?.kind)){
          const kind=request.action.kind;window.__chatActions[kind]=Math.min(1000000,window.__chatActions[kind]+1);
        }
        if(command==='account_events')return original.core.invoke(command,args).then(batch=>{
          for(const envelope of batch.events??[]){
            if(envelope.event.kind==='chat-file-progress'&&window.__fileProgress.length<64)window.__fileProgress.push({sequence:envelope.sequence,...envelope.event.data});
          }
          return batch;
        });
        if(command!=='account_action'||!['files','cancel-file'].includes(request?.kind))return original.core.invoke(command,args);
        window.__fileCalls.push({kind:request.kind,action:request.action?.kind,id:request.id??request.action?.id});
        return original.core.invoke(command,args).then(async reply=>{
          window.__fileReplies.push({family:request.kind,action:request.action?.kind,id:request.id??request.action?.id,kind:reply.result.kind,saved:reply.result.saved,sequence:reply.eventSequence});
          if(request.kind==='cancel-file'&&window.__holdCancelReply)await new Promise(resolve=>{window.__releaseCancelReply=resolve;});
          return reply;
        });
      }}};
    })()`);
    return state;
  };
  const openChat = async state => {
    const index = state.index;
    await state.client.evaluate(`[...document.querySelectorAll('button')].find(button=>button.innerText===${JSON.stringify(strings.main.tabs.friends)}).click()`);
    await until(() => state.client.evaluate(`[...document.querySelectorAll('.px-3.py-2.cursor-pointer')].some(row=>row.querySelector('span')?.innerText===${JSON.stringify(user(1 - index).displayName)})`), 'original friend');
    await state.client.evaluate(`[...document.querySelectorAll('.px-3.py-2.cursor-pointer')].find(row=>row.querySelector('span')?.innerText===${JSON.stringify(user(1 - index).displayName)}).click()`);
    await until(() => state.client.evaluate('!!document.querySelector(".chat-scroll")'), 'original ChatPanel');
  };
  const request = (state, value) => state.client.evaluate('window.__TAURI__.core.invoke("account_action",{request:' + JSON.stringify(value) + '}).then(value=>value,error=>{if(error?.code==="busy")return null;const codes=["timeout","cancelled","queue-full","application-unavailable","stale-session","chat-unavailable","chat-storage-unavailable","chat-key-changed","file-unavailable","file-busy"];throw new Error("Owned native account rejection: "+(codes.includes(error?.code)?error.code:"unknown"));})');
  const view = state => request(state, { kind: 'chat', generation: state.generation, owner: owners[state.index], action: { kind: 'read', peer: owners[1 - state.index] } });
  const title = (state, value) => state.client.evaluate('document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(value) + ']') + ').click()');
  const control = async (state, action) => {
    if (action !== 'inspect') console.error(JSON.stringify({ event: 'owned-dialog-start', index: state.index, action }));
    const child = spawn('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'file-dialog-control.py'), action, String(state.child.pid), state.fixtureId], { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] });
    const operation = { child, done: once(child, 'close'), stdout: '', stderr: '', overflow: false };
    controllers.add(operation);
    operation.done.finally(() => controllers.delete(operation)).catch(() => undefined);
    for (const stream of ['stdout', 'stderr']) child[stream].on('data', bytes => { if (operation[stream].length + bytes.length <= 65536) operation[stream] += bytes.toString(); else operation.overflow = true; });
    const [status] = await within(operation.done, 10000, 'native dialog ' + action);
    if (status !== 0 || operation.overflow) throw new Error('Owned incoming dialog control failed: ' + (operation.stderr.match(/owned-[a-z-]+/)?.[0] ?? 'controller-failed'));
    if (action !== 'inspect') console.error(JSON.stringify({ event: 'owned-dialog-finished', index: state.index, action }));
    return JSON.parse(operation.stdout);
  };
  const dialog = (state, present) => until(async () => { const result = await control(state, 'inspect'); return result.dialogPresent === present && result.ownerDisabled === present; }, 'owned native dialog ' + present);
  const close = async state => {
    if (state.child.exitCode !== null) { assert.equal(state.child.exitCode, 0); await within(state.drained, 15000, 'native output did not drain'); state.child.stdout.destroy(); state.child.stderr.destroy(); state.client?.close(); return; }
    console.error(JSON.stringify({ event: 'owned-close-start', index: state.index, pid: state.child.pid }));
    if (!state.client?.connected()) {
      const targets = await (await fetch('http://127.0.0.1:' + state.debuggingPort + '/json/list', { signal: AbortSignal.timeout(2000) })).json();
      const target = targets.find(target => target.url.startsWith('http://tauri.localhost/'));
      if (!target) throw new Error('Owned close target unavailable');
      state.client = await cdp(target.webSocketDebuggerUrl);
    }
    if (state.client && !state.closeRequested) {
      await state.client.evaluate('window.__TAURI__.core.invoke("window_action",{action:"close"});true').then(() => { state.closeRequested = true; }, error => { if (error.message !== 'Owned CDP closed') throw error; });
    }
    const [code] = await within(state.exited, 15000, 'native close did not drain');
    assert.equal(code, 0); await within(state.drained, 15000, 'native output did not drain'); state.child.stdout.destroy(); state.child.stderr.destroy(); state.client?.close();
    console.error(JSON.stringify({ event: 'owned-close-finished', index: state.index, pid: state.child.pid }));
  };
  try {
    setPhase('owned login and original connection');
    const sender = await launch(0), receiver = await launch(1);
    await openChat(sender); await openChat(receiver);
    await until(async () => {
      const first = await view(sender), second = await view(receiver);
      return first?.result.data.connected && first.result.data.route === 'unknown' && second?.result.data.connected && second.result.data.route === 'unknown';
    }, 'original direct RTC/SCTP connection');
    setPhase('original source stage');
    fs.writeFileSync(path.join(sender.ownedRoot, 'owned-transfer-source.bin'), bytes, { flag: 'wx' });
    await title(sender, strings.chat.attach); await dialog(sender, true); await control(sender, 'select-transfer-source'); await dialog(sender, false);
    const offered = await until(async () => { const value = await view(receiver); return value?.result.data.messages.find(message => message.file?.name === 'owned-transfer-source.bin') ? value : null; }, 'original incoming file offer');
    const id = offered.result.data.messages.find(message => message.file).id;
    await until(() => receiver.client.evaluate('document.querySelector(".chat-scroll").innerText.includes("owned-transfer-source.bin")'), 'original incoming bubble');
    setPhase('pre-registration selection cancellation');
    await title(receiver, strings.chat.download); await dialog(receiver, true);
    const cancelled = await request(receiver, { kind: 'cancel-file', generation: receiver.generation, owner: owners[1], peer: owners[0], id });
    assert.equal(cancelled.result.kind, 'file-transfer-cancelled'); assert.equal(cancelled.result.saved, false);
    assert.equal(cancelled.result.data.messages.find(message => message.id === id).file.transferState, 'missing');
    await dialog(receiver, false);
    await until(() => receiver.client.evaluate('window.__fileReplies.some(reply=>reply.action==="request"&&reply.kind==="chat")'), 'original chooser cancellation terminal request');
    assert.equal(fs.existsSync(path.join(receiver.ownedRoot, 'owned-incoming.bin')), false);
    report.selectionCancellation = { actualWebView: true, occupiedBridgeLane: true, noRegistrationOrBytes: true, originalReply: true };
    setPhase('active transfer and unrelated picker');
    await title(receiver, strings.chat.download); await dialog(receiver, true); await control(receiver, 'select-incoming-destination'); await dialog(receiver, false);
    await until(() => receiver.client.evaluate('!!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.cancel) + ']') + ')'), 'original active incoming cancel button');
    const partial = await until(() => receiver.client.evaluate('window.__fileProgress.find(file=>file.id===' + JSON.stringify(id) + '&&file.progress > 0 && file.progress < 1)'), 'actual partial incoming SCTP bytes');
    assert.ok(partial.sequence > partial.viewSequence);
    await until(() => receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in] .origin-left")].some(element=>{const value=Number(element.style.transform.match(/scaleX\\(([^)]+)\\)/)?.[1]);return value>0&&value<1;})'), 'original progress UI without full native read');
    report.progress = { nativeReceipt: true, lightIpc: true, independentViewWatermark: true, originalUi: true, fullReadRequiredForProgress: false };
    fs.writeFileSync(path.join(receiver.ownedRoot, 'owned-source.bin'), Buffer.from('owned native dialog fixture'), { flag: 'wx' });
    await title(receiver, strings.chat.attach); await dialog(receiver, true);
    assert.equal(await receiver.client.evaluate('window.__fileReplies.filter(reply=>reply.action==="pick-and-send").length'), 0);
    await receiver.client.evaluate('window.__holdCancelReply=true');
    await title(receiver, strings.chat.cancel);
    const activeCancel = await until(() => receiver.client.evaluate('window.__releaseCancelReply&&window.__fileReplies.filter(reply=>reply.family==="cancel-file").at(-1)'), 'native terminal cancel while unrelated tail is held');
    assert.equal(activeCancel.saved, false); assert.equal(activeCancel.kind, 'file-transfer-cancelled');
    assert.equal((await control(receiver, 'inspect')).dialogPresent, true);
    assert.equal(await receiver.client.evaluate('window.__fileReplies.filter(reply=>reply.action==="pick-and-send").length'), 0);
    assert.equal(fs.existsSync(path.join(receiver.ownedRoot, 'owned-incoming.bin')), false);
    await until(() => receiver.client.evaluate('!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.cancel) + ']') + ')'), 'original native cancellation event');
    await control(receiver, 'select-source'); await dialog(receiver, false);
    const newer = await until(async () => { const value = await view(receiver); return value?.result.data.messages.length === 2 ? value : null; }, 'independent staged file after held picker');
    assert.ok(newer.eventSequence > activeCancel.sequence);
    await until(() => receiver.client.evaluate('document.querySelectorAll("[data-bubble]").length===2'), 'newer peer projection');
    await receiver.client.evaluate('window.__holdCancelReply=false;window.__releaseCancelReply();delete window.__releaseCancelReply');
    await delay(200);
    assert.equal(await receiver.client.evaluate('document.querySelectorAll("[data-bubble]").length'), 2);
    report.activeCancellation = { originalCancelButton: true, bypassesHeldChatClientTail: true, unrelatedActualPickerPreserved: true,
      retainedNativeTerminal: true, newerPeerProjectionNotRewound: true, destinationAbsent: true, remoteCancelAck: false };
    setPhase(retryAdmission ? 'retry and verified incoming save' : 'fresh independent incoming save');
    let saveId = id;
    if (!retryAdmission) {
      await title(sender, strings.chat.attach); await dialog(sender, true); await control(sender, 'select-transfer-source'); await dialog(sender, false);
      const fresh = await until(async () => { const value = await view(receiver); return value?.result.data.messages.find(message => message.senderId === owners[0] && message.file && message.id !== id) ? value : null; }, 'independent original incoming offer');
      saveId = fresh.result.data.messages.find(message => message.senderId === owners[0] && message.file && message.id !== id).id;
      await until(() => receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in]")].filter(bubble=>bubble.innerText.includes("owned-transfer-source.bin")).length===2'), 'independent original incoming bubble');
      await receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in]")].filter(bubble=>bubble.innerText.includes("owned-transfer-source.bin")).at(-1).querySelector("button").click()');
    } else await title(receiver, strings.chat.download);
    await dialog(receiver, true); await control(receiver, 'select-incoming-destination'); await dialog(receiver, false);
    const saved = await until(async () => { const value = await view(receiver); return value?.result.data.messages.find(message => message.id === saveId)?.file.savedPath ? value : null; }, 'original incoming verified saved metadata', 30000);
    assert.equal(saved.result.data.messages.find(message => message.id === saveId).file.savedPath, 'native-saved:' + saveId);
    assert.equal(createHash('sha256').update(fs.readFileSync(path.join(receiver.ownedRoot, 'owned-incoming.bin'))).digest('hex'), createHash('sha256').update(bytes).digest('hex'));
    assert.deepEqual(fs.readFileSync(path.join(sender.ownedRoot, 'owned-transfer-source.bin')), bytes);
    assert.deepEqual(fs.readFileSync(path.join(receiver.ownedRoot, 'owned-source.bin')), Buffer.from('owned native dialog fixture'));
    await until(() => receiver.client.evaluate('!!document.querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.openFile) + ']') + ')'), 'original saved-file UI');
    report.incomingSaved = { actualOriginalRtcSctp: true, nativeDestinationOnly: true, verifiedBytesAndMetadata: true, originalUi: true, jsPathsOrBytesAuthority: false, retryAfterCancel: retryAdmission, originalSourcesPreserved: true };
    if (heldMetadataAdmission) {
      setPhase('actual held saved-metadata cancellation');
      await title(sender, strings.chat.attach); await dialog(sender, true); await control(sender, 'select-transfer-source'); await dialog(sender, false);
      const previousIds = new Set(saved.result.data.messages.map(message => message.id));
      const offeredHeld = await until(async () => { const value = await view(receiver); return value?.result.data.messages.find(message => message.senderId === owners[0] && message.file && !previousIds.has(message.id)) ? value : null; }, 'held original incoming offer');
      const heldId = offeredHeld.result.data.messages.find(message => message.senderId === owners[0] && message.file && !previousIds.has(message.id)).id;
      await until(async () => { const first = await view(sender), second = await view(receiver); return first?.result.data.connected && first.result.data.route === 'unknown' && second?.result.data.connected && second.result.data.route === 'unknown'; }, 'held original direct connection');
      const holder = spawn('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'file-dialog-control.py'), 'hold-incoming-metadata', String(receiver.child.pid), receiver.fixtureId, heldId], { cwd: root, stdio: ['pipe', 'pipe', 'pipe'] });
      const held = { child: holder, exited: once(holder, 'exit'), lines: [], output: '', diagnostic: '', released: false };
      metadataHolders.push(held); holder.stderr.on('data', data => { held.diagnostic += data.toString(); });
      holder.stdout.on('data', data => {
        held.output += data.toString();
        for (;;) { const end = held.output.indexOf('\n'); if (end < 0) break; held.lines.push(JSON.parse(held.output.slice(0, end))); held.output = held.output.slice(end + 1); }
      });
      await until(() => receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in]")].filter(bubble=>bubble.innerText.includes("owned-transfer-source.bin")).length===3'), 'held original incoming bubble');
      await receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in]")].filter(bubble=>bubble.innerText.includes("owned-transfer-source.bin")).at(-1).querySelector("button").click()');
      await dialog(receiver, true); await control(receiver, 'select-held-incoming-destination'); await dialog(receiver, false);
      await until(() => { if (holder.exitCode !== null) throw new Error('Owned saved metadata checkpoint missed: ' + (held.diagnostic.match(/owned-[a-z-]+|sqlite3\.[A-Za-z]+Error:[^\r\n]+/)?.[0] ?? String(holder.exitCode))); return held.lines.some(line => line.metadataHeld); }, 'original cached-to-saved metadata lock', 30000);
      const heldTarget = path.join(receiver.ownedRoot, 'owned-held.bin');
      await until(() => fs.existsSync(heldTarget), 'actual verified destination before saved metadata');
      assert.equal(createHash('sha256').update(fs.readFileSync(heldTarget)).digest('hex'), createHash('sha256').update(bytes).digest('hex'));
      const repliesBefore = await receiver.client.evaluate('window.__fileReplies.filter(reply=>reply.family==="cancel-file").length');
      await receiver.client.evaluate('window.__heldMetadataCancel={done:false};window.__TAURI__.core.invoke("account_action",{request:' + JSON.stringify({ kind: 'cancel-file', generation: receiver.generation, owner: owners[1], peer: owners[0], id: heldId }) + '}).then(reply=>{window.__heldMetadataCancel={done:true,reply};},error=>{window.__heldMetadataCancel={done:true,error};});true');
      await delay(100);
      assert.equal(await receiver.client.evaluate('window.__heldMetadataCancel.done'), false);
      assert.equal(await receiver.client.evaluate('window.__fileReplies.filter(reply=>reply.family==="cancel-file").length'), repliesBefore);
      assert.equal(await receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in]")].filter(bubble=>bubble.innerText.includes("owned-transfer-source.bin")).at(-1).querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.openFile) + ']') + ')!==null'), false);
      held.released = true; holder.stdin.end('release\n');
      assert.equal((await within(held.exited, 15000, 'metadata holder did not rollback'))[0], 0);
      assert.ok(held.lines.some(line => line.metadataReleased));
      const cancelledHeld = await until(() => receiver.client.evaluate('window.__heldMetadataCancel.done&&window.__heldMetadataCancel'), 'original saved cancellation terminal reply');
      assert.equal(cancelledHeld.error, undefined);
      assert.equal(cancelledHeld.reply.result.kind, 'file-transfer-cancelled');
      assert.equal(cancelledHeld.reply.result.saved, true);
      assert.equal(cancelledHeld.reply.result.data.messages.find(message => message.id === heldId).file.savedPath, 'native-saved:' + heldId);
      const completedHeld = await until(async () => { const value = await view(receiver); return value?.result.data.messages.find(message => message.id === heldId)?.file.savedPath ? value : null; }, 'original saved metadata after lock release');
      assert.equal(completedHeld.result.data.messages.find(message => message.id === heldId).file.savedPath, 'native-saved:' + heldId);
      assert.equal(createHash('sha256').update(fs.readFileSync(heldTarget)).digest('hex'), createHash('sha256').update(bytes).digest('hex'));
      assert.deepEqual(fs.readFileSync(path.join(sender.ownedRoot, 'owned-transfer-source.bin')), bytes);
      assert.deepEqual(fs.readFileSync(path.join(receiver.ownedRoot, 'owned-source.bin')), Buffer.from('owned native dialog fixture'));
      await until(() => receiver.client.evaluate('[...document.querySelectorAll("[data-bubble][data-dir=in]")].filter(bubble=>bubble.innerText.includes("owned-transfer-source.bin")).at(-1).querySelector(' + JSON.stringify('button[title=' + JSON.stringify(strings.chat.openFile) + ']') + ')!==null'), 'original held file saved UI');
      report.savedMetadataCancellation = { actualWebView: true, originalSqliteWriteHeld: true, noEarlyTerminalAck: true, verifiedPublishedBytesPreserved: true, originalSavedTrue: true, rowsChangedByController: false, retainedHolderRolledBackAndJoined: true };
    }
    for (const value of [
      { kind: 'cancel-file', generation: receiver.generation + 1, owner: owners[1], peer: owners[0], id },
      { kind: 'cancel-file', generation: receiver.generation, owner: owners[0], peer: owners[0], id },
      { kind: 'cancel-file', generation: receiver.generation, owner: owners[1], peer: owners[0], id, path: 'forbidden' },
    ]) assert.equal(await receiver.client.evaluate('window.__TAURI__.core.invoke("account_action",{request:' + JSON.stringify(value) + '}).then(()=>false,()=>true)'), true);
    report.chatActions = [];
    for (const state of launches) {
      report.chatActions.push(await state.client.evaluate('window.__chatActions'));
      assert.equal(await state.client.evaluate('Object.keys(localStorage).some(key=>/session|password|credential/i.test(key))'), false);
      assert.equal(state.client.errors.length, 0);
    }
    assert.equal(fixture.errors.length, 0);
    assert.equal(fixture.methods.filter(method => method === 'Login').length, owners.length);
    setPhase('native window shutdown');
    await close(receiver); await close(sender);
    await until(() => fixture.active() === 0, 'original joined hub cleanup');
  } catch (error) {
    const snapshots = [];
    for (const state of launches.filter(state => state.client && state.generation)) snapshots.push(await view(state).then(async value => value ? { connected: value.result.data.connected, route: value.result.data.route, chatActions: await state.client.evaluate('window.__chatActions'), messages: value.result.data.messages.map(message => ({ id: message.id, sender: message.senderId, file: message.file })) } : null).catch(() => null));
    console.error(JSON.stringify({ phase, error: error.message, methods: fixture.methods, fixtureErrors: fixture.errors,
      children: launches.map(state => ({ pid: state.child.pid, exitCode: state.child.exitCode, errors: state.client?.errors ?? [], transportFailures: state.transportFailures, fileWorkDiagnostics: state.fileWorkDiagnostics })), metadataHolders: metadataHolders.map(held => ({ exitCode: held.child.exitCode, checkpoints: held.lines })), snapshots }));
    throw error;
  } finally {
    setPhase('owned cleanup');
    const closeErrors = [];
    for (const held of metadataHolders) {
      if (!held.released && held.child.exitCode === null) { held.released = true; held.child.stdin.end('release\n'); }
      if (held.child.exitCode === null) { try { await within(held.exited, 15000, 'metadata holder did not close'); } catch (error) { closeErrors.push(error.message); } }
    }
    for (const state of [...launches].reverse()) { try { if (state.child.exitCode === null) await close(state); } catch (error) { closeErrors.push(error.message); } state.client?.close(); }
    await within(fixture.close(), 5000, 'owned hub close');
    for (const state of launches.filter(state => state.child.exitCode === null)) { try { await close(state); } catch (error) { closeErrors.push(error.message); } }
    if (launches.some(state => state.child.exitCode === null)) throw new Error('Owned incoming profile retained for unfinished child');
    if (metadataHolders.some(held => held.child.exitCode === null)) throw new Error('Owned incoming profile retained for unfinished metadata holder');
    for (const operation of [...controllers]) await within(operation.done, 15000, 'retained native dialog controller join');
    for (const state of launches) {
      assert.equal(path.dirname(state.ownedRoot), tempRoot); assert.equal(fs.readFileSync(path.join(state.ownedRoot, 'owned.fixture'), 'utf8'), state.fixtureId);
      await until(() => { try { if (fs.existsSync(state.ownedRoot)) fs.rmSync(state.ownedRoot, { recursive: true, force: false }); return !fs.existsSync(state.ownedRoot); } catch (error) { if (['EPERM', 'EBUSY', 'ENOTEMPTY'].includes(error.code)) return false; throw error; } }, 'owned incoming cache release');
    }
    report.cleanup = launches.every(state => !fs.existsSync(state.ownedRoot));
    if (closeErrors.length) throw new Error('Owned incoming close failed: ' + closeErrors.join(', '));
    console.error(JSON.stringify({ event: 'owned-incoming-cleanup', cleanup: report.cleanup,
      nativeChildrenJoined: launches.every(state => state.child.exitCode === 0),
      metadataHoldersJoined: metadataHolders.every(held => held.child.exitCode === 0), controllersJoined: controllers.size === 0 }));
  }
  report.acceptance = { nestedWarningCancellation: false, savedMetadataHeldCancelInWebView: false, dropOrActiveClear: false, installedCrashLifecycle: false, physicalMedia: false, fullRelease: false };
  report.acceptance.savedMetadataHeldCancelInWebView = !!report.savedMetadataCancellation;
  assert.equal(report.cleanup, true);
  console.log(JSON.stringify({ reports: [report] }));
}

void main().catch(error => { console.error(error.message); process.exitCode = 1; });
