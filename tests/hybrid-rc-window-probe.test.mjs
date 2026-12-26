import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { resolve } from 'node:path';
import test from 'node:test';

const source = name => readFileSync(new URL(`../${name}`, import.meta.url), 'utf8');

test('passive native window probe rejects missing or extra admission before compiling or opening windows', () => {
  for (const arguments_ of [[], ['--local-rc-window-probe', '--accept'], ['--local-rc-window-probe=1']]) {
    const result = spawnSync('cmd.exe', ['/d', '/c', 'python', resolve('scripts/hybrid/rc-window-probe.py'), ...arguments_], { encoding: 'utf8', timeout: 10000 });
    assert.equal(result.error, undefined);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /rc-window-probe-arguments-rejected/);
  }
});

test('passive probe uses original native window and surface code without claiming ACK frame cursor or worker acceptance', () => {
  const runner = source('scripts/hybrid/rc-window-probe.py');
  const probe = source('rust/crates/zabor-desktop-platform/probes/rc_window_probe.rs');
  assert.match(runner, /sys\.argv\[1:\] != \["--local-rc-window-probe"\]/);
  assert.match(runner, /matching-cached-windows-dpi-required/);
  assert.match(runner, /rust\/crates\/zabor-input\/src\/lib\.rs", "--crate-name", "zabor_input", "--crate-type=rlib"/);
  assert.match(runner, /"zabor_input=" \+ str\(current_input\)/);
  assert.match(runner, /"-D", "warnings", "-D", "unsafe-op-in-unsafe-fn"/);
  assert.match(runner, /source-or-main-changed/);
  assert.match(runner, /binary-admission-failed/);
  assert.match(runner, /report-boundary-invalid/);
  assert.match(runner, /TemporaryDirectory/);
  assert.match(runner, /"taskkill", "\/pid", str\(process\.pid\), "\/t", "\/f"/);
  assert.match(probe, /use zabor_desktop_platform::rc_window/);
  assert.match(probe, /HostSurface::attach_hidden/);
  assert.match(probe, /PassiveHostWindow::attach_hidden/);
  for (const boundary of ['cursorTested', 'requestAckFrameTested', 'originalWorkerReleaseTested', 'nativeRcAcceptance', 'installedAcceptance']) {
    assert.ok(probe.includes(`\\"${boundary}\\":false`));
  }
  assert.match(probe, /manual-fixture-not-capture/);
  assert.doesNotMatch(probe, /SetForegroundWindow|ClipCursor|SendInput|SetCursorPos|VoiceSession|ViewerRequest|HostBinding/);
  assert.doesNotMatch(runner, /cargo\.exe|["']\.env|ZABOR_SSH|Popen\([^\n]*shell=True/);
});
