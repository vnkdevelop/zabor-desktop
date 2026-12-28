use crate::install_lease::{ProcessExit, single_link_file};
use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{DuplicateHandle, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_TYPE_DISK, GetFileType};
use windows::Win32::System::Threading::{CreateEventW, CreateProcessW, DeleteProcThreadAttributeList, EVENT_MODIFY_STATE, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, STARTUPINFOEXW, SetEvent, UpdateProcThreadAttribute, WaitForMultipleObjects};

const FAILURE: &str = "private-update-handoff-transport-rejected";
const MAX_FILES: usize = 64;
const MAX_SNAPSHOT_PINS: usize = 8192;
pub const MAX_DESCRIPTOR: usize = 64;
pub(crate) const HELPER_MITIGATIONS: u64 = (1_u64 << 32) | (1_u64 << 52) | (1_u64 << 56) | (1_u64 << 60);

#[path = "install_handoff_table.rs"]
mod table;

pub(crate) fn helper_environment(root: &Path) -> Result<Vec<u16>, &'static str> {
    use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
    if !crate::install_snapshot::absolute(root) { return Err(FAILURE); }
    let mut inherited_directory = vec![0_u16; 32768];
    if unsafe { windows::Win32::System::LibraryLoader::GetDllDirectoryW(Some(&mut inherited_directory)) } != 0 { return Err(FAILURE); }
    let mut windows = vec![0_u16; 32768];
    let mut system = vec![0_u16; 32768];
    let windows_length = unsafe { GetWindowsDirectoryW(Some(&mut windows)) } as usize;
    let system_length = unsafe { GetSystemDirectoryW(Some(&mut system)) } as usize;
    if windows_length == 0 || windows_length >= windows.len() || system_length == 0 || system_length >= system.len() { return Err(FAILURE); }
    use std::os::windows::ffi::OsStringExt;
    let windows = std::ffi::OsString::from_wide(&windows[..windows_length]);
    let system = std::ffi::OsString::from_wide(&system[..system_length]);
    let roaming = std::env::var_os("APPDATA").ok_or(FAILURE)?;
    let local = std::env::var_os("LOCALAPPDATA").ok_or(FAILURE)?;
    for value in [&windows, &system, &roaming, &local] {
        if !crate::install_snapshot::absolute(Path::new(value)) || value.encode_wide().any(|character| character == 0 || character == b';' as u16) { return Err(FAILURE); }
    }
    let _windows = crate::install_snapshot::pin_namespace(Path::new(&windows))?;
    let _system = crate::install_snapshot::pin_namespace(Path::new(&system))?;
    let mut output = Vec::new();
    for (name, value) in [("APPDATA", roaming.as_os_str()), ("LOCALAPPDATA", local.as_os_str()), ("PATH", system.as_os_str()),
        ("SystemRoot", windows.as_os_str()), ("TEMP", root.as_os_str()), ("TMP", root.as_os_str()), ("windir", windows.as_os_str())] {
        output.extend(name.encode_utf16());
        output.push(b'=' as u16);
        output.extend(value.encode_wide());
        output.push(0);
    }
    output.push(0);
    if output.len() > 32767 { return Err(FAILURE); }
    Ok(output)
}

pub(crate) fn native(handle: &OwnedHandle) -> HANDLE { HANDLE(handle.as_raw_handle()) }

pub(crate) fn duplicate(handle: HANDLE, access: u32, inherited: bool) -> Result<OwnedHandle, &'static str> {
    let process = unsafe { GetCurrentProcess() };
    let mut output = HANDLE::default();
    unsafe { DuplicateHandle(process, handle, process, &mut output, access, inherited, Default::default()) }
        .map_err(|_| FAILURE)?;
    Ok(unsafe { OwnedHandle::from_raw_handle(output.0) })
}

fn event() -> Result<OwnedHandle, &'static str> {
    let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(|_| FAILURE)?;
    Ok(unsafe { OwnedHandle::from_raw_handle(handle.0) })
}

fn milliseconds(timeout: Duration) -> Result<u32, &'static str> {
    u32::try_from(timeout.as_millis()).ok().filter(|value| *value != u32::MAX).ok_or(FAILURE)
}

fn wait(handles: &[HANDLE], timeout: Duration) -> Result<usize, &'static str> {
    match unsafe { WaitForMultipleObjects(handles, false, milliseconds(timeout)?) } {
        WAIT_TIMEOUT => Err("private-update-handoff-timeout"),
        value if value.0.wrapping_sub(WAIT_OBJECT_0.0) < handles.len() as u32 => Ok(value.0.wrapping_sub(WAIT_OBJECT_0.0) as usize),
        _ => Err(FAILURE),
    }
}

pub(crate) fn valid_file(file: &File) -> Result<(), &'static str> {
    if unsafe { GetFileType(HANDLE(file.as_raw_handle())) } != FILE_TYPE_DISK { return Err(FAILURE); }
    let metadata = file.metadata().map_err(|_| FAILURE)?;
    if metadata.file_attributes() & 0x400 != 0 || !(metadata.is_dir() || metadata.is_file())
        || metadata.is_file() && !single_link_file(file) { return Err(FAILURE); }
    Ok(())
}

pub fn same_file(first: &File, second: &File) -> bool {
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut left = BY_HANDLE_FILE_INFORMATION::default();
    let mut right = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(first.as_raw_handle()), &mut left) }.is_ok()
        && unsafe { GetFileInformationByHandle(HANDLE(second.as_raw_handle()), &mut right) }.is_ok()
        && left.dwVolumeSerialNumber == right.dwVolumeSerialNumber && left.nFileIndexHigh == right.nFileIndexHigh
        && left.nFileIndexLow == right.nFileIndexLow
}

pub(crate) fn quote(argument: &std::ffi::OsStr) -> Result<Vec<u16>, &'static str> {
    let mut output = vec![b'"' as u16];
    let mut slashes = 0;
    for character in argument.encode_wide() {
        if character == 0 { return Err(FAILURE); }
        if character == b'\\' as u16 { slashes += 1; continue; }
        output.extend(std::iter::repeat_n(b'\\' as u16, if character == b'"' as u16 { slashes * 2 + 1 } else { slashes }));
        slashes = 0;
        output.push(character);
    }
    output.extend(std::iter::repeat_n(b'\\' as u16, slashes * 2));
    output.push(b'"' as u16);
    Ok(output)
}

pub(crate) struct Attributes { pub(crate) storage: Vec<usize> }

impl Drop for Attributes {
    fn drop(&mut self) { unsafe { DeleteProcThreadAttributeList(LPPROC_THREAD_ATTRIBUTE_LIST(self.storage.as_mut_ptr().cast())); } }
}

pub struct Transfer {
    child: ProcessExit,
    ready: OwnedHandle,
    commit: OwnedHandle,
    cancel: OwnedHandle,
    acknowledged: bool,
    committed: bool,
}

pub fn hybrid_install_root() -> Result<PathBuf, &'static str> {
    use std::io::Read;
    use std::os::windows::fs::OpenOptionsExt;
    use windows::core::w;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RegGetValueW, RRF_RT_REG_SZ};
    let default_root = || {
        let base = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        base.join("ZABOR")
    };
    let mut buffer = [0_u16; 4096];
    let mut bytes = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\com.zabor.desktop"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(default_root());
    }
    status.ok().map_err(|_| FAILURE)?;
    let end = buffer.iter().position(|ch| *ch == 0).unwrap_or(buffer.len());
    let text = String::from_utf16(&buffer[..end]).map_err(|_| FAILURE)?;
    if text.is_empty() {
        return Ok(default_root());
    }
    let path = PathBuf::from(&text);
    if !crate::install_snapshot::absolute(&path)
        || path.components().any(|part| matches!(part, std::path::Component::CurDir | std::path::Component::ParentDir))
    {
        return Err(FAILURE);
    }
    let _namespace = crate::install_snapshot::pin_namespace(&path)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).share_mode(1).custom_flags(0x00200000);
    let owner = options.open(path.join(".hybrid-owner")).map_err(|_| FAILURE)?;
    if !single_link_file(&owner) { return Err(FAILURE); }
    let mut marker = String::new();
    owner.take(64).read_to_string(&mut marker).map_err(|_| FAILURE)?;
    if marker != "com.zabor.desktop" { return Err(FAILURE); }
    Ok(path)
}

pub fn run_elevated_installer(installer: &Path, parameters: &str) -> Result<u32, &'static str> {
    use windows::core::w;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Com::{
        CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    if !crate::install_snapshot::absolute(installer)
        || parameters.contains('\0')
        || installer.as_os_str().encode_wide().any(|ch| ch == 0)
    {
        return Err(FAILURE);
    }
    let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize(); }
            }
        }
    }
    let _com = ComGuard(com_hr.is_ok());

    let file_w: Vec<u16> = installer.as_os_str().encode_wide().chain(Some(0)).collect();
    let params_w: Vec<u16> = parameters.encode_utf16().chain(Some(0)).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe { ShellExecuteExW(&mut info) }.map_err(|_| FAILURE)?;
    if info.hProcess.is_invalid() {
        return Err(FAILURE);
    }
    let wait_status = unsafe { WaitForSingleObject(info.hProcess, INFINITE) };
    let mut exit_code = 1_u32;
    let code_result = if wait_status == WAIT_OBJECT_0 {
        unsafe { GetExitCodeProcess(info.hProcess, &mut exit_code) }.map_err(|_| FAILURE)
    } else {
        Err(FAILURE)
    };
    unsafe {
        let _ = CloseHandle(info.hProcess);
    }
    code_result?;
    Ok(exit_code)
}

pub fn launch_installed_unelevated() -> Result<(), &'static str> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, TokenPrimary, TOKEN_ADJUST_DEFAULT,
        TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        CreateProcessWithTokenW, OpenProcess, OpenProcessToken, LOGON_WITH_PROFILE,
        PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, STARTUPINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};

    let root = hybrid_install_root()?;
    let exe = root.join("ZABOR.exe");
    let mut options = std::fs::OpenOptions::new();
    options.read(true).share_mode(1).custom_flags(0x00200000);
    let image = options.open(&exe).map_err(|_| FAILURE)?;
    if !image.metadata().map_err(|_| FAILURE)?.is_file() || !single_link_file(&image) {
        return Err(FAILURE);
    }
    drop(image);

    let shell_window = unsafe { GetShellWindow() };
    if shell_window.0.is_null() {
        return Err(FAILURE);
    }
    let mut shell_pid = 0_u32;
    unsafe { GetWindowThreadProcessId(shell_window, Some(&mut shell_pid)) };
    if shell_pid == 0 {
        return Err(FAILURE);
    }
    let shell_process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, shell_pid) }
        .map_err(|_| FAILURE)?;
    let shell_process = unsafe { OwnedHandle::from_raw_handle(shell_process.0) };

    let mut shell_token = HANDLE::default();
    unsafe { OpenProcessToken(native(&shell_process), TOKEN_DUPLICATE, &mut shell_token) }
        .map_err(|_| FAILURE)?;
    let shell_token = unsafe { OwnedHandle::from_raw_handle(shell_token.0) };

    let mut primary_token = HANDLE::default();
    let desired_access = TOKEN_ASSIGN_PRIMARY
        | TOKEN_DUPLICATE
        | TOKEN_QUERY
        | TOKEN_ADJUST_DEFAULT
        | TOKEN_ADJUST_SESSIONID;
    unsafe {
        DuplicateTokenEx(
            native(&shell_token),
            desired_access,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut primary_token,
        )
    }
    .map_err(|_| FAILURE)?;
    let primary_token = unsafe { OwnedHandle::from_raw_handle(primary_token.0) };

    let exe_w: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
    let dir_w: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut proc_info = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessWithTokenW(
            native(&primary_token),
            LOGON_WITH_PROFILE,
            PCWSTR(exe_w.as_ptr()),
            None,
            Default::default(),
            None,
            PCWSTR(dir_w.as_ptr()),
            &startup,
            &mut proc_info,
        )
    }
    .map_err(|_| FAILURE)?;
    unsafe {
        let _ = CloseHandle(proc_info.hThread);
        let _ = CloseHandle(proc_info.hProcess);
    }
    Ok(())
}

impl Transfer {
    pub fn spawn_hybrid(helper: &Path, original: &ProcessExit, files: &[&File]) -> Result<Self, &'static str> {
        let installed = hybrid_install_root()?.join("ZABOR.exe");
        if std::env::current_exe().map_err(|_| FAILURE)? != installed || original.identity().image != installed
            || original.identity().process_id != std::process::id() || files.len() != 2 { return Err(FAILURE); }
        Self::spawn_recorded(helper, &["--hybrid-update-handoff".into()], original, files, Vec::new(), None, |_| Ok(()))
    }

    #[cfg(test)]
    pub fn spawn_private(snapshot: &crate::install_snapshot::PinnedSnapshot, original: &ProcessExit, files: &[&File]) -> Result<Self, &'static str> {
        Self::spawn_private_recorded(snapshot, original, files, &[], |_| Ok(()))
    }

    pub fn spawn_private_recorded(snapshot: &crate::install_snapshot::PinnedSnapshot, original: &ProcessExit, files: &[&File],
        snapshot_pins: &[&File],
        record: impl FnOnce(&crate::install_lease::ProcessIdentity) -> Result<(), &'static str>) -> Result<Self, &'static str> {
        snapshot.require_private()?;
        if snapshot_pins.is_empty() || snapshot_pins.len() > MAX_SNAPSHOT_PINS { return Err(FAILURE); }
        let identities = snapshot_pins.iter().map(|file| crate::install_lease::file_identity(file)).collect::<Result<Vec<_>, _>>()?;
        if !identities.contains(&snapshot.root_identity()?) || !identities.contains(&snapshot.image_identity()?) { return Err(FAILURE); }
        let image = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(FAILURE)?)
            .join("Programs/ZABOR Hybrid Private/zabor-hybrid-private.exe");
        if !crate::install_snapshot::absolute(&image)
            || std::env::current_exe().map_err(|_| FAILURE)? != image || original.identity().image != image
            || original.identity().process_id != std::process::id() { return Err(FAILURE); }
        let _namespace = crate::install_snapshot::pin_namespace(image.parent().ok_or(FAILURE)?)?;
        let pins = snapshot_pins.iter().map(|file| file.try_clone().map_err(|_| FAILURE)).collect::<Result<Vec<_>, _>>()?;
        Self::spawn_recorded(snapshot.image(), &["--private-update-handoff".into()], original, files, pins, None, record)
    }

    #[cfg(test)]
    fn spawn(image: &Path, arguments: &[std::ffi::OsString], original: &ProcessExit, files: &[&File],
        environment: Option<&[u16]>) -> Result<Self, &'static str> {
        Self::spawn_recorded(image, arguments, original, files, Vec::new(), environment, |_| Ok(()))
    }

    fn spawn_recorded(image: &Path, arguments: &[std::ffi::OsString], original: &ProcessExit, files: &[&File],
        snapshot_pins: Vec<File>,
        environment: Option<&[u16]>, record: impl FnOnce(&crate::install_lease::ProcessIdentity) -> Result<(), &'static str>) -> Result<Self, &'static str> {
        if files.is_empty() || files.len() > MAX_FILES || snapshot_pins.len() > MAX_SNAPSHOT_PINS || !image.is_absolute() { return Err(FAILURE); }
        if environment.is_some_and(|block| block.len() < 2 || !block.ends_with(&[0, 0])) { return Err(FAILURE); }
        original.wait_success(Duration::ZERO).err().filter(|error| *error == "private-update-original-process-still-running").ok_or(FAILURE)?;
        let ready = event()?;
        let commit = event()?;
        let cancel = event()?;
        let mut inherited = vec![
            duplicate(native(original.handle()), (PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE).0, true)?,
            duplicate(native(&ready), EVENT_MODIFY_STATE.0, true)?,
            duplicate(native(&commit), PROCESS_SYNCHRONIZE.0, true)?,
            duplicate(native(&cancel), PROCESS_SYNCHRONIZE.0, true)?,
        ];
        for file in files {
            valid_file(file)?;
            inherited.push(duplicate(HANDLE(file.as_raw_handle()), FILE_GENERIC_READ.0, true)?);
        }
        let mut identities = std::collections::BTreeSet::new();
        for file in &snapshot_pins {
            valid_file(file)?;
            let identity = crate::install_lease::file_identity(file)?;
            if !identities.insert((identity.volume_serial, identity.file_index)) { return Err(FAILURE); }
            inherited.push(duplicate(HANDLE(file.as_raw_handle()), FILE_GENERIC_READ.0, true)?);
        }
        let mapping = table::publish(&inherited, files.len(), snapshot_pins.len())?;
        let descriptor = format!("1:{}", mapping.as_raw_handle() as usize);
        if descriptor.len() > MAX_DESCRIPTOR { return Err(FAILURE); }
        inherited.push(mapping);
        drop(snapshot_pins);
        let mut command = quote(image.as_os_str())?;
        for argument in arguments {
            command.push(b' ' as u16);
            command.extend(quote(argument)?);
        }
        if environment.is_none() {
            command.push(b' ' as u16);
            command.extend(quote(std::ffi::OsStr::new(&descriptor))?);
        }
        let environment = if let Some(block) = environment {
            let mut output = block[..block.len() - 1].to_vec();
            output.extend(format!("ZABOR_UNIT_HANDOFF={descriptor}").encode_utf16());
            output.extend([0, 0]);
            output
        } else { helper_environment(image.parent().ok_or(FAILURE)?)? };
        command.push(0);
        let application = image.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
        let directory = image.parent().ok_or(FAILURE)?.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
        let mut size = 0;
        let _ = unsafe { InitializeProcThreadAttributeList(None, 2, None, &mut size) };
        if size == 0 { return Err(FAILURE); }
        let mut storage = vec![0_usize; size.div_ceil(std::mem::size_of::<usize>())];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
        unsafe { InitializeProcThreadAttributeList(Some(list), 2, None, &mut size) }.map_err(|_| FAILURE)?;
        let handles = inherited.iter().map(native).collect::<Vec<_>>();
        let mitigations = HELPER_MITIGATIONS;
        let _attributes = Attributes { storage };
        unsafe { UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
            Some(handles.as_ptr().cast()), std::mem::size_of_val(handles.as_slice()), None, None) }.map_err(|_| FAILURE)?;
        unsafe { UpdateProcThreadAttribute(list, 0, windows::Win32::System::Threading::PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY as usize,
            Some((&mitigations as *const u64).cast()), std::mem::size_of_val(&mitigations), None, None) }.map_err(|_| FAILURE)?;
        let startup = STARTUPINFOEXW { StartupInfo: windows::Win32::System::Threading::STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOEXW>() as u32, ..Default::default() }, lpAttributeList: list };
        let mut information = PROCESS_INFORMATION::default();
        let flags = EXTENDED_STARTUPINFO_PRESENT | windows::Win32::System::Threading::CREATE_SUSPENDED
            | windows::Win32::System::Threading::CREATE_UNICODE_ENVIRONMENT;
        unsafe { CreateProcessW(PCWSTR(application.as_ptr()), Some(PWSTR(command.as_mut_ptr())), None, None, true, flags,
            Some(environment.as_ptr().cast()), PCWSTR(directory.as_ptr()), &startup.StartupInfo, &mut information) }.map_err(|_| FAILURE)?;
        drop(_attributes);
        drop(inherited);
        let process = unsafe { OwnedHandle::from_raw_handle(information.hProcess.0) };
        let thread = unsafe { OwnedHandle::from_raw_handle(information.hThread.0) };
        let child = match ProcessExit::from_handle(process) {
            Ok(child) => child,
            Err(error) => {
                unsafe { let _ = SetEvent(native(&cancel)); let _ = windows::Win32::System::Threading::ResumeThread(native(&thread)); }
                return Err(error);
            }
        };
        if let Err(error) = record(child.identity()) {
            unsafe { let _ = SetEvent(native(&cancel)); let _ = windows::Win32::System::Threading::ResumeThread(native(&thread)); }
            let _ = child.wait_exited(Duration::from_secs(15));
            return Err(error);
        }
        if unsafe { windows::Win32::System::Threading::ResumeThread(native(&thread)) } != 1 {
            unsafe { let _ = SetEvent(native(&cancel)); }
            return Err(FAILURE);
        }
        drop(thread);
        Ok(Self { child, ready, commit, cancel, acknowledged: false, committed: false })
    }

    pub fn child(&self) -> &ProcessExit { &self.child }

    pub fn await_receipt(&mut self, timeout: Duration) -> Result<(), &'static str> {
        if self.committed { return Err(FAILURE); }
        if wait(&[native(self.child.handle()), native(&self.ready)], timeout)? != 1 { return Err(FAILURE); }
        self.acknowledged = true;
        Ok(())
    }

    pub fn require_commit(&self) -> Result<(), &'static str> {
        if !self.acknowledged || self.committed { return Err(FAILURE); }
        if self.child.wait_success(Duration::ZERO).err() != Some("private-update-original-process-still-running") { return Err(FAILURE); }
        Ok(())
    }

    pub fn commit(&mut self) -> Result<(), &'static str> {
        self.require_commit()?;
        unsafe { SetEvent(native(&self.commit)) }.map_err(|_| FAILURE)?;
        self.committed = true;
        Ok(())
    }

    pub fn cancel_and_wait(&self, timeout: Duration) -> Result<(), &'static str> {
        unsafe { SetEvent(native(&self.cancel)) }.map_err(|_| FAILURE)?;
        self.child.wait_exited(timeout).map(|_| ())
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        if !self.committed { unsafe { let _ = SetEvent(native(&self.cancel)); } }
    }
}

pub struct Receipt {
    original: ProcessExit,
    files: Vec<File>,
    snapshot_pins: Vec<File>,
    ready: OwnedHandle,
    commit: OwnedHandle,
    cancel: OwnedHandle,
    committed: bool,
}

impl Receipt {
    pub fn receive(descriptor: &str) -> Result<Self, &'static str> {
        let (inherited, transport_count) = table::receive(descriptor)?;
        let original = ProcessExit::from_handle(duplicate(native(&inherited[0]), (PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE).0, false)?)?;
        if original.identity().process_id == std::process::id() { return Err(FAILURE); }
        let ready = duplicate(native(&inherited[1]), EVENT_MODIFY_STATE.0, false)?;
        let commit = duplicate(native(&inherited[2]), PROCESS_SYNCHRONIZE.0, false)?;
        let cancel = duplicate(native(&inherited[3]), PROCESS_SYNCHRONIZE.0, false)?;
        let mut files = Vec::new();
        let mut snapshot_pins = Vec::new();
        let mut identities = std::collections::BTreeSet::new();
        for (index, handle) in inherited[4..].iter().enumerate() {
            let file = File::from(duplicate(native(handle), FILE_GENERIC_READ.0, false)?);
            valid_file(&file)?;
            if index < transport_count { files.push(file); }
            else {
                let identity = crate::install_lease::file_identity(&file)?;
                if !identities.insert((identity.volume_serial, identity.file_index)) { return Err(FAILURE); }
                snapshot_pins.push(file);
            }
        }
        Ok(Self { original, files, snapshot_pins, ready, commit, cancel, committed: false })
    }

    pub fn original(&self) -> &ProcessExit { &self.original }
    pub fn files(&mut self) -> &mut [File] { &mut self.files }
    pub fn take_files(&mut self) -> Vec<File> { std::mem::take(&mut self.files) }
    pub fn snapshot_pins(&self) -> &[File] { &self.snapshot_pins }

    pub fn acknowledge(&mut self, timeout: Duration) -> Result<(), &'static str> {
        if self.committed { return Err(FAILURE); }
        unsafe { SetEvent(native(&self.ready)) }.map_err(|_| FAILURE)?;
        if wait(&[native(&self.cancel), native(&self.commit), native(self.original.handle())], timeout)? != 1 { return Err(FAILURE); }
        self.committed = true;
        Ok(())
    }

    pub fn wait_original(&self, timeout: Duration) -> Result<(), &'static str> {
        if !self.committed { return Err(FAILURE); }
        if wait(&[native(&self.cancel), native(self.original.handle())], timeout)? != 1 { return Err("private-update-handoff-cancelled"); }
        self.original.wait_success(Duration::ZERO)
    }
}

#[cfg(test)]
#[path = "install_handoff_tests.rs"]
mod tests;
