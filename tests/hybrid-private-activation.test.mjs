import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

const read = file => readFileSync(new URL('../' + file, import.meta.url), 'utf8');

test('installer activation runs only the exact installed private image and never passes secrets as arguments or through React', () => {
  const setup = read('src-tauri/src/private_activation.rs');
  assert.ok(setup.includes('arguments.len() != 1'));
  assert.ok(setup.includes('Admission::current(&configuration.version()?)?'));
  assert.ok(setup.includes('arguments[0] == "--private-setup"'));
  assert.ok(setup.indexOf('HubConnection::connect') < setup.indexOf('signing.store_private_local()'));
  assert.ok(setup.includes('PRODUCTION_ENDPOINT, Some(&token)'));
  assert.doesNotMatch(setup, /std::env::var|println!|serde_json::json|Command::|open_owner|open_profile|Bridge::/);
  const native = read('rust/crates/zabor-desktop-platform/src/private_activation.rs');
  assert.ok(native.includes('CREDUI_FLAGS_DO_NOT_PERSIST'));
  assert.ok(native.includes('Zeroizing::new(vec![0_u16; 4096])'));
  assert.ok(native.includes('ERROR_CANCELLED'));
  const main = read('src-tauri/src/main.rs');
  const entry = main.slice(main.indexOf('fn run_private('), main.indexOf('fn run_private_migration('));
  assert.ok(entry.indexOf('private_activation::ensure') < entry.indexOf('configuration.open_owner()?'));
  assert.ok(entry.includes('route == private_startup::Route::App'));
});

test('native activation stores only current-user DPAPI with protected ACL and never overwrites existing admission or signing key', () => {
  const source = read('rust/crates/zabor-native/src/attestation.rs');
  const storage = source.slice(source.indexOf('fn store_private_directory'), source.indexOf('pub fn from_private_local'));
  assert.ok(storage.includes('install_snapshot::pin_owned_directory(root)'));
  assert.ok(storage.includes('install_snapshot::create_owned_file(&path)'));
  assert.ok(storage.includes('windows_dpapi::Scope::User'));
  assert.ok(storage.includes('file.sync_all()'));
  assert.ok(storage.includes('private-client-admission-conflict'));
  assert.ok(storage.includes('delete_verified_file(&path, Some(identity))'));
  assert.doesNotMatch(storage, /manifest-p256|Scope::Machine|std::fs::write|Command::|\.env|println!/);
});
