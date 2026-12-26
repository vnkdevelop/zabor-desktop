import ctypes
import json
import sys
from ctypes import wintypes

if sys.platform != "win32" or len(sys.argv) != 2 or not sys.argv[1].isdigit():
    raise SystemExit("expected-owned-windows-process-id")

class MemoryCounters(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
                ("PeakWorkingSetSize", ctypes.c_size_t), ("WorkingSetSize", ctypes.c_size_t),
                ("QuotaPeakPagedPoolUsage", ctypes.c_size_t), ("QuotaPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t), ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                ("PagefileUsage", ctypes.c_size_t), ("PeakPagefileUsage", ctypes.c_size_t),
                ("PrivateUsage", ctypes.c_size_t)]

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel.OpenProcess.restype = wintypes.HANDLE
kernel.CloseHandle.argtypes = [wintypes.HANDLE]
kernel.GetProcessTimes.argtypes = [wintypes.HANDLE] + [ctypes.POINTER(wintypes.FILETIME)] * 4
psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(MemoryCounters), wintypes.DWORD]
handle = kernel.OpenProcess(0x1000 | 0x0010, False, int(sys.argv[1]))
if not handle:
    raise SystemExit("owned-process-unavailable")
try:
    creation, exit_time, kernel_time, user_time = [wintypes.FILETIME() for _ in range(4)]
    if not kernel.GetProcessTimes(handle, ctypes.byref(creation), ctypes.byref(exit_time), ctypes.byref(kernel_time), ctypes.byref(user_time)):
        raise SystemExit("owned-process-times-unavailable")
    memory = MemoryCounters()
    memory.cb = ctypes.sizeof(memory)
    if not psapi.GetProcessMemoryInfo(handle, ctypes.byref(memory), memory.cb):
        raise SystemExit("owned-process-memory-unavailable")
    ticks = lambda value: (value.dwHighDateTime << 32) | value.dwLowDateTime
    print(json.dumps({"pid": int(sys.argv[1]), "creationTicks": str(ticks(creation)),
                      "cpuSeconds": (ticks(kernel_time) + ticks(user_time)) / 10000000,
                      "workingSetBytes": memory.WorkingSetSize, "privateCommitBytes": memory.PrivateUsage}))
finally:
    kernel.CloseHandle(handle)
