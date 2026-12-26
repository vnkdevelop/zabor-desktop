import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

if sys.argv[1:] != ["--local-rc-window-probe"]:
    raise SystemExit("rc-window-probe-arguments-rejected")
if sys.platform != "win32":
    raise SystemExit("rc-window-probe-windows-required")

root = Path(__file__).resolve().parents[2]
deps = root / "rust/target/debug/deps"
fingerprints = root / "rust/target/debug/.fingerprint"
allowed = {"PATH", "SYSTEMROOT", "WINDIR", "COMSPEC", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMDATA", "ALLUSERSPROFILE", "CARGO_HOME"}
environment = {key: value for key, value in os.environ.items() if key.upper() in allowed}
cargo = Path(environment.get("CARGO_HOME", str(Path.home() / ".cargo")))
rustc = cargo / "bin/rustc.exe"
deadline = time.monotonic() + 90

def seal(path):
    return {"bytes": path.stat().st_size, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}

def metadata(library, name):
    return json.loads((fingerprints / (name.replace("_", "-") + "-" + library.stem.rsplit("-", 1)[1]) / ("lib-" + name + ".json")).read_text())

inputs = sorted(deps.glob("libzabor_input-*.rlib"), key=lambda path: path.stat().st_mtime_ns, reverse=True)
if not inputs:
    raise SystemExit("rc-window-probe-cached-input-required")
input_library = inputs[0]
needed = {name: fingerprint for _, name, _, fingerprint in metadata(input_library, "zabor_input")["deps"] if name in {"windows", "thiserror"}}
externs = {}
for name, expected in needed.items():
    for directory in fingerprints.glob(name + "-*"):
        fingerprint = directory / ("lib-" + name)
        candidate = deps / ("lib" + name + "-" + directory.name.rsplit("-", 1)[1] + ".rlib")
        if fingerprint.is_file() and candidate.is_file() and int.from_bytes(bytes.fromhex(fingerprint.read_text().strip()), "little") == expected:
            externs[name] = candidate
            break
windows = externs.get("windows")
if len(externs) != 2 or windows is None or "Win32_UI_HiDpi" not in metadata(windows, "windows")["features"]:
    raise SystemExit("rc-window-probe-matching-cached-windows-dpi-required")

sources = ["rust/crates/zabor-desktop-platform/src/rc_window.rs", "rust/crates/zabor-desktop-platform/probes/rc_window_probe.rs", "rust/crates/zabor-input/src/desktop.rs", "rust/crates/zabor-input/src/desktop/native.rs", "rust/crates/zabor-input/src/lib.rs", "rust/crates/zabor-input/src/protocol.rs", "rust/crates/zabor-input/src/native.rs", "scripts/hybrid/rc-window-probe.py"]
source_seals = {name: seal(root / name) for name in sources}
main = root / "rust/target/debug/zabor-hybrid-prototype.exe"
main_seal = seal(main) if main.is_file() else None

def invoke(arguments, expected_status=0):
    process = subprocess.Popen(["cmd.exe", "/d", "/c", subprocess.list2cmdline([str(value) for value in arguments])], cwd=root, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace")
    try:
        output, _ = process.communicate(timeout=max(0.1, deadline - time.monotonic()))
    except subprocess.TimeoutExpired:
        subprocess.run(["cmd.exe", "/d", "/c", "taskkill", "/pid", str(process.pid), "/t", "/f"], env=environment, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
        process.communicate(timeout=10)
        raise SystemExit("rc-window-probe-owned-child-timeout")
    if process.returncode != expected_status:
        for line in output.splitlines():
            if len(line) < 3000:
                print(line, file=sys.stderr)
        raise SystemExit("rc-window-probe-command-failed")
    return output

report = None
with tempfile.TemporaryDirectory(prefix="zabor-hybrid-rc-window-") as directory:
    temporary = Path(directory)
    platform_source = temporary / "platform.rs"
    platform_source.write_text('#[path = "' + (root / sources[0]).as_posix() + '"]\npub mod rc_window;\n', encoding="utf-8")
    platform = temporary / "libzabor_desktop_platform.rlib"
    common = ["--edition=2021", "-D", "warnings", "-D", "unsafe-op-in-unsafe-fn", "-C", "target-feature=+crt-static", "-L", "dependency=" + str(deps), "--extern", "windows=" + str(windows)]
    def compile(arguments, name):
        response = temporary / name
        response.write_text("\n".join(str(value).replace("\\", "/") for value in arguments), encoding="utf-8")
        invoke([rustc, "@" + str(response)])
    compile([platform_source, "--crate-name", "zabor_desktop_platform", "--crate-type=rlib", *common, "-o", platform], "platform.args")
    current_input = temporary / "libzabor_input.rlib"
    compile([root / "rust/crates/zabor-input/src/lib.rs", "--crate-name", "zabor_input", "--crate-type=rlib", *common,
             "--extern", "thiserror=" + str(externs["thiserror"]), "-o", current_input], "input.args")
    executable = temporary / "rc-window-probe.exe"
    compile([root / sources[1], "--crate-name", "zabor_hybrid_rc_window_probe", *common, "--extern", "zabor_desktop_platform=" + str(platform), "--extern", "zabor_input=" + str(current_input), "-o", executable], "probe.args")
    denied = invoke([executable], expected_status=2)
    if denied.strip() != "rc-window-probe-arguments-rejected":
        raise SystemExit("rc-window-probe-binary-admission-failed")
    result = json.loads(invoke([executable, "--local-rc-window-probe"]))
    if result.get("scope") != "passive-owned-win32-primitives" or result.get("foregroundUnchanged") is not True or result.get("nativeSurfaceCleanup") is not True or any(result.get(key) is not False for key in ["cursorTested", "requestAckFrameTested", "originalWorkerReleaseTested", "nativeRcAcceptance", "installedAcceptance"]):
        raise SystemExit("rc-window-probe-report-boundary-invalid")
    if any(seal(root / name) != value for name, value in source_seals.items()) or (seal(main) if main.is_file() else None) != main_seal:
        raise SystemExit("rc-window-probe-source-or-main-changed")
    report = {**result, "sourceSeals": source_seals, "probeExecutable": seal(executable), "currentInput": seal(current_input),
              "cachedDependencySeals": {name: seal(path) for name, path in externs.items()}, "binaryAdmissionRejected": True, "mainUnchanged": True, "temporaryArtifactsRemoved": False}
report["temporaryArtifactsRemoved"] = True
print(json.dumps(report, indent=2))
