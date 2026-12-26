import ctypes
from ctypes import wintypes
import re
import sys

title = sys.argv[1] if len(sys.argv) == 2 else ''
if not re.fullmatch(r'zabor-hybrid-stream-client-[a-f0-9]{32}', title):
    raise SystemExit('exact-stream-fixture-title-required')
user = ctypes.WinDLL('user32', use_last_error=True)
callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user.EnumWindows.argtypes = [callback_type, wintypes.LPARAM]
user.EnumWindows.restype = wintypes.BOOL
user.GetWindowTextLengthW.argtypes = [wintypes.HWND]
user.GetWindowTextLengthW.restype = ctypes.c_int
user.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetWindowTextW.restype = ctypes.c_int
user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user.PostMessageW.restype = wintypes.BOOL
matches = []

@callback_type
def visit(window, _):
    length = user.GetWindowTextLengthW(window)
    if length < 1 or length > 4096:
        return True
    buffer = ctypes.create_unicode_buffer(length + 1)
    user.GetWindowTextW(window, buffer, length + 1)
    if buffer.value == title:
        matches.append(window)
    return True

if not user.EnumWindows(visit, 0):
    raise SystemExit('stream-fixture-enumeration-failed')
if len(matches) > 1:
    raise SystemExit('ambiguous-stream-fixture-window')
if matches and not user.PostMessageW(matches[0], 0x0010, 0, 0):
    raise SystemExit('stream-fixture-close-failed')
