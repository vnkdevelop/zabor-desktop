import fs from 'node:fs';
import path from 'node:path';
import { inspectPe } from './private-pe.mjs';
import { noReparseChain, sha256 } from './private-package.mjs';

export const runtimeVersion = '14.51.36247.0';
export const runtimePins = Object.freeze({
  'msvcp140.dll': '7c26614e1d733892c2deac7e245ce115504b1d80592dd0a01b08e3e5a55f89ca',
  'msvcp140_1.dll': '206c931bf90fdad8816de3b5e2ef80b2bcaa9406c89ecc05fe6fddffe251e982',
  'vcruntime140.dll': 'd1f4225df2cd877dbf130d5668a021dce3f94118455ff5ec952061c30afc9ce7',
  'vcruntime140_1.dll': 'a7146c08f89fe5b04541ab507cdb59ff7b44534d4ba3c668a426c6450a03434e',
});

function findCiRuntimeDirectory() {
  const vsRoot = path.join(process.env.ProgramFiles || 'C:\\Program Files', 'Microsoft Visual Studio');
  if (!fs.existsSync(vsRoot)) return null;
  const candidates = [];
  for (const year of fs.readdirSync(vsRoot)) {
    const yearDir = path.join(vsRoot, year);
    if (!fs.statSync(yearDir).isDirectory()) continue;
    for (const edition of fs.readdirSync(yearDir)) {
      const msvcDir = path.join(yearDir, edition, 'VC', 'Redist', 'MSVC');
      if (!fs.existsSync(msvcDir)) continue;
      for (const ver of fs.readdirSync(msvcDir)) {
        const x64Dir = path.join(msvcDir, ver, 'x64');
        if (!fs.existsSync(x64Dir)) continue;
        for (const crt of fs.readdirSync(x64Dir)) {
          if (/^Microsoft\.VC14\d*\.CRT$/i.test(crt)) {
            const full = path.join(x64Dir, crt);
            if (Object.keys(runtimePins).every(name => fs.existsSync(path.join(full, name)))) {
              candidates.push({ ver, full });
            }
          }
        }
      }
    }
  }
  candidates.sort((a, b) => b.ver.localeCompare(a.ver, undefined, { numeric: true }));
  return candidates[0]?.full ?? null;
}

export function collectRuntime(payload) {
  const pinnedRoot = path.join(process.env.ProgramFiles, 'Microsoft Visual Studio/18/Community/VC/Redist/MSVC/14.51.36231/x64/Microsoft.VC145.CRT');
  if (fs.existsSync(pinnedRoot)) {
    for (const [name, digest] of Object.entries(runtimePins)) {
      const bytes = fs.readFileSync(noReparseChain(path.join(pinnedRoot, name)));
      const pe = inspectPe(bytes);
      if (sha256(bytes) !== digest || !pe.dll || !pe.signed || pe.version?.strings.CompanyName !== 'Microsoft Corporation'
          || pe.version?.strings.FileVersion !== runtimeVersion) throw new Error('hybrid-vc-runtime-pin-mismatch');
      fs.writeFileSync(path.join(payload, name), bytes, { flag: 'wx' });
    }
    return;
  }
  if (process.env.CI === 'true') {
    const ciRoot = findCiRuntimeDirectory();
    if (!ciRoot) throw new Error('hybrid-vc-runtime-ci-not-found');
    for (const name of Object.keys(runtimePins)) {
      const bytes = fs.readFileSync(noReparseChain(path.join(ciRoot, name)));
      const pe = inspectPe(bytes);
      if (!pe.dll || !pe.signed || pe.version?.strings.CompanyName !== 'Microsoft Corporation') {
        throw new Error('hybrid-vc-runtime-ci-signature-invalid');
      }
      fs.writeFileSync(path.join(payload, name), bytes, { flag: 'wx' });
    }
    return;
  }
  throw new Error('hybrid-vc-runtime-missing');
}
