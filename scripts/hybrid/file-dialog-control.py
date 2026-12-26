import ctypes
import json
import os
import re
import sys
import sqlite3
import hashlib
import threading
import time
from ctypes import wintypes as w
from pathlib import Path

root = Path(__file__).resolve().parents[2]
expected_image = root / "rust" / "target" / "debug" / "zabor-hybrid-prototype.exe"
actions = {"inspect", "cancel", "select-source", "select-destination", "select-transfer-source", "select-incoming-destination", "select-held-incoming-destination", "hold-incoming-metadata"}
held_metadata = len(sys.argv) == 5 and sys.argv[1] == "hold-incoming-metadata" and re.fullmatch(r"[a-f0-9]{32}", sys.argv[4])
if (len(sys.argv) != 4 and not held_metadata) or sys.argv[1] not in actions or not sys.argv[2].isdigit() or not re.fullmatch(r"[a-f0-9]{32}", sys.argv[3]) or (sys.argv[1] == "hold-incoming-metadata" and not held_metadata):
    raise SystemExit("owned-file-dialog-admission-required")
action, parent_pid, fixture_id = sys.argv[1], int(sys.argv[2]), sys.argv[3]
fixture = Path(os.environ["LOCALAPPDATA"]) / "Temp" / ("zabor-hybrid-persistent-" + fixture_id)
if fixture.is_symlink() or fixture.is_junction() or not fixture.is_dir() or (fixture / "owned.fixture").read_text() != fixture_id:
    raise SystemExit("owned-file-dialog-fixture-required")

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
user = ctypes.WinDLL("user32", use_last_error=True)

class ProcessEntry(ctypes.Structure):
    _fields_ = [("size", w.DWORD), ("usage", w.DWORD), ("pid", w.DWORD), ("heap", ctypes.c_size_t), ("module", w.DWORD), ("threads", w.DWORD), ("parent", w.DWORD), ("priority", w.LONG), ("flags", w.DWORD), ("exe", w.WCHAR * 260)]

kernel.CreateToolhelp32Snapshot.argtypes = [w.DWORD, w.DWORD]
kernel.CreateToolhelp32Snapshot.restype = w.HANDLE
kernel.Process32FirstW.argtypes = [w.HANDLE, ctypes.POINTER(ProcessEntry)]
kernel.Process32NextW.argtypes = [w.HANDLE, ctypes.POINTER(ProcessEntry)]
kernel.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
kernel.OpenProcess.restype = w.HANDLE
kernel.QueryFullProcessImageNameW.argtypes = [w.HANDLE, w.DWORD, w.LPWSTR, ctypes.POINTER(w.DWORD)]
kernel.CloseHandle.argtypes = [w.HANDLE]
user.GetWindowThreadProcessId.argtypes = [w.HWND, ctypes.POINTER(w.DWORD)]
user.GetClassNameW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
user.GetWindowTextW.argtypes = [w.HWND, w.LPWSTR, ctypes.c_int]
user.GetWindow.argtypes = [w.HWND, w.UINT]
user.GetWindow.restype = w.HWND
user.GetPropW.argtypes = [w.HWND, w.LPCWSTR]
user.GetPropW.restype = w.HANDLE
user.IsWindowVisible.argtypes = [w.HWND]
user.IsWindowEnabled.argtypes = [w.HWND]
user.IsWindow.argtypes = [w.HWND]
user.GetDlgCtrlID.argtypes = [w.HWND]
user.GetDlgItem.argtypes = [w.HWND, ctypes.c_int]
user.GetDlgItem.restype = w.HWND
user.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
user.SendMessageTimeoutW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT, ctypes.POINTER(ctypes.c_size_t)]
user.SendMessageTimeoutW.restype = ctypes.c_ssize_t
callback = ctypes.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
user.EnumWindows.argtypes = [callback, w.LPARAM]
user.EnumChildWindows.argtypes = [w.HWND, callback, w.LPARAM]

owned = []
snapshot = kernel.CreateToolhelp32Snapshot(2, 0)
if snapshot == ctypes.c_void_p(-1).value:
    raise SystemExit("owned-file-dialog-process-query-failed")
try:
    entry = ProcessEntry()
    entry.size = ctypes.sizeof(entry)
    more = kernel.Process32FirstW(snapshot, ctypes.byref(entry))
    while more:
        if entry.parent == parent_pid and entry.exe == expected_image.name:
            process = kernel.OpenProcess(0x1000, False, entry.pid)
            if process:
                try:
                    image = ctypes.create_unicode_buffer(32768)
                    size = w.DWORD(len(image))
                    if kernel.QueryFullProcessImageNameW(process, 0, image, ctypes.byref(size)) and Path(image.value) == expected_image:
                        owned.append(entry.pid)
                finally:
                    kernel.CloseHandle(process)
        more = kernel.Process32NextW(snapshot, ctypes.byref(entry))
finally:
    kernel.CloseHandle(snapshot)
if len(owned) != 1:
    raise SystemExit("owned-file-dialog-process-required")
pid = owned[0]

def window_pid(window):
    value = w.DWORD()
    user.GetWindowThreadProcessId(window, ctypes.byref(value))
    return value.value

def window_class(window):
    value = ctypes.create_unicode_buffer(128)
    user.GetClassNameW(window, value, len(value))
    return value.value

owners = []
def owner_window(window, parameter):
    if window_pid(window) == pid and user.GetPropW(window, "ZABOR.Hybrid.FileDialog.Owner"):
        owners.append(window)
    return True

user.EnumWindows(callback(owner_window), 0)
if len(owners) != 1:
    raise SystemExit("owned-file-dialog-window-required")
owner = owners[0]
cookie = user.GetPropW(owner, "ZABOR.Hybrid.FileDialog.Owner")
if held_metadata:
    database = fixture / "roaming" / "zabor-desktop-hybrid-private" / "native-profile" / "chat.sqlite3"
    for selected in [database, *database.parents]:
        if selected.is_symlink() or selected.is_junction():
            raise SystemExit("owned-incoming-metadata-reparse-denied")
        if selected == fixture:
            break
    if not database.is_file():
        raise SystemExit("owned-incoming-metadata-database-required")
    query = "SELECT json_extract(body,'$.file.name'),json_extract(body,'$.file.size'),json_extract(body,'$.file.sha256'),json_extract(body,'$.file.storedName'),json_extract(body,'$.file.savedPath'),json_extract(body,'$.file.transferState') FROM messages WHERE id=? AND owner=? AND conversation=? AND json_extract(body,'$.kind')='file' AND json_extract(body,'$.senderId')=?"
    parameters = (sys.argv[4], "fixture-fixture_peer", "fixture-owner", "fixture-owner")
    expected = ("owned-transfer-source.bin", 16 * 1024 * 1024, hashlib.sha256(b"a" * (16 * 1024 * 1024)).hexdigest())
    released = threading.Event()
    commands = []
    def release_command():
        commands.append(sys.stdin.readline().strip())
        released.set()
    threading.Thread(target=release_command, daemon=True).start()
    deadline = time.monotonic() + 30
    connection = None
    while time.monotonic() < deadline:
        if released.is_set():
            print(json.dumps({"metadataNotAcquired": True, "rowsChanged": False}), flush=True)
            raise SystemExit(0)
        if window_pid(owner) != pid or user.GetPropW(owner, "ZABOR.Hybrid.FileDialog.Owner") != cookie or (fixture / "owned.fixture").read_text() != fixture_id:
            raise SystemExit("owned-incoming-metadata-owner-retired")
        reader = sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=1)
        try:
            row = reader.execute(query, parameters).fetchone()
        finally:
            reader.close()
        if row and row[:3] == expected and row[4] is not None:
            raise SystemExit("owned-incoming-metadata-checkpoint-missed")
        if row and row[:3] == expected and row[3] and row[4] is None and row[5] == "available":
            candidate = sqlite3.connect(database.as_uri() + "?mode=rw", uri=True, timeout=1)
            try:
                candidate.execute("BEGIN IMMEDIATE")
                row = candidate.execute(query, parameters).fetchone()
                if not row or row[:3] != expected or not row[3] or row[4] is not None or row[5] != "available":
                    raise RuntimeError("owned-incoming-metadata-admission-missed")
                connection = candidate
                break
            except BaseException:
                candidate.close()
                raise
        time.sleep(0.002)
    if connection is None:
        print(json.dumps({"metadataCheckpointMissed": True, "rowFound": bool(row), "sourceMetadataMatches": bool(row and row[:3] == expected), "cached": bool(row and row[3]), "saved": bool(row and row[4]), "state": row[5] if row and row[5] in ("available", "transferring", "missing", "failed", "deleted") else None}), flush=True)
        raise SystemExit("owned-incoming-metadata-checkpoint-missed")
    try:
        print(json.dumps({"ownedProcess": True, "ownedWebViewOwner": True, "metadataHeld": True, "rowsChanged": False, "fileBytesWrittenByController": False}), flush=True)
        if not released.wait(20) or commands != ["release"]:
            raise RuntimeError("owned-incoming-metadata-release-required")
    finally:
        connection.execute("ROLLBACK")
        connection.close()
        print(json.dumps({"metadataReleased": True, "rowsChanged": False}), flush=True)
    raise SystemExit(0)
dialogs = []
def modal_window(window, parameter):
    if window_pid(window) == pid and user.GetWindow(window, 4) == owner and user.IsWindowVisible(window) and window_class(window) == "#32770":
        dialogs.append(window)
    return True

user.EnumWindows(callback(modal_window), 0)
if len(dialogs) > 1:
    raise SystemExit("owned-file-dialog-ambiguous-window")
if action == "inspect":
    saved = []
    database = fixture / "roaming" / "zabor-desktop-hybrid-private" / "native-profile" / "chat.sqlite3"
    if database.is_file() and not database.is_symlink():
        connection = sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)
        try:
            rows = connection.execute("SELECT json_extract(body,'$.file.savedPath') FROM messages WHERE owner IN (?,?) AND conversation IN (?,?,?) AND json_extract(body,'$.kind')='file'", ("fixture-owner", "fixture-fixture_peer", "fixture-fixture_friend", "fixture-owner", "fixture-fixture_peer")).fetchall()
        finally:
            connection.close()
        for (value,) in rows:
            if value:
                selected = Path(value)
                saved.append({"insideOwnedRoot": selected.parent == fixture, "expectedDestination": selected in (fixture / "owned-target.bin", fixture / "owned-incoming.bin", fixture / "owned-held.bin"), "sourceDestination": selected == fixture / "owned-source.bin"})
    print(json.dumps({"ownedProcess": True, "ownedWebViewOwner": True, "dialogPresent": bool(dialogs), "ownerDisabled": not bool(user.IsWindowEnabled(owner)), "savedDestinations": saved}))
    raise SystemExit(0)
if not dialogs:
    raise SystemExit("owned-file-dialog-not-open")
dialog = dialogs[0]
if user.GetPropW(owner, "ZABOR.Hybrid.FileDialog.Owner") != cookie or user.GetWindow(dialog, 4) != owner or window_pid(dialog) != pid:
    raise SystemExit("owned-file-dialog-retired")
if action == "cancel":
    if not user.PostMessageW(dialog, 0x10, 0, 0):
        raise SystemExit("owned-file-dialog-cancel-failed")
else:
    source = fixture / ("owned-transfer-source.bin" if action == "select-transfer-source" else "owned-source.bin")
    if action in ("select-incoming-destination", "select-held-incoming-destination"):
        selected = fixture / ("owned-held.bin" if action == "select-held-incoming-destination" else "owned-incoming.bin")
        database = fixture / "roaming" / "zabor-desktop-hybrid-private" / "native-profile" / "chat.sqlite3"
        if not database.is_file() or database.is_symlink():
            raise SystemExit("owned-incoming-database-required")
        connection = sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)
        try:
            rows = connection.execute("SELECT json_extract(body,'$.file.name'),json_extract(body,'$.file.size'),json_extract(body,'$.file.sha256') FROM messages WHERE owner=? AND conversation=? AND json_extract(body,'$.kind')='file' AND json_extract(body,'$.senderId')=?", ("fixture-fixture_peer", "fixture-owner", "fixture-owner")).fetchall()
        finally:
            connection.close()
        expected = ("owned-transfer-source.bin", 16 * 1024 * 1024, hashlib.sha256(b"a" * (16 * 1024 * 1024)).hexdigest())
        if expected not in rows:
            raise SystemExit("owned-incoming-source-metadata-required")
    else:
        selected = source if action in ("select-source", "select-transfer-source") else fixture / "owned-target.bin"
        expected = b"a" * (16 * 1024 * 1024) if action == "select-transfer-source" else b"owned native dialog fixture"
        if source.is_symlink() or source.is_junction() or not source.is_file() or source.read_bytes() != expected:
            raise SystemExit("owned-file-dialog-source-required")
    if action in ("select-destination", "select-incoming-destination", "select-held-incoming-destination") and selected.exists():
        raise SystemExit("owned-file-dialog-new-destination-required")
    edits = []
    def filename_edit(window, parameter):
        if window_class(window) == "Edit" and user.GetDlgCtrlID(window) in (1001, 1148) and user.IsWindowVisible(window):
            edits.append(window)
        return True
    user.EnumChildWindows(dialog, callback(filename_edit), 0)
    if len(edits) != 1:
        raise SystemExit("owned-file-dialog-filename-required")
    text = ctypes.create_unicode_buffer("")
    accepted = ctypes.c_size_t()
    if not user.SendMessageTimeoutW(edits[0], 0x0c, 0, ctypes.addressof(text), 2, 2000, ctypes.byref(accepted)) or not accepted.value:
        raise SystemExit("owned-file-dialog-filename-failed")
    for character in str(selected):
        accepted = ctypes.c_size_t()
        if not user.SendMessageTimeoutW(edits[0], 0x0102, ord(character), 1, 2, 2000, ctypes.byref(accepted)):
            raise SystemExit("owned-file-dialog-native-typing-failed")
    confirmed = ctypes.create_unicode_buffer(32768)
    copied = ctypes.c_size_t()
    if not user.SendMessageTimeoutW(edits[0], 0x0d, len(confirmed), ctypes.addressof(confirmed), 2, 2000, ctypes.byref(copied)):
        raise SystemExit("owned-file-dialog-filename-read-failed")
    if confirmed.value != str(selected):
        raise SystemExit("owned-file-dialog-filename-not-confirmed")
    button = user.GetDlgItem(dialog, 1)
    if not button or not user.IsWindowEnabled(button) or not user.PostMessageW(button, 0x00f5, 0, 0):
        raise SystemExit("owned-file-dialog-submit-failed")
print(json.dumps({"ownedProcess": True, "ownedWebViewOwner": True, "nativeAction": action, "posted": True, "fileBytesWrittenByController": False}))
