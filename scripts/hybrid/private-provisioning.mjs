import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { parseEnv } from 'node:util';

const names = ['ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1', 'ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256', 'ZABOR_PRIVATE_UPDATE_FEED'];
const fail = reason => { throw new Error(`private-provisioning-${reason}`); };

export function validateProvisioning(environment, required = true) {
  const values = names.map(name => environment[name]);
  if (!required && values.every(value => value === undefined || value === '')) return null;
  if (values.some(value => typeof value !== 'string' || !value)) fail('complete-existing-trust-and-feed-required');
  const [publicKeySec1, publicKeySha256, feed] = values;
  if (!/^04[a-fA-F0-9]{128}$/.test(publicKeySec1) || !/^[a-f0-9]{64}$/.test(publicKeySha256)
    || /^0+$/.test(publicKeySha256)) fail('public-trust-invalid');
  const bytes = Buffer.from(publicKeySec1, 'hex');
  if (crypto.createHash('sha256').update(bytes).digest('hex') !== publicKeySha256) fail('public-pin-mismatch');
  try {
    crypto.ECDH.convertKey(bytes, 'prime256v1', undefined, undefined, 'uncompressed');
  } catch { fail('public-point-invalid'); }
  let url;
  try { url = new URL(feed); } catch { fail('https-feed-invalid'); }
  const host = url.hostname.toLowerCase().replace(/\.$/, '').replace(/^\[|\]$/g, '');
  if (feed.length > 2048 || feed.trim() !== feed || /[\x00-\x1f\x7f]/.test(feed)
    || /[?#]/.test(feed) || url.protocol !== 'https:' || !host || url.username || url.password || url.search || url.hash
    || !url.pathname.endsWith('/') || host === 'localhost' || host.endsWith('.localhost')
    || host === '::' || host === '::1' || /^(?:127\.|0\.0\.0\.0$)/.test(host)
    || /^::ffff:(?:7f[0-9a-f]{2}:|0:0$)/.test(host)) fail('https-feed-invalid');
  return Object.freeze({ publicKeySec1: bytes.toString('hex'), publicKeySha256, feed });
}

export function loadProvisioning(repository, environment = process.env, required = true) {
  const file = path.join(repository, '.env');
  let configured = {};
  if (fs.existsSync(file)) {
    for (let current = path.resolve(file); ; current = path.dirname(current)) {
      if (fs.lstatSync(current).isSymbolicLink()) fail('environment-file-invalid');
      if (path.dirname(current) === current) break;
    }
    const metadata = fs.lstatSync(file);
    if (!metadata.isFile() || metadata.isSymbolicLink() || metadata.nlink !== 1 || metadata.size > 131072) fail('environment-file-invalid');
    configured = parseEnv(fs.readFileSync(file, 'utf8'));
  }
  const selected = Object.fromEntries(names.map(name => [name, environment[name] ?? configured[name]]));
  return validateProvisioning(selected, required);
}

function main(arguments_) {
  if (arguments_.length !== 3 || !['required', 'optional'].includes(arguments_[2])) fail('arguments-invalid');
  const [repository, output, mode] = arguments_;
  const provisioning = loadProvisioning(repository, process.env, mode === 'required');
  const root = fs.realpathSync(process.env.OUT_DIR || fail('build-output-required'));
  if (path.dirname(path.resolve(output)) !== root || path.basename(output) !== 'private-update-provisioning.json') fail('build-output-invalid');
  fs.writeFileSync(output, JSON.stringify(provisioning));
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { main(process.argv.slice(2)); }
  catch (error) {
    process.stderr.write(`${/^private-provisioning-[a-z-]+$/.test(error.message) ? error.message : 'private-provisioning-input-unavailable'}\n`);
    process.exitCode = 1;
  }
}
