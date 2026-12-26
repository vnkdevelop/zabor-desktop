const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { parseEnv } = require('node:util');

const root = path.resolve(__dirname, '../..');
const executable = path.join(root, 'rust/target/debug/zabor-hybrid-account-acceptance.exe');
const fields = ['ZABOR_HYBRID_TEST_SERVER_URL', 'ZABOR_HYBRID_TEST_USER_A', 'ZABOR_HYBRID_TEST_PASSWORD_A', 'ZABOR_HYBRID_TEST_USER_B', 'ZABOR_HYBRID_TEST_PASSWORD_B'];

function configuration(localText, mainText, inherited = process.env) {
  const local = parseEnv(localText), main = parseEnv(mainText);
  const env = { ...inherited };
  for (const key of fields) {
    if (!local[key]?.trim()) throw new Error('Empty test configuration field');
    env[key] = local[key];
  }
  const secret = [local.ZABOR_CLIENT_SECRET, inherited.ZABOR_CLIENT_SECRET, main.ZABOR_CLIENT_SECRET].find(value => value?.trim());
  if (!secret) throw new Error('Client admission required');
  env.ZABOR_CLIENT_SECRET = secret;
  return env;
}

function command(executable) {
  if (/["\r\n%]/.test(executable)) throw new Error('Invalid acceptance executable path');
  return ['/d', '/s', '/c', `""${executable}" --account-acceptance"`];
}

function main() {
  if (process.argv.length !== 2) throw new Error('Account acceptance takes no arguments');
  if (!fs.existsSync(executable)) throw new Error('Build the explicit account acceptance executable first');
  if (!process.env.LOCALAPPDATA || !process.env.USERPROFILE) throw new Error('Windows environment required');
  const main = path.join(process.env.USERPROFILE, 'Documents/zabor/Frontend/zabor-desktop/.env');
  const env = configuration(fs.readFileSync(path.join(root, '.env'), 'utf8'), fs.existsSync(main) ? fs.readFileSync(main, 'utf8') : '');
  const result = spawnSync('cmd.exe', command(executable), { cwd: root, env, windowsVerbatimArguments: true, encoding: 'utf8', timeout: 420000, maxBuffer: 1024 * 1024 });
  if (result.stdout) process.stdout.write(result.stdout);
  if (result.status !== 0) {
    console.error('Owned account acceptance failed; no credentials or native payloads are logged');
    process.exitCode = 1;
  }
}

module.exports = { configuration, command };
if (require.main === module) {
  try { main(); } catch {
    console.error('Account acceptance configuration or launch failed; no credentials or native payloads are logged');
    process.exitCode = 1;
  }
}
