const { execFileSync } = require('node:child_process');
const { createWriteStream, existsSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync } = require('node:fs');
const { resolve, join } = require('node:path');
const { Readable } = require('node:stream');
const { pipeline } = require('node:stream/promises');

const tag = 'webrtc-a545de4';
const base = resolve(__dirname, '../../rust/target');
const output = join(base, 'webrtc-win-x64-a545de4');
const url = `https://github.com/livekit/rust-sdks/releases/download/${tag}/webrtc-win-x64-release.zip`;

function isReady(dir) {
  return existsSync(join(dir, 'webrtc.ninja'))
    && existsSync(join(dir, 'desktop_capture.ninja'))
    && existsSync(join(dir, 'lib', 'webrtc.lib'));
}

async function main() {
  if (process.platform !== 'win32' || process.arch !== 'x64') {
    throw new Error('Native WebRTC preparation requires Windows x64');
  }
  if (isReady(output)) {
    return;
  }
  mkdirSync(base, { recursive: true });
  const temporary = mkdtempSync(join(base, '.webrtc-prepare-'));
  try {
    const archive = join(temporary, 'webrtc.zip');
    const extracted = join(temporary, 'extracted');
    mkdirSync(extracted, { recursive: true });
    const response = await fetch(url, { signal: AbortSignal.timeout(300000) });
    if (!response.ok || !response.body) {
      throw new Error(`WebRTC download failed: ${response.status}`);
    }
    await pipeline(Readable.fromWeb(response.body), createWriteStream(archive, { flags: 'wx' }));
    const args = ['tar.exe', '-xf', archive, '-C', extracted];
    if (args.some(value => /["%\r\n]/.test(value))) {
      throw new Error('Unsupported WebRTC extraction path');
    }
    execFileSync('cmd.exe', ['/d', '/v:off', '/s', '/c', `"${args.map(value => `"${value}"`).join(' ')}"`], {
      windowsVerbatimArguments: true,
      stdio: 'inherit',
      timeout: 180000
    });
    let readyDir = extracted;
    if (!isReady(readyDir)) {
      const entries = readdirSync(extracted, { withFileTypes: true }).filter(entry => entry.isDirectory());
      if (entries.length === 1 && isReady(join(extracted, entries[0].name))) {
        readyDir = join(extracted, entries[0].name);
      }
    }
    if (!isReady(readyDir)) {
      throw new Error('Extracted WebRTC archive is missing required ninja or lib files');
    }
    if (existsSync(output)) {
      rmSync(output, { recursive: true, force: true });
    }
    renameSync(readyDir, output);
    console.log(`Prepared WebRTC ${tag} for native Windows x64`);
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
