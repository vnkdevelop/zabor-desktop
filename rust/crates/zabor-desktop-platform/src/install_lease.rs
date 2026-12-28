use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, SetLastError, ERROR_SUCCESS, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;

pub struct InstallLease {
    _handle: OwnedHandle,
}

pub fn single_link_file(file: &std::fs::File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information) }.is_ok()
        && information.nNumberOfLinks == 1 && information.dwFileAttributes & 0x410 == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileIdentity {
    pub volume_serial: u32,
    pub file_index: u64,
}

pub fn file_identity(file: &std::fs::File) -> Result<FileIdentity, &'static str> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut information) }
        .map_err(|_| "private-update-file-identity-unavailable")?;
    let file_index = (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow);
    if file_index == 0 || information.dwFileAttributes & 0x400 != 0 { return Err("private-update-file-identity-invalid"); }
    Ok(FileIdentity { volume_serial: information.dwVolumeSerialNumber, file_index })
}

impl InstallLease {
    pub fn private_client() -> windows::core::Result<Self> {
        Self::acquire(w!("Local\\ZABOR.Hybrid.Private.InstallLease"))
    }

    pub fn hybrid_client() -> windows::core::Result<Self> {
        Self::acquire(w!("Local\\ZABOR.Hybrid.InstallLease"))
    }

    fn acquire(name: PCWSTR) -> windows::core::Result<Self> {
        unsafe { SetLastError(ERROR_SUCCESS); }
        let handle = unsafe { CreateMutexW(None, false, name) }?;
        let handle = unsafe { OwnedHandle::from_raw_handle(handle.0) };
        let error = unsafe { GetLastError() };
        if error.0 != 0 { return Err(windows::core::Error::from_hresult(windows::core::HRESULT(0x800700aa_u32 as i32))); }
        Ok(Self { _handle: handle })
    }
}

pub fn register_hybrid_setup_close(window: usize, close: impl Fn() + 'static) -> windows::core::Result<()> {
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, WM_NCDESTROY};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};

    struct Handler { message: u32, close: Box<dyn Fn()> }

    unsafe extern "system" fn dispatch(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM, id: usize, data: usize) -> LRESULT {
        let handler = data as *mut Handler;
        if message == WM_NCDESTROY {
            unsafe { let _ = RemoveWindowSubclass(window, Some(dispatch), id); drop(Box::from_raw(handler)); }
        } else if message == unsafe { (*handler).message } {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { ((*handler).close)() }));
            return LRESULT(if result.is_ok() { 1 } else { 0 });
        }
        unsafe { DefSubclassProc(window, message, wparam, lparam) }
    }

    let message = unsafe { RegisterWindowMessageW(w!("ZABOR.Hybrid.CloseForSetup")) };
    if message == 0 { return Err(windows::core::Error::from_thread()); }
    let handler = Box::into_raw(Box::new(Handler { message, close: Box::new(close) }));
    if !unsafe { SetWindowSubclass(HWND(window as *mut _), Some(dispatch), 1, handler as usize) }.as_bool() {
        unsafe { drop(Box::from_raw(handler)); }
        return Err(windows::core::Error::from_thread());
    }
    Ok(())
}

pub fn close_installed_hybrid() -> Result<(), &'static str> {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, TRUE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;

    const ERROR: &str = "hybrid-setup-close-failed";

    let deadline = Instant::now() + Duration::from_secs(25);
    let mut targets: Vec<PathBuf> = Vec::new();
    if let Ok(root) = crate::install_handoff::hybrid_install_root() {
        targets.push(root.join("ZABOR.exe"));
    }
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let candidate = PathBuf::from(pf).join("ZABOR").join("ZABOR.exe");
        if !targets.iter().any(|existing| existing.as_os_str().eq_ignore_ascii_case(candidate.as_os_str())) {
            targets.push(candidate);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        targets.push(PathBuf::from(&local).join("Programs").join("ZABOR").join("zabor-hybrid.exe"));
        targets.push(PathBuf::from(&local).join("Programs").join("ZABOR").join("ZABOR.exe"));
        targets.push(PathBuf::from(&local).join("Programs").join("ZABOR Hybrid Private").join("zabor-hybrid-private.exe"));
    }

    let is_target_image = |image: &std::path::Path| -> bool {
        if targets.iter().any(|t| t.as_os_str().eq_ignore_ascii_case(image.as_os_str())) {
            return true;
        }
        matches!(
            image.file_name().and_then(|n| n.to_str()).map(|s| s.to_ascii_lowercase()).as_deref(),
            Some("zabor.exe" | "zabor-desktop.exe" | "zabor-hybrid.exe" | "zabor-hybrid-private.exe")
        )
    };

    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
        let windows = unsafe { &mut *(data.0 as *mut Vec<(HWND, u32)>) };
        let mut title = [0_u16; 64];
        let length = unsafe { GetWindowTextW(window, &mut title) };
        if length > 0 {
            let text = String::from_utf16_lossy(&title[..length as usize]);
            if text.eq_ignore_ascii_case("zabor") {
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(window, Some(&mut pid)); }
                windows.push((window, pid));
            }
        }
        TRUE
    }

    let mut windows = Vec::new();
    unsafe { EnumWindows(Some(visit), LPARAM((&mut windows as *mut Vec<(HWND, u32)>) as isize)) }.map_err(|_| ERROR)?;
    let message = unsafe { RegisterWindowMessageW(w!("ZABOR.Hybrid.CloseForSetup")) };
    if message == 0 { return Err(ERROR); }
    let mut handled_pids = std::collections::BTreeSet::new();
    let mut closed_any = false;
    for (window, pid) in windows {
        if pid == 0 || pid == std::process::id() || handled_pids.contains(&pid) { continue; }
        let Ok(process) = ProcessExit::capture(pid) else { continue; };
        if !is_target_image(&process.identity().image) { continue; }
        let mut current_pid = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut current_pid)); }
        if current_pid != pid { continue; }
        let mut class = [0_u16; 64];
        let length = unsafe { GetClassNameW(window, &mut class) };
        if length <= 0 { continue; }
        let class_name = String::from_utf16_lossy(&class[..length as usize]);
        let is_tauri_class = class_name == "Tauri Window" || class_name == "Window Class";
        let is_electron_class = class_name == "Chrome_WidgetWin_1";
        if !is_tauri_class && !is_electron_class { continue; }
        handled_pids.insert(pid);
        closed_any = true;
        if is_tauri_class {
            let mut response = 0;
            let delivered = unsafe { SendMessageTimeoutW(window, message, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 1000, Some(&mut response)) };
            if delivered.0 != 0 && response == 1 {
                if process.wait_exited(Duration::from_secs(8).min(deadline.saturating_duration_since(Instant::now()))).is_ok() {
                    continue;
                }
            }
            let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            if process.wait_exited(Duration::from_secs(3).min(deadline.saturating_duration_since(Instant::now()))).is_ok() {
                continue;
            }
            let _ = close_legacy_tray_process(&process, true);
            let _ = process.wait_exited(deadline.saturating_duration_since(Instant::now()));
            continue;
        }
        let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        match process.wait_exited(Duration::from_secs(2).min(deadline.saturating_duration_since(Instant::now()))) {
            Ok(_) => continue,
            Err("private-update-original-process-still-running") => {}
            Err(_) => continue,
        }
        let _ = close_legacy_tray_process(&process, true);
        let _ = process.wait_exited(deadline.saturating_duration_since(Instant::now()));
    }

    let mut pids = vec![0_u32; 1024];
    let mut bytes_returned = 0_u32;
    loop {
        let buffer_bytes = (pids.len() * std::mem::size_of::<u32>()) as u32;
        if unsafe { windows::Win32::System::ProcessStatus::EnumProcesses(pids.as_mut_ptr(), buffer_bytes, &mut bytes_returned) }.is_err() {
            break;
        }
        let count = (bytes_returned as usize) / std::mem::size_of::<u32>();
        if count < pids.len() || pids.len() >= 16384 {
            pids.truncate(count);
            break;
        }
        pids.resize(pids.len() * 2, 0);
    }
    for pid in pids {
        if pid == 0 || pid == std::process::id() || handled_pids.contains(&pid) { continue; }
        let Ok(process) = ProcessExit::capture(pid) else { continue; };
        if !is_target_image(&process.identity().image) { continue; }
        handled_pids.insert(pid);
        closed_any = true;
        let _ = close_legacy_tray_process(&process, true);
        let _ = process.wait_exited(Duration::from_secs(5).min(deadline.saturating_duration_since(Instant::now())));
    }
    if closed_any {
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

pub fn close_legacy_updater_splash() -> Result<(), &'static str> {
    use std::time::Duration;
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM, TRUE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::*;

    unsafe extern "system" fn visit(window: HWND, data: LPARAM) -> BOOL {
        let windows = unsafe { &mut *(data.0 as *mut Vec<(HWND, u32)>) };
        let mut title = [0_u16; 64];
        let length = unsafe { GetWindowTextW(window, &mut title) };
        if length > 0 {
            let text = String::from_utf16_lossy(&title[..length as usize]);
            if text.eq_ignore_ascii_case("ZaborUpdater") {
                let mut pid = 0;
                unsafe { GetWindowThreadProcessId(window, Some(&mut pid)); }
                windows.push((window, pid));
            }
        }
        TRUE
    }

    let mut windows = Vec::new();
    unsafe { EnumWindows(Some(visit), LPARAM((&mut windows as *mut Vec<(HWND, u32)>) as isize)) }.map_err(|_| "hybrid-close-splash-failed")?;
    for (window, pid) in windows {
        if pid == 0 || pid == std::process::id() { continue; }
        let Ok(process) = ProcessExit::capture(pid) else { continue; };
        let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        if process.wait_exited(Duration::from_secs(2)).is_err() {
            let _ = close_legacy_tray_process(&process, true);
            let _ = process.wait_exited(Duration::from_secs(3));
        }
    }
    Ok(())
}

fn close_legacy_tray_process(process: &ProcessExit, force: bool) -> Result<(), &'static str> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::RestartManager::*;

    const ERROR: &str = "hybrid-setup-close-legacy-tray-failed";
    let mut session = 0;
    let mut key = [0_u16; (CCH_RM_SESSION_KEY + 1) as usize];
    unsafe { RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())) }.ok().map_err(|_| ERROR)?;
    let created_at = process.identity().created_at;
    let target = RM_UNIQUE_PROCESS {
        dwProcessId: process.identity().process_id,
        ProcessStartTime: FILETIME { dwLowDateTime: created_at as u32, dwHighDateTime: (created_at >> 32) as u32 },
    };
    let flags = if force { RmForceShutdown.0 as u32 } else { 0 };
    let result = unsafe { RmRegisterResources(session, None, Some(&[target]), None).ok()
        .and_then(|_| RmShutdown(session, flags, None).ok()) };
    unsafe { RmEndSession(session) }.ok().map_err(|_| ERROR)?;
    result.map_err(|_| ERROR)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub process_id: u32,
    pub created_at: u64,
    pub image: std::path::PathBuf,
}

pub struct ProcessExit {
    handle: std::os::windows::io::OwnedHandle,
    identity: ProcessIdentity,
}

impl ProcessExit {
    pub fn current() -> Result<Self, &'static str> {
        Self::capture(unsafe { windows::Win32::System::Threading::GetCurrentProcessId() })
    }

    pub fn capture_webview(
        controller: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller,
    ) -> Result<Self, &'static str> {
        let webview = unsafe { controller.CoreWebView2() }
            .map_err(|_| "temporary-webview-controller-unavailable")?;
        let mut pid = 0;
        unsafe { webview.BrowserProcessId(&mut pid) }
            .map_err(|_| "temporary-webview-process-id-unavailable")?;
        Self::capture(pid).map_err(|_| "temporary-webview-process-unavailable")
    }

    pub fn open(expected: &ProcessIdentity) -> Result<Self, &'static str> {
        if expected.process_id == 0 || expected.created_at == 0 || !expected.image.is_absolute() {
            return Err("private-update-original-process-identity-invalid");
        }
        let process = Self::capture(expected.process_id)?;
        if process.identity != *expected { return Err("private-update-original-process-identity-mismatch"); }
        Ok(process)
    }

    pub fn open_for_recovery(expected: &ProcessIdentity) -> Result<Option<Self>, &'static str> {
        use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
        use std::os::windows::io::AsRawHandle;
        if expected.process_id == 0 || expected.created_at == 0 || !expected.image.is_absolute() {
            return Err("private-update-original-process-identity-invalid");
        }
        let handle = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, expected.process_id) } {
            Ok(handle) => unsafe { OwnedHandle::from_raw_handle(handle.0) },
            Err(error) if error.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) => return Ok(None),
            Err(_) => return Err("private-update-original-process-unavailable"),
        };
        match unsafe { WaitForSingleObject(HANDLE(handle.as_raw_handle()), 0) } {
            WAIT_OBJECT_0 => Ok(None),
            WAIT_TIMEOUT => {
                let process = Self::from_handle(handle)?;
                if process.identity != *expected { return Err("private-update-original-process-identity-mismatch"); }
                Ok(Some(process))
            }
            _ => Err("private-update-original-process-wait-failed"),
        }
    }

    pub fn capture(process_id: u32) -> Result<Self, &'static str> {
        use std::os::windows::io::FromRawHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, process_id) }
            .map_err(|_| "private-update-original-process-unavailable")?;
        let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle.0) };
        Self::from_handle(handle)
    }

    pub(crate) fn from_handle(handle: std::os::windows::io::OwnedHandle) -> Result<Self, &'static str> {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetProcessId, GetProcessTimes, QueryFullProcessImageNameW, PROCESS_NAME_WIN32};
        use std::os::windows::io::AsRawHandle;
        let native = HANDLE(handle.as_raw_handle());
        let process_id = unsafe { GetProcessId(native) };
        if process_id == 0 { return Err("private-update-original-process-unavailable"); }
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        unsafe { GetProcessTimes(native, &mut creation, &mut exit, &mut kernel, &mut user) }
            .map_err(|_| "private-update-original-process-identity-unavailable")?;
        let mut image = vec![0_u16; 32768];
        let mut length = image.len() as u32;
        unsafe { QueryFullProcessImageNameW(native, PROCESS_NAME_WIN32, windows::core::PWSTR(image.as_mut_ptr()), &mut length) }
            .map_err(|_| "private-update-original-process-image-unavailable")?;
        if length == 0 || length as usize >= image.len() { return Err("private-update-original-process-image-unavailable"); }
        use std::os::windows::ffi::OsStringExt;
        let image = std::path::PathBuf::from(std::ffi::OsString::from_wide(&image[..length as usize]));
        let created_at = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
        if !image.is_absolute() || created_at == 0 { return Err("private-update-original-process-identity-invalid"); }
        Ok(Self { handle, identity: ProcessIdentity { process_id, created_at, image } })
    }

    pub fn identity(&self) -> &ProcessIdentity { &self.identity }

    pub(crate) fn handle(&self) -> &std::os::windows::io::OwnedHandle { &self.handle }

    pub fn wait_success(&self, timeout: std::time::Duration) -> Result<(), &'static str> {
        if self.wait_exited(timeout)? != 0 { return Err("private-update-original-process-drain-failed"); }
        Ok(())
    }

    pub fn wait_exited(&self, timeout: std::time::Duration) -> Result<u32, &'static str> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        let milliseconds = u32::try_from(timeout.as_millis()).ok().filter(|value| *value != u32::MAX)
            .ok_or("private-update-original-process-timeout-invalid")?;
        let handle = HANDLE(self.handle.as_raw_handle());
        match unsafe { WaitForSingleObject(handle, milliseconds) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Err("private-update-original-process-still-running"),
            _ => return Err("private-update-original-process-wait-failed"),
        }
        let mut exit_code = 0;
        unsafe { GetExitCodeProcess(handle, &mut exit_code) }.map_err(|_| "private-update-original-process-exit-unavailable")?;
        Ok(exit_code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_process_lease_refuses_existing_owner_and_reopens_only_after_original_release() {
        let name: Vec<_> = format!("Local\\ZABOR.Hybrid.Private.LeaseTest.{}", std::process::id()).encode_utf16().chain(Some(0)).collect();
        let owner = InstallLease::acquire(PCWSTR(name.as_ptr())).unwrap();
        assert!(InstallLease::acquire(PCWSTR(name.as_ptr())).is_err());
        drop(owner);
        drop(InstallLease::acquire(PCWSTR(name.as_ptr())).unwrap());
    }

    #[test]
    fn original_process_requires_exact_creation_and_image_and_never_uses_pid_only_completion() {
        let original = ProcessExit::current().unwrap();
        assert_eq!(original.identity().process_id, std::process::id());
        let held = ProcessExit::open(original.identity()).unwrap();
        assert_eq!(held.identity(), original.identity());
        let mut foreign = original.identity().clone();
        foreign.created_at += 1;
        assert!(ProcessExit::open(&foreign).is_err());
        foreign = original.identity().clone();
        foreign.image.set_file_name("foreign-process.exe");
        assert!(ProcessExit::open(&foreign).is_err());
        foreign = original.identity().clone();
        foreign.process_id = 0;
        assert!(ProcessExit::open(&foreign).is_err());
        assert_eq!(held.wait_success(std::time::Duration::ZERO), Err("private-update-original-process-still-running"));
        assert_eq!(held.wait_success(std::time::Duration::from_millis(u64::from(u32::MAX))), Err("private-update-original-process-timeout-invalid"));
    }

    #[test]
    fn recovery_process_observation_retains_live_unknown_identity_and_distinguishes_absent_pid() {
        let original = ProcessExit::current().unwrap();
        let reopened = ProcessExit::open_for_recovery(original.identity()).unwrap().unwrap();
        assert_eq!(reopened.identity(), original.identity());
        let mut foreign = original.identity().clone();
        foreign.created_at += 1;
        assert!(ProcessExit::open_for_recovery(&foreign).is_err());
        foreign = original.identity().clone();
        foreign.image.set_file_name("foreign-process.exe");
        assert!(ProcessExit::open_for_recovery(&foreign).is_err());
        foreign.process_id = 0;
        assert!(ProcessExit::open_for_recovery(&foreign).is_err());
        foreign.process_id = u32::MAX;
        assert!(ProcessExit::open_for_recovery(&foreign).unwrap().is_none());
    }

    #[test]
    fn original_handle_waits_for_exit_without_terminating_the_owner_or_accepting_failed_drain() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        for command in ["set /p held= >nul", "set /p held= >nul & exit /b 7"] {
            let mut child = Command::new("cmd.exe").args(["/d", "/c", command])
                .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
            let original = ProcessExit::capture(child.id()).unwrap();
            let held = ProcessExit::open(original.identity()).unwrap();
            drop(original);
            assert_eq!(held.wait_success(std::time::Duration::ZERO), Err("private-update-original-process-still-running"));
            let mut input = child.stdin.take().unwrap();
            input.write_all(b"owned\r\n").unwrap();
            drop(input);
            let result = held.wait_success(std::time::Duration::from_secs(10));
            let exit = child.wait().unwrap();
            if command.ends_with('7') {
                assert_eq!(exit.code(), Some(7));
                assert_eq!(result, Err("private-update-original-process-drain-failed"));
            } else {
                assert!(exit.success());
                assert_eq!(result, Ok(()));
            }
            assert!(ProcessExit::open_for_recovery(held.identity()).unwrap().is_none());
        }
    }
}
