import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { parseEnv } from 'node:util';
import { noReparseChain, runCmd, sha256, validateManifest, authenticateInstallation } from './private-package.mjs';
import { loadProvisioning, validateProvisioning } from './private-provisioning.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, '../..');
const fail = () => { throw new Error('private-authority-input-or-protection-invalid'); };
const order = BigInt('0xffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551');
const names = ['ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1', 'ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256', 'ZABOR_PRIVATE_UPDATE_FEED'];

export function lowSignature(signature) {
  if (!Buffer.isBuffer(signature) || signature.length !== 64) fail();
  const r = BigInt('0x' + signature.subarray(0, 32).toString('hex'));
  const s = BigInt('0x' + signature.subarray(32).toString('hex'));
  if (r <= 0n || r >= order || s <= 0n || s >= order) fail();
  if (s > order / 2n) Buffer.from((order - s).toString(16).padStart(64, '0'), 'hex').copy(signature, 32);
  return signature;
}

function authorityRoot() {
  if (process.platform !== 'win32' || !process.env.LOCALAPPDATA) fail();
  const root = noReparseChain(path.join(process.env.LOCALAPPDATA, 'ZABOR', 'HybridPrivateSigning'), true);
  const relative = path.relative(repository, root);
  if (!relative.startsWith('..' + path.sep) && !path.isAbsolute(relative)) fail();
  return root;
}

export function protect(mode, bytes) {
  if (!['protect', 'unprotect'].includes(mode) || !Buffer.isBuffer(bytes) || !bytes.length || bytes.length > 16384) fail();
  const helper = path.join(here, 'private-dpapi.py');
  if (/["&|<>^%!\r\n]/.test(helper)) fail();
  const result = spawnSync('cmd.exe', ['/d', '/s', '/c', `""python" "${helper}" "${mode}""`], {
    cwd: repository, input: bytes, windowsHide: true, windowsVerbatimArguments: true, maxBuffer: 32768
  });
  if (result.error || result.status !== 0 || !result.stdout?.length || result.stdout.length > 16384) fail();
  return result.stdout;
}

function publicPoint(key) {
  const jwk = crypto.createPublicKey(key).export({ format: 'jwk' });
  if (jwk.kty !== 'EC' || jwk.crv !== 'P-256') fail();
  return Buffer.concat([Buffer.from([4]), Buffer.from(jwk.x, 'base64url'), Buffer.from(jwk.y, 'base64url')]);
}

function restrictDirectory(root) {
  const identity = runCmd(['whoami.exe', '/user', '/fo', 'csv', '/nh'], repository).trim();
  const sid = /"(S-1-5-[0-9-]+)"$/.exec(identity)?.[1];
  if (!sid) fail();
  runCmd(['python', path.join(here, 'private-acl.py'), root, sid], repository);
}

function loadKey(root) {
  const file = noReparseChain(path.join(root, 'manifest-p256.pkcs8.dpapi'));
  const stat = fs.lstatSync(file);
  if (!stat.isFile() || stat.nlink !== 1 || stat.size === 0 || stat.size > 16384) fail();
  restrictDirectory(file);
  const plaintext = protect('unprotect', fs.readFileSync(file));
  try { return crypto.createPrivateKey({ key: plaintext, format: 'der', type: 'pkcs8' }); }
  finally { plaintext.fill(0); }
}

export function admissionValues(original) {
  if (typeof original !== 'string' || Buffer.byteLength(original) > 131072) fail();
  const environment = parseEnv(original);
  const secret = environment.ZABOR_CLIENT_SECRET;
  const channel = environment.ZABOR_CLIENT_CHANNEL ?? 'dev';
  if (typeof secret !== 'string' || !secret || Buffer.byteLength(secret) > 8192
      || /[\x00-\x1f\x7f]/.test(secret) || !['dev', 'official'].includes(channel)) fail();
  for (const name of ['ZABOR_CLIENT_SECRET', 'ZABOR_CLIENT_CHANNEL']) {
  const expression = new RegExp(`^[\\t ]*(?:export[\\t ]+)?${name}[\\t ]*=`, 'gm');
    if ((original.match(expression) ?? []).length > 1) fail();
  }
  return { schemaVersion: 1, channel, secret };
}

export function provisionAdmission(sourceFile) {
  const source = noReparseChain(sourceFile);
  const metadata = fs.lstatSync(source);
  if (!metadata.isFile() || metadata.nlink !== 1 || metadata.size === 0 || metadata.size > 131072) fail();
  if (path.basename(source) !== '.env'
      || runCmd(['git', 'ls-files', '--', '.env'], path.dirname(source)).trim()
      || spawnSync('cmd.exe', ['/d', '/c', 'git check-ignore .env'], { cwd: path.dirname(source), encoding: 'utf8' }).status !== 0) fail();
  const bytes = fs.readFileSync(source);
  let plaintext;
  try {
    if (bytes.length !== metadata.size) fail();
    plaintext = Buffer.from(JSON.stringify(admissionValues(bytes.toString('utf8'))));
  } finally { bytes.fill(0); }
  try {
    const root = authorityRoot();
    fs.mkdirSync(root, { recursive: true });
    restrictDirectory(root);
    const file = noReparseChain(path.join(root, 'client-admission.dpapi'), true);
    if (fs.existsSync(file)) {
      const metadata = fs.lstatSync(file);
      if (!metadata.isFile() || metadata.nlink !== 1 || metadata.size === 0 || metadata.size > 16384) fail();
      restrictDirectory(file);
      const existing = protect('unprotect', fs.readFileSync(file));
      try { if (!existing.equals(plaintext)) fail(); }
      finally { existing.fill(0); }
    } else {
      const encrypted = protect('protect', plaintext);
      const roundtrip = protect('unprotect', encrypted);
      try { if (!roundtrip.equals(plaintext)) fail(); }
      finally { roundtrip.fill(0); }
      fs.writeFileSync(file, encrypted, { flag: 'wx' });
      restrictDirectory(file);
    }
    return { provisioned: 'local-client-admission', storage: 'Windows-current-user-DPAPI-and-restricted-ACL',
      privateMaterialInRepository: false, portableToAnotherUser: false, serverAcceptance: 'not-tested' };
  } finally { plaintext.fill(0); }
}

export function updatePublicEnvironment(original, values) {
  if (typeof original !== 'string' || Buffer.byteLength(original) > 131072) fail();
  validateProvisioning(values);
  const environment = parseEnv(original);
  let updated = original;
  const newline = original.includes('\r\n') ? '\r\n' : '\n';
  for (const name of names) {
    const expression = new RegExp(`^[\\t ]*(?:export[\\t ]+)?${name}[\\t ]*=[^\\r\\n]*`, 'gm');
    const matches = updated.match(expression) ?? [];
    if (matches.length > 1 || environment[name] && environment[name] !== values[name]) fail();
    if (environment[name] === values[name]) continue;
    if (matches.length) {
      if (parseEnv(matches[0])[name] !== '') fail();
      updated = updated.replace(expression, `${name}=${values[name]}`);
    } else updated += `${updated && !updated.endsWith('\n') ? newline : ''}${name}=${values[name]}${newline}`;
  }
  const selected = parseEnv(updated);
  if (names.some(name => selected[name] !== values[name])) fail();
  for (const [name, value] of Object.entries(environment)) {
    if (!names.includes(name) && selected[name] !== value) fail();
  }
  return updated;
}

export function provision(feed) {
  const validationPoint = Buffer.from('046b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c2964fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5', 'hex');
  validateProvisioning({ ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1: validationPoint.toString('hex'),
    ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256: sha256(validationPoint), ZABOR_PRIVATE_UPDATE_FEED: feed });
  const root = authorityRoot();
  if (runCmd(['git', 'ls-files', '--', '.env'], repository).trim()
      || spawnSync('cmd.exe', ['/d', '/c', 'git check-ignore .env'], { cwd: repository, encoding: 'utf8' }).status !== 0) fail();
  const envFile = noReparseChain(path.join(repository, '.env'), true);
  if (fs.existsSync(envFile) && (!fs.lstatSync(envFile).isFile() || fs.lstatSync(envFile).nlink !== 1 || fs.lstatSync(envFile).size > 131072)) fail();
  const original = fs.existsSync(envFile) ? fs.readFileSync(envFile, 'utf8') : '';
  const environment = parseEnv(original);
  if (names.some(name => process.env[name])) fail();
  const keyFile = path.join(root, 'manifest-p256.pkcs8.dpapi');
  let key;
  if (fs.existsSync(keyFile)) {
    restrictDirectory(root);
    key = loadKey(root);
  } else {
    if (names.some(name => environment[name])) fail();
    if (fs.existsSync(root) && fs.readdirSync(root).length) fail();
    fs.mkdirSync(root, { recursive: true });
    restrictDirectory(root);
    key = crypto.generateKeyPairSync('ec', { namedCurve: 'prime256v1' }).privateKey;
    const plaintext = key.export({ format: 'der', type: 'pkcs8' });
    try { fs.writeFileSync(keyFile, protect('protect', plaintext), { flag: 'wx' }); }
    finally { plaintext.fill(0); }
    const roundtrip = loadKey(root);
    if (!publicPoint(roundtrip).equals(publicPoint(key))) fail();
  }
  const sec1 = publicPoint(key);
  const values = { ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1: sec1.toString('hex'),
    ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256: sha256(sec1), ZABOR_PRIVATE_UPDATE_FEED: feed };
  const updated = updatePublicEnvironment(original, values);
  fs.writeFileSync(envFile, updated);
  loadProvisioning(repository);
  return { authorityDirectory: root, storage: 'Windows-current-user-DPAPI-and-restricted-ACL', privateMaterialInRepository: false, feedPublished: false };
}

export function signInstallation(manifestFile, signatureFile) {
  const provisioning = loadProvisioning(repository);
  const input = noReparseChain(manifestFile);
  const metadata = fs.lstatSync(input);
  if (!metadata.isFile() || metadata.nlink !== 1 || metadata.size === 0 || metadata.size > 8388608) fail();
  const raw = fs.readFileSync(input);
  if (raw.length !== metadata.size) fail();
  const manifest = validateManifest(JSON.parse(raw));
  if (!raw.equals(Buffer.from(JSON.stringify(manifest)))) fail();
  const root = authorityRoot();
  restrictDirectory(root);
  const key = loadKey(root);
  const publicKey = publicPoint(key);
  if (sha256(publicKey) !== provisioning.publicKeySha256) fail();
  const signature = lowSignature(crypto.sign('sha256', Buffer.concat([Buffer.from('ZABOR-HYBRID-PRIVATE-INSTALL-V1\0'), raw]), { key, dsaEncoding: 'ieee-p1363' }));
  authenticateInstallation({ raw, signature, publicKey, pinnedSha256: provisioning.publicKeySha256, manifest });
  const output = noReparseChain(signatureFile, true);
  fs.writeFileSync(output, signature, { flag: 'wx' });
  const stored = fs.readFileSync(noReparseChain(output));
  if (!stored.equals(signature)) fail();
  authenticateInstallation({ raw, signature: stored, publicKey, pinnedSha256: provisioning.publicKeySha256, manifest });
  return { signed: 'exact-installation-manifest', signatureBytes: signature.length, publication: 'forbidden' };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [command, ...args] = process.argv.slice(2);
    const result = command === 'provision' && args.length === 1 ? provision(args[0])
      : command === 'provision-admission' && args.length === 1 ? provisionAdmission(args[0])
      : command === 'sign-installation' && args.length === 2 ? signInstallation(...args) : fail();
    process.stdout.write(JSON.stringify(result) + '\n');
  } catch {
    process.stderr.write('private-authority-operation-failed-no-secret-diagnostics\n');
    process.exitCode = 1;
  }
}
