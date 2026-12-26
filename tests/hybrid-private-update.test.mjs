import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const source = name => readFileSync(new URL(`../${name}`, import.meta.url), 'utf8');
const policy = JSON.parse(source('scripts/hybrid/private-policy.json'));

test('private signed-manifest contract matches fixed unsigned NSIS identity without relabeling native beta', () => {
  const contract = source('rust/crates/zabor-native/src/private_update.rs');
  for (const [constant, value] of [['CHANNEL', policy.channel], ['IDENTIFIER', policy.identifier], ['EXECUTABLE', policy.executable]]) {
    assert.ok(contract.includes(`pub const ${constant}: &str = "${value}";`));
  }
  assert.ok(contract.includes(`native_profile_relative: "${policy.nativeProfileRelative}"`));
  assert.ok(contract.includes(`webview_relative: "${policy.webviewRelative}"`));
  assert.match(contract, /ZABOR-Hybrid-Private-\{\}-x64-unsigned\.exe/);
  assert.match(source('scripts/hybrid/private-package.mjs'), /ZABOR-Hybrid-Private-\$\{options\.manifest\.version\}-x64-unsigned\.exe/);
  assert.match(contract, /ZABOR-HYBRID-PRIVATE-UPDATE-V1\\0/);
  assert.match(contract, /TrustedManifestKey::from_pinned_sec1|pub fn from_pinned_sec1/);
  assert.match(contract, /signature\.normalize_s\(\)\.is_some\(\)/);
  assert.match(contract, /trust\.key\.verify\(&message, &signature\)/);
  assert.match(contract, /serde_json::from_slice\(raw\)/);
  assert.match(source('rust/crates/zabor-native/src/lib.rs'), /pub mod private_update;/);
});

test('private update policy stays separate and native admission opens only guarded Windows startup with the committed install handoff', () => {
  const contract = source('rust/crates/zabor-native/src/private_update.rs');
  const production = contract.slice(0, contract.indexOf('#[cfg(test)]'));
  assert.doesNotMatch(production, /std::fs|std::process|tokio::spawn|Command::new|reqwest|https?:\/\/|include_bytes!|unsafe|DEFAULT.*KEY|PINNED.*KEY/);
  assert.match(production, /keep_app_data: true/);
  assert.match(production, /permit_schema_change: false, permit_import: false/);
  assert.match(production, /manifest\.sequence <= installed\.highest_sequence/);
  assert.match(production, /maximum_data_schema != installed\.data_schema/);
  assert.match(source('src-tauri/src/main.rs'), /async fn private_update_action/);
  assert.match(source('src-tauri/src/main.rs'), /private-update-original-installed-owner-required/);
  const updater = source('src-tauri/src/private_updater.rs');
  assert.match(updater, /admission\.detached_helper\(\)/);
  assert.match(updater, /InstallerHandoff::retain\(staged, original, now\(\)\?\)\?/);
  assert.match(updater, /handoff\.transfer\(helper, &self\.version, now\(\)\?\)\?/);
  assert.match(updater, /sender\.await_receipt\(Duration::from_secs\(30\)\)\?/);
  assert.match(updater, /sender\.commit\(now\(\)\?\)\?/);
  assert.doesNotMatch(updater, /private-update-installed-health-and-process-handoff-required/);
  assert.doesNotMatch(updater, /Command::new|ExecShell|accept.*true|run_staged_installer|process::exit/);
  assert.match(source('src-tauri/src/main.rs'), /state::<DesktopMode>\(\)\.request_close\(true\)/);
  assert.match(source('src-tauri/src/private_startup.rs'), /Self::App \| Self::Minimized => Err\(Error::RuntimeAdaptersPending\)/);
  assert.match(source('src-tauri/src/private_startup.rs'), /admission\.ok_or\(Error::RuntimeAdaptersPending\)\?/);
  assert.match(source('rust/crates/zabor-native/src/shell/runtime.rs'), /Attestation::from_private_local\(admission_version\)/);
  assert.match(source('rust/crates/zabor-native/src/shell.rs'), /Attestation::from_private_local\(&admission_version\)\.map\(Some\)/);
  assert.equal(JSON.parse(source('src-tauri/tauri.private.conf.json')).bundle.createUpdaterArtifacts, false);
});

test('native beta publisher and signature gates retain separate exact identity after private trust foundation', () => {
  const native = source('rust/crates/zabor-native/src/update.rs');
  assert.match(native, /ZABOR-NATIVE-UPDATE-V1\\0/);
  assert.match(native, /manifest\.channel != "native-beta"/);
  assert.match(native, /manifest\.profile != NATIVE_BETA_PROFILE/);
  assert.match(native, /publisher_certificate_sha256/);
  assert.doesNotMatch(native, /private_update|HYBRID-PRIVATE|hybrid-private-local/);
  assert.match(source('rust/crates/zabor-native/src/release.rs'), /&& self\.publisher_certificate_pinned/);
  assert.match(source('rust/crates/zabor-native/src/update_url.rs'), /ZABOR-Native-Beta-\{version\}-x64\.zip/);
  assert.doesNotMatch(source('rust/crates/zabor-native/src/update_url.rs'), /HYBRID-PRIVATE|hybrid-private-local|private_update/);
  assert.match(source('Legacy/src/main/updater.ts'), /\/releases\/latest/);
  assert.doesNotMatch(source('Legacy/src/main/updatePolicy.ts'), /hybrid-private-local|com\.zabor\.hybrid-private/);
});

test('retained handoff has an exact private image and original OS process gate and admits only authenticated previous-release upgrades', () => {
  const runtime = source('rust/crates/zabor-native/src/private_update/runtime.rs');
  const handoff = runtime.slice(runtime.indexOf('pub struct InstallerHandoff'), runtime.indexOf('struct Operation'));
  assert.match(handoff, /installer: Arc<Mutex<StagedInstaller>>/);
  assert.match(handoff, /ProcessExit/);
  assert.match(handoff, /Programs\/ZABOR Hybrid Private/);
  assert.match(handoff, /original\.identity\(\)\.image != installed_image/);
  assert.match(handoff, /original\.wait_success\(timeout\)/);
  assert.match(handoff, /installer\.revalidate\(\)\?/);
  assert.match(handoff, /started\.elapsed\(\)\.as_secs\(\)/);
  assert.doesNotMatch(handoff, /Command::new|\.spawn\(|accept.*true|health.*true|process::exit/);
  const platform = source('rust/crates/zabor-desktop-platform/src/install_lease.rs');
  assert.match(platform, /OwnedHandle/);
  assert.match(platform, /GetProcessTimes/);
  assert.match(platform, /QueryFullProcessImageNameW/);
  assert.match(platform, /WaitForSingleObject\(handle, milliseconds\)/);
  assert.match(platform, /if self\.wait_exited\(timeout\)\? != 0/);
  const updater = source('src-tauri/src/private_updater.rs');
  assert.match(updater, /sender\.commit\(now\(\)\?\)\?/);
  assert.doesNotMatch(updater, /private-update-installed-health-and-process-handoff-required/);
  const packager = source('scripts/hybrid/private-package.mjs');
  assert.doesNotMatch(packager, /upgrade-installed-health-recovery-required/);
  assert.match(packager, /const previous = options\.previous \? authenticatePreviousRelease\(options\.previous\) : null;/);
  assert.match(packager, /difference >= 0 && next\[difference\] > old\[difference\], 'upgrade-version-not-newer'/);
});

test('cross-process transfer uses explicit read-only OS handles and independent revalidation with the committed client handoff', () => {
  const platform = source('rust/crates/zabor-desktop-platform/src/install_handoff.rs');
  assert.match(platform, /PROC_THREAD_ATTRIBUTE_HANDLE_LIST/);
  assert.match(platform, /DuplicateHandle/);
  assert.match(platform, /FILE_GENERIC_READ\.0, true/);
  assert.match(platform, /GetHandleInformation/);
  assert.match(platform, /HANDLE_FLAG_INHERIT/);
  assert.match(platform, /CreateProcessW\(PCWSTR\(application\.as_ptr\(\)\)/);
  assert.match(platform, /original\.identity\(\)\.process_id != std::process::id\(\)/);
  assert.match(platform, /GetFileInformationByHandle/);
  assert.doesNotMatch(platform, /TerminateProcess|TerminateJobObject|ShellExecute|ExecShell|std::thread::sleep/);
  const handoff = source('rust/crates/zabor-native/src/private_update/handoff.rs');
  assert.match(handoff, /VerifiedPrivateRelease::verify/);
  assert.match(handoff, /VerifiedEvidence::verify/);
  assert.match(handoff, /same_file\(&file, &path_file\)/);
  assert.match(handoff, /private_update_state\(\)/);
  assert.match(handoff, /state\.manifest_sha256 != release\.manifest_sha256\(\)/);
  assert.match(handoff, /receipt\.wait_original\(timeout\)/);
  assert.match(handoff, /std::env::var_os\("APPDATA"\)/);
  assert.match(handoff, /join\(super::super::PROFILE_NAMESPACE\)\.join\("native-profile"\)/);
  assert.doesNotMatch(handoff, /Command::new|health.*true|accept.*true|process::exit/);
  assert.match(source('src-tauri/src/private_updater.rs'), /handoff\.transfer\(helper, &self\.version, now\(\)\?\)\?/);
  assert.doesNotMatch(source('scripts/hybrid/private-package.mjs'), /upgrade-installed-health-recovery-required/);
});

test('detached helper admission uses signed snapshot copies outside installation and admits health only through an authenticated challenge', () => {
  const platform = source('rust/crates/zabor-desktop-platform/src/install_handoff.rs');
  assert.match(platform, /Self::spawn_recorded\(snapshot\.image\(\)/);
  assert.doesNotMatch(platform, /Self::spawn\(&image/);
  const snapshot = source('rust/crates/zabor-native/src/private_update/snapshot.rs');
  assert.match(snapshot, /VerifiedInstallation::verify/);
  assert.match(snapshot, /std::io::copy/);
  assert.match(snapshot, /create_new\(true\)/);
  assert.match(snapshot, /super::digest\(&bytes\) != record\.sha256/);
  assert.match(snapshot, /raw != self\.installation\.raw\(\)/);
  const namespace = source('rust/crates/zabor-desktop-platform/src/install_snapshot.rs');
  assert.match(namespace, /zabor-desktop-hybrid-private\/update-helper/);
  assert.match(namespace, /SE_DACL_PROTECTED/);
  assert.match(namespace, /EqualSid/);
  assert.match(namespace, /"OICI"/);
  assert.match(namespace, /FA;;;SY/);
  const helper = source('src-tauri/src/private_helper.rs');
  assert.match(helper, /VerifiedSnapshot::current/);
  assert.match(helper, /Receiver::receive/);
  assert.match(helper, /HealthProbe::receive\(descriptor\)/);
  assert.match(helper, /Admission::current_for_health\(&challenge\.target_version\)/);
  assert.match(helper, /challenge\.target_seal/);
  assert.match(helper, /initialize_health_probe/);
  assert.ok(helper.indexOf('initialize_health_probe') < helper.indexOf('probe\.acknowledge'));
  assert.doesNotMatch(helper, /open_profile|Profile::open|Admission::current\(|Command::new|run_staged_installer/);
  const main = source('src-tauri/src/main.rs');
  const entry = main.slice(main.indexOf('fn run()'), main.indexOf('let mut screen ='));
  const standard = entry.indexOf('return run_private(private_startup::Route::parse(&arguments)?);');
  const privateApp = entry.indexOf('let route = private_startup::Route::parse(&arguments)?;');
  assert.ok(standard >= 0 && standard < privateApp);
  for (const helper of ['run', 'run_health']) {
    const dispatch = entry.indexOf(`return private_helper::${helper}(&arguments);`);
    assert.ok(standard < dispatch && dispatch < privateApp, helper);
  }
  assert.match(source('src-tauri/src/private_updater.rs'), /sender\.commit\(now\(\)\?\)\?/);
});

test('durable helper ownership is recorded before resume and commit while unknown or committed recovery blocks cleanup and admission', () => {
  const platform = source('rust/crates/zabor-desktop-platform/src/install_handoff.rs');
  assert.match(platform, /CREATE_SUSPENDED/);
  assert.ok(platform.indexOf('record(child.identity())') < platform.lastIndexOf('ResumeThread'));
  assert.match(platform, /pub fn require_commit/);
  const ownership = source('rust/crates/zabor-native/src/private_update/ownership.rs');
  assert.match(ownership, /windows_dpapi::Scope::User/);
  assert.match(ownership, /previous_sha256 != previous_sha256/);
  assert.match(ownership, /require_owned_file/);
  assert.match(ownership, /file\.sync_all\(\)/);
  assert.match(ownership, /RetainUnknown/);
  assert.match(ownership, /InstalledHealthRecoveryRequired/);
  assert.doesNotMatch(ownership, /remove_file|remove_dir|Command::new|TerminateProcess|health.*true/);
  const handoff = source('rust/crates/zabor-native/src/private_update/handoff.rs');
  assert.ok(handoff.indexOf('journal.commit_intent()?') < handoff.indexOf('self.transfer.commit()'));
  const cancel = handoff.slice(handoff.indexOf('pub fn cancel_and_wait'), handoff.indexOf('impl Drop for Sender'));
  assert.ok(cancel.indexOf('if self.committed') < cancel.indexOf('reclaim_cleanup'));
  assert.ok(cancel.indexOf('journal.refuse') < cancel.indexOf('disable_cleanup(false)'));
  assert.doesNotMatch(handoff.slice(handoff.indexOf('pub fn after_original_exit')), /disable_cleanup\(false\)/);
  assert.match(source('src-tauri/src/private_admission.rs'), /require_idle_recovery/);
  const helper = source('src-tauri/src/private_helper.rs');
  assert.ok(helper.indexOf('receiver.acknowledge(HANDSHAKE_TIMEOUT)') < helper.indexOf('receiver.after_original_exit'));
  assert.ok(helper.indexOf('receiver.after_original_exit') < helper.indexOf('execute_upgrade'));
  assert.match(helper, /launch_installed_client\(&installed\)/);
  assert.doesNotMatch(helper, /private-update-helper-durable-health-recovery-required/);
  assert.match(source('src-tauri/src/private_updater.rs'), /sender\.commit\(now\(\)\?\)\?/);
});

test('protected precommit recovery revalidates signed retained identities and awaits owned handles without admitting cleanup or installation', () => {
  const recovery = source('rust/crates/zabor-native/src/private_update/recovery.rs');
  assert.match(recovery, /VerifiedSnapshot::verify/);
  assert.match(recovery, /value\.verify\(trust/);
  assert.match(recovery, /ownership\.profile_identity != Identity::from\(file_identity/);
  assert.match(recovery, /ProcessExit::open\(&ownership\.original\.identity\(\)\)/);
  assert.match(recovery, /ProcessExit::open\(&helper\.identity\(\)\)/);
  assert.match(recovery, /self\.original\.as_ref\(\)\.ok_or\(Error::Busy\)\?\.wait_exited/);
  assert.match(recovery, /process\.wait_exited\(timeout\)/);
  assert.match(recovery, /self\.journal\.refuse/);
  assert.doesNotMatch(recovery, /remove_file|remove_dir|disable_cleanup\(false\)|Command::new|TerminateProcess|health.*true|\.acknowledge\(/);
  assert.match(source('src-tauri/src/private_updater.rs'), /sender\.await_receipt\(Duration::from_secs\(30\)\)\?/);
  assert.doesNotMatch(source('scripts/hybrid/private-package.mjs'), /upgrade-installed-health-recovery-required/);
});

test('startup recovery never interprets process identity or access failures as an exited helper for destructive cleanup', () => {
  const recovery = source('rust/crates/zabor-native/src/private_update/recovery.rs');
  const reconcile = recovery.slice(recovery.indexOf('pub(crate) fn reconcile_at'), recovery.indexOf("impl<'a> Recovery"));
  assert.match(reconcile, /ProcessExit::open_for_recovery\(&helper\.identity\(\)\)\.map_err\(\|_\| Error::Busy\)\?/);
  assert.match(reconcile, /ProcessExit::open_for_recovery\(&original_id\)\.map_err\(\|_\| Error::Busy\)\?/);
  assert.doesNotMatch(reconcile, /if let Ok\(process\) = ProcessExit::open/);
  const ownership = source('rust/crates/zabor-native/src/private_update/ownership.rs');
  const refuse = ownership.slice(ownership.indexOf('pub(super) fn refuse_dead'), ownership.indexOf('pub(super) fn begin_installing'));
  assert.match(refuse, /ProcessExit::open_for_recovery/);
  assert.doesNotMatch(refuse, /is_ok_and/);
  const platform = source('rust/crates/zabor-desktop-platform/src/install_lease.rs');
  const start = platform.indexOf('pub fn open_for_recovery(');
  const end = platform.indexOf('pub fn capture(', start);
  assert.ok(start >= 0 && end > start);
  const observation = platform.slice(start, end);
  assert.match(observation, /ERROR_INVALID_PARAMETER/);
  assert.match(observation, /WAIT_OBJECT_0 => Ok\(None\)/);
  assert.match(observation, /process\.identity != \*expected/);
  assert.match(observation, /Err\(_\) => return Err\("private-update-original-process-unavailable"\)/);
});

test('helper validates signed PE dependency closure before journal and process creation with explicit loader mitigations and environment', () => {
  const handoff = source('rust/crates/zabor-native/src/private_update/handoff.rs');
  assert.ok(handoff.indexOf('require_preentry()?') < handoff.indexOf('ownership::Journal::prepare'));
  assert.ok(handoff.indexOf('require_preentry()?') < handoff.indexOf('Transfer::spawn_private_recorded'));
  const snapshot = source('rust/crates/zabor-native/src/private_update/snapshot.rs');
  assert.match(snapshot, /install_pe::dependencies\(&bytes\)/);
  assert.match(snapshot, /system\.contains\(name\.as_str\(\)\)/);
  assert.match(snapshot, /images\.contains_key\(name\)/);
  const pe = source('rust/crates/zabor-desktop-platform/src/install_pe.rs');
  assert.match(pe, /\(13, 32_u32\)/);
  assert.match(pe, /forwarder/);
  assert.doesNotMatch(pe, /LoadLibrary|Command::new|CreateProcess|unsafe/);
  const platform = source('rust/crates/zabor-desktop-platform/src/install_handoff.rs');
  assert.match(platform, /PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY/);
  assert.match(platform, /helper_environment\(image\.parent/);
  assert.match(platform, /GetSystemDirectoryW/);
  assert.doesNotMatch(platform.slice(platform.indexOf('fn helper_environment'), platform.indexOf('fn native')), /vars_os|ZABOR_UNIT|USERPROFILE|__COMPAT_LAYER/);
  const helper = source('src-tauri/src/private_helper.rs');
  assert.match(helper, /harden_helper_loader\(\)\?/);
  assert.match(helper, /require_preentry\(\)\?/);
  assert.match(helper, /audit_loaded_modules\(helper\.pin\(\)\.root\(\)/);
  assert.match(source('src-tauri/src/private_updater.rs'), /admission\.detached_helper\(\)/);
});

test('snapshot pins are inherited before child resume through a bounded read-only table and independently matched before receiver admission', () => {
  const platform = source('rust/crates/zabor-desktop-platform/src/install_handoff.rs');
  assert.match(platform, /MAX_SNAPSHOT_PINS: usize = 8192/);
  assert.match(platform, /MAX_DESCRIPTOR: usize = 64/);
  assert.match(platform, /table::publish\(&inherited, files\.len\(\), snapshot_pins\.len\(\)\)/);
  assert.ok(platform.indexOf('drop(inherited)') < platform.indexOf('record(child.identity())'));
  assert.match(platform, /pub fn snapshot_pins\(&self\)/);
  const table = source('rust/crates/zabor-desktop-platform/src/install_handoff_table.rs');
  assert.match(table, /CreateFileMappingW\(INVALID_HANDLE_VALUE, None/);
  assert.match(table, /duplicate\(native\(&mapping\), FILE_MAP_READ\.0, true\)/);
  assert.ok(table.indexOf('drop(view);') < table.indexOf('duplicate(native(&mapping), FILE_MAP_READ'));
  assert.match(table, /bytes\[end\.\.\]\.iter\(\)\.any/);
  assert.match(table, /distinct\.insert\(value\)/);
  assert.doesNotMatch(table, /std::fs|create_owned_file|write_all|Command::new|CreateProcess/);
  const handoff = source('rust/crates/zabor-native/src/private_update/handoff.rs');
  assert.match(handoff, /helper\.verified\(\)\.retained_pins\(\)\?/);
  assert.ok(handoff.indexOf('helper.require_inherited(receipt.snapshot_pins())?') < handoff.indexOf('helper.require_original(receipt.original())'));
  const snapshot = source('rust/crates/zabor-native/src/private_update/snapshot.rs');
  assert.match(snapshot, /inherited\.len\(\) != pins\.len\(\)/);
  assert.match(snapshot, /expected\.remove\(&\(identity\.volume_serial, identity\.file_index\)\)/);
  const helper = source('src-tauri/src/private_helper.rs');
  assert.ok(helper.indexOf('Receipt::receive(descriptor)') < helper.indexOf('provisioned_trust()'));
  assert.ok(helper.indexOf('Receipt::receive(descriptor)') < helper.indexOf('VerifiedSnapshot::current'));
  assert.match(helper, /Receiver::receive\(receipt/);
  assert.ok(helper.indexOf('Receiver::receive(receipt') < helper.indexOf('receiver.acknowledge'));
  assert.ok(helper.indexOf('receiver.acknowledge') < helper.indexOf('receiver.after_original_exit'));
  assert.doesNotMatch(helper, /private-update-helper-durable-health-recovery-required/);
  assert.match(source('src-tauri/src/private_updater.rs'), /sender\.await_receipt/);
});

test('signed snapshot and packaging both enforce exact embedded manifest profiles without granting SxS authority', () => {
  const snapshot = source('rust/crates/zabor-native/src/private_update/snapshot.rs');
  assert.match(snapshot, /policy\.get\("embeddedManifests"\)/);
  assert.match(snapshot, /expected\.len\(\) != dependencies\.manifests\.len\(\)/);
  assert.match(snapshot, /profile\.id != manifest\.id/);
  assert.match(snapshot, /profile\.language != manifest\.language/);
  assert.match(snapshot, /profile\.sha256 != super::digest\(&manifest\.bytes\)/);
  const packager = source('scripts/hybrid/private-package.mjs');
  const payload = packager.slice(packager.indexOf('export function verifyPayload'), packager.indexOf('function verifySource'));
  assert.match(payload, /verifyEmbeddedManifests\(entry\.path, inspected\)/);
  assert.equal(policy.embeddedManifests[policy.executable].length, 1);
  assert.deepEqual(policy.embeddedManifests['WebView2Loader.dll'], []);
  assert.equal(policy.embeddedManifests['onnxruntime.dll'][0].sha256, policy.embeddedManifests['onnxruntime_providers_shared.dll'][0].sha256);
  assert.match(source('src-tauri/src/private_helper.rs'), /require_preentry\(\)\?/);
  assert.match(source('src-tauri/src/private_updater.rs'), /InstallerHandoff::retain/);
});
