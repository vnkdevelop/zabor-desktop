import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import test from 'node:test';

const helper = String.raw`import hashlib
import json
from pathlib import Path
import os
import subprocess
import sys
import time

root = Path(sys.argv[1])
temporary = Path(sys.argv[2])
deadline = time.monotonic() + 155
deps = root / 'rust/target/debug/deps'
fingerprints = root / 'rust/target/debug/.fingerprint'
main = root / 'rust/target/debug/zabor-hybrid-prototype.exe'
original = hashlib.sha256(main.read_bytes()).digest() if main.exists() else None
libraries = list(deps.glob('libzabor_native-*.rlib'))
if not libraries:
    raise SystemExit('existing native library required; this check never builds the main executable')
native = max(libraries, key=lambda p: p.stat().st_mtime_ns)
native_hash = native.stem.removeprefix('libzabor_native-')
metadata = json.loads((fingerprints / ('zabor-native-' + native_hash) / 'lib-zabor_native.json').read_text())
needed = {name: fingerprint for _, name, _, fingerprint in metadata['deps'] if name in ['serde', 'serde_json', 'tokio', 'libwebrtc']}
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
if len(externs) != 5:
    raise SystemExit('cached native-media dependency surface required')
search = set()
for directory in [root / 'rust/target/debug/build', root / 'rust/target/webrtc-win-x64-a545de4', root / 'rust/target/onnxruntime-win-x64-1.31.1']:
    if directory.exists():
        search.update(p.parent for p in directory.rglob('*.lib'))
cargo_home = Path(os.environ.get('CARGO_HOME', str(Path.home() / '.cargo')))
search.update(cargo_home.glob('registry/src/*/windows_x86_64_msvc-*/lib'))
arguments = [str(root / 'src-tauri/src/stream_native_harness.rs'), '--crate-name', 'zabor_hybrid_stream_contract_tests', '--edition=2021', '--test', '-D', 'warnings', '-C', 'target-feature=+crt-static', '-C', 'debuginfo=1', '-L', 'dependency=' + str(deps)]
for name, library in externs.items():
    arguments.extend(['--extern', name + '=' + str(library)])
for directory in sorted(search):
    arguments.extend(['-L', 'native=' + str(directory)])
output = temporary / 'stream-contract-tests.exe'
arguments.extend(['-o', str(output)])
def invoke(program, values):
    process = subprocess.Popen(['cmd.exe', '/d', '/c', subprocess.list2cmdline([program] + values)], cwd=root, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors='replace')
    timed_out = False
    try:
        output, _ = process.communicate(timeout=max(0.1, deadline - time.monotonic()))
    except subprocess.TimeoutExpired:
        timed_out = True
        subprocess.run(['cmd.exe', '/d', '/c', 'taskkill', '/pid', str(process.pid), '/t', '/f'], check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        output, _ = process.communicate(timeout=10)
    for line in output.splitlines():
        if len(line) < 3000:
            print(line)
    if timed_out:
        print('owned-stream-test-timeout; original child tree terminated before temporary cleanup')
        return 124
    return process.returncode
response = temporary / 'rustc.args'
response.write_text('\n'.join(value.replace('\\', '/') for value in arguments), encoding='utf-8')
rustc = cargo_home / 'bin/rustc.exe'
code = invoke(str(rustc), ['@' + str(response)])
if code == 0:
    os.environ['PATH'] = str(root / 'rust/target/onnxruntime-win-x64-1.31.1/native') + os.pathsep + os.environ.get('PATH', '')
    code = invoke(str(output), ['--test-threads=1'])
if main.exists() and original != hashlib.sha256(main.read_bytes()).digest():
    raise SystemExit('main executable changed during scoped check')
raise SystemExit(code)
`;

test('cached original native library verifies stream contract with no main build or live capture', { timeout: 180000 }, () => {
  const directory = mkdtempSync(join(tmpdir(), 'zabor-hybrid-stream-tests-'));
  try {
    const script = join(directory, 'check.py');
    writeFileSync(script, helper);
    const result = spawnSync('cmd.exe', ['/d', '/c', 'python', script, resolve('.'), directory], { cwd: resolve('.'), encoding: 'utf8', timeout: 170000 });
    assert.equal(result.error, undefined, result.error?.message);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    const summary = result.stdout.match(/test result: ok\. (\d+) passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;/);
    assert.ok(summary && Number(summary[1]) >= 30, 'all current native stream tests ran');
    assert.match(result.stdout, /test stream_bridge::native_tests::tests::i420_receiver_delivery_packs_version2_planes_without_rgba_conversion \.\.\./);
  } finally {
    rmSync(directory, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
});
