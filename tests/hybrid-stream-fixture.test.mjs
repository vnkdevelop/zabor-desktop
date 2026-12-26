import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');

test('owned stream fixture is explicit debug loopback admission and cannot become production startup or a synthetic video fallback', () => {
  const main = read('src-tauri/src/main.rs');
  assert.match(main, /argument == "--stream-fixture" && !stream_fixture/);
  assert.match(main, /stream_fixture && \(!account_fixture \|\| !audio_fixture \|\| screen != "login" \|\| receiver \|\| persistent_fixture \|\| achievement_fixture\)/);
  assert.match(main, /cfg\(all\(feature = "account-bridge", feature = "receiver-probe", debug_assertions\)\)/);
  assert.match(main, /Configuration::receiver\(receiver_arguments\.clone\(\)\)\?\.source\(\)\?/);
  assert.match(main, /stream_fixture: account\.stream_fixture\(\)/);
  const branch = main.slice(main.indexOf('if stream_fixture {'), main.indexOf('let mut video_mode'));
  assert.doesNotMatch(branch, /ReceiverSession::new|MediaEngine::new|VideoProbe::/);
  const renderer = read('src/renderer/src/hybrid/main.tsx');
  assert.equal((renderer.match(/installStreamRuntime\(/g) ?? []).length, 1);
  assert.match(renderer, /if \(info\.streamFixture\) \{\s+try \{\s+setPrivateNativePresentation\(true\);\s+disposeStreams = await installNativeStreamConnection\(\)/);
  assert.match(renderer, /disposeRc = await installRemoteControl\(\)/);
  assert.match(renderer, /function installRemoteControl\(\) \{\s+return installNativeRcRuntime\(/);
  assert.match(renderer, /if \(disposeStreams\) await disposeStreams\(\)/);
  assert.match(renderer, /<Badge \/>/);
  assert.match(read('src-tauri/src/private_startup.rs'), /Self::App \| Self::Minimized => Err\(Error::RuntimeAdaptersPending\)/);
});

test('owned fixture filters inventory before native preview and rejects screen camera and loopback-audio capture without widening renderer authority', () => {
  const picker = read('src-tauri/src/stream_picker.rs');
  const branch = picker.slice(picker.indexOf('if let Some(source) = &self.fixture_source'), picker.indexOf('match kind {'));
  assert.match(branch, /kind != PickerKind::Window/);
  assert.match(branch, /selected_window_with_audio_runtime/);
  assert.doesNotMatch(branch, /CameraCapture|sources_with_audio_runtime/);
  assert.match(picker, /source\.id == allowed\.id && source\.title == allowed\.title/);
  assert.match(picker, /window_source_is_available\(source, self\.own_window\)/);
  assert.match(read('src-tauri/src/stream_dispatch.rs'), /include_audio && !picker\.permits_capture_audio\(\)/);
  const native = read('rust/crates/zabor-native/src/screen.rs');
  const selected = native.slice(native.indexOf('pub async fn selected_window_with_audio_runtime'), native.indexOf('fn preview('));
  assert.match(selected, /window_source_is_available\(&source, own_window\)/);
  assert.match(selected, /let sources = vec!\[source\.clone\(\)\]/);
  assert.match(selected, /Self::preview\(&source, &query\)/);
  assert.doesNotMatch(selected, /Self::sources\(|SourceKind::Screen|DesktopCaptureSourceType::Screen|CameraCapture/);
  const bridge = read('src-tauri/src/account_bridge.rs');
  assert.match(bridge, /#\[cfg\(debug_assertions\)\]\s+pub fn set_stream_fixture_source/);
  assert.match(bridge, /self\.persistent_owner\.is_some\(\) \|\| !self\.audio_enabled/);
  const registry = read('src-tauri/src/stream_registry.rs');
  assert.match(registry, /runtime: tokio::runtime::Handle/);
  assert.match(registry.slice(registry.indexOf('pub(crate) fn set_visible'), registry.indexOf('pub(crate) async fn close')), /self\.runtime\.spawn\(/);
  assert.doesNotMatch(registry, /Runtime::new\(|Builder::new_multi_thread\(/);
});

test('actual WebView stream harness observes original receipts and only gently closes its nonce-owned windows without synthetic pixels or recordings', () => {
  const smoke = read('scripts/hybrid/stream-runtime-smoke.cjs');
  assert.match(smoke, /process\.argv\.length !== 2/);
  assert.match(smoke, /command==='stream_capture'/);
  assert.match(smoke, /sharing: false, cleanupComplete: true/);
  assert.match(smoke, /getImageData\(0,0,c\.width,c\.height\)/);
  assert.match(smoke, /assert\.ok\(thumbnail\.colors > 4\)/);
  assert.match(smoke, /current\.checksum !== first\.checksum/);
  assert.match(smoke, /capture\.stdin\.end\('stop\\n'\)/);
  assert.match(smoke, /'fixture-control\.py'\), identity\.windowId, identity\.title/);
  assert.doesNotMatch(smoke, /taskkill|\.kill\(|captureScreenshot|captureStream\(|new MediaStream|probe_start.*then\(\(\)=>true/);
  const close = read('scripts/hybrid/stream-fixture-close.py');
  assert.match(close, /fullmatch\(r'zabor-hybrid-stream-client-\[a-f0-9\]\{32\}'/);
  assert.match(close, /len\(matches\) > 1/);
  assert.match(close, /PostMessageW\(matches\[0\], 0x0010/);
  assert.doesNotMatch(close, /TerminateProcess|taskkill|WM_QUIT/);
});
