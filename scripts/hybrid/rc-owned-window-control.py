import ctypes
from ctypes import wintypes as w
import json
import re
import sys
from pathlib import Path

if len(sys.argv) != 3 or not re.fullmatch(r"zabor-hybrid-stream-client-[a-f0-9]{32}", sys.argv[1]) or sys.argv[2] not in {"focus", "inspect"}:
    raise SystemExit("exact-owned-rc-window-required")
user = ctypes.WinDLL("user32", use_last_error=True)
kernel = ctypes.WinDLL("kernel32", use_last_error=True)
callback_type = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
user.EnumWindows.argtypes = [callback_type, w.LPARAM]
user.GetWindowTextW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
user.GetClassNameW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
user.GetWindowThreadProcessId.argtypes = [w.HWND, ctypes.POINTER(w.DWORD)]
user.GetForegroundWindow.restype = w.HWND
user.SetForegroundWindow.argtypes = [w.HWND]
user.ShowWindow.argtypes = [w.HWND, ctypes.c_int]
user.IsIconic.argtypes = [w.HWND]
user.GetClipCursor.argtypes = [ctypes.POINTER(w.RECT)]
user.GetWindowRect.argtypes = [w.HWND, ctypes.POINTER(w.RECT)]
user.IsWindowVisible.argtypes = [w.HWND]
user.IsWindowEnabled.argtypes = [w.HWND]
user.GetThreadDesktop.argtypes = [w.DWORD]
user.GetThreadDesktop.restype = w.HANDLE
user.OpenInputDesktop.argtypes = [w.DWORD, w.BOOL, w.DWORD]
user.OpenInputDesktop.restype = w.HANDLE
user.GetUserObjectInformationW.argtypes = [w.HANDLE, ctypes.c_int, w.LPVOID, w.DWORD, ctypes.POINTER(w.DWORD)]
user.CloseDesktop.argtypes = [w.HANDLE]
kernel.GetCurrentThreadId.restype = w.DWORD
kernel.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
kernel.OpenProcess.restype = w.HANDLE
kernel.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, ctypes.POINTER(w.DWORD)]
kernel.CloseHandle.argtypes = [w.HANDLE]
matches = []

@callback_type
def visit(window, _):
    title = ctypes.create_unicode_buffer(len(sys.argv[1]) + 2)
    user.GetWindowTextW(window, title, len(title))
    if title.value == sys.argv[1]:
        matches.append(window)
    return True


def desktop_name(desktop):
    name = ctypes.create_unicode_buffer(256)
    required = w.DWORD()
    return name.value if desktop and user.GetUserObjectInformationW(desktop, 2, ctypes.byref(name), ctypes.sizeof(name), ctypes.byref(required)) else None

if not user.EnumWindows(visit, 0) or len(matches) != 1:
    raise SystemExit("owned-rc-window-not-unique")
window = matches[0]
pid = w.DWORD()
thread = user.GetWindowThreadProcessId(window, ctypes.byref(pid))
process = kernel.OpenProcess(0x1000, False, pid.value)
if not process:
    raise SystemExit("owned-rc-process-unavailable")
try:
    image = ctypes.create_unicode_buffer(32768)
    size = w.DWORD(len(image))
    expected = Path(__file__).resolve().parents[2] / "rust/target/debug/zabor-hybrid-prototype.exe"
    if not kernel.QueryFullProcessImageNameW(process, 0, image, ctypes.byref(size)) or Path(image.value).resolve() != expected:
        raise SystemExit("owned-rc-process-image-mismatch")
finally:
    kernel.CloseHandle(process)

input_handle = user.OpenInputDesktop(0, False, 0x0001)
try:
    input_desktop = desktop_name(input_handle)
finally:
    if input_handle:
        user.CloseDesktop(input_handle)
own_desktop = desktop_name(user.GetThreadDesktop(thread))
interactive = input_desktop is not None and input_desktop == own_desktop == desktop_name(user.GetThreadDesktop(kernel.GetCurrentThreadId()))
focus_requested = None
if sys.argv[2] == "focus" and interactive:
    if user.IsIconic(window):
        user.ShowWindow(window, 9)
    focus_requested = bool(user.SetForegroundWindow(window))

indicators = []

@callback_type
def visit_indicator(candidate, _):
    owner = w.DWORD()
    user.GetWindowThreadProcessId(candidate, ctypes.byref(owner))
    if owner.value == pid.value:
        class_name = ctypes.create_unicode_buffer(256)
        user.GetClassNameW(candidate, class_name, len(class_name))
        if class_name.value == "ZaborHybridNativeControlIndicator":
            title = ctypes.create_unicode_buffer(256)
            user.GetWindowTextW(candidate, title, len(title))
            indicators.append({"title": title.value, "window": str(candidate), "visible": bool(user.IsWindowVisible(candidate))})
    return True

rect = w.RECT()
clip = w.RECT()
if not user.EnumWindows(visit_indicator, 0) or not user.GetWindowRect(window, ctypes.byref(rect)) or not user.GetClipCursor(ctypes.byref(clip)):
    raise SystemExit("owned-rc-window-metrics-unavailable")
foreground = user.GetForegroundWindow()
print(json.dumps({"ownedWindow": str(window), "foreground": foreground == window,
    "foregroundPresent": bool(foreground), "focusRequested": focus_requested, "inputDesktopMatches": interactive,
    "visible": bool(user.IsWindowVisible(window)), "minimized": bool(user.IsIconic(window)), "enabled": bool(user.IsWindowEnabled(window)),
    "windowRect": [rect.left, rect.top, rect.right, rect.bottom],
    "clipRect": [clip.left, clip.top, clip.right, clip.bottom], "indicators": indicators}))
