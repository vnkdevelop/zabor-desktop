import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { inspectPe } from './hybrid-pe.mjs';
import { noReparseChain, policy, runCmd, scanFiles, sha256, verifyProductionFrontend, verifyToolchain } from './hybrid-package.mjs';
import { collectHybridLegal } from './hybrid-stage-release.mjs';
import { bootstrapper, verifyBootstrapper } from './standard-webview.mjs';
import { collectRuntime, runtimeVersion } from './standard-runtime.mjs';

export const repository = fs.realpathSync.native(path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..'));
const pkg = JSON.parse(fs.readFileSync(path.join(repository, 'package.json'), 'utf8'));
const rawConfig = JSON.parse(fs.readFileSync(path.join(repository, 'src-tauri/tauri.hybrid.conf.json'), 'utf8'));
export const configuration = { ...rawConfig, version: pkg.version };
const versionPattern = /^\d+\.\d+\.\d+(?:-(?:beta(?:\.[a-z0-9-]+)?\.\d+))?$/;
export function toNumericVersion(version) {
  const [base, pre] = version.split('-');
  if (!pre) return `${base}.0`;
  const parts = pre.split('.');
  const build = parts[parts.length - 1];
  return /^\d+$/.test(build) ? `${base}.${build}` : `${base}.0`;
}
const primaryCheckout = runCmd(['git', 'worktree', 'list', '--porcelain'], repository).split(/\r?\n/).find(value => value.startsWith('worktree '))?.slice(9);
if (!primaryCheckout || !fs.existsSync(path.join(primaryCheckout, 'package.json'))) throw new Error('hybrid-primary-checkout-unavailable');
const outputRoot = path.join(primaryCheckout, 'release/hybrid');
const target = 'x86_64-pc-windows-msvc';
const cargoHome = process.env.CARGO_HOME || path.join(process.env.USERPROFILE, '.cargo');
const cargo = path.join(cargoHome, 'bin/cargo.exe');
const artifactName = `ZABOR-Setup-${configuration.version}-x64.exe`;
const output = path.join(outputRoot, artifactName);
const receiptFile = path.join(repository, 'rust/target/hybrid-standard-build-receipt.json');
const inheritedPath = process.env.PATH ?? '';
const environment = { ...process.env, TAURI_CONFIG: JSON.stringify(configuration) };
delete environment.Path;
environment.PATH = path.join(cargoHome, 'bin') + path.delimiter + inheritedPath;

function resolveNsis() {
  try {
    return verifyToolchain();
  } catch (error) {
    if (process.env.CI !== 'true') throw error;
  }
  const candidates = [
    'C:\\Program Files (x86)\\NSIS\\makensis.exe',
    'C:\\Program Files\\NSIS\\makensis.exe',
  ];
  let compiler = candidates.find(file => fs.existsSync(file));
  if (!compiler) {
    try {
      const located = runCmd(['where', 'makensis.exe'], repository, environment).split(/\r?\n/).find(line => line.trim());
      if (located && fs.existsSync(located.trim())) compiler = located.trim();
    } catch {}
  }
  if (!compiler) throw new Error('hybrid-nsis-ci-not-found');
  compiler = noReparseChain(compiler);
  const version = runCmd([compiler, '/VERSION'], repository, environment).trim();
  return { root: path.dirname(compiler), compiler, version };
}

export function checkBuild() {
  if (process.platform !== 'win32' || configuration.identifier !== 'com.zabor.desktop'
      || !versionPattern.test(configuration.version)) throw new Error('hybrid-build-configuration-invalid');
  for (const file of [cargo, 'node_modules/vite/bin/vite.js', 'build/icon.ico', 'scripts/hybrid/standard-installer.nsi', 'rust/Cargo.lock']) {
    if (!fs.existsSync(path.resolve(repository, file))) throw new Error('hybrid-build-prerequisite-missing');
  }
  const nsis = resolveNsis();
  return { runtime: 'tauri-rust', source: repository, version: configuration.version, installer: output,
    activation: 'normal-account-only', profileNamespace: 'zabor-desktop-hybrid', nsis: nsis.version, publishes: false };
}

function sourceSeal() {
  const scopes = [...policy.sourceScopes, 'build.bat', 'release.bat', 'release-beta.bat', 'scripts/hybrid-worktree.mjs', 'ACCEPTABLE-USE.md', 'TRADEMARK.md', 'docs/chat-data-flow.md'];
  const names = runCmd(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard', '--', ...scopes], repository).split('\0').filter(name => name && fs.existsSync(path.join(repository, name))).sort();
  return names.map(name => ({ path: name, sha256: sha256(fs.readFileSync(noReparseChain(path.join(repository, name)))) }));
}

export function verifyPackage(root = outputRoot) {
  const report = JSON.parse(fs.readFileSync(path.join(root, 'hybrid-package-report.json'), 'utf8'));
  if (report.schemaVersion !== 1 || report.identifier !== configuration.identifier || report.version !== configuration.version
      || !Array.isArray(report.files) || report.files.length !== 1 || report.files[0].path !== artifactName) throw new Error('hybrid-package-report-invalid');
  for (const record of report.files) {
    if (!/^[A-Za-z0-9_.-]+$/.test(record.path)) throw new Error('hybrid-package-path-invalid');
    const bytes = fs.readFileSync(noReparseChain(path.join(root, record.path)));
    if (bytes.length !== record.size || sha256(bytes) !== record.sha256) throw new Error('hybrid-package-hash-mismatch');
  }
  return report;
}

export function build({ installerOnly = false, install = false } = {}) {
  checkBuild();
  if (fs.existsSync(output)) throw new Error('hybrid-build-output-already-exists: preserve or move the existing package before rebuilding this version');
  const initial = sourceSeal();
  const executable = path.join(repository, 'rust/target', target, 'release/zabor-hybrid.exe');
  if (!installerOnly) {
    process.stdout.write('Building the original React interface for the Rust runtime...\n');
    runCmd(['node', 'node_modules/vite/bin/vite.js', 'build', '--config', 'vite.hybrid.config.ts', '--mode', 'hybrid-standard'], repository, environment);
    process.stdout.write('Building the Rust application...\n');
    const offlineFlag = process.env.CI === 'true' ? [] : ['--offline'];
    runCmd([cargo, 'build', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype', '--bin', 'zabor-hybrid', '--release', '--target', target,
      '--no-default-features', '--features', 'hybrid-standard', '--locked', ...offlineFlag], repository, environment);
    runCmd([cargo, 'build', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-hybrid-prototype', '--bin', 'zabor-hybrid-updater', '--release', '--target', target,
      '--no-default-features', '--features', 'hybrid-standard', '--locked', ...offlineFlag], repository, environment);
  }
  const frontend = verifyProductionFrontend(path.join(repository, 'dist/hybrid-standard'));
  const bytes = fs.readFileSync(noReparseChain(executable));
  const pe = inspectPe(bytes);
  if (pe.dll || pe.subsystem !== 2 || pe.version?.strings.ProductName !== configuration.productName
      || pe.version?.strings.ProductVersion !== configuration.version
      || pe.version?.strings.CompanyName !== 'vnkdevelop'
      || pe.version?.strings.LegalCopyright !== 'Copyright © 2026 ZABOR') throw new Error('hybrid-build-executable-invalid');
  const current = sourceSeal();
  if (JSON.stringify(initial) !== JSON.stringify(current)) throw new Error('hybrid-build-source-changed');
  const updaterExecutable = path.join(repository, 'rust/target', target, 'release/zabor-hybrid-updater.exe');
  const updaterBytes = fs.readFileSync(noReparseChain(updaterExecutable));
  const updaterPe = inspectPe(updaterBytes);
  if (updaterPe.dll || updaterPe.subsystem !== 2) throw new Error('hybrid-build-updater-executable-invalid');
  const receipt = { version: configuration.version, sourceSealSha256: sha256(Buffer.from(JSON.stringify(current))), executableSha256: sha256(bytes), updaterSha256: sha256(updaterBytes), frontend };
  if (installerOnly) {
    if (!fs.existsSync(receiptFile) || JSON.stringify(JSON.parse(fs.readFileSync(receiptFile, 'utf8'))) !== JSON.stringify(receipt)) throw new Error('hybrid-installer-only-current-build-receipt-required');
  } else fs.writeFileSync(receiptFile, JSON.stringify(receipt));
  fs.mkdirSync(outputRoot, { recursive: true });
  const tempParent = path.join(process.env.LOCALAPPDATA, 'Temp');
  const temporary = fs.mkdtempSync(path.join(tempParent, 'hybrid-standard-package-'));
  try {
    const stage = fs.mkdtempSync(path.join(temporary, 'stage-'));
    const payload = collectHybridLegal(stage);
    const bundledRoots = ['legal/dependencies', 'legal/onnxruntime'];
    const bundledFiles = [];
    const walkLegal = (dir, relBase) => {
      for (const entry of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
        const full = path.join(dir, entry.name);
        const rel = `${relBase}/${entry.name}`;
        if (entry.isDirectory()) walkLegal(full, rel);
        else if (entry.isFile()) bundledFiles.push({ rel, full });
      }
    };
    for (const relRoot of bundledRoots) {
      const fullRoot = path.join(payload, relRoot);
      if (fs.existsSync(fullRoot)) walkLegal(fullRoot, relRoot);
    }
    if (bundledFiles.length > 0) {
      const separator = '='.repeat(80);
      const chunks = bundledFiles.map(({ rel, full }) => `${separator}\r\n${rel}\r\n${separator}\r\n${fs.readFileSync(full, 'utf8').replaceAll(/\r?\n/g, '\r\n')}`);
      fs.writeFileSync(path.join(payload, 'legal/THIRD-PARTY-LICENSES.txt'), chunks.join('\r\n\r\n') + '\r\n');
      for (const relRoot of bundledRoots) {
        const fullRoot = path.join(payload, relRoot);
        if (fs.existsSync(fullRoot)) fs.rmSync(fullRoot, { recursive: true, force: true });
      }
    }
    fs.copyFileSync(executable, path.join(payload, 'ZABOR.exe'));
    fs.copyFileSync(updaterExecutable, path.join(payload, 'zabor-hybrid-updater.exe'));
    const registry = path.join(cargoHome, 'registry/src');
    const loader = fs.readdirSync(registry).map(index => path.join(registry, index, 'webview2-com-sys-0.39.1/x64/WebView2Loader.dll')).find(fs.existsSync);
    if (!loader) throw new Error('hybrid-build-webview-loader-missing');
    fs.copyFileSync(loader, path.join(payload, 'WebView2Loader.dll'));
    for (const name of ['onnxruntime.dll', 'onnxruntime_providers_shared.dll']) fs.copyFileSync(path.join(repository, 'rust/target/onnxruntime-win-x64-1.31.1/native', name), path.join(payload, name));
    collectRuntime(payload);
    const inventory = scanFiles(payload).sort((a, b) => {
      const aLegal = a.path.startsWith('legal/') ? 1 : 0;
      const bLegal = b.path.startsWith('legal/') ? 1 : 0;
      if (aLegal !== bLegal) return aLegal - bLegal;
      if (a.path === 'ZABOR.exe') return -1;
      if (b.path === 'ZABOR.exe') return 1;
      return a.path.localeCompare(b.path);
    });
    const binaryNames = new Set(inventory.filter(item => /\.(exe|dll)$/i.test(item.path)).map(item => path.basename(item.path).toLowerCase()));
    for (const item of inventory.filter(item => /\.(exe|dll)$/i.test(item.path))) {
      const binary = inspectPe(fs.readFileSync(path.join(payload, item.path)));
      for (const name of binary.imports) if (!binaryNames.has(name) && !policy.systemDlls.includes(name) && name !== 'rstrtmgr.dll'
          && !/^api-ms-win-|^ext-ms-win-/.test(name)) throw new Error('hybrid-build-dependency-closure-missing');
    }
    const extract = ['!macro HybridExtract'];
    for (const item of inventory) {
      const folder = path.posix.dirname(item.path);
      const destination = `$INSTDIR${folder === '.' ? '' : '\\' + folder.replaceAll('/', '\\')}`;
      extract.push(`StrCpy $CheckPath "${destination}"`, 'Call CheckDirectory', `StrCpy $CheckPath "$INSTDIR\\${item.path.replaceAll('/', '\\')}"`, 'Call CheckRegularFile', `SetOutPath "${destination}"`, `File "/oname=${path.basename(item.path)}" "${path.join(payload, item.path)}"`, 'IfErrors install_failed');
    }
    extract.push('!macroend', '!macro HybridRemove');
    for (const item of inventory) {
      const folder = path.posix.dirname(item.path);
      extract.push(`StrCpy $CheckPath "$INSTDIR${folder === '.' ? '' : '\\' + folder.replaceAll('/', '\\')}"`, 'Call un.CheckDirectory', `StrCpy $CheckPath "$INSTDIR\\${item.path.replaceAll('/', '\\')}"`, 'Call un.CheckRegularFile', `Delete "$INSTDIR\\${item.path.replaceAll('/', '\\')}"`);
    }
    const folders = [...new Set(inventory.flatMap(item => { const result = []; let folder = path.posix.dirname(item.path); while (folder !== '.') { result.push(folder); folder = path.posix.dirname(folder); } return result; }))].sort((a, b) => b.length - a.length);
    for (const folder of folders) extract.push(`RMDir "$INSTDIR\\${folder.replaceAll('/', '\\')}"`);
    extract.push('!macroend');
    const include = path.join(temporary, 'hybrid-payload.nsh');
    fs.writeFileSync(include, extract.join('\n') + '\n');
    const nsis = resolveNsis();
    const webview = verifyBootstrapper(runCmd(['node', 'scripts/hybrid/standard-webview.mjs'], repository, environment).trim());
    const compiled = path.join(temporary, artifactName);
    const agreement = path.join(temporary, 'hybrid-agreement.txt');
    fs.writeFileSync(agreement, '\uFEFF' + ['TERMS.md', 'PRIVACY.md', 'ACCEPTABLE-USE.md', 'CRYPTO-NOTICE.md', 'TRADEMARK.md', 'LICENSE']
      .map(name => fs.readFileSync(path.join(repository, name), 'utf8')).join('\r\n\r\n').replaceAll(/\r?\n/g, '\r\n'));
    process.stdout.write('Building the ordinary NSIS setup wizard...\n');
    runCmd([nsis.compiler, '/NOCONFIG', '/INPUTCHARSET', 'UTF8', '/V2', '/WX', `/DHYBRID_INCLUDE=${include}`, `/DHYBRID_OUTPUT=${compiled}`,
      `/DHYBRID_ICON=${path.join(repository, 'build/icon.ico')}`, `/DHYBRID_WEBVIEW_BOOTSTRAPPER=${webview}`, `/DHYBRID_VERSION=${configuration.version}`,
      `/DHYBRID_AGREEMENT=${agreement}`, `/DHYBRID_UPDATER=${updaterExecutable}`,
      `/DHYBRID_NUMERIC_VERSION=${toNumericVersion(configuration.version)}`, path.join(repository, 'scripts/hybrid/standard-installer.nsi')], temporary, { ...environment, TMP: temporary, TEMP: temporary });
    const final = sourceSeal();
    if (JSON.stringify(initial) !== JSON.stringify(final)) throw new Error('hybrid-build-source-changed');
    const setup = fs.readFileSync(compiled);
    fs.writeFileSync(output, setup, { flag: 'wx' });
    const files = [{ path: artifactName, size: setup.length, sha256: sha256(setup) }];
    const updateChannel = configuration.version.includes('-beta') ? 'beta' : 'stable';
    const report = { schemaVersion: 1, identifier: configuration.identifier, product: configuration.productName, version: configuration.version,
      runtime: 'tauri-rust', builtAt: new Date().toISOString(), source: repository, sourceSealSha256: sha256(Buffer.from(JSON.stringify(final))),
      executableSha256: sha256(bytes), frontend, payload: inventory, files, server: 'existing-standard-api', clientActivation: 'none', secretBundled: false,
      profileNamespace: 'zabor-desktop-hybrid', webviewBootstrapper: bootstrapper, appLocalVcRuntime: runtimeVersion, localTestingAllowed: true, fullReleaseAccepted: false, publication: 'not-performed',
      updaterArtifacts: true, updateChannel, updateManifest: 'zabor-hybrid-manifest.json', publisherSigned: false };
    fs.writeFileSync(path.join(outputRoot, 'hybrid-package-report.json'), JSON.stringify(report, null, 2) + '\n');
    fs.writeFileSync(path.join(outputRoot, 'SHA256SUMS'), files.map(item => `${item.sha256}  ${item.path}`).join('\n') + '\n');
    fs.writeFileSync(path.join(outputRoot, 'zabor-hybrid-manifest.json'), JSON.stringify({ manifestVersion: 1, identifier: configuration.identifier,
      channel: updateChannel, version: configuration.version, platform: 'win32', architecture: 'x64', dataSchema: 1, minimumDataSchema: 1, maximumDataSchema: 1,
      artifact: { name: artifactName, size: setup.length, sha256: sha256(setup) } }, null, 2) + '\n');
    verifyPackage();
    if (install) runCmd([output], repository, environment);
    return report;
  } finally {
    fs.rmSync(temporary, { recursive: true, force: true });
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const args = process.argv.slice(2);
    if (args.length === 1 && args[0] === '--help') process.stdout.write('build.bat [--check | --install | --installer-only | --verify-package]\nBuilds ZABOR, without publishing or touching stable/beta profiles.\n');
    else if (args.length === 1 && args[0] === '--check') process.stdout.write(JSON.stringify(checkBuild(), null, 2) + '\n');
    else if (args.length === 1 && args[0] === '--verify-package') process.stdout.write(JSON.stringify(verifyPackage(), null, 2) + '\n');
    else {
      if (args.some(arg => !['--install', '--installer-only'].includes(arg))) throw new Error('hybrid-build-arguments-rejected');
      process.stdout.write(JSON.stringify(build({ install: args.includes('--install'), installerOnly: args.includes('--installer-only') }), null, 2) + '\n');
    }
  } catch (error) {
    process.stderr.write((error.diagnostic ?? error.message) + '\n');
    process.exitCode = 1;
  }
}
