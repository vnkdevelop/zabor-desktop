import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';

const read = file => readFileSync(new URL('../' + file, import.meta.url), 'utf8');

test('private startup provisions only original Profile in a distinct fixed namespace without legacy import or another core', () => {
  const source = read('src-tauri/src/private_startup.rs').split('#[cfg(test)]')[0];
  assert.ok(source.includes('"zabor-desktop-hybrid-private"'));
  assert.ok(source.includes('roaming.join(PROFILE_NAMESPACE).join("native-profile")'));
  assert.ok(source.includes('local.join(PROFILE_NAMESPACE).join("webview")'));
  assert.ok(source.includes('Profile::open(&self.profile_root)'));
  assert.doesNotMatch(source, /Profile::(default_path|developer_path)|ImportOwner|Snapshot::copy|StartupOwner|HealthBootstrap|HubConnection::connect|AuthClient::new|MediaEngine::new/);
});

test('private startup arguments cannot override paths smuggle health or pretend to be a stable update', () => {
  const source = read('src-tauri/src/private_startup.rs');
  const parser = source.slice(source.indexOf('impl Route {'), source.indexOf('pub struct Configuration'));
  assert.ok(parser.includes('[] => Ok(Self::App)'));
  assert.ok(parser.includes('argument == "--minimized"'));
  assert.ok(parser.includes('argument == "--help"'));
  assert.ok(parser.includes('_ => Err(Error::Arguments)'));
  assert.doesNotMatch(parser, /--server|--profile|--native-update-health|--updated|--account-fixture/);
  assert.ok(source.includes('server.scheme() != "https"'));
  assert.ok(source.includes('server.query().is_some()'));
  assert.ok(source.includes('server.fragment().is_some()'));
});

test('guarded private entry requires exact installed and protected client authority before profile admission without trusted health claims', () => {
  const main = read('src-tauri/src/main.rs');
  assert.ok(main.includes('only explicit debug --ui-prototype startup is implemented'));
  const entry = main.slice(main.indexOf('fn run()'), main.indexOf('let mut screen ='));
  assert.ok(entry.includes('private_startup::Route::parse(&arguments)?'));
  assert.ok(entry.includes('return run_private(route)'));
  assert.doesNotMatch(entry, /Configuration::|open_owner|Bridge::|tempdir|ZABOR_HYBRID_TEST|StartupOwner|HealthBootstrap/);
  const privateEntry = main.slice(main.indexOf('fn run_private('), main.indexOf('fn run()'));
  assert.ok(privateEntry.includes('route.require_runtime()?'));
  assert.ok(privateEntry.indexOf('private_admission::Admission::current') < privateEntry.indexOf('configuration.open_owner()?'));
  assert.ok(privateEntry.indexOf('route.require_runtime(Some(admission.as_ref()))?') < privateEntry.indexOf('configuration.open_owner()?'));
  assert.ok(privateEntry.indexOf('Route::Help') < privateEntry.indexOf('Configuration::production()?'));
  assert.ok(privateEntry.includes('configuration.open_owner()?'));
  assert.ok(privateEntry.includes('owner.webview_root().to_path_buf()'));
  assert.ok(privateEntry.includes('run_private_owner(&configuration, owner, Some(admission), route == private_startup::Route::Minimized)'));
  assert.ok(privateEntry.includes('AccountMode::production(configuration, owner, admission)'));
  assert.ok(privateEntry.includes('AccountMode::production(configuration, owner, None)'));
  assert.doesNotMatch(privateEntry, /fixture|ZABOR_HYBRID_TEST|open_profile|tempdir/);
  const startup = read('src-tauri/src/private_startup.rs').split('#[cfg(test)]')[0];
  assert.ok(startup.includes('Self::App | Self::Minimized => Err(Error::RuntimeAdaptersPending)'));
  assert.ok(startup.includes('Self::Help => Ok(())'));
  assert.ok(startup.includes('admission: Option<&crate::private_admission::Admission>'));
  assert.ok(startup.includes('admission.ok_or(Error::RuntimeAdaptersPending)?'));
  assert.ok(startup.includes('Attestation::from_private_local(admission.version())'));
  assert.ok(startup.includes('if !cfg!(feature = "neural-dsp")'));
  const configuration = JSON.parse(read('src-tauri/tauri.conf.json'));
  assert.equal(configuration.bundle.active, false);
  assert.equal(configuration.bundle.createUpdaterArtifacts, false);
  const signed = read('rust/crates/zabor-native/src/startup.rs');
  assert.ok(signed.includes('StartupConfig::from_environment') || signed.includes('pub fn from_environment'));
  assert.ok(signed.includes('config.validate()?'));
  assert.ok(signed.includes('bootstrap.validate_execution(&execution)?'));
  assert.ok(signed.includes('bootstrap.acknowledge_execution(&execution)?'));
});

test('private native renderer contract rejects synthetic fixture fields and saved credentials without accepting health trust claims', () => {
  const exports = {};
  vm.runInNewContext(ts.transpileModule(read('src/renderer/src/hybrid/prototype.ts'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, {
    exports, require: name => name === '../i18n' ? { default: { addResourceBundle() {} } } : { useAppStore: { getState: () => ({ setSystemToast() {} }) } }
  });
  const info = {
    protocol: 1, mode: 'private-native', version: '0.1.0', maximized: false, minimized: false,
    runtimeInfo: { kind: 'private-native', startup: 'native-session-resume', profileNamespace: 'zabor-desktop-hybrid-private', credentialStorage: 'native-only' }
  };
  assert.equal(exports.privateRuntimeInfo(info), info);
  for (const [key, value] of [['accountFixture', false], ['persistentFixture', false], ['audioFixture', false], ['videoFrames', 0], ['videoSource', 'synthetic'], ['credentials', {}], ['savedPassword', 'not-a-credential'], ['jwk', {}], ['health', 'ready']]) {
    assert.throws(() => exports.privateRuntimeInfo({ ...info, [key]: value }));
  }
  for (const invalid of [null, [], { ...info, mode: 'ui-prototype' }, { ...info, protocol: 2 }, { ...info, minimized: 'false' }, { ...info, runtimeInfo: { ...info.runtimeInfo, profileNamespace: 'zabor-desktop' } }, { ...info, runtimeInfo: { ...info.runtimeInfo, credentialStorage: 'localStorage' } }, { ...info, runtimeInfo: { ...info.runtimeInfo, health: true } }, { ...info, desktop: { protocol: 1, generation: 0 } }]) {
    assert.throws(() => exports.privateRuntimeInfo(invalid));
  }
  exports.setPrivateNativePresentation(true);
  assert.throws(() => exports.denied(), error => error instanceof exports.NativeOperationError && error.message === 'private-native-operation-unavailable');
  exports.setPrivateNativePresentation(false);
  assert.throws(() => exports.denied(), error => !(error instanceof exports.NativeOperationError));
});

test('production window initializes one original native session after binding its dialog owner before exposing React', () => {
  const main = read('src-tauri/src/main.rs');
  const setup = main.slice(main.indexOf('.setup(move |app|'), main.indexOf('.build(tauri::generate_context!())'));
  assert.ok(setup.indexOf('.bind_file_dialog_owner(&window)') < setup.indexOf('.initialize_startup()'));
  const bridge = read('src-tauri/src/account_bridge.rs');
  const initialize = bridge.slice(bridge.indexOf('pub async fn initialize_startup'), bridge.indexOf('pub async fn action'));
  assert.ok(initialize.includes('self.file_dialogs.get().is_none()'));
  assert.ok(initialize.includes('self.session(self.revision()?).await?'));
  assert.doesNotMatch(initialize, /resume-session|save_session|load_session|AuthClient|HubConnection/);
  const infoStart = main.indexOf('struct PrivateInfo');
  const info = main.slice(infoStart, main.indexOf('#[derive(Deserialize)]', infoStart));
  assert.ok(info.includes('ShellInfo::Private'));
  assert.ok(info.includes('RuntimeInfo::production()'));
  const dto = info.slice(0, info.indexOf('enum ShellInfo'));
  assert.doesNotMatch(dto, /fixture|video_frames|video_source|health|credential|jwk/);
  const renderer = read('src/renderer/src/hybrid/main.tsx');
  const native = renderer.slice(renderer.indexOf('const contract ='), renderer.indexOf('const info = contract as ProbeInfo'));
  assert.ok(native.includes('privateRuntimeInfo(contract)'));
  assert.ok(native.includes('installNativeAccount()'));
  assert.ok(native.includes('<ErrorBoundary><App /></ErrorBoundary>'));
  assert.doesNotMatch(native, /prototype-owner|prototype-friend|prototype-channel|NativeVideoProbe|NativeLayoutProbe|<Badge|changeLanguage\('ru'\)|localStorage/);
});

test('private native entry installs the original App facade without synthetic store data and unwinds failed installation', async () => {
  for (const failedAudio of [false, true]) {
    const calls = [], listeners = new Map();
    const info = { protocol: 1, mode: 'private-native', version: '0.1.0', maximized: false, minimized: false,
      runtimeInfo: { kind: 'private-native', startup: 'native-session-resume', profileNamespace: 'zabor-desktop-hybrid-private', credentialStorage: 'native-only' } };
    const root = { render: () => calls.push('render'), unmount: () => calls.push('unmount') };
    const target = { textContent: '' };
    const prototype = {};
    const store = { useAppStore: { setState: () => { throw new Error('synthetic-store-denied'); } } };
    vm.runInNewContext(ts.transpileModule(read('src/renderer/src/hybrid/prototype.ts'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, {
      exports: prototype, require: name => name === '../i18n' ? { default: { addResourceBundle() {} } } : store
    });
    const window = { location: { search: '', hash: '' }, addEventListener: (event, handler) => listeners.set(event, handler), removeEventListener: event => listeners.delete(event) };
    let browserMenu;
    vm.runInNewContext(ts.transpileModule(read('src/renderer/src/hybrid/main.tsx'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022, jsx: ts.JsxEmit.ReactJSX } }).outputText, {
      exports: {}, window, document: { getElementById: () => target, addEventListener: (event, handler, options) => {
        assert.equal(event, 'contextmenu'); assert.equal(options.capture, true); browserMenu = handler;
      } }, console: { error: () => calls.push('failed') },
      require: name => {
        if (name === 'react-dom/client') return { default: { createRoot: () => root } };
        if (name === 'react/jsx-runtime') return { jsx: () => ({}), jsxs: () => ({}) };
        if (name === 'react-i18next') return {};
        if (name === '../App' || name === '../ErrorBoundary' || name === '../index.css') return {};
        if (name === '../i18n') return { default: { t: () => 'network-error', changeLanguage: () => { throw new Error('forced-language-denied'); } } };
        if (name === '../store/useAppStore') return store;
        if (name === '../store/useChatStore') return { useChatStore: { setState: () => { throw new Error('synthetic-chat-denied'); } } };
        if (name === './prototype') return prototype;
        if (name === './NativeVideoProbe' || name === './NativeLayoutProbe') return {};
        if (name === './platform') return { desktopControls: { onBeforeQuit: () => () => {} }, invoke: async command => { assert.equal(command, 'probe_info'); calls.push('info'); return info; }, installPlatform: async received => { assert.equal(received, info); calls.push('platform'); return () => calls.push('dispose-platform'); } };
        if (name === './signalr') return { installNativeAccount: () => { calls.push('account'); return () => calls.push('dispose-account'); }, installAccountFixture: () => { throw new Error('fixture-denied'); }, accountAudioContext: () => null };
        if (name === './audio') return { installAudioFixture: context => { assert.equal(context(), null); calls.push('audio'); if (failedAudio) throw new Error('installation-failed'); return () => calls.push('dispose-audio'); } };
        if (name === './stream-runtime') return { installStreamRuntime: async dependencies => { assert.equal(dependencies.account(), null); calls.push('streams'); return async () => { calls.push('dispose-streams'); }; } };
        if (name === './rc-runtime') return { installNativeRcRuntime: async dependencies => { assert.equal(dependencies.account(), null); calls.push('rc'); return async () => { calls.push('dispose-rc'); }; } };
        throw new Error('unexpected-entry-dependency');
      }
    });
    let canceled = false;
    browserMenu({ preventDefault: () => { canceled = true; } });
    assert.equal(canceled, true);
    for (let turn = 0; turn < 24; turn++) await Promise.resolve();
    if (failedAudio) {
      assert.deepEqual(calls, ['info', 'account', 'platform', 'audio', 'dispose-platform', 'dispose-account', 'failed']);
      assert.equal(target.textContent, 'network-error');
      assert.equal(listeners.size, 0);
    } else {
      assert.deepEqual(calls, ['info', 'account', 'platform', 'audio', 'streams', 'rc', 'render']);
      listeners.get('pagehide')();
      for (let turn = 0; turn < 24; turn++) await Promise.resolve();
      assert.deepEqual(calls.slice(7), ['unmount', 'dispose-rc', 'dispose-streams', 'dispose-audio', 'dispose-platform', 'dispose-account']);
    }
    assert.throws(() => prototype.denied(), error => !(error instanceof prototype.NativeOperationError));
  }
});

test('private production factories require HTTPS configuration and the same paired owner, never fixture or test environment admission', () => {
  const configuration = read('src-tauri/src/private_startup.rs').split('#[cfg(test)]')[0];
  const production = configuration.slice(configuration.indexOf('pub fn production()'), configuration.indexOf('pub fn from_environment'));
  assert.ok(production.includes('Self::from_environment(PRODUCTION_ENDPOINT)'));
  assert.doesNotMatch(production, /ZABOR_HYBRID_TEST|ZABOR_HYBRID_FIXTURE|--server|--profile/);
  const bridge = read('src-tauri/src/account_bridge.rs');
  const start = bridge.indexOf('pub fn production(');
  const factory = bridge.slice(start, bridge.indexOf('fn new(', start));
  assert.ok(factory.includes('Configuration::validate_endpoint'));
  assert.ok(factory.includes('owner.matches(configuration)'));
  assert.ok(factory.includes('cfg!(feature = "neural-dsp")'));
  assert.ok(factory.includes('Self::new(endpoint, Some(owner), true)'));
  assert.doesNotMatch(factory, /fixture\(|set_achievement_profile|std::env|Profile::open|AuthClient::|HubConnection::/);
  const ownership = read('src-tauri/src/persistent_profile.rs');
  const binding = ownership.slice(ownership.indexOf('pub(super) fn matches'), ownership.indexOf('pub fn fixture'));
  assert.ok(binding.includes('.profile_root()'));
  assert.ok(binding.includes('.webview_root()'));
  assert.ok(binding.includes('root == self.profile.root()'));
  assert.ok(binding.includes('root == self.webview_root'));
  assert.ok(binding.includes('directory_chain(configuration.profile_root(), false)'));
  assert.ok(binding.includes('directory_chain(configuration.webview_root(), false)'));
  const logout = bridge.slice(bridge.indexOf('pub async fn logout('), bridge.indexOf('pub fn with_audio'));
  assert.ok(logout.includes('self.persistent_owner.is_some()'));
  assert.ok(logout.includes('"native-session-startup-required"'));
  assert.ok(logout.indexOf('"native-session-startup-required"') < logout.indexOf('self.retire(false, true)'));
});

test('persistent fixtures keep paired native and WebView ownership with exact debug-only admission', () => {
  const source = read('src-tauri/src/persistent_profile.rs').split('#[cfg(all(test, windows))]')[0];
  assert.ok(source.includes('Profile::open_private(import_gate)'));
  assert.ok(source.includes('.share_mode(0)'));
  assert.ok(source.includes('metadata.file_attributes() & 0x400'));
  assert.ok(source.includes('directory_chain(&root, false)'));
  assert.ok(source.includes('contents != id.as_bytes()'));
  assert.ok(source.includes('zabor-hybrid-persistent-{id}'));
  assert.ok(source.includes('#[cfg(debug_assertions)]'));
  assert.doesNotMatch(source, /remove_dir_all|clear_session|save_session|HubConnection|AuthClient|default_path|developer_path/);
  const main = read('src-tauri/src/main.rs');
  assert.ok(main.includes('!account_fixture || achievement_fixture || audio_fixture || receiver'));
  assert.ok(main.includes('if let Some(profile) = profile {'));
  const bridge = read('src-tauri/src/account_bridge.rs');
  assert.ok(bridge.includes('_persistent_owner: self.persistent_owner.clone()'));
  assert.ok(bridge.includes('owner.profile()'));
  const smoke = read('scripts/hybrid/account-smoke.cjs');
  const persistent = smoke.slice(smoke.indexOf('async function persistentCase'), smoke.indexOf('async function main()'));
  assert.ok(persistent.includes('held-resume-close'));
  assert.ok(persistent.includes('signed-out-empty-restart'));
  assert.ok(persistent.includes('installedCrashAcceptance: false'));
  assert.doesNotMatch(persistent, /taskkill|\/f|APPDATA\s*[:=]|ZABOR_CLIENT_SECRET\s*:/);
});

test('private import gate precedes paired directory creation and retains its original lease without enabling legacy import', () => {
  const owner = read('src-tauri/src/persistent_profile.rs');
  const open = owner.slice(owner.indexOf('pub(super) fn open('), owner.indexOf('pub fn profile('));
  assert.ok(open.indexOf('private_import::Gate::acquire(profile_root)') < open.indexOf('directory_chain(profile_root, true)'));
  assert.ok(open.indexOf('Profile::open_private(import_gate)') < open.indexOf('directory_chain(webview_root, true)'));
  const profile = read('rust/crates/zabor-native/src/profile.rs');
  assert.ok(profile.includes('_private_import_gate: Option<private_import::Gate>'));
  assert.ok(profile.includes('private_import::is_private_root(root)'));
  assert.ok(profile.includes('gate.require_clean()'));
  const gate = read('rust/crates/zabor-native/src/profile/private_import.rs').split('#[cfg(all(test, windows))]')[0];
  assert.ok(gate.includes('"zabor-desktop-hybrid-private"'));
  assert.ok(gate.includes('"native-profile"'));
  assert.ok(gate.includes('".native-profile.import.pending.json"'));
  assert.ok(gate.includes('".native-profile.import-stage"'));
  assert.ok(gate.includes('ownership: Arc<Ownership>'));
  assert.ok(gate.includes('lock.try_lock_exclusive()'));
  assert.ok(gate.includes('directory_guard(ancestor)'));
  assert.ok(gate.includes('single_link_file(&lock)'));
  assert.doesNotMatch(gate + open, /Snapshot::copy|PreparedImport|ImportOwner|MigrationOperation|recover_authorized|remove_dir_all|clear_session|save_session/);
});

test('normal close waits for native teardown and cleans the temporary profile after the Windows event loop returns', () => {
  const main = read('src-tauri/src/main.rs');
  const close = main.slice(main.indexOf('struct WindowLifecycle'), main.indexOf('#[tauri::command]\nfn window_action'));
  assert.ok(close.includes('media?;\n    account?;'));
  assert.ok(close.includes('"webview-window-destruction-not-observed"'));
  assert.ok(close.includes('Err(error) => return Err(error.to_string())'));
  const loop = main.slice(main.indexOf('.run_return(move |app, event|'), main.indexOf('fn main()'));
  assert.ok(loop.includes('event: tauri::WindowEvent::Destroyed'));
  assert.ok(loop.includes('if label == "main"'));
  assert.ok(loop.includes('api.prevent_exit()'));
  assert.ok(loop.includes('app.webview_windows().is_empty()'));
  assert.ok(loop.includes('finish_window_close(video, account, destroyed).await'));
  assert.ok(loop.includes('if result.is_ok() { 0 } else { 1 }'));
  assert.ok(loop.indexOf('*completion = Some(result)') < loop.indexOf('app.exit(exit_code)'));
  assert.match(main, /temporary_profile && window\.label\(\) == "main"\s*&& matches!\(event, tauri::WindowEvent::CloseRequested \{ \.\. \}\)[\s\S]*?webview\.close\(\)/);
  assert.ok(main.includes('ProcessExit::capture_webview(&platform.controller())'));
  assert.ok(read('rust/crates/zabor-desktop-platform/src/install_lease.rs').includes('webview.BrowserProcessId(&mut pid)'));
  assert.ok(loop.includes('"webview-window-cleanup-not-observed"'));
  const run = main.slice(main.indexOf('fn run_window('), main.indexOf('fn run_webview_window('));
  const profileCleanup = run.indexOf('remove_temporary_profile_before(&profile_path, deadline)?');
  const browserExit = run.indexOf('.wait_exited(deadline.saturating_duration_since');
  assert.ok(run.includes('run_webview_window(account_mode, video_mode, data, url, minimized, true, webview_lifecycle)'));
  assert.ok(browserExit > run.indexOf('.join().map_err(') && run.includes('.join().map_err('));
  assert.ok(profileCleanup > browserExit);
  assert.ok(run.includes('std::time::Duration::from_secs(10)'));
  assert.doesNotMatch(close + loop + run, /taskkill|TerminateProcess|std::process::Command|clear_session|clear_all_browsing_data|from_secs\((?:15|30|60)\)/);
});
