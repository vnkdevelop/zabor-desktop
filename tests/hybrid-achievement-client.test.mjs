import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { prototypeBuild } from '../scripts/hybrid/prototype-build.mjs';

const compile = source => ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText;
const source = file => readFileSync(new URL('../src/renderer/src/hybrid/' + file, import.meta.url), 'utf8');
const exports = {};
vm.runInNewContext(compile(source('achievement-client.ts')), { exports, TextEncoder });
const turn = async () => { for (let step = 0; step < 10; step++) await Promise.resolve(); };
const deferred = () => { let resolve; const promise = new Promise(done => { resolve = done; }); return { promise, resolve }; };
const def = id => ({ id, icon: 'x', maxValue: 1, statKey: 'hiddenStat', titleRu: 'ru-' + id, descriptionRu: 'ru', titleEn: 'en-' + id, descriptionEn: 'en', category: null, unit: null });
const data = (id = 'hidden-owned') => ({ stats: { hiddenStat: 1 }, unlockedIds: [id], visitedChannelIds: [], totalHiddenCount: 10, unlockedHiddenDefs: [def(id)] });
const reply = (request, value = data()) => ({ kind: 'achievements', presentation: { revision: request.revision, userId: request.userId, available: true, data: value } });

function fixture() {
  let context = { generation: 1, owner: 'owner' }, modal = true, target = null;
  const calls = [], responses = [], displays = [], failures = [], committed = [];
  const client = new exports.AchievementsClient(async request => {
    calls.push(request);
    if (request.kind === 'achievements') { const response = deferred(); responses.push({ request, response }); return response.promise; }
    if (request.kind === 'close-achievements') return { kind: 'achievement-closed', closed: true };
    if (request.kind === 'acknowledge-achievements') return { kind: 'achievement-acknowledged', accepted: request.accept };
    throw new Error('unexpected achievement fixture command');
  }, () => context, (userId, owner) => modal && userId === target && owner === context?.owner,
  data => displays.push(data), async error => { failures.push(error); });
  return { client, calls, responses, displays, failures, committed,
    context: value => { context = value; client.observe(); },
    modal: value => { modal = value; client.observe(); },
    target: value => { target = value; client.observe(); },
    commit: value => client.commit(value, data => committed.push(data)),
  };
}

test('achievement reads wait for actual terminal data and ACK contains only current view metadata', async () => {
  const f = fixture();
  const pending = f.client.read(null);
  await turn();
  assert.equal(f.responses.length, 1);
  assert.equal(f.displays.some(Boolean), false);
  f.client.proposal({ generation: 1, owner: 'owner' }, { revision: 1, userId: null });
  await turn();
  const ack = f.calls.find(call => call.kind === 'acknowledge-achievements');
  assert.deepEqual(JSON.parse(JSON.stringify(ack)), { kind: 'acknowledge-achievements', generation: 1, revision: 1, accept: true });
  f.responses[0].response.resolve(reply(f.responses[0].request));
  const received = await pending;
  f.commit(received);
  assert.equal(f.committed.length, 1);
  assert.equal(f.failures.length, 0);
  f.client.dispose();
});

test('close cancels the original awaited continuation immediately but retains the dispatched native request', async () => {
  const f = fixture();
  const pending = f.client.read(null);
  const rejected = assert.rejects(pending, error => error instanceof exports.AchievementQueryCancelled);
  await turn();
  f.modal(false);
  await rejected;
  assert.equal(f.calls.filter(call => call.kind === 'close-achievements').length, 1);
  f.responses[0].response.resolve(reply(f.responses[0].request));
  await turn();
  assert.equal(f.displays.some(Boolean), false);
  assert.equal(f.failures.length, 0);
  f.client.dispose();
});

test('replacement waits for retained old terminal receipt and stale data cannot overwrite a new target', async () => {
  const f = fixture();
  const old = f.client.read(null);
  const cancelled = assert.rejects(old, error => error instanceof exports.AchievementQueryCancelled);
  await turn();
  f.target('peer');
  const next = f.client.read('peer');
  await turn();
  assert.equal(f.responses.length, 1);
  f.responses[0].response.resolve(reply(f.responses[0].request));
  await cancelled;
  await turn();
  assert.equal(f.responses.length, 2);
  assert.equal(f.responses[1].request.userId, 'peer');
  assert.equal(f.displays.some(Boolean), false);
  f.responses[1].response.resolve(reply(f.responses[1].request, data('hidden-peer')));
  const received = await next;
  f.commit(received);
  assert.equal(f.committed[0].unlockedIds[0], 'hidden-peer');
  f.client.dispose();
});

test('rapid pending replacements dispatch only the newest query and do not create a queue of native reads', async () => {
  const f = fixture();
  const first = f.client.read(null);
  const ignored = assert.rejects(first, error => error instanceof exports.AchievementQueryCancelled);
  await turn();
  for (let step = 0; step < 15; step++) {
    const pending = f.client.read(null);
    const cancelled = assert.rejects(pending, error => error instanceof exports.AchievementQueryCancelled);
    f.client.close();
    await cancelled;
  }
  const final = f.client.read(null);
  f.responses[0].response.resolve(reply(f.responses[0].request));
  await ignored;
  await turn();
  assert.equal(f.responses.length, 2);
  f.responses[1].response.resolve(reply(f.responses[1].request));
  await final;
  f.client.dispose();
});

test('owner logout generation replacement and dispose cannot display late replies or accept old proposals', async () => {
  for (const mode of ['logout', 'generation', 'owner', 'dispose']) {
    const f = fixture();
    const pending = f.client.read(null);
    const cancelled = assert.rejects(pending, error => error instanceof exports.AchievementQueryCancelled);
    await turn();
    if (mode === 'dispose') f.client.dispose();
    else f.context(mode === 'logout' ? null : { generation: mode === 'generation' ? 2 : 1, owner: mode === 'owner' ? 'replacement' : 'owner' });
    await cancelled;
    f.client.proposal({ generation: 1, owner: 'owner' }, { revision: 1, userId: null });
    f.responses[0].response.resolve(reply(f.responses[0].request));
    await turn();
    assert.equal(f.displays.some(Boolean), false);
    assert.equal(f.calls.some(call => call.kind === 'acknowledge-achievements' && call.accept), false);
    f.client.dispose();
  }
});

test('foreign stale target and duplicate proposals do not ACK an unrelated active query', async () => {
  const f = fixture();
  const pending = f.client.read(null);
  await turn();
  for (const [context, proposal] of [
    [{ generation: 2, owner: 'owner' }, { revision: 1, userId: null }],
    [{ generation: 1, owner: 'foreign' }, { revision: 1, userId: null }],
    [{ generation: 1, owner: 'owner' }, { revision: 2, userId: null }],
    [{ generation: 1, owner: 'owner' }, { revision: 1, userId: 'peer' }],
  ]) f.client.proposal(context, proposal);
  f.client.proposal({ generation: 1, owner: 'owner' }, { revision: 1, userId: null });
  f.client.proposal({ generation: 1, owner: 'owner' }, { revision: 1, userId: null });
  await turn();
  assert.equal(f.calls.filter(call => call.kind === 'acknowledge-achievements' && call.accept).length, 1);
  f.responses[0].response.resolve(reply(f.responses[0].request));
  await pending;
  f.client.dispose();
});

test('unavailable native transaction and malformed terminal metadata never become successful empty achievements', async () => {
  for (const modify of [
    value => { value.presentation.available = false; value.presentation.data = null; },
    value => { value.presentation.userId = 'peer'; },
    value => { value.presentation.revision++; },
    value => { value.kind = 'confirmed'; },
    value => { value.presentation.data.stats.hiddenStat = -1; },
  ]) {
    const f = fixture();
    const pending = f.client.read(null);
    const failed = assert.rejects(pending, error => error instanceof exports.AchievementQueryFailed);
    await turn();
    const value = reply(f.responses[0].request);
    modify(value);
    f.responses[0].response.resolve(value);
    await failed;
    assert.equal(f.displays.some(Boolean), false);
    assert.equal(f.failures.length, 1);
    f.client.dispose();
  }
});

test('final presentation commit rechecks modal and exact payload identity without stale fallback', async () => {
  const f = fixture();
  const pending = f.client.read(null);
  await turn();
  f.responses[0].response.resolve(reply(f.responses[0].request));
  const received = await pending;
  f.commit(data());
  assert.equal(f.committed.length, 0);
  f.modal(false);
  f.commit(received);
  assert.equal(f.committed.length, 0);
  f.client.dispose();
});

test('allowlisted achievement decoder enforces native metadata limits and strips unknown fields', () => {
  const decoded = exports.decodeAchievements({ ...data(), private: 'not-public' });
  assert.equal('private' in decoded, false);
  for (const invalid of [
    { ...data(), stats: Object.fromEntries(Array.from({ length: 129 }, (_, index) => ['stat' + index, 1])) },
    { ...data(), unlockedIds: Array(2049).fill('id') },
    { ...data(), unlockedIds: ['id', 'id'] },
    { ...data(), visitedChannelIds: ['bad\0id'] },
    { ...data(), totalHiddenCount: 257 },
    { ...data(), unlockedHiddenDefs: [def('first_channel')] },
    { ...data(), unlockedHiddenDefs: [{ ...def('hidden'), maxValue: 0 }] },
    { ...data(), unlockedHiddenDefs: [{ ...def('hidden'), titleEn: 'x'.repeat(4097) }] },
    { ...data(), unlockedHiddenDefs: [def('hidden'), def('hidden')] },
    { ...data(), stats: { invalid: Number.POSITIVE_INFINITY } },
  ]) assert.throws(() => exports.decodeAchievements(invalid));
  for (const invalid of [{ revision: 0, userId: null }, { revision: 0x100000000, userId: null }, { revision: 1 }, { revision: 1, userId: '' }]) {
    assert.throws(() => exports.decodeAchievementProposal(invalid));
  }
});

test('display cache contains only current unlocked metadata and is cleared between owner and peer views', () => {
  const cache = {};
  vm.runInNewContext(compile(source('achievement-cache.ts')), { exports: cache });
  cache.presentHiddenAchievements({ ...data(), unlockedHiddenDefs: [def('hidden-owned'), def('not-unlocked')] });
  assert.equal(cache.getNativeHiddenAchievement('hidden-owned').id, 'hidden-owned');
  assert.equal(cache.getNativeHiddenAchievement('not-unlocked'), undefined);
  cache.presentHiddenAchievements(data('hidden-peer'));
  assert.equal(cache.getNativeHiddenAchievement('hidden-owned'), undefined);
  cache.presentHiddenAchievements(null);
  assert.equal(cache.getNativeHiddenAchievement('hidden-peer'), undefined);
});

test('build-only achievements adapter retains definitions formatting and original JSX but excludes browser persistence and stale continuations', () => {
  const root = path.resolve(import.meta.dirname, '..');
  const file = path.join(root, 'src/renderer/src/achievements.ts');
  const original = readFileSync(file, 'utf8');
  const transformed = prototypeBuild(root).transform(original, file).code;
  assert.doesNotMatch(transformed, /localStorage\.(getItem|setItem)|addResourceBundle/);
  assert.ok(transformed.includes('export const ACHIEVEMENTS'));
  assert.ok(transformed.includes('export const formatProgress'));
  assert.ok(transformed.includes('export const getProgressPercent'));
  assert.ok(transformed.includes('getNativeHiddenAchievement'));
  assert.equal(readFileSync(file, 'utf8'), original);
  const app = path.join(root, 'src/renderer/src/App.tsx');
  const originalApp = readFileSync(app, 'utf8');
  const transformedApp = prototypeBuild(root).transform(originalApp, app).code;
  assert.ok(transformedApp.includes('await presentNativeAchievements(() => signalRService.getMyAchievements(), store.setAchievementsData)'));
  assert.ok(transformedApp.includes('await presentNativeAchievements(() => signalRService.getUserAchievements(userId), store.setAchievementsData)'));
  assert.equal(readFileSync(app, 'utf8'), originalApp);
  assert.match(source('signalr.ts'), /instanceof AchievementQueryCancelled/);
  assert.match(source('signalr.ts'), /setAchievementsError\?\.\(true\)/);
  assert.ok(originalApp.includes('store.achievementsError'));
  assert.ok(originalApp.includes('channelMembersError'));
  const native = readFileSync(new URL('../src-tauri/src/account_bridge.rs', import.meta.url), 'utf8');
  const callback = native.slice(native.indexOf('    fn publish('), native.indexOf('    fn process_achievements('));
  assert.doesNotMatch(callback, /achievements\.(stage|acknowledge|commit)|\.view\.accept|commit_if_current/);
});

test('durable achievement smoke uses only the explicit owned profile fixture and real original transaction', () => {
  const native = readFileSync(new URL('../src-tauri/src/main.rs', import.meta.url), 'utf8');
  assert.ok(native.includes('if achievement_fixture && !account_fixture'));
  assert.ok(native.includes('account_mode.set_achievement_profile(data.join("native-achievements-fixture"))'));
  const fixture = readFileSync(new URL('../src-tauri/src/achievement_profile_fixture.rs', import.meta.url), 'utf8');
  assert.ok(fixture.includes('Profile::open(&self.root.join(generation.to_string()))'));
  assert.doesNotMatch(fixture.split('#[cfg(test)]')[0], /default_path|developer_path|import::|save_session|write_settings/);
  const harness = readFileSync(new URL('../scripts/hybrid/account-smoke.cjs', import.meta.url), 'utf8');
  assert.ok(harness.includes("['--achievement-fixture']"));
  assert.ok(harness.includes('window.__hybridReleaseAchievementAck'));
  assert.ok(harness.includes("catalogues().some(source => source.includes('hidden-owner-fixture')), false"));
  assert.ok(harness.includes('lateReplyNoModalRevival: true'));
});
