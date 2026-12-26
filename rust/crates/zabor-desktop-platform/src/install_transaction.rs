use crate::install_handoff::{Attributes, HELPER_MITIGATIONS, MAX_DESCRIPTOR, duplicate, helper_environment, native, quote, valid_file};
use crate::install_lease::{FileIdentity, ProcessExit, file_identity, single_link_file};
use crate::install_snapshot::{absolute, pin_namespace};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR, w};
use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{CommitTransaction, CreateFileW, CreateTransaction, DELETE, FILE_ATTRIBUTE_NORMAL, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_MODE, FileDispositionInfo, FileRenameInfo, OPEN_EXISTING, RollbackTransaction, SetFileInformationByHandle};
use windows::Win32::System::LibraryLoader::GetDllDirectoryW;
use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READWRITE, UnmapViewOfFile};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyTransactedW, RegSetValueExW};
use windows::Win32::System::Threading::{CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DETACHED_PROCESS, EXTENDED_STARTUPINFO_PRESENT, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute};

const FAILURE: &str = "private-update-transaction-rejected";
const HEALTH_MAGIC: &[u8; 8] = b"ZABORHH1";
const HEALTH_MAP_SIZE: usize = 512;
const HEALTH_HEADER: usize = 116;

struct HealthView(MEMORY_MAPPED_VIEW_ADDRESS);

impl HealthView {
    fn open(handle: HANDLE, access: FILE_MAP) -> Result<Self, &'static str> {
        let view = unsafe { MapViewOfFile(handle, access, 0, 0, HEALTH_MAP_SIZE) };
        if view.Value.is_null() { return Err(FAILURE); }
        Ok(Self(view))
    }
}

impl Drop for HealthView {
    fn drop(&mut self) { unsafe { let _ = UnmapViewOfFile(self.0); } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthChallenge {
    pub nonce: [u8; 32],
    pub target_seal: String,
    pub target_version: String,
}

pub struct HealthProbe {
    challenge: HealthChallenge,
    pipe: OwnedHandle,
}

fn hex_64(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn check_handle_value(value: u64) -> Result<usize, &'static str> {
    usize::try_from(value).ok().filter(|value| *value > 4 && *value <= isize::MAX as usize).ok_or(FAILURE)
}

fn require_inherited(handle: HANDLE) -> Result<(), &'static str> {
    let mut flags = 0;
    unsafe { GetHandleInformation(handle, &mut flags) }.map_err(|_| FAILURE)?;
    if flags & HANDLE_FLAG_INHERIT.0 == 0 { return Err(FAILURE); }
    Ok(())
}

fn encode_health_map(pipe: HANDLE, nonce: &[u8; 32], target_seal: &str, target_version: &str) -> Result<OwnedHandle, &'static str> {
    if !hex_64(target_seal) || target_version.is_empty() || target_version.len() > 64
        || HEALTH_HEADER + target_version.len() > HEALTH_MAP_SIZE { return Err(FAILURE); }
    let mapping = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, HEALTH_MAP_SIZE as u32, PCWSTR::null()) }
        .map_err(|_| FAILURE)?;
    let mapping = unsafe { OwnedHandle::from_raw_handle(mapping.0) };
    let view = HealthView::open(native(&mapping), FILE_MAP_WRITE)?;
    let bytes = unsafe { std::slice::from_raw_parts_mut(view.0.Value.cast::<u8>(), HEALTH_MAP_SIZE) };
    bytes.fill(0);
    bytes[..8].copy_from_slice(HEALTH_MAGIC);
    bytes[8..16].copy_from_slice(&(pipe.0 as usize as u64).to_le_bytes());
    bytes[16..48].copy_from_slice(nonce);
    bytes[48..112].copy_from_slice(target_seal.as_bytes());
    bytes[112..116].copy_from_slice(&(target_version.len() as u32).to_le_bytes());
    bytes[116..116 + target_version.len()].copy_from_slice(target_version.as_bytes());
    drop(view);
    duplicate(native(&mapping), FILE_MAP_READ.0, true)
}

fn decode_health_map(bytes: &[u8], mapping: usize) -> Result<(usize, HealthChallenge), &'static str> {
    if bytes.len() != HEALTH_MAP_SIZE || &bytes[..8] != HEALTH_MAGIC { return Err(FAILURE); }
    let pipe = check_handle_value(u64::from_le_bytes(bytes[8..16].try_into().map_err(|_| FAILURE)?))?;
    if pipe == mapping { return Err(FAILURE); }
    let mut nonce = [0_u8; 32];
    nonce.copy_from_slice(&bytes[16..48]);
    let target_seal = std::str::from_utf8(&bytes[48..112]).map_err(|_| FAILURE)?;
    if !hex_64(target_seal) { return Err(FAILURE); }
    let version_len = u32::from_le_bytes(bytes[112..116].try_into().map_err(|_| FAILURE)?) as usize;
    if version_len == 0 || version_len > 64 || HEALTH_HEADER + version_len > HEALTH_MAP_SIZE { return Err(FAILURE); }
    if bytes[HEALTH_HEADER + version_len..].iter().any(|byte| *byte != 0) { return Err(FAILURE); }
    let target_version = std::str::from_utf8(&bytes[HEALTH_HEADER..HEALTH_HEADER + version_len]).map_err(|_| FAILURE)?;
    Ok((pipe, HealthChallenge { nonce, target_seal: target_seal.into(), target_version: target_version.into() }))
}

impl HealthProbe {
    pub fn receive(descriptor: &str) -> Result<Self, &'static str> {
        if descriptor.len() > MAX_DESCRIPTOR { return Err(FAILURE); }
        let value = descriptor.strip_prefix("1:").ok_or(FAILURE)?;
        let parsed = check_handle_value(value.parse::<u64>().map_err(|_| FAILURE)?)?;
        if value != parsed.to_string() { return Err(FAILURE); }
        let mapping_handle = HANDLE(parsed as *mut std::ffi::c_void);
        require_inherited(mapping_handle)?;
        let mapping = unsafe { OwnedHandle::from_raw_handle(mapping_handle.0) };
        let view = HealthView::open(native(&mapping), FILE_MAP_READ)?;
        let bytes = unsafe { std::slice::from_raw_parts(view.0.Value.cast::<u8>(), HEALTH_MAP_SIZE) };
        let (pipe_value, challenge) = decode_health_map(bytes, parsed)?;
        drop(view);
        let pipe_handle = HANDLE(pipe_value as *mut std::ffi::c_void);
        require_inherited(pipe_handle)?;
        let inherited_pipe = unsafe { OwnedHandle::from_raw_handle(pipe_handle.0) };
        let pipe = duplicate(native(&inherited_pipe), FILE_GENERIC_WRITE.0, false)?;
        drop(inherited_pipe);
        Ok(Self { challenge, pipe })
    }

    pub fn challenge(&self) -> &HealthChallenge { &self.challenge }

    pub fn acknowledge(self, digest: [u8; 32]) -> Result<(), &'static str> {
        let mut pipe = File::from(self.pipe);
        pipe.write_all(&digest).map_err(|_| FAILURE)?;
        pipe.flush().map_err(|_| FAILURE)?;
        drop(pipe);
        Ok(())
    }
}

pub fn spawn_health_probe(installed_exe: &Path, nonce: [u8; 32], target_seal: &str, target_version: &str,
    expected_ack: [u8; 32], timeout: Duration) -> Result<(), &'static str> {
    spawn_health_probe_inner(installed_exe, None, nonce, target_seal, target_version, expected_ack, timeout)
}

#[cfg(test)]
fn spawn_health_probe_with_args(installed_exe: &Path, test_args: &[std::ffi::OsString], nonce: [u8; 32],
    target_seal: &str, target_version: &str, expected_ack: [u8; 32], timeout: Duration) -> Result<(), &'static str> {
    spawn_health_probe_inner(installed_exe, Some(test_args), nonce, target_seal, target_version, expected_ack, timeout)
}

fn spawn_health_probe_inner(installed_exe: &Path, test_args: Option<&[std::ffi::OsString]>, nonce: [u8; 32],
    target_seal: &str, target_version: &str, expected_ack: [u8; 32], timeout: Duration) -> Result<(), &'static str> {
    if !absolute(installed_exe) { return Err(FAILURE); }
    let parent = installed_exe.parent().ok_or(FAILURE)?;
    let _namespace = pin_namespace(parent)?;
    let pinned = OpenOptions::new().read(true).share_mode(1).custom_flags(0x0020_0000).open(installed_exe).map_err(|_| FAILURE)?;
    valid_file(&pinned)?;
    let mut read_raw = HANDLE::default();
    let mut write_raw = HANDLE::default();
    unsafe { CreatePipe(&mut read_raw, &mut write_raw, None, 64) }.map_err(|_| FAILURE)?;
    let read_pipe = unsafe { OwnedHandle::from_raw_handle(read_raw.0) };
    let write_pipe = unsafe { OwnedHandle::from_raw_handle(write_raw.0) };
    let write_inherited = duplicate(native(&write_pipe), FILE_GENERIC_WRITE.0, true)?;
    drop(write_pipe);
    let mapping_inherited = encode_health_map(native(&write_inherited), &nonce, target_seal, target_version)?;
    let descriptor = format!("1:{}", mapping_inherited.as_raw_handle() as usize);
    if descriptor.len() > MAX_DESCRIPTOR { return Err(FAILURE); }
    let mut command = quote(installed_exe.as_os_str())?;
    let mut environment = helper_environment(parent)?;
    if let Some(extra_args) = test_args {
        for arg in extra_args {
            command.push(b' ' as u16);
            command.extend(quote(arg)?);
        }
        environment.pop();
        environment.extend(format!("ZABOR_UNIT_HEALTH={descriptor}").encode_utf16());
        environment.extend([0, 0]);
    } else {
        for arg in ["--private-update-health", &descriptor] {
            command.push(b' ' as u16);
            command.extend(quote(std::ffi::OsStr::new(arg))?);
        }
    }
    command.push(0);
    let application = installed_exe.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let directory = parent.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let handles = [native(&write_inherited), native(&mapping_inherited)];
    let mut size = 0;
    let _ = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut size) };
    if size == 0 { return Err(FAILURE); }
    let mut storage = vec![0_usize; size.div_ceil(std::mem::size_of::<usize>())];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
    unsafe { InitializeProcThreadAttributeList(Some(list), 2, None, &mut size) }.map_err(|_| FAILURE)?;
    let mitigations = HELPER_MITIGATIONS;
    let attributes = Attributes { storage };
    unsafe { UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
        Some(handles.as_ptr().cast()), std::mem::size_of_val(handles.as_slice()), None, None) }.map_err(|_| FAILURE)?;
    unsafe { UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
        Some((&mitigations as *const u64).cast()), std::mem::size_of_val(&mitigations), None, None) }.map_err(|_| FAILURE)?;
    let startup = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOEXW>() as u32, ..Default::default() },
        lpAttributeList: list,
    };
    let mut information = PROCESS_INFORMATION::default();
    let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
    unsafe {
        CreateProcessW(PCWSTR(application.as_ptr()), Some(PWSTR(command.as_mut_ptr())), None, None, true, flags,
            Some(environment.as_ptr().cast()), PCWSTR(directory.as_ptr()), &startup.StartupInfo, &mut information)
    }.map_err(|_| FAILURE)?;
    drop(attributes);
    drop(write_inherited);
    drop(mapping_inherited);
    drop(pinned);
    unsafe { let _ = CloseHandle(information.hThread); }
    let child = ProcessExit::from_handle(unsafe { OwnedHandle::from_raw_handle(information.hProcess.0) })?;
    child.wait_success(timeout)?;
    let mut pipe = File::from(read_pipe);
    let mut buffer = Vec::new();
    Read::by_ref(&mut pipe).take(33).read_to_end(&mut buffer).map_err(|_| FAILURE)?;
    if buffer.len() != 32 || buffer.as_slice() != expected_ack { return Err(FAILURE); }
    Ok(())
}

pub fn run_staged_installer(installer_path: &Path, expected_identity: FileIdentity, timeout: Duration) -> Result<(), &'static str> {
    if !absolute(installer_path) { return Err(FAILURE); }
    let parent = installer_path.parent().ok_or(FAILURE)?;
    let _namespace = pin_namespace(parent)?;
    let file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x0020_0000).open(installer_path).map_err(|_| FAILURE)?;
    valid_file(&file)?;
    if file_identity(&file)? != expected_identity { return Err(FAILURE); }
    let mut command = quote(installer_path.as_os_str())?;
    command.push(b' ' as u16);
    command.extend(quote(std::ffi::OsStr::new("/S"))?);
    command.push(0);
    let environment = helper_environment(parent)?;
    let application = installer_path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let directory = parent.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let startup = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut information = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(PCWSTR(application.as_ptr()), Some(PWSTR(command.as_mut_ptr())), None, None, false,
            CREATE_UNICODE_ENVIRONMENT, Some(environment.as_ptr().cast()), PCWSTR(directory.as_ptr()), &startup, &mut information)
    }.map_err(|_| FAILURE)?;
    drop(file);
    unsafe { let _ = CloseHandle(information.hThread); }
    let child = ProcessExit::from_handle(unsafe { OwnedHandle::from_raw_handle(information.hProcess.0) })?;
    child.wait_success(timeout)
}

fn clean_client_environment() -> Result<Vec<u16>, &'static str> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
    let mut windows = vec![0_u16; 32768];
    let mut system = vec![0_u16; 32768];
    let win_len = unsafe { GetWindowsDirectoryW(Some(&mut windows)) } as usize;
    let sys_len = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    if win_len == 0 || win_len >= windows.len() || sys_len == 0 || sys_len >= system.len() { return Err(FAILURE); }
    let windows = std::ffi::OsString::from_wide(&windows[..win_len]);
    let system = std::ffi::OsString::from_wide(&system[..sys_len]);
    let roaming = std::env::var_os("APPDATA").ok_or(FAILURE)?;
    let local = std::env::var_os("LOCALAPPDATA").ok_or(FAILURE)?;
    let local_path = Path::new(&local);
    let temp = local_path.join("Temp");
    let user_profile = local_path.parent().and_then(|parent| parent.parent()).filter(|path| absolute(path))
        .map(|path| path.as_os_str().to_owned())
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or(FAILURE)?;
    let system_drive = windows.to_str().and_then(|text| text.get(..2)).ok_or(FAILURE)?;
    let path_value = format!("{};{}", system.to_string_lossy(), windows.to_string_lossy());
    for value in [&windows, &system, &roaming, &local, temp.as_os_str(), &user_profile] {
        if !absolute(Path::new(value)) || value.encode_wide().any(|ch| ch == 0 || ch == b';' as u16) { return Err(FAILURE); }
    }
    let _win = pin_namespace(Path::new(&windows))?;
    let _sys = pin_namespace(Path::new(&system))?;
    let mut output = Vec::new();
    for (name, value) in [
        ("APPDATA", roaming.as_os_str()),
        ("LOCALAPPDATA", local.as_os_str()),
        ("PATH", std::ffi::OsStr::new(&path_value)),
        ("SystemDrive", std::ffi::OsStr::new(system_drive)),
        ("SystemRoot", windows.as_os_str()),
        ("TEMP", temp.as_os_str()),
        ("TMP", temp.as_os_str()),
        ("USERPROFILE", user_profile.as_os_str()),
        ("windir", windows.as_os_str()),
    ] {
        output.extend(name.encode_utf16());
        output.push(b'=' as u16);
        output.extend(value.encode_wide());
        output.push(0);
    }
    output.push(0);
    if output.len() > 32767 { return Err(FAILURE); }
    Ok(output)
}

pub fn launch_installed_client(installed_exe: &Path) -> Result<(), &'static str> {
    if !absolute(installed_exe) { return Err(FAILURE); }
    let mut dll_directory = vec![0_u16; 32768];
    if unsafe { GetDllDirectoryW(Some(&mut dll_directory)) } != 0 { return Err(FAILURE); }
    let expected = Path::new(&std::env::var_os("LOCALAPPDATA").ok_or(FAILURE)?)
        .join("Programs/ZABOR Hybrid Private/zabor-hybrid-private.exe");
    if installed_exe != expected { return Err(FAILURE); }
    let parent = installed_exe.parent().ok_or(FAILURE)?;
    let _namespace = pin_namespace(parent)?;
    let file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x0020_0000).open(installed_exe).map_err(|_| FAILURE)?;
    valid_file(&file)?;
    let environment = clean_client_environment()?;
    let mut command = quote(installed_exe.as_os_str())?;
    command.push(0);
    let application = installed_exe.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let directory = parent.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let startup = STARTUPINFOW { cb: std::mem::size_of::<STARTUPINFOW>() as u32, ..Default::default() };
    let mut information = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(PCWSTR(application.as_ptr()), Some(PWSTR(command.as_mut_ptr())), None, None, false,
            CREATE_UNICODE_ENVIRONMENT | DETACHED_PROCESS, Some(environment.as_ptr().cast()), PCWSTR(directory.as_ptr()), &startup, &mut information)
    }.map_err(|_| FAILURE)?;
    unsafe {
        let _ = CloseHandle(information.hThread);
        let _ = CloseHandle(information.hProcess);
    }
    drop(file);
    Ok(())
}

pub fn delete_verified_file(path: &Path, expected: Option<FileIdentity>) -> Result<(), &'static str> {
    if !absolute(path) { return Err(FAILURE); }
    let _namespace = pin_namespace(path.parent().ok_or(FAILURE)?)?;
    let meta = std::fs::symlink_metadata(path).map_err(|_| FAILURE)?;
    if !meta.is_file() || meta.file_attributes() & 0x410 != 0 { return Err(FAILURE); }
    let wide = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let handle = unsafe {
        CreateFileW(PCWSTR(wide.as_ptr()), (DELETE | FILE_READ_ATTRIBUTES).0, FILE_SHARE_MODE(0), None, OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT, None)
    }.map_err(|_| FAILURE)?;
    let file = File::from(unsafe { OwnedHandle::from_raw_handle(handle.0) });
    if !single_link_file(&file) { return Err(FAILURE); }
    if let Some(expected) = expected {
        if file_identity(&file)? != expected { return Err(FAILURE); }
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(HANDLE(file.as_raw_handle()), FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(), std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32)
    }.map_err(|_| FAILURE)?;
    drop(file);
    Ok(())
}

pub fn delete_empty_verified_dir(path: &Path) -> Result<(), &'static str> {
    if !absolute(path) { return Err(FAILURE); }
    let _namespace = pin_namespace(path.parent().ok_or(FAILURE)?)?;
    let meta = std::fs::symlink_metadata(path).map_err(|_| FAILURE)?;
    if !meta.is_dir() || meta.file_attributes() & 0x410 != 0x10 { return Err(FAILURE); }
    let wide = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let handle = unsafe {
        CreateFileW(PCWSTR(wide.as_ptr()), (DELETE | FILE_READ_ATTRIBUTES).0, FILE_SHARE_MODE(0), None, OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, None)
    }.map_err(|_| FAILURE)?;
    let dir = File::from(unsafe { OwnedHandle::from_raw_handle(handle.0) });
    let meta = dir.metadata().map_err(|_| FAILURE)?;
    if !meta.is_dir() || meta.file_attributes() & 0x410 != 0x10 { return Err(FAILURE); }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe {
        SetFileInformationByHandle(HANDLE(dir.as_raw_handle()), FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(), std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32)
    }.map_err(|_| FAILURE)?;
    drop(dir);
    Ok(())
}

pub fn rename_verified_directory(source: &Path, destination: &Path) -> Result<(), &'static str> {
    rename_directory_checked(source, destination, None)
}

pub fn rename_verified_directory_identity(source: &Path, destination: &Path, expected: FileIdentity) -> Result<(), &'static str> {
    rename_directory_checked(source, destination, Some(expected))
}

fn rename_directory_checked(source: &Path, destination: &Path, expected: Option<FileIdentity>) -> Result<(), &'static str> {
    if !absolute(source) || !absolute(destination) { return Err(FAILURE); }
    let _src_parent = pin_namespace(source.parent().ok_or(FAILURE)?)?;
    let _dst_parent = pin_namespace(destination.parent().ok_or(FAILURE)?)?;
    let src_meta = std::fs::symlink_metadata(source).map_err(|_| FAILURE)?;
    if !src_meta.is_dir() || src_meta.file_attributes() & 0x410 != 0x10 { return Err(FAILURE); }
    match std::fs::symlink_metadata(destination) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(FAILURE),
    }
    let src_wide = source.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let handle = unsafe {
        CreateFileW(PCWSTR(src_wide.as_ptr()), (DELETE | FILE_READ_ATTRIBUTES).0, FILE_SHARE_MODE(3), None, OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, None)
    }.map_err(|_| FAILURE)?;
    let dir = File::from(unsafe { OwnedHandle::from_raw_handle(handle.0) });
    let meta = dir.metadata().map_err(|_| FAILURE)?;
    if !meta.is_dir() || meta.file_attributes() & 0x410 != 0x10 { return Err(FAILURE); }
    if expected.is_some_and(|expected| file_identity(&dir).ok() != Some(expected)) { return Err(FAILURE); }
    let mut dst_wide = destination.as_os_str().encode_wide()
        .map(|ch| if ch == b'/' as u16 { b'\\' as u16 } else { ch })
        .collect::<Vec<u16>>();
    if dst_wide.is_empty() || dst_wide.contains(&0) { return Err(FAILURE); }
    let name_bytes = u32::try_from(dst_wide.len().checked_mul(2).ok_or(FAILURE)?).map_err(|_| FAILURE)?;
    dst_wide.push(0);
    let header_offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let len_offset = std::mem::offset_of!(FILE_RENAME_INFO, FileNameLength);
    let total_bytes = (header_offset + dst_wide.len() * 2).max(std::mem::size_of::<FILE_RENAME_INFO>());
    let total_u32 = u32::try_from(total_bytes).map_err(|_| FAILURE)?;
    let mut storage = vec![0_usize; total_bytes.div_ceil(std::mem::size_of::<usize>())];
    let bytes = unsafe { std::slice::from_raw_parts_mut(storage.as_mut_ptr().cast::<u8>(), total_bytes) };
    bytes[len_offset..len_offset + 4].copy_from_slice(&name_bytes.to_le_bytes());
    let name_dst = unsafe { std::slice::from_raw_parts_mut(bytes[header_offset..].as_mut_ptr().cast::<u8>(), dst_wide.len() * 2) };
    let name_src = unsafe { std::slice::from_raw_parts(dst_wide.as_ptr().cast::<u8>(), dst_wide.len() * 2) };
    name_dst.copy_from_slice(name_src);
    unsafe { SetFileInformationByHandle(HANDLE(dir.as_raw_handle()), FileRenameInfo, storage.as_ptr().cast(), total_u32) }
        .map_err(|_| FAILURE)?;
    drop(dir);
    Ok(())
}

pub fn restore_uninstall_registration(install_location: &Path, display_version: &str, private_owner_seal: &str) -> Result<(), &'static str> {
    if !absolute(install_location) || !hex_64(private_owner_seal)
        || display_version.is_empty() || display_version.len() > 64 || display_version.contains('\0') { return Err(FAILURE); }
    let expected_location = install_location.to_str().ok_or(FAILURE)?.replace('/', "\\");
    if expected_location.contains('\0') { return Err(FAILURE); }

    struct Transaction { handle: HANDLE, committed: bool }
    impl Drop for Transaction {
        fn drop(&mut self) {
            unsafe {
                if !self.committed { let _ = RollbackTransaction(self.handle); }
                let _ = CloseHandle(self.handle);
            }
        }
    }
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) { unsafe { let _ = RegCloseKey(self.0); } }
    }

    let mut transaction = Transaction {
        handle: unsafe { CreateTransaction(std::ptr::null_mut(), std::ptr::null_mut(), 0, 0, 0, 0, PCWSTR::null()) }
            .map_err(|_| FAILURE)?,
        committed: false,
    };
    let mut handle = HKEY::default();
    let opened = unsafe {
        RegOpenKeyTransactedW(HKEY_CURRENT_USER, w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\com.zabor.hybrid-private"),
            None, KEY_QUERY_VALUE | KEY_SET_VALUE, &mut handle, transaction.handle, None)
    };
    if opened == ERROR_FILE_NOT_FOUND { return Ok(()); }
    opened.ok().map_err(|_| FAILURE)?;
    let key = Key(handle);
    for (name, expected) in [(w!("DisplayName"), "ZABOR Hybrid Private"), (w!("InstallLocation"), expected_location.as_str())] {
        let mut buffer = [0_u16; 4096];
        let mut bytes = std::mem::size_of_val(&buffer) as u32;
        unsafe { RegGetValueW(key.0, PCWSTR::null(), name, RRF_RT_REG_SZ, None, Some(buffer.as_mut_ptr().cast()), Some(&mut bytes)) }
            .ok().map_err(|_| FAILURE)?;
        let end = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
        let actual = String::from_utf16(&buffer[..end]).map_err(|_| FAILURE)?;
        if actual != expected { return Err(FAILURE); }
    }
    for (name, value) in [(w!("DisplayVersion"), display_version), (w!("PrivateOwner"), private_owner_seal)] {
        let wide = value.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let raw = unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
        unsafe { RegSetValueExW(key.0, name, None, REG_SZ, Some(raw)) }.ok().map_err(|_| FAILURE)?;
    }
    drop(key);
    unsafe { CommitTransaction(transaction.handle) }.map_err(|_| FAILURE)?;
    transaction.committed = true;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn health_ack(nonce: &[u8; 32], seal: &str, version: &str) -> [u8; 32] {
        let mut out = [0_u8; 32];
        for (i, b) in nonce.iter().enumerate() { out[i] = b ^ seal.as_bytes()[i] ^ version.as_bytes()[i % version.len()]; }
        out
    }

    #[test]
    fn health_probe_fixture() {
        let Ok(descriptor) = std::env::var("ZABOR_UNIT_HEALTH") else { return; };
        let probe = HealthProbe::receive(&descriptor).unwrap();
        assert!(HealthProbe::receive(&descriptor).is_err());
        let ack = health_ack(&probe.challenge().nonce, &probe.challenge().target_seal, &probe.challenge().target_version);
        match probe.challenge().target_version.as_str() {
            "3.7.2-private.2" => { probe.acknowledge(ack).unwrap(); }
            "3.7.2-private.3" => { probe.acknowledge([0_u8; 32]).unwrap(); }
            "3.7.2-private.4" => { drop(probe); std::process::exit(9); }
            _ => panic!("unexpected version"),
        }
    }

    #[test]
    fn health_channel_requires_exact_32_byte_ack_and_zero_exit_code() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-health-channel-").tempdir().unwrap();
        let exe = std::env::current_exe().unwrap();
        let copy = root.path().join("probe.exe");
        std::fs::copy(&exe, &copy).unwrap();
        let nonce = [0x5a_u8; 32];
        let seal = "a".repeat(64);
        let extra = ["--exact".into(), "install_transaction::tests::health_probe_fixture".into(), "--nocapture".into(), "--test-threads=1".into()];
        let ack_ok = health_ack(&nonce, &seal, "3.7.2-private.2");
        spawn_health_probe_with_args(&copy, &extra, nonce, &seal, "3.7.2-private.2", ack_ok, Duration::from_secs(15)).unwrap();
        assert!(spawn_health_probe_with_args(&copy, &extra, nonce, &seal, "3.7.2-private.3", health_ack(&nonce, &seal, "3.7.2-private.3"), Duration::from_secs(15)).is_err());
        assert!(spawn_health_probe_with_args(&copy, &extra, nonce, &seal, "3.7.2-private.4", health_ack(&nonce, &seal, "3.7.2-private.4"), Duration::from_secs(15)).is_err());
        for descriptor in ["", "1:0", "1:4", "1:005", "2:8", "1:5 "] {
            assert!(HealthProbe::receive(descriptor).is_err());
        }
        root.close().unwrap();
    }

    #[test]
    fn handle_delete_and_directory_rename_reject_hardlinks_mismatches_and_existing_targets() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-tx-fs-").tempdir().unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        std::fs::create_dir(&src).unwrap();
        let file = src.join("payload.bin");
        std::fs::write(&file, b"owned-bytes").unwrap();
        let opened = File::open(&file).unwrap();
        let id = file_identity(&opened).unwrap();
        drop(opened);
        let foreign = root.path().join("foreign.bin");
        std::fs::write(&foreign, b"foreign").unwrap();
        let foreign_file = File::open(&foreign).unwrap();
        let foreign_id = file_identity(&foreign_file).unwrap();
        drop(foreign_file);
        assert!(delete_verified_file(&file, Some(foreign_id)).is_err());
        std::fs::hard_link(&file, src.join("alias.bin")).unwrap();
        assert!(delete_verified_file(&file, Some(id)).is_err());
        std::fs::remove_file(src.join("alias.bin")).unwrap();
        rename_verified_directory(&src, &dst).unwrap();
        assert!(!src.exists() && dst.join("payload.bin").exists());
        assert!(delete_empty_verified_dir(&dst).is_err());
        delete_verified_file(&dst.join("payload.bin"), Some(id)).unwrap();
        delete_empty_verified_dir(&dst).unwrap();
        assert!(!dst.exists());
        assert!(run_staged_installer(&foreign, id, Duration::from_secs(1)).is_err());
        assert!(launch_installed_client(&foreign).is_err());
        let env_block = clean_client_environment().unwrap();
        assert!(env_block.ends_with(&[0, 0]));
        let vars = String::from_utf16(&env_block).unwrap();
        assert!(vars.contains("LOCALAPPDATA=") && vars.contains("TEMP=") && vars.contains("USERPROFILE="));
        let owned_src = root.path().join("rollback");
        let owned_dst = root.path().join("installed");
        crate::install_snapshot::create_owned_directory(&owned_src).unwrap();
        crate::install_snapshot::create_owned_directory(&owned_dst).unwrap();
        drop(crate::install_snapshot::create_owned_file(&owned_src.join("a.bin")).unwrap());
        drop(crate::install_snapshot::create_owned_file(&owned_dst.join("b.bin")).unwrap());
        delete_verified_file(&owned_dst.join("b.bin"), None).unwrap();
        delete_empty_verified_dir(&owned_dst).unwrap();
        rename_verified_directory(&owned_src, &owned_dst).unwrap();
        delete_verified_file(&owned_dst.join("a.bin"), None).unwrap();
        delete_empty_verified_dir(&owned_dst).unwrap();
        root.close().unwrap();
    }
}
