import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import test from 'node:test';

const helper = String.raw`import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys

root = Path(sys.argv[1])
temporary = Path(sys.argv[2])
deps = root / 'rust/target/debug/deps'
fingerprints = root / 'rust/target/debug/.fingerprint'
main = root / 'rust/target/debug/zabor-hybrid-prototype.exe'
original = hashlib.sha256(main.read_bytes()).digest() if main.exists() else None
cargo_home = Path(os.environ.get('CARGO_HOME', str(Path.home() / '.cargo')))
rustc = cargo_home / 'bin/rustc.exe'
def metadata(library, name):
    return json.loads((fingerprints / (name.replace('_', '-') + '-' + library.stem.rsplit('-', 1)[1]) / ('lib-' + name + '.json')).read_text())
libraries = [p for p in deps.glob('libzabor_native-*.rlib') if 'native-media' in metadata(p, 'zabor_native')['features'] and 'native-ui' not in metadata(p, 'zabor_native')['features']]
if not libraries:
    raise SystemExit('cached current native-media library required; never builds main executable')
native = max(libraries, key=lambda p: p.stat().st_mtime_ns)
needed = {name: fingerprint for _, name, _, fingerprint in metadata(native, 'zabor_native')['deps'] if name in ['serde', 'serde_json', 'tokio', 'libwebrtc', 'zabor_input']}
externs = {'zabor_native': native}
for name, expected in needed.items():
    for directory in fingerprints.iterdir():
        value = directory / ('lib-' + name)
        if not value.is_file():
            continue
        try:
            actual = int.from_bytes(bytes.fromhex(value.read_text().strip()), 'little')
        except ValueError:
            continue
        crate_hash = directory.name.rsplit('-', 1)[1]
        library = deps / ('lib' + name + '-' + crate_hash + '.rlib')
        if actual == expected and library.exists():
            externs[name] = library
            break
    if name not in externs:
        raise SystemExit('matching cached dependency required: ' + name)
windows = [p for p in deps.glob('libwindows-*.rlib') if 'Win32_UI_HiDpi' in metadata(p, 'windows')['features']]
window = max(windows, key=lambda p: p.stat().st_mtime_ns)
uuids = [p for p in deps.glob('libuuid-*.rlib') if 'v4' in metadata(p, 'uuid')['features']]
externs['uuid'] = max(uuids, key=lambda p: p.stat().st_mtime_ns)
search = set()
for directory in [root / 'rust/target/debug/build', root / 'rust/target/webrtc-win-x64-a545de4', root / 'rust/target/onnxruntime-win-x64-1.31.1']:
    if directory.exists():
        search.update(p.parent for p in directory.rglob('*.lib'))
search.update(cargo_home.glob('registry/src/*/windows_x86_64_msvc-*/lib'))
def compile(arguments, response_name):
    response = temporary / response_name
    response.write_text('\n'.join(str(value).replace('\\', '/') for value in arguments), encoding='utf-8')
    result = subprocess.run(['cmd.exe', '/d', '/c', subprocess.list2cmdline([str(rustc), '@' + str(response)])], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors='replace')
    print(result.stdout)
    if result.returncode:
        raise SystemExit(result.returncode)
platform_source = temporary / 'rc-platform.rs'
platform_source.write_text('#[path = "' + (root / 'rust/crates/zabor-desktop-platform/src/rc_window.rs').as_posix() + '"]\npub mod rc_window;\n', encoding='utf-8')
platform = temporary / 'libzabor_desktop_platform_rc.rlib'
compile([platform_source, '--crate-name', 'zabor_desktop_platform', '--edition=2021', '--crate-type=rlib', '-D', 'warnings', '-D', 'unsafe-op-in-unsafe-fn', '-C', 'metadata=rc_owned_source_fixture', '-C', 'target-feature=+crt-static', '-L', 'dependency=' + str(deps), '--extern', 'windows=' + str(window), '-o', platform], 'platform.args')
externs['zabor_desktop_platform'] = platform
arguments = [root / 'src-tauri/src/rc_native_tests.rs', '--crate-name', 'zabor_hybrid_rc_native_tests', '--edition=2021', '--test', '-D', 'warnings', '-C', 'target-feature=+crt-static', '-C', 'debuginfo=1', '-L', 'dependency=' + str(deps)]
for name, library in externs.items():
    arguments.extend(['--extern', name + '=' + str(library)])
for directory in sorted(search):
    arguments.extend(['-L', 'native=' + str(directory)])
output = temporary / 'rc-native-tests.exe'
arguments.extend(['-o', output])
compile(arguments, 'tests.args')
os.environ['PATH'] = str(root / 'rust/target/onnxruntime-win-x64-1.31.1/native') + os.pathsep + os.environ.get('PATH', '')
result = subprocess.run(['cmd.exe', '/d', '/c', subprocess.list2cmdline([str(output), '--test-threads=1'])], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors='replace')
print(result.stdout)
if main.exists() and original != hashlib.sha256(main.read_bytes()).digest():
    raise SystemExit('main executable changed during scoped RC check')
raise SystemExit(result.returncode)
`;

test('strict source compilation and original RC dispatcher/cleanup tests do not build main, open GUI or inject host input', { timeout: 180000 }, () => {
  const directory = mkdtempSync(join(tmpdir(), 'zabor-hybrid-rc-tests-'));
  try {
    const script = join(directory, 'check.py');
    writeFileSync(script, helper);
    const result = spawnSync('cmd.exe', ['/d', '/c', 'python', script, resolve('.'), directory], { cwd: resolve('.'), encoding: 'utf8', timeout: 170000 });
    assert.equal(result.error, undefined, result.error?.message);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    assert.match(result.stdout, /test result: ok\. 18 passed/);
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
});
