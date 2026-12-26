import ctypes
import sys
from ctypes import wintypes


class Blob(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("data", ctypes.POINTER(ctypes.c_ubyte))]


def main():
    if sys.platform != "win32" or sys.argv[1:] not in (["protect"], ["unprotect"]):
        raise ValueError()
    data = bytearray(sys.stdin.buffer.read(16385))
    if not data or len(data) > 16384:
        raise ValueError()
    buffer = (ctypes.c_ubyte * len(data)).from_buffer(data)
    source = Blob(len(data), buffer)
    output = Blob()
    crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p
    function = crypt32.CryptProtectData if sys.argv[1] == "protect" else crypt32.CryptUnprotectData
    function.argtypes = [ctypes.POINTER(Blob), ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(Blob)]
    function.restype = wintypes.BOOL
    try:
        if not function(ctypes.byref(source), None, None, None, None, 1, ctypes.byref(output)):
            raise ValueError()
        if output.size == 0 or output.size > 16384:
            raise ValueError()
        sys.stdout.buffer.write(ctypes.string_at(output.data, output.size))
        sys.stdout.buffer.flush()
    finally:
        ctypes.memset(buffer, 0, len(data))
        if output.data:
            ctypes.memset(output.data, 0, output.size)
            kernel32.LocalFree(output.data)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.stderr.write("private-authority-dpapi-failed\n")
        sys.exit(1)
