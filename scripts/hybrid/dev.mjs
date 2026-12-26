import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

function probePort(targetHost, targetPort) {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.once('error', reject);
    server.listen({ host: targetHost, port: targetPort }, () => {
      const address = server.address();
      const chosen = typeof address === 'object' && address ? address.port : targetPort;
      server.close(() => resolve(chosen));
    });
  });
}

async function resolvePort(targetHost) {
  const explicit = process.env.ZABOR_HYBRID_DEV_PORT;
  if (explicit) {
    return String(await probePort(targetHost, Number(explicit)));
  }
  const preferred = 5174;
  try {
    return String(await probePort(targetHost, preferred));
  } catch (error) {
    const code = error && typeof error === 'object' ? error.code : undefined;
    if (code !== 'EACCES' && code !== 'EADDRINUSE') {
      throw error;
    }
    const fallback = String(await probePort(targetHost, 0));
    process.stdout.write(`Port ${preferred} is unavailable (${code}), using ${fallback}\n`);
    return fallback;
  }
}

const repository = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const host = '127.0.0.1';
const port = await resolvePort(host);
const devUrl = `http://${host}:${port}`;
const configuration = JSON.parse(fs.readFileSync(path.join(repository, 'src-tauri/tauri.hybrid.conf.json'), 'utf8'));
configuration.build = { ...(configuration.build ?? {}), frontendDist: devUrl };
const cargo = path.join(process.env.USERPROFILE, '.cargo', 'bin', 'cargo.exe');
const ortDir = path.join(repository, 'rust', 'target', 'onnxruntime-win-x64-1.31.1', 'native');
const cargoRegistrySrc = path.join(process.env.USERPROFILE, '.cargo', 'registry', 'src');
const webviewDirs = fs.existsSync(cargoRegistrySrc)
  ? fs.readdirSync(cargoRegistrySrc)
      .map(entry => path.join(cargoRegistrySrc, entry, 'webview2-com-sys-0.39.1', 'x64'))
      .filter(dir => fs.existsSync(dir))
  : [];
const environment = {
  ...process.env,
  PATH: [path.join(process.env.USERPROFILE, '.cargo', 'bin'), ortDir, ...webviewDirs, process.env.PATH ?? '']
    .filter(Boolean)
    .join(path.delimiter),
  TAURI_CONFIG: JSON.stringify(configuration),
  ZABOR_HYBRID_DEV_URL: devUrl
};
delete environment.ZABOR_CLIENT_SECRET;
delete environment.ZABOR_CLIENT_CHANNEL;

function stop(child) {
  if (!child || child.exitCode !== null) return;
  spawnSync('taskkill', ['/pid', String(child.pid), '/t', '/f'], { stdio: 'ignore' });
}

async function waitForServer(timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (vite.exitCode !== null) throw new Error('hybrid-dev-vite-exited');
    try {
      const response = await fetch(devUrl, { signal: AbortSignal.timeout(1500) });
      if (response.ok) return;
    } catch {}
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  throw new Error('hybrid-dev-vite-timeout');
}

const vite = spawn(process.execPath, [
  path.join(repository, 'node_modules', 'vite', 'bin', 'vite.js'),
  '--config', 'vite.hybrid.config.ts',
  '--mode', 'hybrid-standard',
  '--host', host,
  '--port', port,
  '--strictPort'
], { cwd: repository, stdio: 'inherit', env: environment });

let application;
function shutdown(exitCode) {
  stop(application);
  stop(vite);
  process.exit(exitCode);
}
process.on('SIGINT', () => shutdown(130));
process.on('SIGTERM', () => shutdown(143));

try {
  await waitForServer(30000);
  process.stdout.write('Building the Rust hybrid application in debug mode...\n');
  const build = spawnSync(cargo, [
    'build',
    '--manifest-path', 'rust/Cargo.toml',
    '-p', 'zabor-hybrid-prototype',
    '--bin', 'zabor-hybrid',
    '--no-default-features',
    '--features', 'hybrid-standard',
    '--config', 'build.incremental=true'
  ], { cwd: repository, stdio: 'inherit', env: environment });
  if (build.error || build.status !== 0) {
    if (build.error) process.stderr.write(build.error.message + '\n');
    shutdown(build.status || 1);
  }
  process.stdout.write(`Starting ZABOR Hybrid against ${devUrl}\n`);
  application = spawn(path.join(repository, 'rust', 'target', 'debug', 'zabor-hybrid.exe'), [], {
    cwd: repository,
    stdio: 'inherit',
    env: environment
  });
  application.on('error', error => {
    process.stderr.write(error.message + '\n');
    shutdown(1);
  });
  application.on('exit', (code, signal) => {
    stop(vite);
    process.exitCode = code ?? (signal ? 1 : 0);
  });
  application.on('close', () => {
    stop(vite);
  });
} catch (error) {
  process.stderr.write((error instanceof Error ? error.message : String(error)) + '\n');
  shutdown(1);
}
