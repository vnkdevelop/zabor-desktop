import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import test from 'node:test';

const require = createRequire(import.meta.url);
const { configuration, command } = require('../scripts/hybrid/account-acceptance.cjs');
const source = file => readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');
const fixture = `
ZABOR_HYBRID_TEST_SERVER_URL=https://fixture.invalid/zabor_v3
export ZABOR_HYBRID_TEST_USER_A = 'fixture_a'
ZABOR_HYBRID_TEST_PASSWORD_A="fixture # a=b" # comment
ZABOR_HYBRID_TEST_USER_B=fixture_b
ZABOR_HYBRID_TEST_PASSWORD_B='fixture " b=c'
ZABOR_CLIENT_SECRET=
`;

test('acceptance uses native dotenv parsing and approved local accounts without changing parent environment', () => {
  const inherited = { PATH: 'owned-path', ZABOR_HYBRID_TEST_USER_A: 'wrong-owner', ZABOR_HYBRID_TEST_PASSWORD_A: 'wrong-fixture' };
  const before = { ...inherited };
  const env = configuration(fixture, 'ZABOR_CLIENT_SECRET="fixture-admission"\nZABOR_SSH_PASSWORD="must-not-import"', inherited);
  assert.equal(env.ZABOR_HYBRID_TEST_USER_A, 'fixture_a');
  assert.equal(env.ZABOR_HYBRID_TEST_PASSWORD_A, 'fixture # a=b');
  assert.equal(env.ZABOR_HYBRID_TEST_PASSWORD_B, 'fixture " b=c');
  assert.equal(env.ZABOR_CLIENT_SECRET, 'fixture-admission');
  assert.equal(env.ZABOR_SSH_PASSWORD, undefined);
  assert.equal(env.PATH, 'owned-path');
  assert.deepEqual(inherited, before);
});

test('client admission prefers explicit local then inherited values and falls back to the existing main file', () => {
  assert.equal(configuration(fixture + '\nZABOR_CLIENT_SECRET="local-fixture"', 'ZABOR_CLIENT_SECRET=main-fixture', { ZABOR_CLIENT_SECRET: 'inherited-fixture' }).ZABOR_CLIENT_SECRET, 'local-fixture');
  assert.equal(configuration(fixture, 'ZABOR_CLIENT_SECRET=main-fixture', { ZABOR_CLIENT_SECRET: 'inherited-fixture' }).ZABOR_CLIENT_SECRET, 'inherited-fixture');
  assert.equal(configuration(fixture, 'ZABOR_CLIENT_SECRET=main-fixture', { ZABOR_CLIENT_SECRET: ' ' }).ZABOR_CLIENT_SECRET, 'main-fixture');
  assert.throws(() => configuration(fixture, '', {}), /Client admission required/);
  assert.throws(() => configuration(fixture.replace('fixture_b', ' '), 'ZABOR_CLIENT_SECRET=fixture', { ZABOR_HYBRID_TEST_USER_B: 'wrong-owner' }), /Empty test configuration field/);
});

test('the launcher passes only fixed acceptance arguments, never credentials, and quotes paths with spaces', () => {
  const args = command('C:\\Owned Test\\zabor-hybrid-account-acceptance.exe');
  assert.deepEqual(args, ['/d', '/s', '/c', '""C:\\Owned Test\\zabor-hybrid-account-acceptance.exe" --account-acceptance"']);
  for (const invalid of ['C:\\bad"path.exe', 'C:\\bad\npath.exe', 'C:\\%OWNER%\\test.exe']) assert.throws(() => command(invalid), /Invalid acceptance executable path/);
  const launcher = source('scripts/hybrid/account-acceptance.cjs');
  assert.match(launcher, /spawnSync\('cmd\.exe', command\(executable\)/);
  assert.match(launcher, /windowsVerbatimArguments: true/);
  assert.match(launcher, /timeout: 420000/);
  assert.doesNotMatch(launcher, /process\.loadEnvFile|console\.(?:log|error)\([^\n]*(?:env\[|secret|result\.stderr|error\.message)/);
});

test('headless authentication failures cannot exit successfully and reports distinguish roster mutations from login effects', () => {
  const bin = source('src-tauri/src/bin/zabor-hybrid-account-acceptance.rs');
  const acceptance = source('src-tauri/src/account_acceptance.rs');
  assert.match(bin, /if !account_acceptance::passed\(&report\)/);
  assert.equal((bin.match(/std::process::exit\(1\)/g) || []).length, 2);
  assert.match(acceptance, /"rosterMutations":false/);
  assert.doesNotMatch(acceptance, /"mutations":false/);
  assert.match(acceptance, /reports\.len\(\) == 2/);
  assert.match(acceptance, /application\s*\.shutdown\(\)\s*\.await/);
});
