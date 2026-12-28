import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { noReparseChain, sha256 } from './hybrid-package.mjs';

export const bootstrapper = Object.freeze({
  url: 'https://go.microsoft.com/fwlink/p/?LinkId=2124703',
  sha256: '63e5bf691a7ef836950a28ab98dca63a0572bdadabe15a69588e61cf7f1812a1',
  size: 1997576,
  publisher: 'Microsoft Corporation',
  signatureVerifiedAt: '2026-12-28',
});

export function verifyBootstrapper(file) {
  const bytes = fs.readFileSync(noReparseChain(file));
  if (bytes.length !== bootstrapper.size || sha256(bytes) !== bootstrapper.sha256) throw new Error('hybrid-webview-bootstrapper-pin-mismatch');
  return file;
}

export async function resolveBootstrapper() {
  const cache = path.join(process.env.LOCALAPPDATA, 'ZABOR/build-cache/webview2');
  fs.mkdirSync(cache, { recursive: true });
  noReparseChain(cache);
  const file = path.join(cache, `MicrosoftEdgeWebview2Setup-${bootstrapper.sha256}.exe`);
  if (fs.existsSync(file)) return verifyBootstrapper(file);
  const response = await fetch(bootstrapper.url, { signal: AbortSignal.timeout(120000) });
  if (!response.ok) throw new Error('hybrid-webview-bootstrapper-download-failed');
  const bytes = Buffer.from(await response.arrayBuffer());
  if (bytes.length !== bootstrapper.size || sha256(bytes) !== bootstrapper.sha256) throw new Error('hybrid-webview-bootstrapper-pin-mismatch');
  fs.writeFileSync(file, bytes, { flag: 'wx' });
  return verifyBootstrapper(file);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { process.stdout.write(await resolveBootstrapper() + '\n'); }
  catch (error) { process.stderr.write(error.message + '\n'); process.exitCode = 1; }
}
