import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { runCmd } from './private-package.mjs';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const cargo = path.join(process.env.USERPROFILE, '.cargo/bin/cargo.exe');

try {
  if (process.argv.length !== 2) throw new Error('private-native-check-arguments-rejected');
  const commands = [
    ['platform-installation-handoff', ['test', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-desktop-platform', '--lib',
      '--locked', '--offline', 'install_', '--', '--test-threads=1']],
    ['native-attestation', ['test', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-native', '--lib',
      '--no-default-features', '--features', 'native-media,neural-dsp', '--locked', '--offline',
      'attestation::tests', '--', '--test-threads=1']],
    ['native-private-update', ['test', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-native', '--lib',
      '--no-default-features', '--features', 'native-media,neural-dsp', '--locked', '--offline',
      'private_update::', '--', '--test-threads=1']],
    ['private-main', ['test', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype',
      '--bin', 'zabor-hybrid-private', '--no-default-features', '--features', 'account-bridge,neural-dsp',
      '--locked', '--offline', '--', '--test-threads=1']],
    ['platform-clippy', ['clippy', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-desktop-platform', '--all-targets',
      '--no-deps', '--locked', '--offline', '--', '-D', 'warnings']],
    ['native-clippy', ['clippy', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-native', '--lib',
      '--no-default-features', '--features', 'native-media,neural-dsp', '--no-deps', '--locked', '--offline', '--', '-D', 'warnings']],
    ['private-clippy', ['clippy', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype',
      '--bin', 'zabor-hybrid-private', '--all-targets', '--no-default-features', '--features', 'account-bridge,neural-dsp',
      '--no-deps', '--locked', '--offline', '--', '-D', 'warnings']],
  ];
  for (const [check, arguments_] of commands) {
    process.stdout.write(JSON.stringify({ check, started: true }) + '\n');
    const output = runCmd([cargo, ...arguments_], repository);
    process.stdout.write(JSON.stringify({ check, passed: true,
      results: output.split(/\r?\n/).filter(line => line.startsWith('test result:')) }) + '\n');
  }
} catch (error) {
  const diagnostic = typeof error.diagnostic === 'string' ? error.diagnostic : '';
  process.stderr.write(JSON.stringify({ error: 'private-native-check-failed',
    compilerErrors: [...new Set(diagnostic.match(/error\[E\d+\]/g) ?? [])],
    failures: diagnostic.split(/\r?\n/).filter(line => /^test [A-Za-z0-9_:]+ \.\.\. FAILED$/.test(line)),
    secretsPrinted: false }) + '\n');
  process.exitCode = 1;
}
