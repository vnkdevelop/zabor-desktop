import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline/promises';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const repoSlug = 'vnkdevelop/zabor-desktop';
const workflowFile = 'release.yml';

function fail(message) {
  process.stderr.write(`ERROR: ${message}\n`);
  process.exit(1);
}

function runCapture(command, args, options = {}) {
  const result = spawnSync(command, args, {
    cwd: repository,
    encoding: 'utf8',
    windowsHide: true,
    ...options,
  });
  return result;
}

function runInherit(command, args) {
  const result = spawnSync(command, args, {
    cwd: repository,
    stdio: 'inherit',
    windowsHide: true,
  });
  if (result.error) fail(`${command} failed: ${result.error.message}`);
  if (result.status !== 0) process.exit(result.status ?? 1);
}

function ensureTool(name, label) {
  const result = runCapture(name, ['--version']);
  if (result.error || result.status !== 0) fail(`${label} is required.`);
}

function stripQuotes(value) {
  const trimmed = value.trim();
  if ((trimmed.startsWith('"') && trimmed.endsWith('"')) || (trimmed.startsWith("'") && trimmed.endsWith("'"))) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

function parseArgs(argv) {
  const channel = argv[0];
  if (channel !== 'stable' && channel !== 'beta') fail('Channel must be "stable" or "beta".');
  let notesFile = null;
  let dryRun = false;
  let yes = false;
  let help = false;
  for (let i = 1; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--help' || arg === '-h') help = true;
    else if (arg === '--dry-run') dryRun = true;
    else if (arg === '--yes' || arg === '-y') yes = true;
    else if (arg === '--notes-file') {
      const next = argv[i + 1];
      if (!next) fail('--notes-file requires a path.');
      notesFile = stripQuotes(next);
      i += 1;
    } else if (arg.startsWith('--notes-file=')) {
      notesFile = stripQuotes(arg.slice('--notes-file='.length));
      if (!notesFile) fail('--notes-file requires a path.');
    } else {
      fail(`Unknown argument: ${arg}`);
    }
  }
  return { channel, notesFile, dryRun, yes, help };
}

function printHelp(channel) {
  const bat = channel === 'beta' ? 'release-beta.bat' : 'release.bat';
  process.stdout.write(
    `${bat} [options]\n` +
    '  --notes-file <path>  UTF-8 Markdown file for GitHub Release notes\n' +
    '  --dry-run            Validate and print plan without committing, tagging, or pushing\n' +
    '  --yes                Skip interactive prompts\n' +
    '  --hybrid             Run hybrid preflight script\n' +
    '  --local              Build local hybrid installer without publishing\n' +
    '  --legacy-local       Run legacy Electron local release script\n'
  );
}

function readNotes(filePath) {
  const resolved = path.resolve(filePath);
  if (!fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) {
    fail(`Release notes file not found: ${resolved}`);
  }
  const raw = fs.readFileSync(resolved, 'utf8').replace(/^\uFEFF/, '').replace(/\r\n/g, '\n').replace(/\r/g, '\n').trim();
  if (!raw) fail(`Release notes file is empty: ${resolved}`);
  return raw + '\n';
}

function readVersions(channel) {
  const pkg = JSON.parse(fs.readFileSync(path.join(repository, 'package.json'), 'utf8'));
  const tauriPath = path.join(repository, 'src-tauri/tauri.hybrid.conf.json');
  const tauri = JSON.parse(fs.readFileSync(tauriPath, 'utf8'));
  const version = String(pkg.version || '').trim();
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version)) fail(`Invalid package.json version: ${version}`);
  const isBeta = version.includes('-beta');
  if (channel === 'stable' && isBeta) fail('package.json version contains -beta; use release-beta.bat.');
  if (channel === 'beta' && !isBeta) fail('package.json version must contain -beta for release-beta.bat.');
  return { version, tauri, tauriPath, needsSync: tauri.version !== version };
}

function ensureTagAbsent(tag) {
  const local = runCapture('git', ['rev-parse', '-q', '--verify', `refs/tags/${tag}`]);
  if (local.status === 0) fail(`Local tag ${tag} already exists.`);
  const remote = runCapture('git', ['ls-remote', '--exit-code', '--tags', 'origin', `refs/tags/${tag}`]);
  if (remote.status === 0) fail(`Remote tag ${tag} already exists on origin.`);
}

async function sleep(ms) {
  await new Promise(resolve => setTimeout(resolve, ms));
}

async function findWorkflowRun(tag, headSha) {
  for (let attempt = 1; attempt <= 12; attempt += 1) {
    const res = runCapture('gh', [
      'run', 'list',
      '--repo', repoSlug,
      '--workflow', workflowFile,
      '--branch', tag,
      '--limit', '10',
      '--json', 'databaseId,headSha,headBranch,status,conclusion,url',
    ]);
    if (!res.error && res.status === 0) {
      const runs = JSON.parse(res.stdout || '[]');
      const matched = runs.find(run => run.headBranch === tag && (!headSha || run.headSha === headSha));
      if (matched?.databaseId) return matched;
    }
    if (attempt < 12) await sleep(5000);
  }
  return null;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) {
    printHelp(options.channel);
    return;
  }

  ensureTool('git', 'Git');
  ensureTool('gh', 'GitHub CLI gh');

  const status = runCapture('git', ['status', '--porcelain']);
  if (status.error || status.status !== 0) fail('Unable to check git status.');
  if (status.stdout.trim().length > 0) {
    fail('Working tree has uncommitted changes. Commit your changes before releasing.');
  }

  const branchRes = runCapture('git', ['rev-parse', '--abbrev-ref', 'HEAD']);
  const branch = branchRes.stdout.trim();
  if (!branch || branch === 'HEAD') fail('Cannot release from a detached HEAD.');

  const { version, tauri, tauriPath, needsSync } = readVersions(options.channel);
  const tag = `v${version}`;
  const defaultMessage = options.channel === 'beta' ? `Beta release ${tag}` : `Release ${tag}`;

  ensureTagAbsent(tag);

  let notesText = options.notesFile ? readNotes(options.notesFile) : null;

  if (!options.yes && !options.dryRun && notesText === null && process.stdin.isTTY) {
    const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
    try {
      const answer = stripQuotes(await rl.question('Path to UTF-8 Markdown release notes file (Enter for GitHub auto-notes): '));
      if (answer) notesText = readNotes(answer);
    } finally {
      rl.close();
    }
  }

  process.stdout.write(`\nRelease plan:\n`);
  process.stdout.write(`  channel: ${options.channel}\n`);
  process.stdout.write(`  version: ${version}\n`);
  process.stdout.write(`  tag:     ${tag}\n`);
  process.stdout.write(`  branch:  ${branch}\n`);
  process.stdout.write(`  sync:    ${needsSync ? 'will sync and commit src-tauri/tauri.hybrid.conf.json' : 'already in sync'}\n`);
  process.stdout.write(`  notes:   ${notesText ? 'custom UTF-8 Markdown from tag' : 'GitHub auto-generated notes'}\n`);
  if (notesText) {
    process.stdout.write('\n--- Release notes preview ---\n');
    process.stdout.write(notesText);
    process.stdout.write('-----------------------------\n');
  }
  process.stdout.write('\nEnsure backend deploy-backend.bat succeeded and is healthy before releasing.\n');

  if (options.dryRun) {
    process.stdout.write('Dry run completed. No changes were made.\n');
    return;
  }

  if (!options.yes && process.stdin.isTTY) {
    const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
    try {
      const confirm = (await rl.question(`Proceed with pushing and releasing ${tag}? [y/N]: `)).trim().toLowerCase();
      if (confirm !== 'y' && confirm !== 'yes') {
        process.stdout.write('Release cancelled.\n');
        return;
      }
    } finally {
      rl.close();
    }
  }

  if (needsSync) {
    const updated = { ...tauri, version };
    fs.writeFileSync(tauriPath, JSON.stringify(updated, null, 2) + '\n', 'utf8');
    runInherit('git', ['add', 'src-tauri/tauri.hybrid.conf.json']);
    runInherit('git', ['commit', '-m', `chore(release): sync tauri.hybrid.conf.json to ${version}`]);
    process.stdout.write(`Synced and committed src-tauri/tauri.hybrid.conf.json to ${version}.\n`);
  }

  const headSha = runCapture('git', ['rev-parse', 'HEAD']).stdout.trim();
  runInherit('git', ['push', 'origin', branch]);

  if (notesText) {
    const tmpFile = path.join(os.tmpdir(), `zabor-release-notes-${process.pid}.txt`);
    try {
      fs.writeFileSync(tmpFile, notesText, 'utf8');
      runInherit('git', ['tag', '-a', tag, '-F', tmpFile]);
    } finally {
      if (fs.existsSync(tmpFile)) fs.unlinkSync(tmpFile);
    }
  } else {
    runInherit('git', ['tag', '-a', tag, '-m', defaultMessage]);
  }

  runInherit('git', ['push', 'origin', tag]);

  process.stdout.write(`Waiting for ${workflowFile} run for ${tag} (${headSha.slice(0, 7)})...\n`);
  const run = await findWorkflowRun(tag, headSha);
  if (!run) {
    fail(`Could not find ${workflowFile} run for ${tag}. Check GitHub Actions manually.`);
  }

  process.stdout.write(`Watching ${workflowFile} run ${run.databaseId}: ${run.url}\n`);
  runInherit('gh', ['run', 'watch', String(run.databaseId), '--repo', repoSlug, '--exit-status']);
  process.stdout.write(`\nPublished: https://github.com/${repoSlug}/releases/tag/${tag}\n`);
}

main().catch(error => fail(error instanceof Error ? error.message : String(error)));
