import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { prototypeBuild } from '../scripts/hybrid/prototype-build.mjs';

const root = path.resolve('.');
const read = name => readFileSync(path.join(root, name), 'utf8');

test('private release renderer removes fixture routes, sample authentication and probe modules at build time', () => {
  const plugin = prototypeBuild(root, { productionFrontend: true });
  for (const name of ['hybrid/main.tsx', 'App.tsx', 'components/Stream/StreamCard.tsx']) {
    const file = path.join(root, 'src/renderer/src', name), source = readFileSync(file, 'utf8');
    const result = plugin.transform(source, file).code;
    assert.doesNotMatch(result, /NativeVideoProbe|NativeLayoutProbe|NativeProbeSurface|hasNativeProbeStream|prototype-owner|prototype-friend|prototype-channel|URLSearchParams/);
    assert.equal(readFileSync(file, 'utf8'), source);
    if (name === 'hybrid/main.tsx') {
      assert.match(result, /hybridRuntimeInfo\(contract\)/);
      assert.match(result, /window.location.search \|\| window.location.hash/);
      assert.match(result, /installNativeAccount\(\)/);
      assert.doesNotMatch(result, /installAccountFixture|useChatStore|Badge/);
    }
    if (name === 'App.tsx') {
      assert.doesNotMatch(result, /navigator\.mediaDevices|navigator\.permissions|retryMicCaptureIfFallback|handleAudioDeviceChange|loadDevices\(|MediaDeviceInfo/);
      assert.match(result, /useNativeAudioDevices\(isAuth && store\.modals\.settings && settingsTab === 'audio'\)/);
      assert.doesNotMatch(result, /window\.windowControls|remoteVideoStreams|localVideoStream|\.getVideoTracks\(|syncRemoteVideoStream/);
    }
    if (name.endsWith('/StreamCard.tsx')) {
      assert.doesNotMatch(result, /window\.windowControls|<video\b|MediaStream|\.srcObject|PointerLock|webrtcService/);
      assert.match(result, /<NativeStreamSurface userId=\{user\.id\} thumbnail/);
      assert.match(result, /<NativeStreamSurface userId=\{user\.id\} onReady/);
    }
  }
  for (const module of ['NativeProbeSurface.tsx', 'NativeVideoProbe.tsx', 'NativeLayoutProbe.tsx', 'probe-session.ts']) {
    assert.throws(() => plugin.generateBundle.call({ getModuleIds: () => [path.join(root, 'src/renderer/src/hybrid', module)] }), /Fixture entered production renderer/);
  }
  const source = read('src/renderer/src/hybrid/main.tsx');
  assert.equal(prototypeBuild(root).transform(source, path.join(root, 'src/renderer/src/hybrid/main.tsx')), null);
  const facade = path.join(root, 'src/renderer/src/hybrid/prototype.ts');
  assert.doesNotMatch(plugin.transform(readFileSync(facade, 'utf8'), facade).code, /addResourceBundle|const messages|sample profile|interface prototype/);
  const platform = path.join(root, 'src/renderer/src/hybrid/platform.ts');
  assert.doesNotMatch(plugin.transform(readFileSync(platform, 'utf8'), platform).code, /window\.windowControls|remoteControlUnclipCursor|onRemoteControlHostActivity|onRemoteControlPanicRevoke|openUpdaterWindow/);
});

test('private-only renderer rejects prototype or malformed native contract before installing any runtime', async () => {
  const file = path.join(root, 'src/renderer/src/hybrid/main.tsx');
  const source = prototypeBuild(root, { productionFrontend: true }).transform(readFileSync(file, 'utf8'), file).code;
  for (const contract of [null, { protocol: 1, mode: 'ui-prototype' }, { protocol: 1, mode: 'private-native' }]) {
    const calls = [], target = { textContent: '' };
    vm.runInNewContext(ts.transpileModule(source, { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText, {
      exports: {}, window: { location: { search: '', hash: '' } }, document: { addEventListener() {}, getElementById: () => target }, console: { error: () => calls.push('failed') },
      require: name => {
        if (name === './platform') return { invoke: async () => contract };
        if (name === './prototype') return { hybridRuntimeInfo: () => { throw new Error('invalid-private-contract'); } };
        if (name === '../i18n') return { default: { t: key => key } };
        if (name === './signalr') return { installNativeAccount: () => calls.push('account') };
        return {};
      }
    });
    for (let index = 0; index < 12; index++) await Promise.resolve();
    assert.deepEqual(calls, ['failed']); assert.equal(target.textContent, 'validation.networkError');
  }
});

test('private App, entry and stream card transformations typecheck against the original UI', () => {
  const plugin = prototypeBuild(root, { productionFrontend: true });
  const transformed = new Map(['App.tsx', 'hybrid/main.tsx', 'components/Stream/StreamCard.tsx'].map(name => {
    const file = path.join(root, 'src/renderer/src', name);
    return [file, plugin.transform(readFileSync(file, 'utf8'), file).code];
  }));
  const configuration = ts.readConfigFile(path.join(root, 'tsconfig.web.json'), ts.sys.readFile);
  assert.equal(configuration.error, undefined);
  const config = ts.parseJsonConfigFileContent(configuration.config, ts.sys, root);
  const host = ts.createCompilerHost(config.options), original = host.getSourceFile.bind(host);
  host.getSourceFile = (file, language, onError, fresh) => transformed.has(path.resolve(file))
    ? ts.createSourceFile(file, transformed.get(path.resolve(file)), language, true, ts.ScriptKind.TSX)
    : original(file, language, onError, fresh);
  const program = ts.createProgram(config.fileNames, { ...config.options, noEmit: true }, host);
  const diagnostics = ts.getPreEmitDiagnostics(program).filter(item => item.file && transformed.has(path.resolve(item.file.fileName)));
  assert.deepEqual(diagnostics.map(item => ts.flattenDiagnosticMessageText(item.messageText, '\n')), []);
});

function lifecycleFixture() {
  const file = path.join(root, 'src/renderer/src/App.tsx');
  const source = prototypeBuild(root, { productionFrontend: true }).transform(readFileSync(file, 'utf8'), file).code;
  const syntax = ts.createSourceFile(file, source, ts.ScriptTarget.ES2022, true, ts.ScriptKind.TSX);
  const hooks = {}, effects = [];
  const visit = node => {
    if (ts.isVariableDeclaration(node) && ['attemptAutoLogin', 'handleLogout'].includes(node.name.getText(syntax))) hooks[node.name.getText(syntax)] = node.initializer.getText(syntax);
    if (ts.isCallExpression(node) && node.expression.getText(syntax) === 'useEffect') effects.push(node.arguments[0].getText(syntax));
    ts.forEachChild(node, visit);
  };
  visit(syntax);
  hooks.start = effects.find(effect => effect.includes('nativeStartupCancelRef.current = startNativeStartup') && effect.includes('initCompleteRef.current = true'));
  hooks.connection = effects.find(effect => effect.includes('const unsubConnection'));
  hooks.dispose = effects.find(effect => effect.includes('autoLoginRetryTimerRef.current') && effect.includes('nativeStartupCancelRef.current') && !effect.includes('startNativeStartup'));
  assert.ok(Object.values(hooks).every(Boolean));
  assert.equal(Object.keys(hooks).length, 5);
  const presentationExports = {};
  vm.runInNewContext(ts.transpileModule(read('src/renderer/src/hybrid/startup-presentation.ts'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, { exports: presentationExports });
  const state = { isAuth: false, appLoading: true, loadingFadeOut: false }, timers = new Map(), resumes = [], settings = [], applied = [], calls = [];
  const deferred = () => {
    let resolve, reject;
    const promise = new Promise((a, b) => { resolve = a; reject = b; });
    return { promise, resolve, reject };
  };
  let owner = null, revision = 0, timerId = 0, connected = false, connectionCallback;
  const client = {
    audioContext: () => owner,
    resumeSession: () => { const pending = deferred(); resumes.push(pending); return pending.promise; },
    loadAudioSettings: () => { const pending = deferred(); settings.push(pending); return pending.promise; },
    getJokeOfTheDay: async () => 'restored joke',
    lastConnectionError: null, lastAuthThrottleMessage: null
  };
  const store = Object.fromEntries(['closeAllModals', 'setIncomingCall', 'setIncomingChannelInvite', 'setFullChannelState', 'clearChannelMemberData'].map(name => [name, () => calls.push(name)]));
  store.logout = () => { owner = null; store.currentUser = null; calls.push('logout'); };
  store.setSystemToast = message => { state.toast = message; };
  const environment = {
    exports: {}, isAuth: false, store, useAppStore: { getState: () => store },
    useCallback: callback => callback,
    hasNativeStartup: () => true, isNativeAccount: () => true,
    startNativeStartup: presentation => {
      const started = ++revision;
      return presentationExports.startStartupPresentation(client, presentation, () => started === revision);
    },
    signalRService: {
      isConnected: () => connected,
      onConnectionUpdate: callback => { connectionCallback = callback; callback(connected); return () => { connectionCallback = null; }; },
      onPingUpdate: () => () => {}, stopRingtone: () => calls.push('stopRingtone'),
      signOut: async () => { revision++; owner = null; if (state.logoutFailure) throw new Error('retained cleanup failed'); }
    },
    setTimeout: (callback, delay) => { const id = ++timerId; timers.set(id, { callback, delay }); return id; },
    clearTimeout: id => timers.delete(id),
    requestAnimationFrame: () => 1,
    applySettings: value => applied.push(value), t: key => key,
    closeAndResetModals: () => calls.push('closeAndResetModals'),
    deepWipeOnLogout: async () => calls.push('deepWipeOnLogout'), resetToDefaults: () => calls.push('resetToDefaults')
  };
  for (const name of ['initComplete', 'autoLoginPending', 'autoLoginAttempts', 'settingsLoaded', 'isLoggingOut', 'autoLoginRetryTimer', 'disconnectTimer', 'nativeStartupCancel', 'attemptAutoLogin']) environment[name + 'Ref'] = { current: name === 'autoLoginAttempts' ? 0 : null };
  for (const name of ['isAuth', 'appLoading', 'loadingFadeOut', 'serverConnected', 'showReconnectingOverlay', 'showInitConnectionError', 'showErrorText', 'error', 'joke', 'contextMenu', 'showInvitesPanel', 'ping', 'displayName', 'avatarBase64', 'avatarColor', 'login', 'password', 'showPassword', 'authStep']) {
    environment['set' + name[0].toUpperCase() + name.slice(1)] = value => { state[name] = value; if (name === 'isAuth') environment.isAuth = value; };
  }
  vm.runInNewContext(ts.transpileModule(Object.entries(hooks).map(([name, value]) => `exports.${name} = ${value};`).join('\n'), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText, environment);
  environment.attemptAutoLogin = environment.exports.attemptAutoLogin;
  environment.attemptAutoLoginRef.current = () => { void environment.exports.attemptAutoLogin(); };
  return {
    ...environment.exports, state, timers, resumes, settings, applied, calls, client, environment,
    owner: value => { owner = value; if (value) store.currentUser = { id: value.owner }; },
    connected: value => { connected = value; connectionCallback?.(value); },
    fire: id => { const timer = timers.get(id); assert.ok(timer); timers.delete(id); timer.callback(); }
  };
}

const settleLifecycle = async () => { for (let index = 0; index < 16; index++) await Promise.resolve(); };

test('generated native App retries failed restoration with capped delay and hides loading only after owned settings complete', async () => {
  const f = lifecycleFixture(), dispose = f.start();
  await settleLifecycle();
  for (const delay of [2000, 4000, 8000, 16000, 30000, 30000]) {
    f.resumes.at(-1).resolve('network');
    await settleLifecycle();
    assert.equal(f.state.appLoading, true);
    assert.equal(f.state.isAuth, false);
    assert.equal(f.state.error, 'validation.connectionError');
    const [id, timer] = [...f.timers.entries()][0];
    assert.equal(timer.delay, delay);
    assert.equal(f.timers.size, 1);
    f.fire(id);
    await settleLifecycle();
  }
  f.owner({ owner: 'restored', generation: 7 });
  f.resumes.at(-1).resolve('restored');
  await settleLifecycle();
  assert.equal(f.state.appLoading, true);
  f.settings.at(-1).resolve({ language: 'en', selectedInput: 'saved-device', inputVolume: 123 });
  await settleLifecycle();
  assert.equal(f.state.appLoading, false);
  assert.equal(f.state.isAuth, true);
  assert.equal(f.state.serverConnected, true);
  assert.deepEqual(f.applied, [{ language: 'en', selectedInput: 'saved-device', inputVolume: 123 }]);
  assert.equal(f.timers.size, 0);
  dispose();
});

test('generated reconnect handler does not schedule a stale loading hide while native settings are held', async () => {
  const f = lifecycleFixture(), dispose = f.start();
  await settleLifecycle(); f.resumes[0].resolve('empty'); await settleLifecycle();
  f.environment.setIsAuth(true);
  const unlisten = f.connection();
  assert.equal(f.state.appLoading, true);
  f.connected(true);
  await settleLifecycle();
  f.owner({ owner: 'restored', generation: 7 });
  f.resumes.at(-1).resolve('restored');
  await settleLifecycle();
  f.environment.autoLoginPendingRef.current = false;
  f.connected(true);
  assert.equal(f.timers.size, 0);
  assert.equal(f.state.appLoading, true);
  f.settings.at(-1).resolve({ language: 'ru' });
  await settleLifecycle();
  assert.equal(f.state.appLoading, false);
  unlisten(); dispose();
});

test('generated App preserves throttling and terminal storage failures without uncontrolled retry', async () => {
  for (const [key, delay] of [['validation.authThrottled', 60000], ['validation.sessionSaveError', null], ['validation.clientRejected', null]]) {
    const f = lifecycleFixture(), dispose = f.start();
    f.client.lastConnectionError = key;
    f.client.lastAuthThrottleMessage = key === 'validation.authThrottled' ? 'native throttled' : null;
    await settleLifecycle(); f.resumes[0].resolve('network'); await settleLifecycle();
    assert.equal(f.state.appLoading, true);
    assert.equal(f.state.error, f.client.lastAuthThrottleMessage ?? key);
    assert.equal([...f.timers.values()][0]?.delay ?? null, delay);
    dispose();
  }
});

test('native disconnect retries without a new server snapshot and retires held initial settings before UI authentication', async () => {
  const f = lifecycleFixture(), dispose = f.start();
  await settleLifecycle();
  f.owner({ owner: 'restored', generation: 7 });
  f.resumes[0].resolve('restored');
  await settleLifecycle();
  assert.equal(f.state.isAuth, false);
  assert.equal(f.settings.length, 1);
  const unlisten = f.connection();
  f.owner(null);
  const [id, timer] = [...f.timers.entries()][0];
  assert.equal(timer.delay, 2000);
  assert.equal(f.state.appLoading, true);
  f.settings[0].resolve({ language: 'ru', selectedInput: 'retired-device' });
  await settleLifecycle();
  assert.equal(f.applied.length, 0);
  f.fire(id);
  await settleLifecycle();
  assert.equal(f.resumes.length, 2);
  f.resumes[1].resolve('network');
  await settleLifecycle();
  const [retryId, retry] = [...f.timers.entries()][0];
  assert.equal(retry.delay, 2000);
  f.fire(retryId);
  await settleLifecycle();
  f.owner({ owner: 'restored', generation: 7 });
  f.resumes[2].resolve('restored');
  await settleLifecycle();
  f.settings[1].resolve({ language: 'en', selectedInput: 'current-device' });
  await settleLifecycle();
  assert.equal(f.state.isAuth, true);
  assert.equal(f.state.appLoading, false);
  assert.equal(f.timers.size, 0);
  assert.deepEqual(f.applied, [{ language: 'en', selectedInput: 'current-device' }]);
  unlisten(); dispose();
});

test('generated logout revokes held startup and retry timers, clears retired UI and reports actual native cleanup failure', async () => {
  for (const failed of [false, true]) {
    const f = lifecycleFixture(), dispose = f.start();
    f.environment.setIsAuth(true);
    await settleLifecycle(); f.owner({ owner: 'retired', generation: 1 }); f.resumes[0].resolve('restored'); await settleLifecycle();
    f.state.logoutFailure = failed;
    f.environment.autoLoginRetryTimerRef.current = f.environment.setTimeout(() => assert.fail('retired retry'), 2000);
    f.environment.disconnectTimerRef.current = f.environment.setTimeout(() => assert.fail('retired disconnect'), 3000);
    await f.handleLogout();
    assert.equal(f.state.isAuth, false);
    assert.equal(f.state.appLoading, false);
    assert.equal(f.timers.size, 0);
    assert.ok(f.calls.includes('logout'));
    assert.equal(f.state.toast, failed ? 'validation.sessionSaveError' : undefined);
    f.settings[0].reject(new Error('retired settings'));
    await settleLifecycle();
    assert.equal(f.state.appLoading, false);
    assert.equal(f.applied.length, 0);
    assert.equal(f.timers.size, 0);
    dispose();
  }
});

test('generated retry disposal cancels the current native startup rather than only the initial mount', async () => {
  const f = lifecycleFixture(), dispose = f.start();
  await settleLifecycle(); f.resumes[0].resolve('network'); await settleLifecycle();
  f.fire([...f.timers.keys()][0]); await settleLifecycle();
  f.dispose()();
  f.owner({ owner: 'retired-view', generation: 1 }); f.resumes[1].resolve('restored'); await settleLifecycle();
  assert.equal(f.settings.length, 0);
  assert.equal(f.state.isAuth, false);
  assert.equal(f.timers.size, 0);
  dispose();
});
