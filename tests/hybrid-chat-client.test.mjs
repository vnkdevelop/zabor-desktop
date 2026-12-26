import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import path from 'node:path';
import { prototypeBuild } from '../scripts/hybrid/prototype-build.mjs';

function deferred() {
  let resolve, reject;
  const promise = new Promise((a, b) => { resolve = a; reject = b; });
  return { promise, resolve, reject };
}

function view(peer = 'peer', text = 'fixture') {
  return { owner: 'owner', peer, connected: false, route: 'unknown', messages: [{ id: 'message', ownerId: 'owner', conversationId: peer, senderId: 'owner', targetId: peer, kind: 'text', text, createdAt: 1, sequence: 1, delivery: 'pending', file: null }] };
}

function fileView(peer = 'peer', state = 'missing', saved = false) {
  const data = view(peer);
  data.messages[0] = { ...data.messages[0], kind: 'file', text: '', senderId: peer, targetId: 'owner', delivery: 'delivered',
    file: { name: 'owned.bin', size: 1, sha256: 'a'.repeat(64), storedName: null, savedPath: saved ? 'native-saved:message' : null,
      sourceAvailable: false, transferState: state, progress: state === 'transferring' ? 0.25 : 0 } };
  return data;
}

function fixture() {
  const exports = {};
  const source = readFileSync(new URL('../src/renderer/src/hybrid/chat-client.ts', import.meta.url), 'utf8');
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, { exports, TextEncoder });
  let context = { generation: 1, owner: 'owner', peers: ['peer', 'other'], online: true };
  const calls = [], applied = [], failures = [], resets = [], progress = [];
  let request = async value => value.action.kind === 'ready' ? { kind: 'chat-ready', owner: 'owner' } : { kind: 'chat', data: view(value.action.peer), eventSequence: calls.length };
  const client = new exports.ChatClient(value => { calls.push(value); return request(value); }, () => context, value => applied.push(value), async error => { failures.push(error); }, () => resets.push(true), value => progress.push(value));
  return { client, calls, applied, failures, resets, progress, context, setContext(value) { context = value; }, setRequest(value) { request = value; }, decode: exports.decodeChatView };
}

test('chat awaits original terminal text result without optimistic messages or peer acknowledgements', async () => {
  const f = fixture(), held = deferred();
  f.setRequest(() => held.promise);
  const send = f.client.sendText('peer', 'fixture');
  await Promise.resolve();
  assert.equal(f.applied.length, 0);
  assert.equal(f.calls.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls[0])), { kind: 'chat', generation: 1, owner: 'owner', action: { kind: 'send-text', peer: 'peer', text: 'fixture' } });
  held.resolve({ kind: 'chat', data: view(), eventSequence: 2 });
  await send;
  assert.equal(f.applied[0].messages[0].delivery, 'pending');
  assert.equal(f.applied[0].connected, false);
});

test('chat retains independent per-peer watermarks and does not reapply unchanged read projections', () => {
  const f = fixture();
  f.client.presentation(f.context, view('peer', 'new'), 30);
  f.client.presentation(f.context, view('other', 'independent'), 3);
  f.client.presentation(f.context, view('peer', 'old'), 2);
  f.client.presentation(f.context, view('peer', 'new'), 31);
  assert.equal(f.applied.length, 2);
  assert.equal(f.applied[0].messages[0].text, 'new');
  assert.equal(f.applied[1].peer, 'other');
});

test('native progress has independent exact-view watermarks and cannot replace sibling or full-view state', () => {
  const f = fixture(), partial = { owner: 'owner', peer: 'peer', id: 'message', progress: 0.5, viewSequence: 10 };
  f.client.presentation(f.context, fileView('peer', 'transferring'), 10);
  f.client.presentation(f.context, view('other', 'sibling'), 2);
  f.client.progressEvent(f.context, partial, 20);
  f.client.progressEvent(f.context, { ...partial, progress: 0.4 }, 19);
  f.client.progressEvent(f.context, { ...partial, progress: 0.3 }, 21);
  f.client.presentation(f.context, fileView('peer', 'transferring'), 10);
  assert.equal(f.progress.length, 1);
  assert.equal(f.applied.length, 2);
  assert.equal(f.applied[1].messages[0].text, 'sibling');
  f.client.presentation(f.context, fileView('peer', 'available', true), 15);
  assert.equal(f.applied.length, 3);
  assert.equal(f.applied.at(-1).messages[0].file.savedPath, 'native-saved:message');
  assert.equal(f.failures.length, 0);
});

test('held progress rejects cancel completion same-message retry and foreign owner or generation', () => {
  const f = fixture(), progress = { owner: 'owner', peer: 'peer', id: 'message', progress: 0.75, viewSequence: 1 };
  f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
  f.client.presentation(f.context, fileView('peer', 'missing'), 3);
  f.client.progressEvent(f.context, progress, 10);
  f.client.presentation(f.context, fileView('peer', 'transferring'), 4);
  f.client.progressEvent(f.context, progress, 11);
  f.client.progressEvent(f.context, { ...progress, viewSequence: 4 }, 12);
  f.client.presentation(f.context, fileView('peer', 'available', true), 5);
  f.client.progressEvent(f.context, { ...progress, viewSequence: 5 }, 13);
  const replacement = { ...f.context, generation: 2 };
  f.setContext(replacement);
  f.client.progressEvent(f.context, { ...progress, viewSequence: 4 }, 14);
  f.client.presentation(replacement, fileView('peer', 'transferring'), 1);
  f.client.progressEvent(f.context, progress, 15);
  f.client.progressEvent(replacement, { ...progress, owner: 'foreign' }, 16);
  assert.equal(f.progress.length, 1);
  assert.equal(f.applied.at(-1).messages[0].file.progress, 0.25);
});

test('progress metadata cannot invent messages or native tokens and malformed envelopes fail closed', () => {
  const f = fixture(), value = { owner: 'owner', peer: 'peer', id: 'message', progress: 0.5, viewSequence: 1 };
  f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
  f.client.progressEvent(f.context, { ...value, id: 'absent' }, 2);
  f.client.progressEvent(f.context, { ...value, peer: 'stranger' }, 3);
  for (const change of [item => { item.progress = -1; }, item => { item.progress = 2; }, item => { item.viewSequence = Number.MAX_SAFE_INTEGER + 1; }, item => { item.path = 'forbidden'; }, item => { item.storedName = 'native-cache:message'; }]) {
    const item = { ...value }; change(item); f.client.progressEvent(f.context, item, 4);
  }
  assert.equal(f.progress.length, 0);
  assert.equal(f.applied.length, 1);
  assert.equal(f.failures.length, 5);
});

test('light progress presentation changes only original incoming progress and preserves terminal metadata and sibling state', () => {
  const exports = {}, incoming = fileView('peer', 'transferring').messages[0], sibling = view('peer', 'sibling').messages[0];
  sibling.id = 'sibling';
  const other = view('other').messages;
  let state = { messages: { peer: [incoming, sibling], other }, routes: { peer: 'unknown' }, unread: { peer: true }, loaded: { 'owner:peer': true } };
  const store = { setState: update => { state = { ...state, ...update(state) }; } };
  let account = { currentUser: { id: 'owner' }, friends: [{ id: 'peer' }] };
  vm.runInNewContext(ts.transpileModule(readFileSync('src/renderer/src/hybrid/chat-store.ts', 'utf8'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, {
    exports, require: name => ({ zustand: { create: () => store }, '../store/useAppStore': { useAppStore: { getState: () => account } },
      './chatPeer': {}, './prototype': {} })[name],
  });
  const value = { owner: 'owner', peer: 'peer', id: 'message', progress: 0.75, viewSequence: 1 };
  const unread = state.unread, routes = state.routes, loaded = state.loaded;
  exports.presentNativeChatFileProgress(value);
  assert.equal(state.messages.peer[0].file.progress, 0.75);
  assert.equal(state.messages.peer[1], sibling);
  assert.equal(state.messages.other, other);
  assert.equal(state.unread, unread); assert.equal(state.routes, routes); assert.equal(state.loaded, loaded);
  const updated = state.messages.peer;
  exports.presentNativeChatFileProgress({ ...value, progress: 0.4 });
  assert.equal(state.messages.peer, updated);
  state.messages.peer = fileView('peer', 'available', true).messages;
  exports.presentNativeChatFileProgress(value);
  assert.equal(state.messages.peer[0].file.savedPath, 'native-saved:message');
  const terminal = state.messages.peer;
  account = { ...account, currentUser: { id: 'replacement' } };
  exports.presentNativeChatFileProgress(value);
  assert.equal(state.messages.peer, terminal);
});

test('progress-triggered MarkRead shares one original terminal promise without queue growth or repeated read-through', async () => {
  const f = fixture(), held = deferred(), tasks = [];
  f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
  f.setRequest(() => held.promise);
  const first = f.client.markRead('peer'); tasks.push(first);
  let finished = false; first.then(() => { finished = true; });
  try {
    for (let index = 0; index < 64; index++) {
      f.client.progressEvent(f.context, { owner: 'owner', peer: 'peer', id: 'message', progress: 0.3 + index / 100, viewSequence: 1 }, index + 2);
      const duplicate = f.client.markRead('peer'); tasks.push(duplicate);
      assert.equal(duplicate, first);
    }
    await Promise.resolve();
    assert.equal(f.calls.length, 1);
    assert.equal(finished, false);
    assert.equal(f.applied[0].messages[0].delivery, 'delivered');
  } finally {
    const data = fileView('peer', 'transferring'); data.messages[0].delivery = 'read';
    held.resolve({ kind: 'chat', data, eventSequence: 70 });
    await Promise.allSettled(tasks);
  }
  assert.equal(finished, true);
  assert.equal(f.client.markRead('peer'), first);
  const terminal = fileView('peer', 'available', true); terminal.messages[0].delivery = 'read';
  f.client.presentation(f.context, terminal, 71);
  assert.equal(f.client.markRead('peer'), first);
  assert.equal(f.calls.length, 1);
  assert.equal(f.applied.at(-1).messages[0].file.savedPath, 'native-saved:message');
});

test('a newer incoming message never reuses an older held MarkRead and stale terminal read views cannot rewind it', async () => {
  const f = fixture(), held = deferred(), secondHeld = deferred();
  const firstView = fileView('peer', 'transferring');
  f.client.presentation(f.context, firstView, 1);
  f.setRequest(() => f.calls.length === 1 ? held.promise : secondHeld.promise);
  const first = f.client.markRead('peer');
  await Promise.resolve();
  const newer = fileView('peer', 'transferring');
  newer.messages.push({ ...view().messages[0], id: 'incoming-2', senderId: 'peer', targetId: 'owner', sequence: 2, delivery: 'delivered' });
  f.client.presentation(f.context, newer, 30);
  const second = f.client.markRead('peer');
  try { assert.notEqual(first, second); }
  finally { firstView.messages[0].delivery = 'read'; held.resolve({ kind: 'chat', data: firstView, eventSequence: 2 }); }
  await first;
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(f.calls.length, 2);
  assert.equal(f.applied.at(-1).messages.length, 2);
  assert.equal(f.applied.at(-1).messages[1].delivery, 'delivered');
  const readView = { ...newer, messages: newer.messages.map(message => ({ ...message, delivery: 'read' })) };
  f.client.presentation(f.context, readView, 31);
  let finished = false; second.then(() => { finished = true; });
  const duplicate = f.client.markRead('peer');
  try { assert.equal(duplicate, second); assert.equal(finished, false); }
  finally { secondHeld.resolve({ kind: 'chat', data: readView, eventSequence: 31 }); }
  await Promise.all([second, duplicate]);
  assert.equal(f.client.markRead('peer'), second);
});

test('MarkRead failure and native delivery or identity regressions require a new original request', async () => {
  const f = fixture();
  f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
  f.setRequest(async () => { throw new Error('owned-read-failed'); });
  const failed = f.client.markRead('peer');
  const duplicate = f.client.markRead('peer');
  await Promise.allSettled([failed, duplicate]);
  assert.equal(duplicate, failed);
  await assert.rejects(failed, /owned-read-failed/);
  assert.equal(f.failures.length, 1);
  let sequence = 1;
  f.setRequest(async () => { const data = fileView('peer', 'transferring'); data.messages[0].delivery = 'read'; return { kind: 'chat', data, eventSequence: ++sequence }; });
  const successful = f.client.markRead('peer');
  assert.notEqual(successful, failed);
  await successful;
  const outgoing = fileView('peer', 'transferring'); outgoing.messages[0].delivery = 'read'; outgoing.messages.push({ ...view().messages[0], id: 'outgoing-2', sequence: 2 });
  f.client.presentation(f.context, outgoing, 3);
  assert.equal(f.client.markRead('peer'), successful);
  f.client.presentation(f.context, fileView('peer', 'transferring'), 4);
  const regressed = f.client.markRead('peer');
  assert.notEqual(regressed, successful); await regressed;
  const replaced = fileView('peer', 'transferring'); replaced.messages[0].id = 'replacement-id';
  f.client.presentation(f.context, replaced, 5);
  const replacement = f.client.markRead('peer');
  assert.notEqual(replacement, regressed); await replacement;
  assert.equal(f.calls.length, 4);
});

test('a stale original MarkRead reply cannot cache acknowledgement for a newer unread view of the same message', async () => {
  const f = fixture(), held = deferred();
  f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
  f.setRequest(() => held.promise);
  const first = f.client.markRead('peer');
  await Promise.resolve();
  f.client.presentation(f.context, fileView('peer', 'transferring'), 30);
  assert.equal(f.client.markRead('peer'), first);
  const old = fileView('peer', 'transferring'); old.messages[0].delivery = 'read';
  held.resolve({ kind: 'chat', data: old, eventSequence: 2 });
  await first;
  assert.equal(f.applied.at(-1).messages[0].delivery, 'delivered');
  f.setRequest(async () => ({ kind: 'chat', data: old, eventSequence: 31 }));
  const current = f.client.markRead('peer'); assert.notEqual(current, first); await current;
  assert.equal(f.calls.length, 2);
  assert.equal(f.applied.at(-1).messages[0].delivery, 'read');
});

test('cached MarkRead is peer-specific and cannot cross peer removal close disposal or owner generation', async () => {
  for (const mode of ['peer-removal', 'close', 'dispose', 'generation']) {
    const f = fixture(); f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
    f.setRequest(async request => { const data = fileView(request.action.peer, 'transferring'); data.messages[0].delivery = 'read'; return { kind: 'chat', data, eventSequence: f.calls.length + 1 }; });
    const first = f.client.markRead('peer'); await first;
    assert.equal(f.client.markRead('peer'), first);
    f.client.presentation(f.context, fileView('other', 'transferring'), 1);
    const other = f.client.markRead('other'); assert.notEqual(other, first); await other;
    if (mode === 'peer-removal') {
      f.setContext({ ...f.context, peers: ['other'] }); await assert.rejects(f.client.markRead('peer'), /chat-unavailable/);
      f.setContext(f.context);
      const readded = f.client.markRead('peer'); assert.notEqual(readded, first); await readded;
    }
    else if (mode === 'dispose') { f.client.dispose(); await assert.rejects(f.client.markRead('peer'), /chat-unavailable/); }
    else {
      if (mode === 'close') f.client.close(); else f.setContext({ ...f.context, generation: 2 });
      const current = f.client.markRead('peer'); assert.notEqual(current, first); await current;
    }
  }
});

test('close dispose and same-user generation replacement reject held replies and queued old actions', async () => {
  for (const action of ['close', 'dispose', 'replace']) {
    const f = fixture(), held = deferred();
    f.setRequest(() => held.promise);
    const first = f.client.sendText('peer', 'fixture');
    const queued = f.client.remove('peer', 'message');
    const firstRejected = assert.rejects(first, /chat-cancelled/), queuedRejected = assert.rejects(queued, /chat-cancelled/);
    await Promise.resolve();
    if (action === 'replace') f.setContext({ ...f.context, generation: 2 });
    else f.client[action]();
    held.resolve({ kind: 'chat', data: view(), eventSequence: 100 });
    await Promise.all([firstRejected, queuedRejected]);
    assert.equal(f.applied.length, 0);
    assert.equal(f.calls.length, 1);
    assert.equal(f.failures.length, 0);
  }
});

test('replacement owner has fresh watermarks and foreign events never change presentation', () => {
  const f = fixture();
  f.client.presentation(f.context, view(), 100);
  const replacement = { ...f.context, generation: 2 };
  f.setContext(replacement);
  f.client.presentation(f.context, view('peer', 'stale'), 101);
  f.client.presentation(replacement, view('peer', 'replacement'), 1);
  assert.equal(f.applied.length, 2);
  assert.equal(f.applied[1].messages[0].text, 'replacement');
  assert.equal(f.resets.length, 1);
});

test('native failures reject operations without falsely deleting or delivering displayed messages', async () => {
  const f = fixture();
  f.client.presentation(f.context, view(), 1);
  f.setRequest(async () => { throw { code: 'chat-storage-unavailable', key: 'chat.storageFailed' }; });
  await assert.rejects(f.client.remove('peer', 'message'));
  assert.equal(f.applied.length, 1);
  assert.equal(f.applied[0].messages.length, 1);
  assert.equal(f.failures.length, 1);
});

test('offline local requests preserve exact owner and never start a browser transport', async () => {
  const f = fixture();
  f.setContext({ ...f.context, online: false });
  await f.client.sendText('peer', 'offline');
  assert.equal(f.calls.length, 1);
  assert.equal(f.calls[0].kind, 'chat');
  assert.equal(f.applied[0].messages[0].delivery, 'pending');
  assert.equal(f.client.diagnostics('peer').connectedAt, null);
});

test('chat admission rejects foreign peers oversized text and a bounded pending queue before native calls', async () => {
  const f = fixture();
  await assert.rejects(f.client.sendText('stranger', 'fixture'));
  await assert.rejects(f.client.sendText('peer', '😀'.repeat(2001)));
  await assert.rejects(f.client.sendText('peer', ' '));
  assert.equal(f.calls.length, 0);
  const held = deferred();
  f.setRequest(() => held.promise);
  const tasks = Array.from({ length: 16 }, () => f.client.read('peer'));
  await assert.rejects(f.client.read('peer'), /chat-unavailable/);
  const rejected = tasks.map(task => assert.rejects(task, /chat-cancelled/));
  await Promise.resolve();
  f.client.close();
  held.resolve({ kind: 'chat', data: view(), eventSequence: 1 });
  await Promise.all(rejected);
  assert.equal(f.calls.length, 1);
});

test('chat decoder strips unrelated fields and admits only matching opaque file tokens', () => {
  const f = fixture(), data = view();
  data.messages[0].kind = 'file'; data.messages[0].text = '';
  data.messages[0].file = { name: 'fixture.bin', size: 1, sha256: 'a'.repeat(64), storedName: 'native-cache:message', savedPath: 'native-saved:message', sourceAvailable: true, transferState: 'available', progress: 1, privateField: 'not-exported' };
  assert.equal(JSON.stringify(f.decode(data)).includes('privateField'), false);
  data.messages[0].file.savedPath = 'C:\\private\\fixture.bin';
  assert.throws(() => f.decode(data), /chat-protocol-invalid/);
});

test('chat decoder rejects foreign identities duplicates unsafe numbers malformed files and silent truncation', () => {
  const f = fixture();
  for (const change of [data => { data.messages[0].ownerId = 'other'; }, data => { data.messages.push(data.messages[0]); }, data => { data.messages[0].sequence = Number.MAX_SAFE_INTEGER + 1; }, data => { data.messages = Array(2049).fill(data.messages[0]); }, data => { data.messages[0].file = {}; }, data => { data.connected = false; data.route = 'signalr'; }]) {
    const data = view(); change(data); assert.throws(() => f.decode(data), /chat-protocol-invalid/);
  }
});

test('hybrid build replaces only original chat runtime boundaries and retains original ChatPanel markup', () => {
  const root = path.resolve('.'), plugin = prototypeBuild(root);
  const importer = path.join(root, 'src/renderer/src/components/Chat/ChatPanel.tsx');
  assert.match(plugin.resolveId('../../store/useChatStore', importer), /hybrid\/chat-store\.ts$/);
  assert.match(plugin.resolveId('../../services/chatPeer', importer), /hybrid\/chatPeer\.ts$/);
  const store = readFileSync(new URL('../src/renderer/src/hybrid/chat-store.ts', import.meta.url), 'utf8');
  assert.match(store, /upsert: deniedAsync/); assert.match(store, /updateDeliveries: deniedAsync/);
  assert.doesNotMatch(store, /indexedDB|crypto\.subtle|saveMessage\(/);
});

test('file operations send only owner peer and message authority and wait for original terminal projection', async () => {
  const f = fixture(), held = deferred();
  f.setRequest(() => held.promise);
  const saved = f.client.files({ kind: 'save', peer: 'peer', id: 'message' });
  await Promise.resolve();
  assert.equal(f.applied.length, 0);
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls[0])), { kind: 'files', generation: 1, owner: 'owner', action: { kind: 'save', peer: 'peer', id: 'message' } });
  held.resolve({ kind: 'chat', data: view(), eventSequence: 3 });
  await saved;
  assert.equal(f.applied.length, 1);
  assert.equal(f.applied[0].messages[0].delivery, 'pending');
});

test('native picker cancellation is not a successful staged message or an optimistic file mutation', async () => {
  const f = fixture();
  f.setRequest(async () => ({ kind: 'file-cancelled' }));
  await f.client.files({ kind: 'pick-and-send', peer: 'peer' });
  assert.equal(f.calls[0].kind, 'files');
  assert.equal(f.applied.length, 0);
  assert.equal(f.failures.length, 0);
});

test('file failure and replacement cannot confirm a saved path or clear replacement metadata', async () => {
  const f = fixture(), held = deferred();
  f.setRequest(() => held.promise);
  const request = f.client.files({ kind: 'clear', peer: 'peer', id: 'message' });
  const rejected = assert.rejects(request, /chat-cancelled/);
  await Promise.resolve();
  f.setContext({ ...f.context, generation: 2 });
  held.resolve({ kind: 'chat', data: view(), eventSequence: 10 });
  await rejected;
  assert.equal(f.applied.length, 0);
  assert.equal(f.failures.length, 0);
});

test('build-only file dispatch preserves original JSX and excludes arbitrary browser storage updates', () => {
  const root = path.resolve('.'), file = path.join(root, 'src/renderer/src/components/Chat/ChatPanel.tsx');
  const original = readFileSync(file, 'utf8'), transformed = prototypeBuild(root).transform(original, file).code;
  const jsx = source => {
    const parsed = ts.createSourceFile('ChatPanel.tsx', source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX), nodes = [];
    const visit = node => { if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node) || ts.isJsxFragment(node)) nodes.push(node.getText(parsed).replace(/\r\n/g, '\n')); ts.forEachChild(node, visit); };
    visit(parsed); return nodes;
  };
  const normalized = transformed
    .replace(' overflow-hidden">\n      <div className="h-16', ' overflow-hidden" onDragEnter={handleDragEnter} onDragOver={event => event.preventDefault()} onDragLeave={handleDragLeave} onDrop={handleDrop}>\n      <div className="h-16')
    .replaceAll('onClick={cancel}', 'onClick={() => setDroppedFiles([])}')
    .replace('.sendFiles(friend.id).catch(() => undefined)', '.sendFiles(friend.id)');
  assert.deepEqual(jsx(normalized), jsx(original));
  assert.match(transformed, /useNativeChatDrop\(rootRef, currentUser.id, friend.id\)/);
  assert.match(transformed, /kind: 'send-dropped-files', peer: friend.id, dropId: selection.dropId, generation: selection.generation/);
  assert.doesNotMatch(transformed, /getPathForFile|DataTransfer/);
  assert.match(transformed, /await operateNativeChatFile\(message\)/);
  const action = transformed.slice(transformed.indexOf('  const download = async'), transformed.indexOf('  const confirmDroppedFiles ='));
  assert.doesNotMatch(action, /upsert|savedPath|chatFileSaveTo|chatFilePickSavePath/);
});

test('chat context menu copy uses an immediate fallback and keeps link text intact', () => {
  const panel = readFileSync('src/renderer/src/components/Chat/ChatPanel.tsx', 'utf8');
  assert.match(panel, /function copyTextFallback\(/);
  assert.match(panel, /document\.execCommand\('copy'\)/);
  assert.match(panel, /navigator\.clipboard\?\.writeText/);
  assert.match(panel, /copyText\(menu\.selectedText!\)/);
  assert.match(panel, /copyText\(menu\.message\.text\)/);
  assert.match(panel, /renderMessageContent\(message\.text\)/);
});

test('native dialog ownership is attached once before the original Application and cancellation never enumerates warning windows', () => {
  const platform = readFileSync('rust/crates/zabor-desktop-platform/src/file_dialog.rs', 'utf8').split('#[cfg(test)]\nmod tests')[0];
  const bridge = readFileSync('src-tauri/src/account_bridge.rs', 'utf8');
  const main = readFileSync('src-tauri/src/main.rs', 'utf8');
  assert.match(platform, /COINIT_APARTMENTTHREADED \| COINIT_DISABLE_OLE1DDE/);
  assert.match(platform, /name\("zabor-native-file-dialog"\.into\(\)\)/);
  assert.match(platform, /dialog\.Close\(CANCELLED\)/);
  assert.match(platform, /cast::<IOleWindow>\(\)/);
  assert.match(platform, /GetCurrentThreadId\(\)/);
  assert.match(platform, /PostMessageW\(Some\(window\), WM_CLOSE/);
  assert.doesNotMatch(platform, /EndDialog|EnumThreadWindows|EnumWindows|BM_CLICK|SendInput/);
  assert.match(bridge, /file_dialogs: std::sync::OnceLock/);
  assert.match(bridge, /state\.generation != 0/);
  assert.match(bridge, /Application::start_with_admission_version/);
  assert.match(bridge, /&self\.admission_version/);
  assert.match(readFileSync('rust/crates/zabor-native/src/shell/runtime.rs', 'utf8'), /dialogs: Option<Arc<super::account::FileDialogOwner>>,[\s\S]*admission_version: &str/);
  assert.match(main, /bind_file_dialog_owner\(&window\)/);
});

test('actual file fixture controls only its native process and fixed owned selections without asserting peer delivery or nested-warning acceptance', () => {
  const smoke = readFileSync('scripts/hybrid/account-smoke.cjs', 'utf8');
  const control = readFileSync('scripts/hybrid/file-dialog-control.py', 'utf8');
  assert.match(smoke, /process\.argv\[2\] === '--files'/);
  assert.match(smoke, /originalUiLogoutDrainsHeldPicker: true/);
  assert.match(smoke, /windowCloseDrainsHeldPicker = true/);
  assert.match(smoke, /nestedWarningCancellation: false/);
  assert.match(control, /entry\.parent == parent_pid/);
  assert.match(control, /Path\(image\.value\) == expected_image/);
  assert.match(control, /owned\.fixture/);
  assert.match(control, /ZABOR\.Hybrid\.FileDialog\.Owner/);
  assert.match(control, /database\.as_uri\(\) \+ "\?mode=ro", uri=True/);
  assert.match(control, /0x0102, ord\(character\)/);
  assert.doesNotMatch(control, /EndDialog|SendInput|TerminateProcess|write_bytes|savedPath.*UPDATE/);
  assert.match(control, /fileBytesWrittenByController": False/);
});

test('priority cancel bypasses held incoming chooser and the full ordinary tail without optimistic metadata', async () => {
  const f = fixture(), held = deferred(), cancelled = deferred();
  f.client.presentation(f.context, fileView('peer', 'transferring'), 1);
  f.setRequest(value => value.kind === 'cancel-file' ? cancelled.promise : held.promise);
  const first = f.client.files({ kind: 'request', peer: 'peer', id: 'message' });
  const queued = Array.from({ length: 15 }, () => f.client.read('peer'));
  await Promise.resolve();
  assert.equal(f.calls.length, 1);
  const cancel = f.client.cancelFile('peer', 'message');
  assert.equal(f.calls.length, 2);
  assert.deepEqual(JSON.parse(JSON.stringify(f.calls[1])), { kind: 'cancel-file', generation: 1, owner: 'owner', peer: 'peer', id: 'message' });
  assert.equal(f.applied.length, 1);
  cancelled.resolve({ kind: 'file-transfer-cancelled', saved: false, data: fileView(), eventSequence: 10 });
  assert.equal((await cancel).saved, false);
  assert.equal(f.applied.at(-1).messages[0].file.transferState, 'missing');
  held.resolve({ kind: 'chat', data: fileView('peer', 'transferring'), eventSequence: 2 });
  await Promise.all([first, ...queued]);
  assert.equal(f.applied.length, 2);
  assert.equal(f.failures.length, 0);
});

test('cancellation has eight independent bounded observers and preserves already-saved native result', async () => {
  const f = fixture(), held = deferred();
  f.setRequest(() => held.promise);
  const tasks = Array.from({ length: 8 }, () => f.client.cancelFile('peer', 'message'));
  await assert.rejects(f.client.cancelFile('peer', 'message'), /chat-unavailable/);
  assert.equal(f.calls.length, 8);
  held.resolve({ kind: 'file-transfer-cancelled', saved: true, data: fileView('peer', 'available', true), eventSequence: 5 });
  assert.ok((await Promise.all(tasks)).every(result => result.saved));
  assert.equal(f.applied.length, 1);
  assert.equal(f.applied[0].messages[0].file.savedPath, 'native-saved:message');
});

test('late cancel cannot rewind a fresher retry peer watermark or unrelated peer view', async () => {
  const f = fixture(), held = deferred();
  f.setRequest(() => held.promise);
  const cancelled = f.client.cancelFile('peer', 'message');
  f.client.presentation(f.context, fileView('peer', 'transferring'), 20);
  f.client.presentation(f.context, view('other', 'unrelated'), 3);
  held.resolve({ kind: 'file-transfer-cancelled', saved: false, data: fileView(), eventSequence: 10 });
  await cancelled;
  assert.equal(f.applied.length, 2);
  assert.equal(f.applied[0].messages[0].file.transferState, 'transferring');
  assert.equal(f.applied[1].messages[0].text, 'unrelated');
});

test('cancel closes without stale mutation on dispose logout peer removal and same-owner replacement', async () => {
  for (const mode of ['close', 'dispose', 'logout', 'peer', 'replacement']) {
    const f = fixture(), held = deferred();
    f.setRequest(() => held.promise);
    const task = f.client.cancelFile('peer', 'message'), rejected = assert.rejects(task, /chat-cancelled/);
    if (mode === 'logout') f.setContext(null);
    else if (mode === 'peer') f.setContext({ ...f.context, peers: ['other'] });
    else if (mode === 'replacement') f.setContext({ ...f.context, generation: 2 });
    else f.client[mode]();
    held.resolve({ kind: 'file-transfer-cancelled', saved: false, data: fileView(), eventSequence: 10 });
    await rejected;
    assert.equal(f.applied.length, 0);
    assert.equal(f.failures.length, 0);
  }
});

test('cancel receipt rejects foreign wrong-id missing-file invalid-saved and native-path projections', async () => {
  for (const change of [
    value => { value.kind = 'chat'; }, value => { value.saved = 'false'; }, value => { value.saved = true; },
    value => { value.data.peer = 'other'; }, value => { value.data.messages[0].id = 'wrong'; },
    value => { value.data.messages[0].file.savedPath = 'C:\\private'; }, value => { value.data = view(); },
  ]) {
    const f = fixture(), value = { kind: 'file-transfer-cancelled', saved: false, data: fileView(), eventSequence: 5 };
    change(value); f.setRequest(async () => value);
    await assert.rejects(f.client.cancelFile('peer', 'message'), /chat-protocol-invalid/);
    assert.equal(f.applied.length, 0);
    assert.equal(f.failures.length, 1);
  }
});

test('cancel rejects unavailable foreign peers and invalid message metadata before native admission', async () => {
  const f = fixture();
  await assert.rejects(f.client.cancelFile('stranger', 'message'), /chat-unavailable/);
  await assert.rejects(f.client.cancelFile('peer', 'bad\0message'), /chat-protocol-invalid/);
  assert.equal(f.calls.length, 0);
  f.setRequest(async () => { throw { code: 'file-unavailable', key: 'chat.file.failed' }; });
  await assert.rejects(f.client.cancelFile('peer', 'message'));
  assert.equal(f.applied.length, 0);
  assert.equal(f.failures.length, 1);
});

test('original service adapter routes incoming request and cancel by metadata while denying JS destinations and outgoing download', async () => {
  const exports = {}, calls = [], applied = [], resets = [];
  const source = readFileSync('src/renderer/src/hybrid/chatPeer.ts', 'utf8');
  let user = { id: 'owner' };
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, {
    exports,
    require: name => ({
      './prototype': { prototypeFacade: value => value }, './chat-client': { ChatClient: fixture().client.constructor },
      './chat-store': { presentNativeChat: value => applied.push(value), useChatStore: { getState: () => ({ reset: () => resets.push(true) }) } },
      '../store/useAppStore': { useAppStore: { getState: () => ({ currentUser: user }) } },
    })[name],
  });
  const context = { generation: 1, owner: 'owner', peers: ['peer'], online: true };
  const uninstall = exports.installNativeChat({
    chatContext: () => context,
    chatRequest: async request => { calls.push(request); return request.kind === 'cancel-file'
      ? { kind: 'file-transfer-cancelled', saved: false, data: fileView(), eventSequence: 2 }
      : { kind: 'chat', data: fileView(), eventSequence: 1 }; },
    chatFailure: async () => { throw new Error('Unexpected adapter failure'); },
    onChatPresentation: () => () => undefined, onChatFileProgress: () => () => undefined, onConnectionUpdate: () => () => undefined,
  });
  const message = fileView().messages[0];
  message.privatePath = 'C:\\forbidden';
  await assert.rejects(exports.chatPeer.requestFile(message, 'C:\\forbidden'), /chat-cancelled/);
  await assert.rejects(exports.operateNativeChatFile({ ...message, senderId: 'owner' }), /chat-cancelled/);
  assert.equal(calls.length, 0);
  await exports.operateNativeChatFile(message);
  await exports.chatPeer.cancelDownload(message);
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [
    { kind: 'files', generation: 1, owner: 'owner', action: { kind: 'request', peer: 'peer', id: 'message' } },
    { kind: 'cancel-file', generation: 1, owner: 'owner', peer: 'peer', id: 'message' },
  ]);
  user = { id: 'replacement' };
  await assert.rejects(exports.chatPeer.cancelDownload(message), /chat-cancelled/);
  assert.equal(calls.length, 2);
  assert.equal(applied.length, 1);
  assert.doesNotMatch(source, /sendDroppedFiles\s*:/);
  uninstall(); assert.equal(resets.length, 1);
});

test('owned incoming WebView harness demands actual direct SCTP progress and holds only returned cancel reply', () => {
  const smoke = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  const controller = readFileSync('scripts/hybrid/file-dialog-control.py', 'utf8');
  assert.match(smoke, /file\.progress > 0 && file\.progress < 1/);
  assert.match(smoke, /result\.data\.route === 'unknown'/);
  assert.match(smoke, /original\.core\.invoke\(command,args\)\.then/);
  assert.match(smoke, /newer\.eventSequence > activeCancel\.sequence/);
  assert.match(smoke, /savedMetadataHeldCancelInWebView: false/);
  assert.doesNotMatch(smoke, /taskkill|SendInput|EndDialog|force: true/);
  assert.match(controller, /owned-transfer-source\.bin/);
  assert.match(controller, /owned-incoming-source-metadata-required/);
  assert.match(controller, /mode=ro/);
});

test('held saved-metadata fixture uses only marked native ownership and a bounded rollback-only SQLite lock', () => {
  const smoke = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  const controller = readFileSync('scripts/hybrid/file-dialog-control.py', 'utf8');
  assert.match(smoke, /process\.argv\[2\] === '--held-metadata'/);
  assert.match(smoke, /const heartbeat = setInterval/);
  assert.match(smoke, /clearInterval\(heartbeat\)/);
  assert.match(smoke, /assert\.equal\(cancelledHeld\.reply\.result\.saved, true\)/);
  assert.match(smoke, /window\.__heldMetadataCancel\.done'\), false/);
  assert.match(smoke, /report\.acceptance\.savedMetadataHeldCancelInWebView = !!report\.savedMetadataCancellation/);
  assert.match(smoke, /unfinished metadata holder/);
  assert.match(controller, /owned-incoming-metadata-owner-retired/);
  assert.match(controller, /owned-incoming-metadata-reparse-denied/);
  assert.match(controller, /mode=rw/);
  assert.match(controller, /BEGIN IMMEDIATE/);
  assert.match(controller, /released\.wait\(20\)/);
  assert.match(controller, /connection\.execute\("ROLLBACK"\)/);
  assert.doesNotMatch(controller, /(?:execute|execute_batch)\("(?:INSERT|UPDATE|DELETE|CREATE|DROP)\b/);
  assert.doesNotMatch(smoke, /taskkill|EndDialog|SendInput/);
});

test('held metadata admission rejects malformed metadata paths and overrides before touching any profile', { skip: process.platform !== 'win32' }, () => {
  const zero = '0'.repeat(32);
  for (const args of [
    ['hold-incoming-metadata', '0', zero],
    ['hold-incoming-metadata', '0', zero, 'C:\\forbidden'],
    ['hold-incoming-metadata', 'not-pid', zero, zero],
    ['hold-incoming-metadata', '0', 'not-fixture', zero],
    ['select-held-incoming-destination', '0', zero, 'override'],
  ]) {
    const result = spawnSync('cmd.exe', ['/d', '/c', 'python', 'scripts/hybrid/file-dialog-control.py', ...args], { encoding: 'utf8', timeout: 10000 });
    assert.equal(result.status, 1);
    assert.match(result.stderr, /owned-file-dialog-admission-required/);
    assert.equal(result.stdout.trim(), '');
  }
});

test('incoming diagnostics retain timed-out native controllers and close only owned observation pipes after native exit', () => {
  const smoke = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  assert.match(smoke, /event: 'owned-phase'/);
  assert.match(smoke, /event: 'owned-launch'/);
  assert.match(smoke, /handshakeTimeout: 5000/);
  assert.match(smoke, /controllers\.add\(operation\)/);
  assert.match(smoke, /within\(operation\.done, 10000, 'native dialog '/);
  assert.match(smoke, /retained native dialog controller join/);
  assert.match(smoke, /assert\.equal\(code, 0\); await within\(state.drained, 15000, 'native output did not drain'\); state\.child\.stdout\.destroy\(\)/);
  assert.doesNotMatch(smoke, /spawnSync|\.kill\(|taskkill|EndDialog|SendInput/);
  assert.match(smoke, /assert\.equal\(report\.cleanup, true\)/);
});

test('owned operation deadlines clear timers and leave a timed-out original completion observable', async () => {
  const source = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  const start = source.indexOf('async function within('), end = source.indexOf('\nasync function port(', start);
  assert.ok(start > 0 && end > start);
  const exports = {}, timers = [], cleared = [];
  vm.runInNewContext(source.slice(start, end) + '\nexports.within = within;', {
    exports,
    setTimeout: (callback, milliseconds) => { const timer = { callback, milliseconds }; timers.push(timer); return timer; },
    clearTimeout: timer => cleared.push(timer),
  });
  assert.equal(await exports.within(Promise.resolve('original'), 10000, 'native dialog'), 'original');
  assert.equal(cleared[0], timers[0]);
  const originalFailure = new Error('original-native-failure');
  await assert.rejects(exports.within(Promise.reject(originalFailure), 10000, 'native dialog'), error => error === originalFailure);
  assert.equal(cleared[1], timers[1]);
  const retained = deferred();
  let completed = false;
  retained.promise.then(() => { completed = true; });
  const observation = exports.within(retained.promise, 10000, 'native dialog');
  assert.equal(timers[2].milliseconds, 10000);
  timers[2].callback();
  await assert.rejects(observation, /Owned incoming deadline: native dialog/);
  assert.equal(cleared[2], timers[2]);
  assert.equal(completed, false);
  retained.resolve('original-terminal');
  await Promise.resolve();
  assert.equal(completed, true);
});

test('native transport diagnostics log only bounded fixed failure classes without payload or owner metadata', () => {
  const transport = readFileSync('rust/crates/zabor-native/src/chat_transport.rs', 'utf8');
  const smoke = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  assert.match(transport, /#\[cfg\(debug_assertions\)\]\s+if _first_failure/);
  assert.match(transport, /TrySendError::Full\(_\) if file => "file-queue-full"/);
  assert.match(transport, /"control-queue-full"/);
  assert.match(transport, /"queue-closed"/);
  assert.match(smoke, /state\.transportFailures\.length < 64/);
  assert.match(smoke, /slice\(-65536\)/);
  assert.match(smoke, /event: 'owned-native-transport-failure', index, failure/);
  for (const match of transport.matchAll(/writeln!\(([\s\S]*?)\);/g)) assert.doesNotMatch(match[1], /payload|bytes|\.peer|owner|path/);
});

test('owned account rejection diagnostics keep the busy-only retry filter and admit no arbitrary error metadata', async () => {
  const smoke = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  const start = smoke.indexOf('const request = (state, value) =>'), end = smoke.indexOf('\n  const view =', start);
  assert.ok(start > 0 && end > start);
  const exports = {};
  vm.runInNewContext(smoke.slice(start, end) + '\nexports.request = request;', { exports });
  const call = error => exports.request({ client: { evaluate: expression => vm.runInNewContext(expression, {
    window: { __TAURI__: { core: { invoke: () => Promise.reject(error) } } },
  }) } }, { kind: 'chat' });
  assert.equal(await call({ code: 'busy' }), null);
  for (const code of ['timeout', 'cancelled', 'queue-full', 'chat-unavailable', 'chat-storage-unavailable', 'stale-session']) {
    await assert.rejects(call({ code, owner: 'forbidden', key: 'C:\\forbidden', minutes: 'secret' }), error => error.message === 'Owned native account rejection: ' + code);
  }
  await assert.rejects(call({ code: 'C:\\forbidden', key: 'secret' }), error => error.message === 'Owned native account rejection: unknown');
});

test('owned native file-work parser accepts only fixed phases and bounded counters without additional metadata', () => {
  const source = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  const start = source.indexOf('function parseNativeFileWork('), end = source.indexOf('\nasync function port(', start);
  assert.ok(start > 0 && end > start);
  const exports = {};
  vm.runInNewContext(source.slice(start, end) + '\nexports.parse = parseNativeFileWork;', { exports });
  const value = { active: 'session', parent: 'account-read', action: 'mark-read', step: 'native', elapsedMs: 50, samples: Array(10).fill(1), maxUs: Array(10).fill(120), totalUs: Array(10).fill(1200),
    projectionSamples: [2, 2, 2], projectionMaxUs: [150, 80, 1400], projectionTotalUs: [180, 110, 1700], saturated: false };
  const line = value => 'zabor-native-chat-file-work=' + JSON.stringify(value);
  assert.deepEqual(JSON.parse(JSON.stringify(exports.parse(line(value)))), value);
  for (const step of ['connection', 'view-clone', 'publication']) assert.equal(exports.parse(line({ ...value, step })).step, step);
  for (const item of [null, [], { ...value, owner: 'forbidden' }, { ...value, active: 'arbitrary-native-phase' },
    { ...value, action: 'arbitrary-action' }, { ...value, step: 'arbitrary-step' },
    { ...value, parent: 'C:\\forbidden' }, { ...value, elapsedMs: -1 }, { ...value, maxUs: [1] },
    { ...value, samples: Array(11).fill(0) }, { ...value, totalUs: Array(10).fill(Number.MAX_SAFE_INTEGER + 1) }, { ...value, saturated: 1 }]) assert.equal(exports.parse(line(item)), null);
  for (const key of ['projectionSamples', 'projectionMaxUs', 'projectionTotalUs']) {
    for (const counters of [null, {}, [], [1], Array(4).fill(0), [0, -1, 0], [0, 0.1, 0], [0, Number.MAX_SAFE_INTEGER + 1, 0], [0, 'forbidden', 0], [0, null, 0]]) {
      assert.equal(exports.parse(line({ ...value, [key]: counters })), null);
    }
    const missing = { ...value }; delete missing[key]; assert.equal(exports.parse(line(missing)), null);
    assert.equal(exports.parse(line({ ...value, [key]: Array(3).fill(Number.MAX_SAFE_INTEGER) }))[key].length, 3);
  }
  const parsed = exports.parse(line(value));
  for (const key of ['samples', 'maxUs', 'totalUs', 'projectionSamples', 'projectionMaxUs', 'projectionTotalUs']) {
    assert.notEqual(parsed[key], value[key]);
    parsed[key][0] = 0; assert.notEqual(value[key][0], 0);
  }
  assert.equal(exports.parse('unrelated-native-stderr'), null);
  assert.equal(exports.parse('zabor-native-chat-file-work=invalid'), null);
  assert.match(source, /state\.transportFailures\.length \+ state\.fileWorkDiagnostics\.length < 64/);
});

test('final native projection snapshot follows original Application cleanup and output drains before diagnostic pipes close', async () => {
  const runtime = readFileSync('rust/crates/zabor-native/src/shell/runtime.rs', 'utf8');
  const final = runtime.indexOf('crate::file_trace::FileTrace::write(Some(session_io.chat_io.trace.snapshot()))');
  assert.ok(final > runtime.indexOf('let cleanup_result = cleanup_audio.wait_for_cleanup().await'));
  assert.ok(final > runtime.indexOf('let session_result = session_io.finish().await'));
  assert.ok(final > runtime.indexOf('let achievement_result = achievement_io.finish().await'));
  assert.ok(final < runtime.indexOf('drop(session_io)', final));
  assert.ok(final < runtime.indexOf('completed.send_replace(Some(result))', final));
  assert.equal(runtime.match(/FileTrace::write/g)?.length, 1);
  assert.match(runtime, /#\[cfg\(debug_assertions\)\]\s+crate::file_trace::FileTrace::write/);
  const smoke = readFileSync('scripts/hybrid/incoming-file-smoke.cjs', 'utf8');
  assert.match(smoke, /drained: once\(child, 'close'\)/);
  const closing = smoke.slice(smoke.indexOf('const close = async state =>'), smoke.indexOf('\n  try {', smoke.indexOf('const close = async state =>')));
  assert.equal(closing.match(/await within\(state.drained, 15000, 'native output did not drain'\); state.child.stdout.destroy\(\); state.child.stderr.destroy\(\)/g)?.length, 2);
  const exports = {};
  vm.runInNewContext(closing + '\nexports.close = close;', { exports, assert, console: { error() {} }, within: promise => promise });
  for (const alreadyExited of [false, true]) {
    const exit = deferred(), drain = deferred(), events = [];
    const state = { index: 0, child: { exitCode: alreadyExited ? 0 : null, pid: 1, stdout: { destroy: () => events.push('stdout-closed') }, stderr: { destroy: () => events.push('stderr-closed') } },
      client: { connected: () => true, evaluate: async () => events.push('native-close-requested'), close: () => events.push('cdp-closed') }, exited: exit.promise, drained: drain.promise };
    const closingTask = exports.close(state);
    await new Promise(resolve => setImmediate(resolve));
    if (!alreadyExited) { state.child.exitCode = 0; exit.resolve([0]); }
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(events.includes('stdout-closed'), false);
    assert.equal(events.includes('stderr-closed'), false);
    events.push('final-native-snapshot'); drain.resolve([0]); await closingTask;
    assert.ok(events.indexOf('stdout-closed') > events.indexOf('final-native-snapshot'));
    assert.ok(events.indexOf('stderr-closed') > events.indexOf('final-native-snapshot'));
  }
});
