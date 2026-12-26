import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const checkout = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function command(args, cwd) {
  if (args.some(value => typeof value !== 'string' || /["&|<>^%!\r\n]/.test(value))) throw new Error('hybrid-command-argument-rejected');
  return spawnSync('cmd.exe', ['/d', '/s', '/c', `"${args.map(value => `"${value}"`).join(' ')}"`],
    { cwd, windowsHide: true, windowsVerbatimArguments: true, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}

export function hybridSource() {
  if (fs.existsSync(path.join(checkout, 'scripts/hybrid/standard-build.mjs'))) return checkout;
  const result = command(['git', 'worktree', 'list', '--porcelain'], checkout);
  if (result.error || result.status !== 0) throw new Error('hybrid-worktree-discovery-failed');
  const entries = result.stdout.split(/\r?\n\r?\n/);
  const entry = entries.find(value => value.split(/\r?\n/).includes('branch refs/heads/hybrid/react-rust'));
  const source = entry?.split(/\r?\n/).find(value => value.startsWith('worktree '))?.slice(9);
  if (!source || !fs.existsSync(path.join(source, 'scripts/hybrid/standard-build.mjs'))) throw new Error('hybrid-source-unavailable: the unmerged hybrid/react-rust worktree must be present on the build computer');
  const config = JSON.parse(fs.readFileSync(path.join(source, 'src-tauri/tauri.hybrid.conf.json'), 'utf8'));
  if (config.identifier !== 'com.zabor.hybrid') throw new Error('hybrid-source-identity-invalid');
  return source;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [action, ...args] = process.argv.slice(2);
    if (!['build', 'stable', 'beta'].includes(action)) throw new Error('hybrid-workflow-rejected');
    const source = hybridSource();
    const script = path.join(source, action === 'build' ? 'scripts/hybrid/standard-build.mjs' : 'scripts/hybrid/standard-release.mjs');
    const result = command(['node', script, ...(action === 'build' ? [] : [action]), ...args], source);
    process.stdout.write(result.stdout ?? '');
    process.stderr.write(result.stderr ?? '');
    process.exitCode = result.error ? 1 : result.status ?? 1;
  } catch (error) { process.stderr.write(error.message + '\n'); process.exitCode = 1; }
}
