import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = file => readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');

test('native and hybrid consumers share one original application worker without weakening the safe library', () => {
  const library = source('rust/crates/zabor-native/src/lib.rs');
  const native = source('rust/crates/zabor-native/src/main.rs');
  const shell = source('rust/crates/zabor-native/src/shell.rs');
  assert.ok(library.startsWith('#![forbid(unsafe_code)]'));
  assert.match(library, /pub mod shell;/);
  assert.match(library, /pub use shell as application;/);
  assert.match(native, /use zabor_native::\{application as shell, NativeUpdater\};/);
  assert.doesNotMatch(native, /mod shell;|slint::include_modules!/);
  assert.doesNotMatch(library, /slint::include_modules!/);
  assert.equal((shell.match(/async fn worker\(/g) || []).length, 1);
  assert.match(shell, /type CommandQueue = zabor_native::dispatch::CommandQueue<Command>;/);
});

test('generated Slint is optional and uses preserved native UI sources, not another source copy', () => {
  const manifest = source('rust/crates/zabor-native/Cargo.toml');
  assert.match(manifest, /zabor-native-ui = \{ path = "\.\.\/zabor-native-ui", optional = true \}/);
  assert.match(manifest, /native-ui = \["dep:slint", "dep:zabor-native-ui"\]/);
  assert.match(manifest, /default = \["native-media", "neural-dsp", "native-ui"\]/);
  assert.doesNotMatch(source('rust/crates/zabor-native/build.rs'), /slint_build/);
  assert.match(source('rust/crates/zabor-native-ui/build.rs'), /slint_build::compile\("\.\.\/zabor-native\/ui\/root\.slint"\)/);
  assert.match(source('rust/crates/zabor-native-ui/src/lib.rs'), /slint::include_modules!\(\);/);
  assert.match(source('src-tauri/Cargo.toml'), /zabor-native = \{[^\n]*default-features = false, features = \["native-media"\]/);
});

test('strict hybrid targets share native stream regressions while fixture helpers stay outside production', () => {
  const stream = source('src-tauri/src/stream_bridge.rs');
  const desktop = source('src-tauri/src/desktop_bridge.rs');
  const harness = source('src-tauri/src/stream_native_harness.rs');
  const nativeTests = source('src-tauri/src/stream_native_tests.rs');
  const runner = source('tests/hybrid-stream-native.test.mjs');
  assert.match(stream, /#\[cfg\(test\)\]\s*#\[path = "stream_native_tests\.rs"\]\s*mod native_tests;/);
  for (const helper of ['bind_source', 'interest_without_core_hook', 'capture_without_core_hook', 'close_without_core_hook', 'retire_presentation']) {
    assert.match(stream, new RegExp(`#\\[cfg\\(test\\)\\]\\s*pub fn ${helper}\\(`));
  }
  assert.match(desktop, /#\[cfg\(test\)\]\s*struct ApplicationAdmission/);
  assert.match(desktop, /#\[cfg\(test\)\]\s*pub fn persist_original_desktop/);
  assert.match(harness, /pub mod stream_bridge;/);
  assert.doesNotMatch(nativeTests, /pub mod stream_bridge;|super::stream_bridge|super::stream_dispatch/);
  assert.match(nativeTests, /use crate::stream_bridge::StreamBridge/);
  assert.match(runner, /stream_native_harness\.rs/);
  assert.match(runner, /'--test', '-D', 'warnings'/);
  assert.doesNotMatch(source('src-tauri/src/desktop_native.rs'), /fn tauri_factory/);
  assert.match(source('src-tauri/src/desktop_native.rs'), /fn tauri_services/);
});

test('application ownership supervises original bounded dispatch, durable stores and audio cleanup', () => {
  const runtime = source('rust/crates/zabor-native/src/shell/runtime.rs');
  assert.match(runtime, /mpsc::channel\(16\)/);
  assert.match(runtime, /tokio::spawn\(worker\(/);
  assert.match(runtime, /SessionIo::new/);
  assert.match(runtime, /AchievementIo::new/);
  assert.match(runtime, /run_local_checked/);
  assert.match(runtime, /run_remote/);
  assert.match(runtime, /result = &mut worker/);
  assert.match(runtime, /result = &mut audio/);
  assert.match(runtime, /result = &mut remote/);
  assert.match(runtime, /session_io\.finish\(\)\.await/);
  assert.match(runtime, /achievement_io\.finish\(\)\.await/);
  assert.match(runtime, /seal_cleanup\(\)/);
  assert.match(runtime, /wait_for_cleanup\(\)\.await/);
  assert.match(runtime, /impl Drop for Application/);
  assert.doesNotMatch(runtime, /\.abort\(|HubConnection::connect|MediaEngine::new/);
});

test('runtime keeps request tickets and exposes admission separately from awaited shutdown', () => {
  const runtime = source('rust/crates/zabor-native/src/shell/runtime.rs');
  assert.match(runtime, /fn original_ticket\(command: &Command\)/);
  assert.match(runtime, /Command::Achievements\(query\) => Some\(\(query\.ticket\(\), IntentScope::Session\)\)/);
  assert.match(runtime, /Command::MemberAction\(request\) => Some\(\(request\.ticket, request\.scope\(\)\)\)/);
  assert.match(runtime, /original != ticket/);
  assert.match(runtime, /QueuedCommand \{ command, ticket \}/);
  assert.match(runtime, /pub async fn shutdown/);
  assert.match(runtime, /completion\.changed\(\)\.await/);
  assert.match(runtime, /original_lookup_ticket_cannot_be_renewed_after_logout/);
});

test('Read state observation retains one original tracked query without moving chat transport engine or view into the query', () => {
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const read = source('rust/crates/zabor-native/src/shell/chat_read.rs');
  const io = source('rust/crates/zabor-native/src/shell/chat_io.rs');
  assert.match(worker, /let mut pending_read: Option<chat_read::Pending> = None/);
  assert.match(worker, /if let account::ChatAction::Read \{ peer \} = &action/);
  assert.match(worker, /if pending_read\.is_some\(\)/);
  assert.match(worker, /transport\.observed_control\(&view\.peer, observed\)/);
  assert.match(worker, /resumed_read\.as_mut\(\)\.and_then\(\|read\| read\.reply\.take\(\)\)/);
  assert.match(io, /control_query: Mutex<Option<Arc<ChatJob>>>/);
  assert.match(io, /if !handle\.is_finished\(\)/);
  assert.match(io, /return Err\(super::account::Error::Busy\)/);
  const query = io.slice(io.indexOf('pub(super) fn inspect_control('), io.indexOf('pub(super) fn observe_transport('));
  assert.match(query, /self\.dispatch_tracked\(move \|\|/);
  assert.match(query, /query\.inspect\(\)/);
  assert.match(query, /\*slot = Some\(join\.job\.clone\(\)\)/);
  assert.match(query, /join\.wait\(\)\s*\.await/);
  assert.doesNotMatch(query, /resources|engine|transport\.take|\.abort\(|spawn_blocking|mpsc::channel|timeout\(/);
  assert.match(read, /ticket: IntentTicket/);
  assert.match(read, /reply: Option<Reply>/);
  assert.match(read, /MAX_QUERIES: u8 = 4/);
  assert.match(worker, /queries >= chat_read::MAX_QUERIES/);
  assert.match(worker, /work\.commit\(\|\| chat_io\.inspect_control\(query, stop\.clone\(\)\)\)/);
  assert.match(query, /if stop\.is_cancelled\(\)/);
  assert.match(read, /self\.stop\.cancelled\(\)/);
  assert.doesNotMatch(read, /ChatEngine|ChatTransport|ChatView|MAX_TIMEOUT|mpsc::channel|tokio::spawn|serde|Serialize/);
});

test('Read connection receipts carry original native state and exact weak binding revision rather than optimistic connected state', () => {
  const transport = source('rust/crates/zabor-native/src/chat_transport.rs');
  const query = transport.slice(transport.indexOf('impl ControlQuery {'), transport.indexOf('impl ChannelBinding {'));
  assert.match(query, /let state = self\.channel\.state\(\)/);
  assert.match(query, /open: state == DataChannelState::Open/);
  assert.match(query, /if !current\(\)/);
  assert.match(query, /current\(\)\.then/);
  assert.match(transport, /active: Weak<AtomicBool>/);
  assert.match(transport, /state_revision: Weak<AtomicU64>/);
  assert.match(transport, /observed\.active\.ptr_eq/);
  assert.match(transport, /binding\.lifetime\.is_same\(&observed\.lifetime\)/);
  assert.match(transport, /binding\.state_revision\.load\(Ordering::Acquire\) == observed\.revision/);
  assert.match(transport, /current\.checked_add\(1\)/);
  assert.doesNotMatch(query, /open: true|cached|last_open|state\.store|ChatEngine|FileJobs|Serialize/);
  assert.doesNotMatch(source('src/renderer/src/hybrid/chat-client.ts'), /ControlQuery|ControlObservation|stateRevision/);
});

test('native timezone FFI is confined to the platform crate and retained daylight-saving regression', () => {
  const presence = source('rust/crates/zabor-native/src/shell/presence_clock.rs');
  const clock = source('rust/crates/zabor-desktop-platform/src/clock.rs');
  assert.doesNotMatch(presence, /unsafe|allow\(unsafe_code\)/);
  assert.match(presence, /zabor_desktop_platform::clock/);
  assert.match(presence, /native_timezone_api_resolves_each_midnight_across_twenty_three_and_twenty_five_hour_days/);
  assert.match(clock, /pub fn resolve_in\(epoch_ms: i64, zone: Option<&TimeZone>\)/);
  assert.match(clock, /SystemTimeToTzSpecificLocalTimeEx/);
  assert.match(clock, /TzSpecificLocalTimeToSystemTimeEx/);
});

test('account API waits for correlated original-worker results and fail-closed cancellation', () => {
  const account = source('rust/crates/zabor-native/src/shell/account.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const runtime = source('rust/crates/zabor-native/src/shell/runtime.rs');
  assert.match(account, /pub async fn account\(/);
  assert.match(account, /oneshot::channel\(\)/);
  assert.match(account, /let lane = &self\.account_lane/);
  assert.match(account, /Operation::Stream\(_\) \| Operation::StreamSources\(_\) \| Operation::StreamDemand\(_\)\) \{ &self\.stream_lane \} else \{ lane \}/);
  assert.match(account, /lane\.try_acquire\(\)/);
  assert.match(runtime, /stream_lane: Semaphore::new\(1\)/);
  assert.match(account, /self\.submit_with_ticket\(/);
  assert.match(account, /let scope = operation\.scope\(\)/);
  assert.match(account, /self\.intents\(\)\.run\(ticket, scope/);
  assert.match(account, /if matches!\(self, Self::Voice\(_\) \| Self::VoiceEvidence\(_\)\)\s*\{\s*IntentScope::Voice\s*\} else \{\s*IntentScope::Session/);
  assert.match(account, /impl Drop for Pending/);
  assert.match(account, /request_if_current\(self\.ticket, CriticalAction::Logout\)/);
  assert.match(runtime, /Command::Account\(request\) => Some\(\(request\.ticket, request\.scope\(\)\)\)/);
  assert.match(worker, /request\.into_command\(\)/);
  assert.match(worker, /account::Outcome::SignedIn\(data\)/);
  assert.match(worker, /account::Outcome::Connected/);
  assert.doesNotMatch(account, /HubConnection::connect|AuthClient::new|serde_json::to|Serialize|UiEvent::Connected/);
});

test('voice requests preserve original worker completion and cancel only the matching original voice', () => {
  const account = source('rust/crates/zabor-native/src/shell/account.rs');
  const voice = source('rust/crates/zabor-native/src/shell/account/voice.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const intents = source('rust/crates/zabor-native/src/critical_intents.rs');
  assert.match(account, /request_voice_leave\(self\.ticket\)/);
  assert.match(intents, /ticket\.voice != state\.voice/);
  assert.match(voice, /Self::Join \{ id \} => Command::Join\(id\)/);
  assert.match(voice, /Self::Call \{ id \} => Command::Call\(id\)/);
  assert.match(worker, /account::VoiceResult::from_event\(event\)/);
  assert.match(worker, /if correlated_voice \{ None \} else \{ break \}/);
  assert.match(worker, /voice_work\.commit\(\|\|/);
  assert.doesNotMatch(voice, /VoiceSession::new|SharedAudio::|HubConnection::connect|MediaEngine::new/);
});

test('tracked leave and voice IPC preserve completion owner scope and lane-bypass without another media engine', () => {
  const account = source('rust/crates/zabor-native/src/shell/account.rs');
  const worker = source('rust/crates/zabor-native/src/shell/leave_work.rs');
  const bridge = source('src-tauri/src/account_bridge.rs');
  const client = source('src/renderer/src/hybrid/account-client.ts');
  const signalr = source('src/renderer/src/hybrid/signalr.ts');
  const presentation = source('src-tauri/src/voice_presentation.rs');
  assert.match(account, /pub async fn leave_voice_with_ticket/);
  assert.match(account, /request_voice_leave_with_reply\(ticket\)/);
  assert.match(account, /result\.ticket == ticket/);
  assert.match(worker, /complete_voice_leave\(/);
  assert.ok(worker.indexOf('complete_voice_leave(') > worker.indexOf('send_leave_hints('));
  const action = bridge.slice(bridge.indexOf('pub async fn action(&self, request: Value)'));
  const leave = action.indexOf('return self.leave_voice_action(generation).await');
  const lane = action.indexOf('let _lane = self.lane.try_acquire()');
  assert.ok(leave >= 0 && lane > leave);
  assert.match(bridge, /let scope = operation\.scope\(\)/);
  assert.match(bridge, /owner_guards/);
  assert.match(client, /private voiceSequence = 0/);
  assert.match(client, /private voiceRevision = 0/);
  assert.match(signalr, /revision === voiceUiRevision/);
  assert.match(signalr, /leaveChannel: leaveVoice/);
  assert.match(signalr, /endCall: leaveVoice/);
  assert.doesNotMatch(presentation, /VoiceSession::new|SharedAudio::|HubConnection::connect|RTCPeerConnection|PCM/);
});

test('voice smoke keeps per-case wire evidence and exercises local controls against late speaking snapshots', () => {
  const harness = source('scripts/hybrid/account-smoke.cjs');
  const voice = harness.slice(harness.indexOf('async function voiceCase('), harness.indexOf('async function windowCase('));
  assert.match(voice, /const firstMethod = fixture\.methods\.length/);
  assert.match(voice, /fixture\.methods\.slice\(firstMethod\)/);
  assert.doesNotMatch(voice, /fixture\.methods\.includes/);
  assert.match(voice, /assert\.ok\(!methods\(\)\.includes\('StartCall'\)\)/);
  assert.match(voice, /userControlSteps\.push\(evidence\)/);
  assert.match(voice, /fixture\.emit\('UserSpeaking'/);
  assert.match(voice, /uiStableAfterSpeakingSnapshot = true/);
});

test('original invitation smoke checks rejection retry and cancellation before explicit native channel switch', () => {
  const harness = source('scripts/hybrid/account-smoke.cjs');
  assert.ok(harness.includes("'voice-invite'"));
  assert.ok(harness.includes("fixture.rejectNext('AcceptChannelInvite')"));
  assert.ok(harness.includes('await client.button(strings.modals.switchChannel.stay)'));
  assert.ok(harness.includes('await client.button(strings.modals.switchChannel.switch)'));
  assert.ok(harness.includes("assert.equal(fixture.methods.slice(beforeSwitchInvite).includes('JoinChannel'), false)"));
  assert.ok(harness.includes("assert.equal((await until(voice, 'voice retained after switch cancellation')).channelId, 'invited-channel')"));
});

test('the two-client voice fixture has separate explicit loopback admission and does not claim RTP or record media', () => {
  const harness = source('scripts/hybrid/account-smoke.cjs');
  const pair = harness.slice(harness.indexOf('async function voicePairCase('), harness.indexOf('async function voiceCase('));
  assert.match(harness, /process\.argv\[2\] === '--voice-pair'/);
  assert.match(harness, /pairAdmission \? \['voice-pair'\]/);
  assert.match(harness, /if \(!joined\.has\(socketUser\.id\) \|\| !joined\.has\(args\[0\]\) \|\| target\?\.readyState !== 1\) continue;/);
  assert.match(pair, /ZABOR_HYBRID_TEST_SERVER_URL: fixture\.endpoint/);
  assert.match(pair, /delete env\.ZABOR_CLIENT_SECRET/);
  assert.match(pair, /delete env\.ZABOR_CLIENT_CHANNEL/);
  assert.match(pair, /key: 'outputVolume', value: 0/);
  assert.match(pair, /bidirectionalAudioAccepted: false/);
  assert.match(pair, /rtpAudioAccepted: false/);
  assert.doesNotMatch(pair, /readFileSync|dotenv|writeFileSync|MediaRecorder/);
});

test('native file sending always waits for exact original consumption without another binary queue or a legacy downgrade', () => {
  const files = source('rust/crates/zabor-native/src/files.rs');
  const flow = source('rust/crates/zabor-native/src/files/flow.rs');
  const transport = source('rust/crates/zabor-native/src/chat_transport.rs').split('#[cfg(test)]\nmod tests')[0];
  const jobs = source('rust/crates/zabor-native/src/file_jobs.rs');
  const callback = transport.slice(transport.indexOf('channel.on_message(Some('), transport.indexOf('channel.on_state_change(Some('));
  const sending = files.slice(files.indexOf('pub(crate) async fn send_file_controlled('), files.indexOf('pub fn save_verified('));
  assert.match(sending, /credits: Arc<flow::Credits>/);
  assert.match(sending, /credits\.begin\(&header, file\.size\)/);
  assert.match(sending, /vec!\[0_u8; 192 \* 1024\]/);
  assert.match(sending, /flow::MAX_INFLIGHT/);
  assert.match(sending, /permit\.expect_pipelined\(header, bytes\.len\(\)\)/);
  assert.match(sending, /permit\.wait\(receipt, stop\)\.await/);
  assert.match(sending, /pending\.push\(receipt\)/);
  assert.doesNotMatch(sending, /controlled: bool|Option<.*Credits>|encode_frame\(|sleep\(/);
  assert.match(jobs, /files::send_file_controlled\(/);
  assert.doesNotMatch(jobs, /pending_credit|with_credit|files::send_file\(/);
  assert.match(flow, /const MAX_TRANSFERS: usize = 8/);
  assert.match(flow, /transfer\.credit_id != self\.credit_id/);
  assert.match(flow, /header\.offset == Some\(offset\) && expected\.offset <= transfer\.size/);
  assert.match(flow, /offset == transfer\.size/);
  assert.match(flow, /expected == &receipt/);
  assert.doesNotMatch(flow, /VecDeque|mpsc::channel|tokio::spawn|spawn_blocking|sleep\(/);
  assert.ok(callback.indexOf('credits.receive(buffer.data)') < callback.indexOf('buffer.data.to_vec()'));
  assert.ok(callback.indexOf('credits.accepts(buffer.data)') < callback.indexOf('buffer.data.to_vec()'));
  assert.doesNotMatch(callback, /\.await|timeout\(|sleep\(|spawn\(/);
});

test('file credits are released only after exact worker application and incompatible requests are explicitly refused', () => {
  const engine = source('rust/crates/zabor-native/src/chat.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  for (const [pending, apply] of [['pending_begins', 'receive_begun_file'], ['pending_appends', 'receive_appended_file'], ['pending_flushes', 'receive_flushed_file']]) {
    const start = worker.indexOf('let Some(completed) = completed else { continue; };', worker.indexOf(`if !${pending}.is_empty()`));
    const completion = worker.slice(start, worker.indexOf('continue;', worker.indexOf('controls.processed(&control)', start)));
    assert.ok(completion.indexOf('consumption.send()') > completion.indexOf(`engine.${apply}`));
    assert.match(completion, /completed\.original\.alive\(\) && completed\.binding\.current\(\)/);
  }
  assert.match(engine, /file-request","messageId":id,"receiveCredit":1/);
  assert.match(engine, /packet\.get\("receiveCredit"\) != Some\(&json!\(1\)\)/);
  assert.match(engine, /reason":"file-protocol-incompatible"/);
  assert.match(worker, /ChatTransportEvent::FilesIncompatible\(peer\)/);
  assert.match(worker, /chat\.reject_file_protocol\(&peer, now_ms\(\)\)/);
});

test('stream completion uses the original worker and exact owner voice binding instead of queue or UI hints', () => {
  const account = source('rust/crates/zabor-native/src/shell/account.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const stream = source('rust/crates/zabor-native/src/shell/account/stream.rs').split('#[cfg(test)]\npub struct Fixture')[0];
  const runtime = source('rust/crates/zabor-native/src/shell/runtime.rs');
  const bridge = source('src-tauri/src/stream_bridge.rs');
  const dispatch = source('src-tauri/src/stream_dispatch.rs');
  assert.match(account, /Operation::Stream\(action\) => Command::AccountStream\(action\)/);
  assert.match(account, /action\.binding\.ticket != ticket/);
  assert.match(runtime, /Command::AccountStream\(action\) => Some\(\(action\.binding\.ticket, IntentScope::Voice\)\)/);
  assert.match(worker, /if let Command::AccountStream\(action\) = command/);
  const logout = worker.slice(worker.indexOf('if matches!(command, Command::Logout)'), worker.indexOf('if matches!(command, Command::ResumeCall)'));
  assert.match(logout, /let retired_hub_events = disposed\.4/);
  assert.ok(logout.indexOf('drop(retired_hub_events)') > logout.indexOf('close_logout_connection(connection, &stop, stop_stream, end_call).await'));
  const admission = stream.slice(stream.indexOf('fn admit('), stream.indexOf('pub(crate) fn sources('));
  assert.match(admission, /self\.owner != Some\(binding\.owner\.as_str\(\)\)/);
  assert.match(admission, /self\.voice_ticket != Some\(binding\.ticket\)/);
  assert.match(admission, /!binding\.matches\(self\.voice\.as_ref\(\)\.unwrap\(\)\)/);
  assert.match(stream, /let admitted = self\.admit\(&action\.binding, action\.valid\(\)\)/);
  assert.match(stream, /session\.channel\.as_ref\(\) == Some\(id\) && session\.call_peer\.is_none\(\)/);
  assert.match(stream, /session\.call_peer\.as_ref\(\) == Some\(id\) && session\.channel\.is_none\(\)/);
  assert.ok(stream.replace(/\s+/g, '').includes('work.run(session.stream_operation(self.hub.unwrap(),action.operation))'));
  const operation = stream.slice(stream.indexOf('pub(crate) async fn run('));
  assert.ok(operation.indexOf('*self.pending_stop_stream = true') < operation.indexOf('session.stream_operation'));
  assert.match(stream, /result\.completion == StreamCompletion::Stopped.*?\*self\.pending_stop_stream = false/s);
  assert.match(stream, /reply\.finish\(result\.map\(Outcome::Stream\)\)/);
  assert.doesNotMatch(stream, /VoiceResult::from_event|MediaEngine::new|HubConnection::connect|mpsc::channel|tokio::spawn|\.stop_share\(/);
  assert.match(bridge, /account_with_ticket\(Operation::Stream\(StreamAction/);
  assert.match(bridge, /ticket: self\.ticket/);
  assert.match(bridge, /result\.binding != binding/);
  const capture = dispatch.slice(dispatch.indexOf('pub async fn capture('), dispatch.indexOf('pub async fn interest('));
  assert.doesNotMatch(capture, /VoiceSession|HubConnection|\.submit\(/);
  assert.match(capture, /bridge\.stream_operation\(action\.context\(\), operation\)\.await\?/);
  assert.match(capture, /!result\.sharing && result\.cleanup_complete/);
});

test('session stream registry routes exact native sources and retains retirement without another worker or frame queue', () => {
  const registry = source('src-tauri/src/stream_registry.rs').split('#[cfg(test)]')[0];
  const bridge = source('src-tauri/src/stream_bridge.rs');
  const account = source('src-tauri/src/account_bridge.rs');
  const stream = source('rust/crates/zabor-native/src/shell/account/stream.rs').split('#[cfg(test)]\npub struct Fixture')[0];
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const video = source('rust/crates/zabor-native/src/video.rs').split('#[cfg(test)]')[0];
  assert.match(account, /streams: Arc<crate::stream_registry::StreamRegistry>/);
  const binding = account.slice(account.indexOf('    fn binding('), account.indexOf('struct Cleanup'));
  assert.match(binding, /\.stream_voice_context\(&self\.application, owner, ticket\)/);
  assert.doesNotMatch(binding, /voice_snapshot/);
  const voiceContext = account.slice(account.indexOf('    fn stream_voice_context('), account.indexOf('    fn voice_heartbeat('));
  assert.match(voiceContext, /IntentScope::Voice\)\.map\(\|\(ticket, _\)\| \*ticket\) != Some\(ticket\)/);
  assert.doesNotMatch(voiceContext, /voice\.users|\.clone\(\)|VoiceSnapshot/);
  assert.match(account, /let streams = Arc::new\(crate::stream_registry::StreamRegistry::new\(\)\)/);
  assert.match(account, /let video = Arc::downgrade\(&streams\)/);
  assert.match(account, /streams\.publish\(frame\)/);
  assert.doesNotMatch(account, /move \|_\| video\.fail\(\)/);
  assert.match(registry, /OnceLock<Weak<dyn StreamOwner>>/);
  assert.match(registry, /active: Option<Arc<StreamBridge>>/);
  assert.match(registry, /state\.generation\.checked_add\(1\)/);
  assert.match(registry, /bridge\.clear_native_demand\(\)\.await/);
  assert.match(registry, /lease\.wait_for_retirement\(\)\.await/);
  assert.match(registry, /lease\.wait_for_subscription_cleanup\(\)\.await/);
  assert.match(registry, /completion\.borrow_and_update\(\)/);
  assert.doesNotMatch(registry, /mpsc::|VecDeque|FrameUpdate>|VideoReceiver|MediaEngine::new|Application::start|HubConnection::connect/);
  assert.match(bridge, /Operation::StreamSources\(binding\)/);
  assert.match(bridge, /Operation::StreamDemand\(action\)/);
  assert.match(bridge, /update\.lease\.belongs_to\(native\)/);
  assert.match(video, /Weak::ptr_eq\(&self\.source, &source\.identity\)/);
  assert.match(stream, /source\.lease\.is_same\(&receiver\.source_lease\(\)\)/);
  assert.match(stream, /wait_for_subscription_cleanup\(\)/);
  assert.match(stream, /retired_receivers_joined: true/);
  assert.match(worker, /video_demand\.is_none\(\) && video_jobs\.values\(\)/);
  assert.doesNotMatch(source('src-tauri/src/stream_dispatch.rs'), /VoiceSession|HubConnection|VideoReceiver|BTreeMap/);
  const main = source('src-tauri/src/main.rs');
  assert.match(main, /async fn stream_state\([^\n]*generation: Option<u32>[^\n]*context: Option<serde_json::Value>/);
  assert.match(main, /bridge\.stream_view_state\(&context\)\.await\.map\(Some\)/);
  assert.match(main, /async fn stream_close_view\(/);
  assert.match(main, /bridge\.stream_close\(&context\)\.await[\s\S]*?"cleanupComplete": true/);
});

test('typed local source registration uses original capture identity and demand-controlled receivers before terminal capture completion', () => {
  const stream = source('rust/crates/zabor-native/src/shell/account/stream.rs');
  const presentation = stream.slice(stream.indexOf('impl Presentation'), stream.indexOf('impl Work'));
  assert.match(presentation, /session\.local_stream_presentation\(\)/);
  assert.match(presentation, /receiver\.lifetime\(\)\.is_same\(lifetime\)/);
  assert.match(presentation, /receiver\.source_lease\(\)\.source_epoch\(\)\.is_none\(\)/);
  assert.match(presentation, /VideoReceiver::with_audio_runtime/);
  assert.match(presentation, /peer: owner\.clone\(\), ticket, generation, lease: delivery\.lease/);
  assert.match(presentation, /work\.install_video\(self\.videos, Some\(binding\.ticket\), &lifetime/);
  assert.match(presentation, /receiver\.wait_for_subscription_cleanup\(\)/);
  assert.doesNotMatch(presentation, /receiver\.wait_for_cleanup\(\)/);
  assert.match(presentation, /Retirement \{ binding: binding\.clone\(\), source: receiver\.source_lease\(\)/);
  assert.match(presentation, /retired\.binding != \*binding/);
  assert.match(presentation, /retired\.source\.wait_for_subscription_cleanup\(\)/);
  assert.doesNotMatch(presentation, /receiver\.start\(|VideoReceiver::new|MediaEngine::new|new_black|synthetic|tokio::spawn/);
  assert.match(stream, /pub\(crate\) async fn sources\(/);
  assert.match(stream, /presentation\.synchronize\(work, &binding, self\.voice\.as_ref\(\)\.unwrap\(\)\)\.await/);
  const run = stream.slice(stream.indexOf('pub(crate) async fn run('), stream.indexOf('#[cfg(test)]\npub struct Fixture'));
  assert.match(run, /expected != StreamCompletion::Focused/);
  assert.ok(run.indexOf('presentation.synchronize') < run.indexOf('reply.finish(result.map(Outcome::Stream))'));
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  for (const command of ['AccountStreamSources', 'AccountStreamDemand', 'AccountStream']) {
    const start = worker.indexOf(`if let Command::${command}(`);
    const block = worker.slice(start, worker.indexOf('continue;', start));
    assert.match(block, /Presentation \{ videos: &mut video_jobs, generation: &video_generation, sink: &video_sink, runtime: audio_runtime\.as_ref\(\)/);
    assert.match(block, /retirement: &mut local_video_retirement/);
  }
  assert.match(source('src-tauri/src/private_startup.rs'), /Self::App \| Self::Minimized => Err\(Error::RuntimeAdaptersPending\)/);
});

test('picker and capture retirement wait for their exact native joins and retain IPC work without polling or reusing window IDs', () => {
  const picker = source('src-tauri/src/stream_picker.rs').split('#[cfg(test)]')[0];
  const nativePicker = source('rust/crates/zabor-native/src/picker.rs').split('#[cfg(test)]')[0];
  const runtime = source('rust/crates/zabor-native/src/audio_runtime.rs');
  const registry = source('src-tauri/src/stream_registry.rs').split('#[cfg(test)]')[0];
  const main = source('src-tauri/src/main.rs');
  assert.match(picker, /query\.wait_for_cleanup\(\)\.await/);
  assert.match(picker, /picker\.list_owned\(/);
  assert.match(picker, /completed\.send_replace\(Some\(result\)\)/);
  assert.doesNotMatch(picker, /while query\.is_running|tokio::time::sleep|\.bind_source\(/);
  assert.match(nativePicker, /spawn_blocking_result_retained\(owned/);
  assert.match(nativePicker, /pub async fn wait_for_cleanup\(/);
  const retained = runtime.slice(runtime.indexOf('pub(crate) fn spawn_blocking_result_retained('), runtime.indexOf('pub(crate) fn spawn('));
  assert.match(retained, /let result = task\.await/);
  assert.match(retained, /job\.complete\(result\);\s+owned\.complete\(retirement\)/);
  assert.equal((retained.match(/spawn_blocking\(/g) ?? []).length, 1);
  assert.match(registry, /owner\.capture_window\(\)\.ok_or\(Error::Unavailable\)/);
  assert.match(registry, /bridge\.stop_native_capture\(\)\.await/);
  assert.match(registry, /capture\.wait_for_retirement\(\)\.await/);
  assert.match(registry, /capture\.wait\(\)\.await/);
  assert.doesNotMatch(registry, /state\.cleanup = None/);
  for (const name of ['stream_picker_list', 'stream_picker_frame', 'stream_picker_pause', 'stream_capture']) {
    const start = main.indexOf(`fn ${name}(`);
    assert.ok(start >= 0);
    assert.match(main.slice(start, main.indexOf('\n}', start)), /authorize\(&window\)\?/);
  }
  const signalr = source('src/renderer/src/hybrid/signalr.ts');
  assert.match(signalr, /startStream: quality => confirmNativeCapture\(quality\)/);
  assert.match(signalr, /stopStream: \(\) => stopNativeCapture\(\)/);
});

test('account replies expose a typed allowlisted presentation rather than native bootstrap secrets', () => {
  const account = source('rust/crates/zabor-native/src/shell/account.rs');
  const presentation = source('rust/crates/zabor-native/src/shell/account/presentation.rs');
  assert.match(account, /SignedIn\(Box<Presentation>\)/);
  const schema = presentation.slice(0, presentation.indexOf('#[cfg(test)]'));
  assert.match(schema, /derive\(Clone, Serialize\)/);
  assert.match(schema, /impl From<&Bootstrap> for Presentation/);
  assert.doesNotMatch(schema, /ice_config|audio_settings|Credentials|Registration|password|#\s*\[\s*serde\s*\([^\]]*\bflatten\b/);
});

test('native incoming flush isolation preserves broker admission and exact nonserialized ownership without claiming worker dispatch', () => {
  const files = source('rust/crates/zabor-native/src/files.rs');
  const flush = files.slice(files.indexOf('pub(crate) struct IncomingFlush'), files.indexOf('pub struct FileBroker'));
  assert.match(flush, /original: Arc<AtomicBool>/);
  assert.match(flush, /writer: Option<BufWriter<File>>/);
  assert.match(flush, /writer\.flush\(\)/);
  assert.match(flush, /writer\.get_ref\(\)\.sync_all\(\)/);
  assert.match(flush, /impl Drop for IncomingFlush/);
  assert.match(flush, /impl Drop for FlushedIncoming/);
  assert.doesNotMatch(flush, /Serialize|Deserialize|ChatEngine|ChatTransport|FileJobs|tokio::spawn|mpsc::channel|rename\(/);
  assert.match(files, /retained: Vec<Weak<AtomicBool>>/);
  assert.match(files, /self\.incoming\.len\(\)\.saturating_add\(retired\) >= 8/);
  assert.ok(files.replace(/\s+/g, '').includes('!self.incoming.values().any(|incoming|Arc::ptr_eq(&incoming.original,original))'));
  assert.match(flush, /pub\(crate\) struct IncomingReservation\s*\{\s*_original: Arc<AtomicBool>/);
  const prepare = files.slice(files.indexOf('pub(crate) fn prepare_complete('), files.indexOf('pub(crate) fn finish_complete('));
  assert.match(prepare, /self\.incoming\.get_mut\(transfer\)/);
  assert.match(prepare, /incoming\.writer\.take\(\)/);
  assert.match(prepare, /Arc::downgrade\(&incoming\.original\)/);
  assert.match(prepare, /Weak::ptr_eq\(retained, &original\)/);
  assert.doesNotMatch(prepare, /\.remove\(|\.spawn|\.await|rename\(/);
  assert.match(files, /Arc::ptr_eq\(&item\.original, &flushed\.original\)/);
  assert.match(files, /original\.store\(false, Ordering::Release\)/);
  assert.match(files, /detached_original_flush_keeps_slot_bounds_and_sibling_writer_until_exact_publication/);
  assert.match(files, /flushed_original_receipt_rejects_foreign_or_recreated_transfer_and_drop_never_publishes/);
  assert.doesNotMatch(source('src-tauri/src/account_bridge.rs'), /IncomingFlush|FlushedIncoming|IncomingReservation/);
});

test('incoming completion dispatch retains exact native ownership and joins before releasing cancellation processing', () => {
  const pending = source('rust/crates/zabor-native/src/shell/chat_flush.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const io = source('rust/crates/zabor-native/src/shell/chat_io.rs');
  const engine = source('rust/crates/zabor-native/src/chat.rs');
  assert.match(pending, /MAX_PENDING: usize = 8/);
  assert.match(pending, /original = flush\.original\(\)\.clone\(\)/);
  assert.match(pending, /let result = query\.await/);
  assert.doesNotMatch(pending, /ChatEngine|ChatTransport|ChatView|OwnedFiles|Serialize|MAX_TIMEOUT|tokio::spawn|mpsc::channel/);
  const flush = io.slice(io.indexOf('pub(super) fn flush_incoming('), io.indexOf('pub(super) fn inspect_control('));
  assert.match(flush, /let reservation = flush\.reservation\(\)/);
  assert.match(flush, /self\.dispatch_tracked_with_file\(\s*move \|\|/);
  assert.match(flush, /Some\(reservation\)/);
  assert.match(flush, /flush\.finish\(\|\| !stop\.is_cancelled\(\) && binding\.current\(\)\)/);
  assert.ok(flush.indexOf('join.wait().await?') > flush.indexOf('receiver.await'));
  assert.doesNotMatch(flush, /resources|ChatView|\.abort\(|spawn_blocking|timeout\(|engine\.take|transport\.take/);
  assert.match(worker, /pending_flushes\.len\(\)\.saturating_add\(pending_appends\.len\(\)\)\.saturating_add\(pending_begins\.len\(\)\) >= chat_flush::MAX_PENDING/);
  assert.match(worker, /session_work\.commit\(\|\| \{\s*let flush = chat\.prepare_file_flush/);
  assert.match(worker, /engine\.receive_flushed_file\(flushed, now_ms\(\), \|\| !stop\.is_cancelled\(\) && completed\.binding\.current\(\)\)/);
  assert.match(worker, /completed\.control \{ chat_io\.controls\.processed\(&control\)/);
  assert.match(engine, /download\.flushing\s*\|\| download\.writing\s*\|\| download\.transfer/);
  assert.match(engine, /!flushed\.original\.active_in\(self\)/);
  assert.match(engine, /let publication_current/);
  assert.match(engine, /&completed,\s*&download\.registered/);
  assert.match(io, /file: Mutex<Option<crate::files::IncomingReservation>>/);
  const wait = io.slice(io.indexOf('impl ChatJoin'), io.indexOf('struct JobFailure')).replace(/\s+/g, '');
  assert.ok(wait.indexOf('self.job.file') > wait.indexOf('handle.await'));
  const tracked = io.slice(io.indexOf('fn dispatch_tracked_with_file<'), io.indexOf('pub(super) fn reconcile(')).replace(/\s+/g, '');
  assert.ok(tracked.indexOf('job.file') > tracked.indexOf('handle.now_or_never()'));
  const drain = io.slice(io.indexOf('pub(super) async fn finish('), io.indexOf('pub(super) async fn reconcile(')).replace(/\s+/g, '');
  assert.ok(drain.indexOf('job.file') > drain.indexOf('handle.await'));
  assert.doesNotMatch(source('src-tauri/src/account_bridge.rs'), /FileFlush|FileFlushed|IncomingFlush|FlushedIncoming|IncomingReservation/);
});

test('native append keeps one original bounded event inbox and joins the exact writer before restoring offsets or servicing the next binary', () => {
  const inbox = source('rust/crates/zabor-native/src/chat_transport/inbox.rs');
  const transport = source('rust/crates/zabor-native/src/chat_transport.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const engine = source('rust/crates/zabor-native/src/chat.rs');
  const files = source('rust/crates/zabor-native/src/files.rs');
  const pending = source('rust/crates/zabor-native/src/shell/chat_append.rs');
  const io = source('rust/crates/zabor-native/src/shell/chat_io.rs');
  assert.match(inbox, /entries: Mutex<VecDeque<TransportMessage>>/);
  assert.match(inbox, /entries\.len\(\) >= 64/);
  assert.match(inbox, /TrySendError::Full\(event\)/);
  assert.match(inbox, /notified\.as_mut\(\)\.enable\(\)/);
  assert.match(inbox, /entries\.iter\(\)\.position/);
  assert.match(inbox, /ChatTransportEvent::Binary\(peer, _\) if blocked\.contains\(peer\)/);
  assert.doesNotMatch(inbox, /mpsc::channel|spawn|timeout\(|Serialize|Deserialize|VecDeque<Vec<u8>>/);
  assert.match(transport, /events: Arc<inbox::EventInbox>/);
  assert.match(transport, /sender: Arc<inbox::EventInbox>/);
  assert.match(transport, /self\.events\.next\(blocked\)/);
  assert.match(worker, /next_event_with_files\(&blocked_append_peers\)/);
  assert.match(worker, /pending_flushes\.len\(\)\.saturating_add\(pending_appends\.len\(\)\)\.saturating_add\(pending_begins\.len\(\)\) >= chat_flush::MAX_PENDING/);
  assert.match(worker, /blocked_append_peers\.insert\(peer\.clone\(\)\)/);
  assert.match(worker, /engine\.receive_appended_file\(appended, now_ms\(\), \|\| !stop\.is_cancelled\(\) && completed\.binding\.current\(\)\)/);
  const apply = worker.slice(worker.indexOf('let Some(completed) = completed else { continue; };', worker.indexOf('if !pending_appends.is_empty()')));
  assert.ok(apply.indexOf('blocked_append_peers.remove(&peer)') > apply.indexOf('engine.receive_appended_file'));
  assert.match(engine, /frame\.drain\(\.\.prefix\)/);
  assert.match(engine, /!appended\.original\.active_in\(self\)/);
  const applyAppend = engine.slice(engine.indexOf('pub(crate) fn receive_appended_file('), engine.indexOf('pub(crate) fn prepare_file_flush('));
  assert.match(applyAppend, /download\.metadata\["progress"\] = json!\(progress\)/);
  assert.doesNotMatch(applyAppend, /progress \* 100/);
  assert.ok(files.replace(/\s+/g, '').includes('header.offset!=Some(incoming.written)'));
  assert.match(files, /Arc::ptr_eq\(&incoming\.original, &appended\.original\)/);
  assert.match(pending, /original = append\.original\(\)\.clone\(\)/);
  assert.doesNotMatch(pending, /ChatEngine|ChatTransport|OwnedFiles|ChatView|Serialize|mpsc::channel|tokio::spawn|MAX_TIMEOUT/);
  const append = io.slice(io.indexOf('pub(super) fn append_incoming('), io.indexOf('pub(super) fn inspect_control('));
  assert.match(append, /self\.dispatch_tracked_with_file\(\s*move \|\|/);
  assert.match(append, /Some\(reservation\)/);
  assert.ok(append.indexOf('join.wait().await?') > append.indexOf('receiver.await'));
  assert.doesNotMatch(source('src-tauri/src/account_bridge.rs'), /FileAppend|FileAppended|IncomingAppend|AppendedIncoming/);
});

test('incoming begin reserves before exact native open and joins before original zero-offset application without moving worker engines', () => {
  const files = source('rust/crates/zabor-native/src/files.rs');
  const engine = source('rust/crates/zabor-native/src/chat.rs');
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const io = source('rust/crates/zabor-native/src/shell/chat_io.rs');
  const pending = source('rust/crates/zabor-native/src/shell/chat_begin.rs');
  const begin = files.slice(files.indexOf('pub(crate) struct IncomingBegin'), files.indexOf('impl IncomingAppend'));
  assert.match(begin, /open_partial\(&self\.temporary\)/);
  assert.match(begin, /self\.incoming\.temporary = Some\(self\.temporary\)/);
  assert.match(begin, /BufWriter::with_capacity\(4 \* 1024 \* 1024, file\)/);
  assert.doesNotMatch(begin, /Serialize|Deserialize|ChatEngine|ChatTransport|FileJobs|mpsc::channel|rename\(/);
  const prepare = files.slice(files.indexOf('pub(crate) fn prepare_begin('), files.indexOf('pub(crate) fn finish_begin('));
  assert.match(prepare, /writer: None/);
  assert.match(prepare, /self\.retained\.push\(Arc::downgrade\(&original\)\)/);
  assert.doesNotMatch(prepare, /open_partial|\.await|spawn/);
  assert.match(files, /Arc::ptr_eq\(&incoming\.original, &begun\.original\)/);
  assert.match(engine, /!begun\.original\.active_in\(self\)/);
  assert.match(engine, /download\.metadata\["progress"\] = json!\(0\)/);
  assert.match(pending, /original = begin\.original\(\)\.clone\(\)/);
  assert.doesNotMatch(pending, /ChatEngine|ChatTransport|ChatView|OwnedFiles|Serialize|mpsc::channel|tokio::spawn|MAX_TIMEOUT/);
  const dispatch = io.slice(io.indexOf('pub(super) fn begin_incoming('), io.indexOf('pub(super) fn flush_incoming('));
  assert.match(dispatch, /self\.dispatch_tracked_with_file\(\s*move \|\|/);
  assert.match(dispatch, /Some\(reservation\)/);
  assert.match(dispatch, /begin\.finish\(\|\| !stop\.is_cancelled\(\) && binding\.current\(\)\)/);
  assert.ok(dispatch.indexOf('join.wait().await?') > dispatch.indexOf('receiver.await'));
  assert.doesNotMatch(dispatch, /resources|ChatView|\.abort\(|timeout\(|engine\.take|transport\.take/);
  const apply = worker.slice(worker.indexOf('let Some(completed) = completed else { continue; };', worker.indexOf('if !pending_begins.is_empty()')));
  assert.ok(apply.indexOf('blocked_append_peers.remove(&peer)') > apply.indexOf('engine.receive_begun_file'));
  assert.ok(apply.indexOf('controls.processed(&control)') > apply.indexOf('engine.receive_begun_file'));
  assert.equal((worker.match(/saturating_add\(pending_begins\.len\(\)\) >= chat_flush::MAX_PENDING/g) ?? []).length, 3);
  assert.doesNotMatch(source('src-tauri/src/account_bridge.rs'), /FileBegin|FileBegun|IncomingBegin|BegunIncoming/);
});

test('audio evidence comes from original bounded native stats and lifetime guarded completion, never a browser media core', () => {
  const worker = source('rust/crates/zabor-native/src/shell.rs');
  const bridge = source('src-tauri/src/account_bridge.rs').split('#[cfg(test)]')[0];
  const stats = source('rust/crates/zabor-native/src/media/audio_evidence.rs').split('#[cfg(test)]')[0];
  const playback = source('rust/crates/zabor-native/src/audio_playback.rs').split('#[cfg(test)]')[0];
  const schema = source('rust/crates/zabor-native/src/shell/account/voice.rs').split('pub enum VoiceAction')[0];
  assert.match(worker, /voice_ticket == Some\(command_ticket\)/);
  assert.ok(worker.replace(/\s+/g, '').includes('work.run_peer(&lifetime,session.audio_evidence(&peer,&lifetime))'));
  assert.match(bridge, /Request::VoiceEvidence \{ generation, \.\. \}/);
  assert.match(bridge, /lifetime\.commit/);
  assert.match(stats, /Duration::from_millis\(750\)/);
  assert.match(stats, /stats\.len\(\) > 512/);
  assert.match(stats, /peer\.lifetime\.is_same\(lifetime\)/);
  assert.match(playback, /output\.decoded\(&frame\.data\)/);
  assert.match(schema, /#\[serde\(skip\)\]/);
  assert.doesNotMatch(schema, /Vec<i16>|Vec<u8>|sdp:|ice:|track:/);
  assert.doesNotMatch(bridge, /get_stats\(|MediaEngine::new|HubConnection::connect/);
});

test('owned RTP fixture has separate admission and requires decode, mixer and silent device evidence without recording speech', () => {
  const harness = source('scripts/hybrid/account-smoke.cjs');
  const pair = harness.slice(harness.indexOf('async function voicePairCase('), harness.indexOf('async function voiceCase('));
  assert.ok(harness.includes("process.argv[2] === '--voice-media'"));
  assert.ok(harness.includes("mediaAdmission ? ['voice-media'] : pairAdmission ? ['voice-pair']"));
  assert.ok(pair.includes("kind: 'voice-evidence'"));
  assert.ok(pair.includes('value.rtp.packetsSent > initial[index].rtp.packetsSent'));
  assert.ok(pair.includes('value.rtp.samplesReceived > initial[index].rtp.samplesReceived'));
  assert.ok(pair.includes('value.rtp.jitterBufferEmittedSamples > initial[index].rtp.jitterBufferEmittedSamples'));
  assert.ok(pair.includes('value.playback?.decodedSamples > initial[index].playback.decodedSamples'));
  assert.ok(pair.includes('value.playback.mixedSamples > initial[index].playback.mixedSamples'));
  assert.ok(pair.includes('value.sharedOutput.submittedFrames > initial[index].sharedOutput.submittedFrames'));
  assert.ok(pair.includes('assert.equal(value.sharedOutput.submittedNonzeroFrames, 0'));
  assert.ok(pair.includes('audibleSpeechAccepted: false'));
  assert.ok(pair.includes("if (value.code === 'busy') return null"));
  assert.ok(pair.includes("value.code : 'unexpected-code'"));
  assert.ok(pair.includes('nativeReadFailures.length < 8'));
  assert.ok(pair.includes("assert.equal(result, 'network', 'retired original peer cannot supply media evidence')"));
  assert.doesNotMatch(pair, /readFileSync|dotenv|writeFileSync|MediaRecorder/);
});
