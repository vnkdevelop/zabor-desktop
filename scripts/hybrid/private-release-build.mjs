import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadProvisioning } from './private-provisioning.mjs';
import { inspectPe } from './private-pe.mjs';
import { noReparseChain, policy, runCmd, scanFiles, sha256, verifyMainIdentity, verifyPrivateFrontend } from './private-package.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

export function buildPrivateRelease() {
  const provisioning = loadProvisioning(repository);
  const configuration = JSON.parse(fs.readFileSync(path.join(repository, 'src-tauri/tauri.private.conf.json')));
  const environment = { ...process.env, TAURI_CONFIG: JSON.stringify(configuration) };
  const cargo = path.join(process.env.USERPROFILE, '.cargo/bin/cargo.exe');
  const sourceNames = runCmd(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...policy.sourceScopes], repository)
    .split('\0').filter(name => name && fs.existsSync(path.join(repository, name)));
  const source = new Map(sourceNames.map(name => [name, sha256(fs.readFileSync(noReparseChain(path.join(repository, name))))]));
  runCmd(['node', 'node_modules/vite/bin/vite.js', 'build', '--config', 'vite.hybrid.config.ts', '--mode', 'hybrid-private'], repository, environment);
  const frontend = verifyPrivateFrontend(path.join(repository, 'dist/hybrid-private'));
  runCmd([cargo, 'build', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype',
    '--bin', 'zabor-hybrid-private', '--release', '--target', policy.target, '--no-default-features',
    '--features', policy.features.join(','), '--locked', '--offline'], repository, environment);
  const executable = path.join(repository, 'rust/target', policy.target, 'release', policy.executable);
  const bytes = fs.readFileSync(executable);
  verifyMainIdentity(inspectPe(bytes), configuration.version);
  const finalSourceNames = runCmd(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...policy.sourceScopes], repository)
    .split('\0').filter(name => name && fs.existsSync(path.join(repository, name)));
  if (JSON.stringify(finalSourceNames) !== JSON.stringify(sourceNames)
      || [...source].some(([name, digest]) => sha256(fs.readFileSync(noReparseChain(path.join(repository, name)))) !== digest)
      || JSON.stringify(loadProvisioning(repository)) !== JSON.stringify(provisioning)
      || JSON.stringify(scanFiles(path.join(repository, 'dist/hybrid-private'))) !== JSON.stringify(frontend)) {
    throw new Error('private-release-build-source-changed');
  }
  return { executable, version: configuration.version, size: bytes.length, sha256: sha256(bytes),
    frontendFiles: frontend.length, linked: true, runtimeAcceptance: 'not-tested', publication: 'forbidden' };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    if (process.argv.length !== 2) throw new Error('private-release-build-arguments-rejected');
    process.stdout.write(JSON.stringify(buildPrivateRelease()) + '\n');
  } catch (error) {
    const diagnostic = typeof error.diagnostic === 'string' ? error.diagnostic : '';
    const codes = [...new Set(diagnostic.match(/error\[E\d+\]/g) ?? [])];
    process.stderr.write(JSON.stringify({ error: /^private-package-|^private-pe-|^private-release-build-/.test(error.message)
      ? error.message : 'private-release-build-failed', compilerErrors: codes, secretsPrinted: false }) + '\n');
    process.exitCode = 1;
  }
}
