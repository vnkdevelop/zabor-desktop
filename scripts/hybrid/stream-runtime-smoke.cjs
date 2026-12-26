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

if (process.argv.length !== 2) throw new Error('stream-runtime-smoke-takes-no-arguments');
const root = path.resolve(__dirname, '../..');
const temporary = path.join(process.env.LOCALAPPDATA, 'Temp');
const executable = path.join(root, 'rust/target/debug/zabor-hybrid-prototype.exe');
const artifacts = fs.mkdtempSync(path.join(temporary, 'zabor-hybrid-media-stream-'));
const id = randomBytes(16).toString('hex');
const title = 'zabor-hybrid-capture-' + id;
const clientTitle = 'zabor-hybrid-stream-client-' + id;
const strings = require('../../src/renderer/src/locales/ru.json');
const env = { ...process.env, PATH: path.join(root, 'rust/target/onnxruntime-win-x64-1.31.1/native') + path.delimiter + process.env.PATH,
  ZABOR_CAPTURE_FIXTURE_PROFILE: path.join(artifacts, 'fixture-profile'), ZABOR_HYBRID_FIXTURE_ID: id };
delete env.ELECTRON_RUN_AS_NODE;
const report = { scope: 'actual owned-window ScreenCapture and original-worker local receiver in fixture-labelled React/WebView; not camera, remote RTP, production or installed acceptance', artifacts, fixtureId: id, checks: [], errors: [], nativeErrors: [], cleanup: false };
const seal = () => { const bytes = fs.readFileSync(executable); return { bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') }; };
let capture, captureExit, client, clientExit, transport, page, identity;

async function until(check, name, timeout = 15000) {
  report.stage = name;
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) { const result = await check(); if (result) return result; await delay(50); }
  throw new Error('stream-fixture-timeout:' + name);
}

async function availablePort() {
  const server = net.createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const port = server.address().port;
  await new Promise(resolve => server.close(resolve));
  return port;
}

async function fixtureServer() {
  const methods = [], errors = [];
  let holding = null, held = null;
  const user = { id: 'fixture-owner', username: 'fixture', displayName: 'Fixture Profile', avatarColor: '#123abc', isOnline: true };
  const channel = { id: 'fixture-channel', name: 'Fixture Channel', ownerId: user.id, maxUsers: 8 };
  let settings = { inputVolume: 75, outputVolume: 100, speechAnalyzer: false, nativeOnly: 'fixture-private' };
  const server = http.createServer((request, response) => {
    if (request.method !== 'POST' || !request.url.startsWith('/zabor_v3/negotiate?')) { response.writeHead(404).end(); return; }
    response.setHeader('Content-Type', 'application/json');
    response.end(JSON.stringify({ connectionToken: 'owned-stream-fixture', negotiateVersion: 1, availableTransports: [{ transport: 'WebSockets', transferFormats: ['Text'] }] }));
  });
  const sockets = new WebSocketServer({ noServer: true, maxPayload: 8 * 1024 * 1024 });
  server.on('upgrade', (request, socket, head) => {
    if (!request.url.startsWith('/zabor_v3?id=')) { socket.destroy(); return; }
    sockets.handleUpgrade(request, socket, head, socket => sockets.emit('connection', socket));
  });
  const reply = (socket, request, result) => {
    assert.equal(typeof request.invocationId, 'string');
    if (socket.readyState === 1) socket.send(JSON.stringify({ type: 3, invocationId: request.invocationId, result }) + '\x1e');
  };
  sockets.on('connection', socket => {
    let handshake = false;
    socket.on('message', bytes => {
      try {
        for (const item of bytes.toString().split('\x1e').filter(Boolean)) {
          const request = JSON.parse(item);
          if (!handshake) { assert.deepEqual(request, { protocol: 'json', version: 1 }); handshake = true; socket.send('{}\x1e'); continue; }
          if (request.type === 6) continue;
          methods.push({ method: request.target, terminal: request.invocationId !== undefined });
          const args = request.arguments;
          let result;
          switch (request.target) {
            case 'CheckUserExists': result = args[0] === 'fixture'; break;
            case 'Login': assert.deepEqual(args.slice(0, 2), ['fixture', 'fixture-only']); result = user; break;
            case 'EnableCallResume': result = true; break;
            case 'GetChannels': result = [channel]; break;
            case 'GetFriends': case 'GetFriendRequests': case 'GetChannelInvites': result = []; break;
            case 'GetJokeOfTheDay': result = 'fixture joke'; break;
            case 'GetIceServers': result = { iceServers: [] }; break;
            case 'GetAudioSettings': result = JSON.stringify(settings); break;
            case 'SaveAudioSettings': settings = JSON.parse(args[0]); result = true; break;
            case 'JoinChannel': assert.deepEqual(args, [{ channelId: channel.id }]); result = { channel, users: [{ ...user, currentChannelId: channel.id }] }; break;
            case 'StartStream': assert.deepEqual(args, ['low']); result = true; break;
            case 'StopStream': assert.deepEqual(args, []); result = true; break;
            case 'LeaveChannel': assert.deepEqual(args, []); result = null; break;
            case 'EndCall': assert.deepEqual(args, []); assert.equal(request.invocationId, undefined); continue;
            case 'UpdateUserState': case 'SetSpeakingState': assert.equal(request.invocationId, undefined); continue;
            default: throw new Error('unexpected-owned-stream-method');
          }
          if (request.target === holding) { assert.equal(held, null); held = { socket, request, result }; continue; }
          if (request.invocationId !== undefined) reply(socket, request, result);
          else assert.equal(request.target, 'StopStream');
        }
      } catch { errors.push('invalid-owned-stream-request'); socket.close(); }
    });
  });
  server.listen(0, '127.0.0.1'); await once(server, 'listening');
  return { endpoint: 'http://127.0.0.1:' + server.address().port + '/zabor_v3', methods, errors,
    hold: name => { assert.equal(held, null); holding = name; }, held: () => held !== null,
    release: () => { assert.ok(held); const current = held; held = null; holding = null; reply(current.socket, current.request, current.result); },
    close: async () => { for (const socket of sockets.clients) socket.terminate(); await new Promise(resolve => sockets.close(resolve)); await new Promise(resolve => server.close(resolve)); } };
}

async function connectPage(url) {
  const socket = new WebSocket(url); await once(socket, 'open');
  const pending = new Map(), errors = []; let next = 0;
  socket.addEventListener('message', event => {
    const message = JSON.parse(event.data);
    if (message.id) {
      const task = pending.get(message.id); if (!task) return;
      pending.delete(message.id); clearTimeout(task.timer);
      if (message.error) task.reject(new Error('stream-cdp-error')); else task.resolve(message.result);
    } else if (message.method === 'Runtime.exceptionThrown') errors.push('webview-runtime-exception');
  });
  socket.addEventListener('close', () => { for (const task of pending.values()) { clearTimeout(task.timer); task.reject(new Error('stream-cdp-closed')); } pending.clear(); });
  const call = (method, params = {}) => new Promise((resolve, reject) => {
    const id = ++next, timer = setTimeout(() => { pending.delete(id); reject(new Error('stream-cdp-timeout')); }, 15000);
    pending.set(id, { resolve, reject, timer }); socket.send(JSON.stringify({ id, method, params }));
  });
  await call('Runtime.enable');
  const evaluate = async expression => {
    const result = await call('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true, userGesture: true });
    if (result.exceptionDetails) {
      const kind = result.exceptionDetails.exception?.className;
      throw new Error('stream-evaluation-failed:' + (['TypeError', 'ReferenceError', 'Error'].includes(kind) ? kind : 'unclassified') + ':' + report.stage);
    }
    return result.result.value;
  };
  const button = text => evaluate(`[...document.querySelectorAll('button')].find(b=>b.innerText===${JSON.stringify(text)}).click()`);
  const titleButton = text => evaluate(`document.querySelector(${JSON.stringify('button[title=' + JSON.stringify(text) + ']')}).click()`);
  const input = (index, value) => evaluate(`(()=>{const e=[...document.querySelectorAll('.glass-modal input')][${index}];Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(e,${JSON.stringify(value)});e.dispatchEvent(new Event('input',{bubbles:true}));})()`);
  return { evaluate, button, titleButton, input, errors, close: () => socket.close() };
}

const sampleExpression = mode => `(()=>{const c=document.querySelector('canvas[data-native-stream-mode="${mode}"]');if(!c||c.width<16||c.height<8)return null;const pixels=c.getContext('2d').getImageData(0,0,c.width,c.height).data,colors=new Set();let checksum=0;for(let i=0;i<pixels.length;i+=4){const v=pixels[i]+pixels[i+1]*256+pixels[i+2]*65536;if(colors.size<64)colors.add(v);checksum=(Math.imul(checksum,31)+v)>>>0;}return {width:c.width,height:c.height,colors:colors.size,checksum};})()`;

async function openPicker() {
  await page.titleButton(strings.stream.startHint);
  await until(() => page.evaluate(`document.querySelector('.glass-modal h2')?.innerText===${JSON.stringify(strings.stream.pickerTitle)}`), 'original-picker');
  assert.equal(await page.evaluate('document.querySelectorAll("canvas[data-native-picker-source]").length'), 0);
  await page.button(strings.stream.cameras);
  await until(() => page.evaluate('!document.querySelector(".glass-modal .animate-spin")'), 'excluded-camera-inventory');
  assert.equal(await page.evaluate('document.querySelectorAll("canvas[data-native-picker-source]").length'), 0);
  await page.button(strings.stream.apps);
  await until(() => page.evaluate('document.querySelectorAll("canvas[data-native-picker-source]").length===1'), 'owned-window-inventory');
  assert.equal(await page.evaluate('document.querySelector("canvas[data-native-picker-source]").getAttribute("aria-label")'), title);
  await until(() => page.evaluate('document.querySelector("canvas[data-native-picker-source]").width>1'), 'actual-owned-window-preview');
  await page.evaluate('document.querySelector("canvas[data-native-picker-source]").closest("button").click()');
  await until(() => page.evaluate('document.querySelectorAll(".glass-modal input[type=checkbox]").length===2'), 'source-options');
  await page.evaluate('(()=>{const a=[...document.querySelectorAll(".glass-modal input[type=checkbox]")];if(a[0].checked)a[0].click();if(a[1].checked)a[1].click();})()');
  assert.equal(await page.evaluate('[...document.querySelectorAll(".glass-modal input[type=checkbox]")].some(e=>e.checked)'), false);
}

async function run() {
  report.executable = seal();
  capture = spawn('cmd.exe', ['/d', '/c', require('electron'), path.join(__dirname, 'capture-fixture.cjs'), '--capture-fixture=' + id, '--fixture-size=1280x720', '--fixture-borderless', '--fixture-unthrottled', '--fixture-no-cadence'], { cwd: root, env, stdio: ['pipe', 'pipe', 'pipe'] });
  captureExit = once(capture, 'exit'); capture.stdin.on('error', () => {});
  capture.stderr.resume();
  identity = await new Promise((resolve, reject) => {
    let output = ''; const timer = setTimeout(() => reject(new Error('capture-fixture-startup-timeout')), 15000);
    capture.stdout.on('data', bytes => { output += bytes; for (const line of output.split('\n')) {
      if (!line.startsWith('{')) continue;
      try { const value = JSON.parse(line); if (value.state === 'capture-fixture-ready') { clearTimeout(timer); resolve(value); } } catch {}
    } });
    capture.once('exit', () => { clearTimeout(timer); reject(new Error('capture-fixture-early-exit')); });
  });
  assert.equal(identity.title, title); assert.match(identity.windowId, /^[1-9]\d*$/);
  transport = await fixtureServer(); const port = await availablePort();
  client = spawn('cmd.exe', ['/d', '/c', executable, '--ui-prototype', '--screen=login', '--account-fixture', '--audio-fixture', '--stream-fixture', '--fixture-window=' + identity.windowId, '--fixture-title=' + title],
    { cwd: root, env: { ...env, ZABOR_HYBRID_TEST_SERVER_URL: transport.endpoint, WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: '--remote-debugging-port=' + port + ' --remote-debugging-address=127.0.0.1' }, stdio: ['ignore', 'pipe', 'pipe'] });
  clientExit = once(client, 'exit');
  client.stdout.resume();
  let nativeOutput = '';
  client.stderr.on('data', bytes => {
    nativeOutput = (nativeOutput + bytes.toString()).slice(-8192);
    const lines = nativeOutput.split(/\r?\n/);
    nativeOutput = lines.pop();
    for (const line of lines) {
      if (/^[a-z][a-z0-9-]+$/.test(line)) report.nativeErrors.push(line);
      const panic = line.match(/panicked at ([a-zA-Z0-9_ .:\/\\-]+:\d+:\d+):/);
      if (panic) report.nativeErrors.push('panic:' + panic[1]);
      if (line.includes('there is no reactor running')) report.nativeErrors.push('missing-native-runtime-context');
    }
  });
  const target = await until(async () => {
    if (client.exitCode !== null) throw new Error('stream-client-early-exit');
    try { return (await (await fetch('http://127.0.0.1:' + port + '/json/list', { signal: AbortSignal.timeout(1000) })).json()).find(target => target.type === 'page' && target.url.startsWith('http://tauri.localhost/')); } catch { return null; }
  }, 'native-webview');
  page = await connectPage(target.webSocketDebuggerUrl);
  await until(() => page.evaluate('!!document.querySelector("[data-hybrid-prototype]") && document.querySelectorAll(".glass-modal input").length>=2'), 'fixture-labelled-react-startup');
  const info = await page.evaluate('window.__TAURI__.core.invoke("probe_info")');
  assert.equal(info.mode, 'ui-prototype'); assert.equal(info.streamFixture, true); assert.equal(info.accountFixture, true); assert.equal(info.audioFixture, true);
  assert.equal(await page.evaluate('window.__TAURI__.core.invoke("probe_start",{width:640,height:360}).then(()=>false,()=>true)'), true);
  await page.evaluate(`(()=>{
    const original=window.__TAURI__, invoke=original.core.invoke;
    window.__streamReceipts=[];
    window.__TAURI__={...original,core:{...original.core,invoke:(command,args)=>{
      const pending=invoke(command,args);
      if(command==='stream_capture')void pending.then(receipt=>window.__streamReceipts.push({action:args.action,receipt}),()=>undefined);
      return pending;
    }}};
    if(window.__TAURI__.core.invoke===invoke)throw new Error('stream-receipt-observer-unavailable');
  })()`);
  await page.evaluate('(()=>{window.__streamBrowserMediaCalls=0;const denied=()=>{window.__streamBrowserMediaCalls++;throw new Error("browser-media-forbidden")};navigator.mediaDevices.getUserMedia=denied;navigator.mediaDevices.enumerateDevices=denied;window.AudioContext=denied;window.webkitAudioContext=denied;window.RTCPeerConnection=denied;window.MediaStream=denied;})()');
  await page.input(0, 'fixture'); await page.input(1, 'fixture-only'); await page.button(strings.auth.continue);
  await until(() => page.evaluate('document.body.innerText.includes("Fixture Channel")'), 'native-login');
  await page.evaluate('[...document.querySelectorAll("[role=button]")].find(e=>e.innerText==="Fixture Channel").click()');
  await until(() => page.evaluate(`!!document.querySelector(${JSON.stringify('button[title=' + JSON.stringify(strings.stream.startHint) + ']')})`), 'original-channel', 45000);
  report.checks.push('explicit loopback fixture; original native account/channel; synthetic VideoProbe and browser media denied');
  for (let cycle = 0; cycle < 2; cycle++) {
    await openPicker();
    if (cycle === 0) transport.hold('StartStream');
    await page.button(strings.stream.confirm);
    if (cycle === 0) {
      await until(transport.held, 'held-native-start');
      assert.equal(await page.evaluate('!!document.querySelector(".glass-modal h2")'), true);
      assert.equal(await page.evaluate('document.querySelectorAll("canvas[data-native-stream-owner]").length'), 0);
      assert.equal(await page.evaluate('window.__streamReceipts.length'), 0);
      transport.release(); report.checks.push('held StartStream cannot close picker or fabricate a ready local source');
    }
    await until(() => page.evaluate('!document.querySelector(".glass-modal h2")'), 'confirmed-picker-close');
    const started = await page.evaluate('window.__streamReceipts.at(-1)');
    assert.equal(started.action.kind, 'start');
    assert.deepEqual(started.receipt, { context: started.action.context, kind: 'started', sharing: true, cleanupComplete: false });
    const thumbnail = await until(() => page.evaluate(sampleExpression('thumbnail')), 'native-local-thumbnail');
    report.lastThumbnail = thumbnail;
    assert.ok(thumbnail.colors > 4);
    await page.evaluate('document.querySelector("canvas[data-native-stream-mode=thumbnail]").closest("div.cursor-pointer").click()');
    const first = await until(() => page.evaluate(sampleExpression('live')), 'original-focused-stream');
    report.lastLive = first;
    assert.ok(first.colors > 4);
    const changing = await until(async () => { const current = await page.evaluate(sampleExpression('live')); return current && current.checksum !== first.checksum ? current : null; }, 'time-changing-owned-window-pixels');
    (report.cycles ??= []).push({ thumbnail: { width: thumbnail.width, height: thumbnail.height, colors: thumbnail.colors }, live: { width: changing.width, height: changing.height, colors: changing.colors }, timeChanging: true });
    if (cycle === 0) {
      const visibleCount = await page.evaluate('document.querySelectorAll("canvas[data-native-stream-owner]").length');
      assert.ok(visibleCount > 0);
      await page.evaluate('window.windowControls.minimize()');
      await until(() => page.evaluate('window.__TAURI__.core.invoke("probe_info").then(i=>i.minimized)'), 'native-minimize');
      await until(() => page.evaluate(`document.querySelectorAll('canvas[data-native-stream-owner]').length===${visibleCount} && [...document.querySelectorAll('canvas[data-native-stream-owner]')].every(c=>c.width===1)`), 'hidden-presentation-cleared');
      await page.evaluate('window.__TAURI__.core.invoke("window_action",{action:"toggle-maximize"})');
      await until(() => page.evaluate('window.__TAURI__.core.invoke("probe_info").then(i=>!i.minimized)'), 'native-restore');
      await until(() => page.evaluate(sampleExpression('live')), 'fresh-visible-native-demand');
      report.checks.push('native hide clears actual canvas; restore requires fresh exact demand');
    }
    await page.titleButton(strings.stream.stopHint);
    await until(() => page.evaluate(`window.__streamReceipts.length===${(cycle + 1) * 2}`), 'original-worker-stop-receipt');
    const stopped = await page.evaluate('window.__streamReceipts.at(-1)');
    assert.equal(stopped.action.kind, 'stop');
    assert.deepEqual(stopped.action.context, started.action.context);
    assert.deepEqual(stopped.receipt, { context: started.action.context, kind: 'stopped', sharing: false, cleanupComplete: true });
    await until(() => page.evaluate('document.querySelectorAll("canvas[data-native-stream-owner]").length===0'), 'terminal-native-stop');
  }
  assert.equal(await page.evaluate('window.__streamBrowserMediaCalls'), 0);
  assert.deepEqual(page.errors, []); assert.deepEqual(transport.errors, []);
  assert.equal(transport.methods.filter(item => item.method === 'StartStream' && item.terminal).length, 2);
  assert.equal(transport.methods.filter(item => item.method === 'StopStream' && item.terminal).length, 2);
  report.checks.push('two original picker/capture/local-receiver/focused-canvas/stop cycles; exact owned previews only; no recordings');
}

async function cleanup() {
  const errors = [];
  if (client?.exitCode === null) {
    await page?.evaluate('window.__TAURI__.core.invoke("window_action",{action:"close"})').catch(() => {});
    const close = spawnSync('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'stream-fixture-close.py'), clientTitle], { cwd: root, stdio: 'ignore', timeout: 15000 });
    if (close.status !== 0) errors.push(new Error('owned-stream-client-close-request-failed'));
    try { await Promise.race([clientExit, delay(15000, undefined, { ref: false }).then(() => { throw new Error('owned-stream-client-cleanup-timeout'); })]); }
    catch (error) { errors.push(error); }
  }
  page?.close();
  if (capture?.exitCode === null) {
    capture.stdin.end('stop\n');
    let requested = true;
    if (identity) {
      const close = spawnSync('cmd.exe', ['/d', '/c', 'python', path.join(__dirname, 'fixture-control.py'), identity.windowId, identity.title], { cwd: root, stdio: 'ignore', timeout: 15000 });
      requested = close.status === 0;
    }
    try { await Promise.race([captureExit, delay(15000, undefined, { ref: false }).then(() => { throw new Error('owned-capture-cleanup-timeout'); })]); }
    catch (error) { errors.push(error); }
    if (!requested && capture.exitCode === null) errors.push(new Error('owned-capture-close-request-failed'));
  }
  await transport?.close();
  report.exits = { client: client?.exitCode ?? null, capture: capture?.exitCode ?? null };
  if (client?.exitCode === null || capture?.exitCode === null) {
    for (const error of errors) report.errors.push(error.message);
    throw new Error('owned-stream-process-still-running-artifacts-retained');
  }
  assert.equal(fs.lstatSync(artifacts).isSymbolicLink(), false);
  await fs.promises.rm(artifacts, { recursive: true, force: false, maxRetries: 20, retryDelay: 100 });
  for (const error of errors) report.errors.push(error.message);
  assert.equal(errors.length, 0);
  assert.equal(client?.exitCode ?? 0, 0); assert.equal(capture?.exitCode ?? 0, 0);
  assert.equal(fs.readdirSync(temporary).some(name => name.startsWith('zabor-hybrid-account-' + id + '-')), false);
  assert.deepEqual(seal(), report.executable);
  report.cleanup = true;
}

void run().catch(error => { report.errors.push(error.message); process.exitCode = 1; }).finally(async () => {
  try { await cleanup(); } catch (error) { report.errors.push(error.message); process.exitCode = 1; }
  console.log(JSON.stringify(report, null, 2));
});
