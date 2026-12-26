import ctypes
import json
import re
import sys
from ctypes import wintypes
from pathlib import Path

root = Path(__file__).resolve().parents[2]
expected_image = str((root / "node_modules/electron/dist/electron.exe").resolve()).lower()
expected_script = str(root / "scripts/hybrid/capture-fixture.cjs").lower()
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
user = ctypes.WinDLL("user32", use_last_error=True)
native = ctypes.WinDLL("ntdll", use_last_error=True)
kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel.OpenProcess.restype = wintypes.HANDLE
kernel.CloseHandle.argtypes = [wintypes.HANDLE]
kernel.QueryFullProcessImageNameW.argtypes = [wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)]
kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
user.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
native.NtQueryInformationProcess.argtypes = [wintypes.HANDLE, wintypes.ULONG, ctypes.c_void_p, wintypes.ULONG, ctypes.POINTER(wintypes.ULONG)]

class UnicodeString(ctypes.Structure):
    _fields_ = [("Length", wintypes.USHORT), ("MaximumLength", wintypes.USHORT), ("Buffer", ctypes.c_void_p)]

def owned(window):
    title = ctypes.create_unicode_buffer(256)
    user.GetWindowTextW(window, title, len(title))
    match = re.fullmatch(r"zabor-hybrid-capture-([a-f0-9]{32})", title.value)
    if not match:
        return None
    pid = wintypes.DWORD()
    user.GetWindowThreadProcessId(window, ctypes.byref(pid))
    handle = kernel.OpenProcess(0x1000 | 0x100000, False, pid.value)
    if not handle:
        return None
    image = ctypes.create_unicode_buffer(32768)
    length = wintypes.DWORD(len(image))
    buffer = ctypes.create_string_buffer(65536)
    needed = wintypes.ULONG()
    if not kernel.QueryFullProcessImageNameW(handle, 0, image, ctypes.byref(length)) or image.value.lower() != expected_image or native.NtQueryInformationProcess(handle, 60, buffer, len(buffer), ctypes.byref(needed)) != 0:
        kernel.CloseHandle(handle)
        return None
    command = UnicodeString.from_buffer(buffer)
    start = ctypes.addressof(buffer)
    if not command.Buffer or command.Buffer < start or command.Buffer + command.Length > start + len(buffer) or command.Length % 2:
        kernel.CloseHandle(handle)
        return None
    line = ctypes.wstring_at(command.Buffer, command.Length // 2).lower()
    if expected_script not in line or "--capture-fixture=" + match.group(1) not in line:
        kernel.CloseHandle(handle)
        return None
    return handle, {"windowId": str(window), "pid": pid.value, "title": title.value}

if sys.argv[1:] == ["--list-owned"]:
    results = []
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def visit(window, _parameter):
        item = owned(window)
        if item:
            kernel.CloseHandle(item[0])
            results.append(item[1])
        return True
    callback = callback_type(visit)
    user.EnumWindows(callback, 0)
    print(json.dumps(results))
elif len(sys.argv) == 3 and sys.argv[1].isdigit() and re.fullmatch(r"zabor-hybrid-capture-[a-f0-9]{32}", sys.argv[2]):
    item = owned(int(sys.argv[1]))
    if item is None:
        raise SystemExit("owned-fixture-window-unavailable")
    handle, information = item
    try:
        if information["title"] != sys.argv[2]:
            raise SystemExit("owned-fixture-title-mismatch")
        if not user.PostMessageW(int(sys.argv[1]), 0x0010, 0, 0) or kernel.WaitForSingleObject(handle, 10000) != 0:
            raise SystemExit("owned-fixture-shutdown-timeout")
        print(json.dumps({"fixtureExited": True}))
    finally:
        kernel.CloseHandle(handle)
else:
    raise SystemExit("expected-owned-fixture-window-and-title")
