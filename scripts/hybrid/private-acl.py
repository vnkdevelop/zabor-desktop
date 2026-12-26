import ctypes
import os
import re
import sys
from ctypes import wintypes


def main():
    if sys.platform != "win32" or len(sys.argv) != 3:
        raise ValueError()
    path, sid = sys.argv[1:]
    if not os.path.isabs(path) or os.path.islink(path) or not re.fullmatch(r"S-1-5-[0-9-]+", sid):
        raise ValueError()
    attributes = os.stat(path, follow_symlinks=False).st_file_attributes
    if attributes & 0x400:
        raise ValueError()
    flags = 3 if os.path.isdir(path) else 0
    inheritance = "OICI" if flags else ""
    sddl = f"D:P(A;{inheritance};FA;;;{sid})(A;{inheritance};FA;;;SY)"
    advapi32 = ctypes.WinDLL("advapi32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p
    advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p), ctypes.c_void_p]
    advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW.restype = wintypes.BOOL
    advapi32.GetSecurityDescriptorDacl.argtypes = [ctypes.c_void_p, ctypes.POINTER(wintypes.BOOL), ctypes.POINTER(ctypes.c_void_p), ctypes.POINTER(wintypes.BOOL)]
    advapi32.GetSecurityDescriptorDacl.restype = wintypes.BOOL
    advapi32.SetNamedSecurityInfoW.argtypes = [wintypes.LPWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
    advapi32.SetNamedSecurityInfoW.restype = wintypes.DWORD
    advapi32.GetNamedSecurityInfoW.argtypes = [wintypes.LPWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p), ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.GetNamedSecurityInfoW.restype = wintypes.DWORD
    advapi32.GetSecurityDescriptorControl.argtypes = [ctypes.c_void_p, ctypes.POINTER(wintypes.WORD), ctypes.POINTER(wintypes.DWORD)]
    advapi32.GetSecurityDescriptorControl.restype = wintypes.BOOL
    advapi32.GetAce.argtypes = [ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.GetAce.restype = wintypes.BOOL
    advapi32.ConvertSidToStringSidW.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
    advapi32.ConvertSidToStringSidW.restype = wintypes.BOOL
    descriptor = ctypes.c_void_p()
    verified = ctypes.c_void_p()
    dacl = ctypes.c_void_p()
    present = wintypes.BOOL()
    defaulted = wintypes.BOOL()
    try:
        if not advapi32.ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl, 1, ctypes.byref(descriptor), None):
            raise ValueError()
        if not advapi32.GetSecurityDescriptorDacl(descriptor, ctypes.byref(present), ctypes.byref(dacl), ctypes.byref(defaulted)) or not present or not dacl:
            raise ValueError()
        if advapi32.SetNamedSecurityInfoW(path, 1, 0x80000004, None, None, dacl, None):
            raise ValueError()
        if advapi32.GetNamedSecurityInfoW(path, 1, 4, None, None, ctypes.byref(dacl), None, ctypes.byref(verified)):
            raise ValueError()
        control = wintypes.WORD()
        revision = wintypes.DWORD()
        if not advapi32.GetSecurityDescriptorControl(verified, ctypes.byref(control), ctypes.byref(revision)) or not control.value & 0x1000:
            raise ValueError()
        if not dacl or ctypes.c_ushort.from_address(dacl.value + 4).value != 2:
            raise ValueError()
        allowed = set()
        for index in range(2):
            ace = ctypes.c_void_p()
            text = ctypes.c_void_p()
            try:
                if not advapi32.GetAce(dacl, index, ctypes.byref(ace)):
                    raise ValueError()
                if ctypes.c_ubyte.from_address(ace.value).value != 0 or ctypes.c_ubyte.from_address(ace.value + 1).value != flags or ctypes.c_uint32.from_address(ace.value + 4).value != 0x1F01FF:
                    raise ValueError()
                if not advapi32.ConvertSidToStringSidW(ace.value + 8, ctypes.byref(text)):
                    raise ValueError()
                allowed.add(ctypes.wstring_at(text.value))
            finally:
                if text:
                    kernel32.LocalFree(text)
        if allowed != {sid, "S-1-5-18"}:
            raise ValueError()
        sys.stdout.write("restricted-owner-and-system-acl-verified\n")
    finally:
        if descriptor:
            kernel32.LocalFree(descriptor)
        if verified:
            kernel32.LocalFree(verified)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        sys.stderr.write("private-authority-acl-failed\n")
        sys.exit(1)
