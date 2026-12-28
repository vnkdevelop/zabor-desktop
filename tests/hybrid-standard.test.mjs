import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import ts from 'typescript';
import { checkBuild } from '../scripts/hybrid/standard-build.mjs';
import { releasePlan } from '../scripts/hybrid/standard-release.mjs';
import { runtimePins } from '../scripts/hybrid/standard-runtime.mjs';
import { bootstrapper, verifyBootstrapper } from '../scripts/hybrid/standard-webview.mjs';

const read = name => fs.readFileSync(new URL('../' + name, import.meta.url), 'utf8');

test('standard hybrid identity and builds stay separate from private, stable and beta', () => {
  const config = JSON.parse(read('src-tauri/tauri.hybrid.conf.json'));
  assert.equal(config.identifier, 'com.zabor.desktop');
  assert.equal(config.productName, 'ZABOR');
  assert.equal(config.bundle.publisher, 'vnkdevelop');
  assert.equal(config.bundle.copyright, 'Copyright © 2026 ZABOR');
  assert.equal(config.bundle.shortDescription, 'ZABOR - Разговорчики');
  assert.match(config.version, /^\d+\.\d+\.\d+(?:-(?:beta(?:\.[a-z0-9-]+)?\.\d+))?$/);
  const pkg = JSON.parse(read('package.json'));
  assert.equal(config.version, pkg.version);
  assert.equal(config.bundle.createUpdaterArtifacts, false);
  const main = read('src-tauri/src/main.rs');
  const hybrid = main.slice(main.indexOf('fn run_hybrid('), main.indexOf('fn run_production('));
  assert.match(hybrid, /InstallLease::hybrid_client/);
  assert.match(hybrid, /configuration.open_owner/);
  assert.match(hybrid, /run_production_owner\(&configuration, owner,/);
  assert.doesNotMatch(hybrid, /private_activation|Admission::current|from_private_local/);
  assert.match(read('src-tauri/src/persistent_profile.rs'), /Profile::open\(profile_root\)/);
  assert.match(read('src-tauri/src/account_bridge.rs'), /with_hybrid_version\(&version\)/);
  const plan = checkBuild();
  assert.equal(plan.activation, 'normal-account-only');
  assert.equal(plan.profileNamespace, 'zabor-desktop-hybrid');
  assert.equal(plan.publishes, false);
});

test('ordinary NSIS has agreement and explicit data retention while updates skip the manual wizard', () => {
  const installer = read('scripts/hybrid/standard-installer.nsi');
  for (const page of ['WELCOME', 'LICENSE', 'INSTFILES', 'FINISH']) assert.match(installer, new RegExp('MUI_PAGE_' + page));
  assert.doesNotMatch(installer, /MUI_PAGE_DIRECTORY/);
  assert.match(installer, /RequestExecutionLevel admin/);
  assert.match(installer, /InstallDir "\$PROGRAMFILES64\\ZABOR"/);
  assert.match(installer, /VIAddVersionKey "CompanyName" "vnkdevelop"/);
  assert.match(installer, /VIAddVersionKey "Comments" "ZABOR - Разговорчики"/);
  assert.match(installer, /VIAddVersionKey "LegalCopyright" "Copyright © 2026 ZABOR"/);
  assert.match(installer, /\/UPDATE[\s\S]*StrCpy \$UpdateMode 1/);
  assert.match(installer, /--force-run[\s\S]*StrCpy \$ForceRun 1/);
  assert.match(installer, /--close-installed-hybrid/);
  assert.match(installer, /--launch-installed/);
  assert.match(installer, /explorer\.exe[\s\S]*ZABOR\.exe/);
  assert.doesNotMatch(installer, /CleanupLegacyInstallations|78907a04-78f9-5572-a0a0-b54021659577|com\.zabor\.hybrid\.private|--close-legacy-splash|--updated/);
  assert.match(installer, /HKLM "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\com\.zabor\.desktop"/);
  assert.match(installer, /StrCpy \$KeepData 1/);
  assert.match(installer, /Page custom HybridDataPage HybridDataLeave/);
  assert.match(installer, /StrCmp \$UpdateMode 1 data_preserved/);
  assert.match(installer, /--reset-hybrid-data/);
  assert.match(installer, /HybridManualPage[\s\S]*StrCmp \$UpdateMode 1/);
  assert.match(installer, /MUI_FINISHPAGE_RUN_FUNCTION HybridLaunch/);
  assert.match(installer, /CreateShortcut "\$DESKTOP\\ZABOR\.lnk" "\$INSTDIR\\ZABOR\.exe"/);
  assert.match(installer, /CreateShortcut "\$SMPROGRAMS\\ZABOR\.lnk" "\$INSTDIR\\ZABOR\.exe"/);
  assert.match(installer, /Local\\ZABOR\.Hybrid\.InstallLease/);
  assert.match(installer, /ExecWait.*MicrosoftEdgeWebview2Setup\.exe.*\/silent \/install/);
  assert.match(installer, /Call HybridEnsureWebview/);
  assert.doesNotMatch(installer, /--private-|client-admission|HybridPrivateSigning|taskkill/);
  assert.doesNotMatch(installer, /Delete.*\$APPDATA|RMDir.*\$APPDATA/);
  assert.match(installer, /BrandingText "ZABOR \$\{HYBRID_VERSION\}"/);
  assert.doesNotMatch(installer, /EnableWindow \$mui\.DirectoryPage/);
  assert.match(installer, /HasExistingData[\s\S]*HybridDataPage|HybridDataPage[\s\S]*StrCmp \$HasExistingData 0/);
  assert.doesNotMatch(installer, /WebView-профили|private-допуск|ядром Rust|beta и private/);
});

test('release dry-run checks the hybrid path without publishing or changing legacy release routing', () => {
  for (const channel of ['stable', 'beta']) {
    const plan = releasePlan(channel, ['--hybrid', '--dry-run']);
    assert.equal(plan.action, 'preflight-only');
    assert.equal(plan.private, false);
    assert.equal(plan.publicationAllowed, false);
    assert.equal(plan.buildChannel, 'hybrid-beta');
  }
  assert.throws(() => releasePlan('stable', ['--hybrid', '--force']), /arguments-rejected/);
  assert.throws(() => releasePlan('beta', ['--hybrid', '--local-only', '--dry-run']), /arguments-rejected/);
  for (const name of ['release.bat', 'release-beta.bat']) {
    const script = read(name);
    assert.match(script, /if \/i "%~1"=="--hybrid"/);
    assert.match(script, /scripts\/release\.mjs/);
    assert.match(script, /release\.yml/);
  }
});

test('standard runtime DTO accepts only its own exact profile and keeps private contract intact', () => {
  const exports = {};
  vm.runInNewContext(ts.transpileModule(read('src/renderer/src/hybrid/prototype.ts'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText,
    { exports, require: name => name === '../i18n' ? { default: { addResourceBundle: () => {} } } : { useAppStore: { getState: () => ({}) } } });
  const info = { protocol: 1, mode: 'hybrid-native', version: '3.7.2-beta.hybrid.1', minimized: false, maximized: false,
    runtimeInfo: { kind: 'hybrid-native', startup: 'native-session-resume', profileNamespace: 'zabor-desktop-hybrid', credentialStorage: 'native-only' } };
  assert.equal(exports.hybridRuntimeInfo(info), info);
  for (const field of [{ profileNamespace: 'zabor-desktop-hybrid-private' }, { kind: 'private-native' }, { secret: 'not-a-secret-fixture' }]) {
    assert.throws(() => exports.hybridRuntimeInfo({ ...info, runtimeInfo: { ...info.runtimeInfo, ...field } }), /runtime-contract-invalid/);
  }
});

test('empty production startup waits for actual server connection rather than claiming an offline success', async () => {
  const exports = {};
  vm.runInNewContext(ts.transpileModule(read('src/renderer/src/hybrid/startup-presentation.ts'), { compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 } }).outputText, { exports });
  for (const success of [true, false]) {
    const events = [];
    let release;
    const connection = new Promise(resolve => { release = resolve; });
    const client = { resumeSession: async () => 'empty', audioContext: () => null, connect: () => connection,
      lastConnectionError: 'validation.connectionError', lastAuthThrottleMessage: null };
    exports.startStartupPresentation(client, { empty: () => events.push('empty'), restored: () => events.push('restored'),
      failed: () => events.push('failed'), finished: () => events.push('finished') }, () => true, true);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(events, []);
    release(success);
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(events, [success ? 'empty' : 'failed', 'finished']);
  }
});

test('packaging closes Visual C++ dependencies locally and refuses an unpinned WebView2 bootstrapper', () => {
  assert.deepEqual(Object.keys(runtimePins).sort(), ['msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll']);
  for (const value of Object.values(runtimePins)) assert.match(value, /^[a-f0-9]{64}$/);
  assert.equal(bootstrapper.publisher, 'Microsoft Corporation');
  assert.throws(() => verifyBootstrapper(new URL('../build/icon.ico', import.meta.url).pathname.replace(/^\/(\w:)/, '$1')), /bootstrapper-pin-mismatch/);
  const script = read('scripts/hybrid/standard-build.mjs');
  assert.match(script, /collectRuntime\(payload\)/);
  assert.doesNotMatch(script, /systemRuntimeDlls.*includes/);
  assert.ok(script.indexOf('hybrid-build-source-changed') < script.indexOf('fs.writeFileSync(output, setup'));
});

test('key figures keep the text token and separate inner fill for dense figures', () => {
  const source = read('src/renderer/src/components/Shared/KeyFigures.tsx');
  assert.match(source, /className="shrink-0 text-textMain"/);
  assert.doesNotMatch(source, /className="shrink-0 textMain"/);
  assert.match(source, /const innerFill = figure\.fill >= 4 \? \(filled \? 'currentColor' : '#161618'\) : 'none';/);
});
