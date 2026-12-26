import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const hash = bytes => crypto.createHash('sha256').update(bytes).digest('hex');

function quote(value) {
  if (typeof value !== 'string' || /["&|<>^%!\r\n]/.test(value)) throw new Error('native-library-unsafe-command');
  return `"${value}"`;
}

function run(arguments_, cwd, env, compiler = null) {
  const line = (compiler ? `call ${quote(compiler)} >nul && ` : '') + arguments_.map(quote).join(' ');
  const result = spawnSync(path.join(env.SystemRoot ?? env.SYSTEMROOT, 'System32/cmd.exe'), ['/d', '/s', '/c', `"${line}"`], {
    cwd, env, windowsHide: true, windowsVerbatimArguments: true, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024
  });
  if (result.error) throw result.error;
  return result;
}

function checked(arguments_, cwd, env, compiler) {
  const result = run(arguments_, cwd, env, compiler);
  if (result.status !== 0) {
    process.stderr.write(result.stdout + result.stderr);
    throw new Error('native-library-prerequisite-failed');
  }
  return result.stdout;
}

export function checkNativeLibrary({ standard = false } = {}) {
  if (process.platform !== 'win32') throw new Error('native-library-windows-required');
  const features = standard ? 'hybrid-standard,native-media,neural-dsp' : 'native-media,neural-dsp';
  const source = path.join(root, 'rust/crates/zabor-native');
  const files = [
    'rust/Cargo.lock', 'rust/Cargo.toml', 'rust/crates/zabor-native/Cargo.toml',
    'rust/crates/zabor-native/src/update_helper_tests.rs', 'rust/crates/zabor-native/src/update_host_tests.rs',
    'rust/crates/zabor-native/src/update_host_process.rs', 'rust/crates/zabor-native/update-helper/update_host_native.cpp',
    'rust/crates/zabor-native/update-helper/update_host_fixture.cpp'
  ];
  const seals = new Map(files.map(name => [name, hash(fs.readFileSync(path.join(root, name)))]));
  const allowed = new Set(['PATH', 'SYSTEMROOT', 'WINDIR', 'COMSPEC', 'USERPROFILE', 'HOMEDRIVE', 'HOMEPATH', 'APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP', 'PROGRAMFILES', 'PROGRAMFILES(X86)', 'PROGRAMW6432', 'PROGRAMDATA', 'ALLUSERSPROFILE', 'CARGO_HOME']);
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => allowed.has(key.toUpperCase())).map(([key, value]) => [key.toUpperCase() === 'PATH' ? 'PATH' : key, value]));
  env.PATH = path.dirname(process.execPath) + path.delimiter + env.PATH;
  const directory = fs.mkdtempSync(path.join(process.env.LOCALAPPDATA, 'Temp/hybrid-native-library-'));
  let result;
  try {
    const install = checked(['C:/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe', '-latest', '-prerelease', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-property', 'installationPath'], directory, env).trim();
    const compiler = path.join(install, 'VC/Auxiliary/Build/vcvars64.bat');
    if (!install || !fs.statSync(compiler).isFile()) throw new Error('native-library-msvc-required');
    const helperSource = path.join(source, 'update-helper/update_host_native.cpp');
    const compile = (output, input, definitions = [], links = []) => checked([
      'cl.exe', '/nologo', '/std:c++20', '/EHsc', '/W4', '/WX', '/MT', '/O2', ...definitions, input, `/Fe:${output}`,
      ...(links.length ? ['/link', ...links] : [])
    ], directory, env, compiler);
    const helper = path.join(directory, 'native-update-helper.exe');
    const acquisition = path.join(directory, 'native-host-acquisition.exe');
    const links = ['advapi32.lib', 'wintrust.lib', 'crypt32.lib', 'bcrypt.lib'];
    compile(helper, helperSource, [], links);
    compile(acquisition, helperSource, ['/DZABOR_HOST_TEST_ACQUISITION'], links);
    for (let mode = 0; mode < 5; mode++) {
      const target = path.join(directory, `fixture-${mode}.exe`);
      compile(target, path.join(source, 'update-helper/update_host_fixture.cpp'), [`/DFIXTURE_MODE=${mode}`]);
      env[`ZABOR_HOST_TEST_TARGET_${mode}`] = target;
    }
    const sandboxes = path.join(directory, 'sandboxes');
    fs.mkdirSync(sandboxes);
    env.ZABOR_UPDATE_TEST_DIRECTORY = sandboxes;
    env.ZABOR_UPDATE_TEST_HELPER = helper;
    env.ZABOR_HOST_TEST_ACQUISITION_HELPER = acquisition;
    env.PATH = path.join(root, 'rust/target/onnxruntime-win-x64-1.31.1/native') + path.delimiter + env.PATH;
    result = run([path.join(process.env.USERPROFILE, '.cargo/bin/cargo.exe'), 'test', '--manifest-path', 'rust/Cargo.toml', '-p', 'zabor-native', '--lib', '--no-default-features', '--features', features, '--locked', '--offline', '--', '--test-threads=1'], root, env);
    process.stdout.write(result.stdout);
    process.stderr.write(result.stderr);
    for (const [name, seal] of seals) if (hash(fs.readFileSync(path.join(root, name))) !== seal) throw new Error('native-library-source-changed');
    if (result.status !== 0) throw new Error('native-library-tests-failed');
  } finally {
    fs.rmSync(directory, { recursive: true });
  }
  return { featureComposition: features, helpers: 'original-static-crt-W4-WX', cleanup: true, installedAcceptance: false };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const standard = process.argv.length === 3 && process.argv[2] === '--standard';
    if (process.argv.length !== 2 && !standard) throw new Error('native-library-arguments-rejected');
    process.stdout.write(JSON.stringify(checkNativeLibrary({ standard })) + '\n');
  } catch (error) {
    process.stderr.write(`${error.message}\n`);
    process.exitCode = 1;
  }
}
