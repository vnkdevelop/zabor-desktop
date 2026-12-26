import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';

function deferred() {
  let resolve, reject;
  const promise = new Promise((a, b) => { resolve = a; reject = b; });
  return { promise, resolve, reject };
}

function fixture() {
  const source = readFileSync(new URL('../src/renderer/src/hybrid/startup-presentation.ts', import.meta.url), 'utf8');
  const exports = {};
  vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, { exports });
  const resume = deferred(), settings = deferred();
  let owner = null, installed = true;
  const calls = [], events = [];
  const client = {
    resumeSession: () => { calls.push('resume'); return resume.promise; },
    audioContext: () => owner,
    loadAudioSettings: () => { calls.push('settings'); return settings.promise; },
    getJokeOfTheDay: async () => { calls.push('joke'); return 'owned joke'; },
    lastConnectionError: null, lastAuthThrottleMessage: null
  };
  const dispose = exports.startStartupPresentation(client, {
    restored: (settings, joke) => events.push(['restored', settings, joke]),
    empty: () => events.push(['empty']), failed: (key, message) => events.push(['failed', key, message]),
    finished: () => events.push(['finished'])
  }, () => installed);
  return { resume, settings, client, calls, events, dispose, owner: value => { owner = value; }, retire: () => { installed = false; } };
}

const settle = async () => { for (let index = 0; index < 8; index++) await Promise.resolve(); };

test('startup presents only terminal native resume and exact-owner settings without another auth or storage core', async () => {
  const f = fixture();
  assert.deepEqual(f.calls, ['resume']);
  assert.deepEqual(f.events, []);
  f.owner({ owner: 'owned', generation: 1 });
  f.resume.resolve('restored');
  await settle();
  assert.deepEqual(f.calls, ['resume', 'settings', 'joke']);
  assert.deepEqual(f.events, []);
  f.settings.resolve({ language: 'ru' });
  await settle();
  assert.deepEqual(f.events, [['restored', { language: 'ru' }, 'owned joke'], ['finished']]);
  f.dispose();
});

test('empty startup has no network, microphone or settings load and remains unauthenticated', async () => {
  const f = fixture();
  f.resume.resolve('empty');
  await settle();
  assert.deepEqual(f.calls, ['resume']);
  assert.deepEqual(f.events, [['empty'], ['finished']]);
});

test('startup preserves native storage, rejection and throttling error presentation instead of successful empty restore', async () => {
  for (const [key, message] of [['validation.sessionSaveError', null], ['validation.clientRejected', null], ['validation.throttled', 'owned throttle']]) {
    const f = fixture();
    f.client.lastConnectionError = key;
    f.client.lastAuthThrottleMessage = message;
    f.resume.resolve('network');
    await settle();
    assert.deepEqual(f.calls, ['resume']);
    assert.deepEqual(f.events, [['failed', key, message], ['finished']]);
  }
});

test('unmount or installed-owner retirement discards held resume and cannot bootstrap a replacement', async () => {
  for (const retired of [false, true]) {
    const f = fixture();
    if (retired) f.retire(); else f.dispose();
    f.owner({ owner: 'replacement', generation: 2 });
    f.resume.resolve('restored');
    await settle();
    assert.deepEqual(f.calls, ['resume']);
    assert.deepEqual(f.events, []);
  }
});

test('held startup settings never publish after logout, same-user generation replacement or view disposal', async () => {
  for (const replacement of [null, { owner: 'owned', generation: 2 }, { owner: 'foreign', generation: 1 }, 'disposed']) {
    const f = fixture();
    f.owner({ owner: 'owned', generation: 1 });
    f.resume.resolve('restored');
    await settle();
    if (replacement === 'disposed') f.dispose(); else f.owner(replacement);
    f.settings.resolve({ language: 'ru' });
    await settle();
    assert.deepEqual(f.events, []);
  }
});

test('settings failure is visible but never publishes authenticated startup', async () => {
  const f = fixture();
  f.owner({ owner: 'owned', generation: 1 });
  f.resume.resolve('restored');
  await settle();
  f.settings.reject(new Error('owned storage failure'));
  await settle();
  assert.deepEqual(f.events, [['failed', 'validation.connectionError', null], ['finished']]);
});

test('empty or failed pending startup cannot complete loading or error presentation for a newer authenticated owner', async () => {
  for (const result of ['empty', 'network', 'exception']) {
    const f = fixture();
    f.owner({ owner: 'newer-owned', generation: 2 });
    if (result === 'exception') f.resume.reject(new Error('retired startup'));
    else f.resume.resolve(result);
    await settle();
    assert.deepEqual(f.calls, ['resume']);
    assert.deepEqual(f.events, []);
    f.dispose();
  }
});
