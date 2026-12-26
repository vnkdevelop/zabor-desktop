import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build, checkBuild } from './standard-build.mjs';

export function releasePlan(channel, args) {
  if (!['stable', 'beta'].includes(channel) || args.some(arg => !['--hybrid', '--dry-run', '--local-only', '--check'].includes(arg))) throw new Error('hybrid-release-arguments-rejected');
  if (new Set(args).size !== args.length || args.includes('--local-only') && (args.includes('--dry-run') || args.includes('--check'))) throw new Error('hybrid-release-arguments-rejected');
  return { ...checkBuild(), requestedChannel: channel, buildChannel: 'hybrid-beta', private: false,
    releaseScriptsSupported: true, publicationAllowed: false,
    pending: ['two-computer-and-whole-ui-acceptance', 'reviewed-branch-merge', 'stable-beta-profile-update-contract', 'publisher-signature'],
    action: args.includes('--local-only') ? 'build-local-installer' : args.includes('--dry-run') || args.includes('--check') ? 'preflight-only' : 'refuse-premature-publication' };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const [channel, ...args] = process.argv.slice(2);
    const plan = releasePlan(channel, args);
    if (plan.action === 'build-local-installer') build();
    if (plan.action === 'refuse-premature-publication') throw new Error('hybrid release publication requires completed acceptance and the reviewed stable/beta transition; use --hybrid --dry-run or --hybrid --local-only');
    process.stdout.write(JSON.stringify(plan, null, 2) + '\n');
  } catch (error) { process.stderr.write((error.diagnostic ?? error.message) + '\n'); process.exitCode = 1; }
}
