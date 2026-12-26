use crate::install_lease::{FileIdentity, file_identity, single_link_file};
use crate::install_snapshot::{absolute, pin_namespace};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows::core::w;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::Storage::FileSystem::{FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories, SetDllDirectoryW};
use windows::Win32::System::ProcessStatus::{K32EnumProcessModulesEx, K32GetModuleFileNameExW, LIST_MODULES_ALL};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetProcessMitigationPolicy, ProcessDynamicCodePolicy, ProcessExtensionPointDisablePolicy,
    ProcessImageLoadPolicy, SetProcessMitigationPolicy,
};

const FAILURE: &str = "private-update-helper-loader-rejected";
const MODULE_FAILURE: &str = "private-update-helper-loaded-module-rejected";
const SAFE_SEARCH_PERMANENT: u32 = 0x0000_0001 | 0x0000_8000;

fn windows_directory() -> Result<PathBuf, &'static str> {
    let mut buffer = vec![0_u16; 32768];
    let length = unsafe { GetWindowsDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() { return Err(FAILURE); }
    let path = PathBuf::from(OsString::from_wide(&buffer[..length]));
    if !absolute(&path) { return Err(FAILURE); }
    Ok(path)
}

fn system_directory() -> Result<PathBuf, &'static str> {
    let mut buffer = vec![0_u16; 32768];
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() { return Err(FAILURE); }
    let path = PathBuf::from(OsString::from_wide(&buffer[..length]));
    if !absolute(&path) { return Err(FAILURE); }
    Ok(path)
}

fn open_system_file(path: &Path) -> Result<File, &'static str> {
    let file = OpenOptions::new().read(true).share_mode(7).custom_flags(0x00200000).open(path).map_err(|_| FAILURE)?;
    let metadata = file.metadata().map_err(|_| FAILURE)?;
    if !metadata.is_file() || metadata.file_attributes() & 0x410 != 0 { return Err(FAILURE); }
    Ok(file)
}

fn final_normalized_path(file: &File) -> Result<String, &'static str> {
    let mut buffer = vec![0_u16; 32768];
    let length = unsafe { GetFinalPathNameByHandleW(HANDLE(file.as_raw_handle()), &mut buffer, FILE_NAME_NORMALIZED) } as usize;
    if length == 0 || length >= buffer.len() { return Err(FAILURE); }
    let value = OsString::from_wide(&buffer[..length]).into_string().map_err(|_| FAILURE)?;
    let stripped = value.strip_prefix(r"\\?\").unwrap_or(&value);
    if !absolute(Path::new(stripped)) { return Err(FAILURE); }
    Ok(stripped.to_ascii_lowercase())
}

pub fn verify_system_and_sxs_resolution(
    snapshot_root: &Path,
    system_imports: &BTreeSet<String>,
    require_common_controls_v6: bool,
) -> Result<(), &'static str> {
    let _snapshot_pins = pin_namespace(snapshot_root)?;
    let windows = windows_directory()?;
    let system = system_directory()?;
    let _windows_pins = pin_namespace(&windows)?;
    let _system_pins = pin_namespace(&system)?;
    for import in system_imports {
        let lower = import.to_ascii_lowercase();
        if crate::install_pe::api_contract(&lower) { continue; }
        if !lower.is_ascii() || lower.contains(['\\', '/', ':']) { return Err(FAILURE); }
        if std::fs::symlink_metadata(snapshot_root.join(&lower)).is_ok() { return Err(FAILURE); }
        let _file = open_system_file(&system.join(&lower))?;
    }
    if require_common_controls_v6 {
        let winsxs = windows.join("WinSxS");
        let _winsxs_pins = pin_namespace(&winsxs)?;
        let mut found = false;
        for entry in std::fs::read_dir(&winsxs).map_err(|_| FAILURE)? {
            let entry = entry.map_err(|_| FAILURE)?;
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.starts_with("amd64_microsoft.windows.common-controls_6595b64144ccf1df_6.0.") { continue; }
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| FAILURE)?;
            if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 { continue; }
            let _assembly_pins = pin_namespace(&path)?;
            if open_system_file(&path.join("comctl32.dll")).is_ok() {
                found = true;
                break;
            }
        }
        if !found { return Err(FAILURE); }
    }
    Ok(())
}

pub fn harden_helper_loader() -> Result<(), &'static str> {
    unsafe { SetDllDirectoryW(w!("")) }.map_err(|_| FAILURE)?;
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.map_err(|_| FAILURE)?;
    unsafe { windows::Win32::Storage::FileSystem::SetSearchPathMode(SAFE_SEARCH_PERMANENT) }.map_err(|_| FAILURE)?;
    let mut image_flags = 0_u32;
    unsafe {
        GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessImageLoadPolicy,
            (&mut image_flags as *mut u32).cast(),
            std::mem::size_of_val(&image_flags),
        )
    }.map_err(|_| FAILURE)?;
    if image_flags & 7 != 7 { return Err(FAILURE); }
    let mut extension_flags = 0_u32;
    unsafe {
        GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessExtensionPointDisablePolicy,
            (&mut extension_flags as *mut u32).cast(),
            std::mem::size_of_val(&extension_flags),
        )
    }.map_err(|_| FAILURE)?;
    if extension_flags & 1 != 1 { return Err(FAILURE); }
    let prohibit_dynamic: u32 = 1;
    unsafe {
        SetProcessMitigationPolicy(
            ProcessDynamicCodePolicy,
            (&prohibit_dynamic as *const u32).cast(),
            std::mem::size_of_val(&prohibit_dynamic),
        )
    }.map_err(|_| FAILURE)?;
    let mut dynamic_flags = 0_u32;
    unsafe {
        GetProcessMitigationPolicy(
            GetCurrentProcess(),
            ProcessDynamicCodePolicy,
            (&mut dynamic_flags as *mut u32).cast(),
            std::mem::size_of_val(&dynamic_flags),
        )
    }.map_err(|_| FAILURE)?;
    if dynamic_flags & 1 != 1 { return Err(FAILURE); }
    Ok(())
}

pub fn audit_loaded_modules(snapshot_root: &Path, allowed_snapshot_files: &[(String, FileIdentity)]) -> Result<(), &'static str> {
    let snapshot_pins = pin_namespace(snapshot_root).map_err(|_| MODULE_FAILURE)?;
    let snapshot_final = final_normalized_path(snapshot_pins.last().ok_or(MODULE_FAILURE)?).map_err(|_| MODULE_FAILURE)?;
    let windows = windows_directory().map_err(|_| MODULE_FAILURE)?;
    let system = system_directory().map_err(|_| MODULE_FAILURE)?;
    let winsxs = windows.join("WinSxS");
    let system_pins = pin_namespace(&system).map_err(|_| MODULE_FAILURE)?;
    let system_final = final_normalized_path(system_pins.last().ok_or(MODULE_FAILURE)?).map_err(|_| MODULE_FAILURE)?;
    let winsxs_pins = pin_namespace(&winsxs).map_err(|_| MODULE_FAILURE)?;
    let winsxs_final = final_normalized_path(winsxs_pins.last().ok_or(MODULE_FAILURE)?).map_err(|_| MODULE_FAILURE)?;
    let mut capacity = 256_usize;
    let mut modules = loop {
        let mut list = vec![HMODULE::default(); capacity];
        let mut needed = 0_u32;
        let ok = unsafe {
            K32EnumProcessModulesEx(
                GetCurrentProcess(),
                list.as_mut_ptr(),
                (list.len() * std::mem::size_of::<HMODULE>()) as u32,
                &mut needed,
                LIST_MODULES_ALL.0,
            )
        };
        if !ok.as_bool() || needed == 0 { return Err(MODULE_FAILURE); }
        let count = needed as usize / std::mem::size_of::<HMODULE>();
        if count <= list.len() {
            list.truncate(count);
            break list;
        }
        if count > 4096 { return Err(MODULE_FAILURE); }
        capacity = count;
    };
    if modules.is_empty() { return Err(MODULE_FAILURE); }
    let snapshot_prefix = format!("{snapshot_final}\\");
    let system_prefix = format!("{system_final}\\");
    let winsxs_prefix = format!("{winsxs_final}\\");
    for module in modules.drain(..) {
        let mut path_buf = vec![0_u16; 32768];
        let length = unsafe { K32GetModuleFileNameExW(Some(GetCurrentProcess()), Some(module), &mut path_buf) } as usize;
        if length == 0 || length >= path_buf.len() { return Err(MODULE_FAILURE); }
        let module_path = PathBuf::from(OsString::from_wide(&path_buf[..length]));
        if !absolute(&module_path) { return Err(MODULE_FAILURE); }
        let parent = module_path.parent().ok_or(MODULE_FAILURE)?;
        let _parent_pins = pin_namespace(parent).map_err(|_| MODULE_FAILURE)?;
        let file = open_system_file(&module_path).map_err(|_| MODULE_FAILURE)?;
        let final_path = final_normalized_path(&file).map_err(|_| MODULE_FAILURE)?;
        if let Some(relative) = final_path.strip_prefix(&snapshot_prefix) {
            if relative.contains('\\') || !single_link_file(&file) { return Err(MODULE_FAILURE); }
            let identity = file_identity(&file).map_err(|_| MODULE_FAILURE)?;
            if !allowed_snapshot_files.iter().any(|(name, allowed)| name.eq_ignore_ascii_case(relative) && *allowed == identity) {
                return Err(MODULE_FAILURE);
            }
        } else if !final_path.starts_with(&system_prefix) && !final_path.starts_with(&winsxs_prefix) {
            return Err(MODULE_FAILURE);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_and_sxs_resolution_accepts_system32_and_winsxs_and_rejects_missing_or_shadowed_libraries() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-loader-sxs-").tempdir().unwrap();
        let imports = BTreeSet::from(["kernel32.dll".to_owned(), "ktmw32.dll".to_owned(), "comctl32.dll".to_owned(), "api-ms-win-crt-runtime-l1-1-0.dll".to_owned()]);
        verify_system_and_sxs_resolution(root.path(), &imports, true).unwrap();
        std::fs::write(root.path().join("kernel32.dll"), b"shadow").unwrap();
        assert!(verify_system_and_sxs_resolution(root.path(), &imports, true).is_err());
        std::fs::remove_file(root.path().join("kernel32.dll")).unwrap();
        let missing = BTreeSet::from(["zabor-missing-system-library.dll".to_owned()]);
        assert!(verify_system_and_sxs_resolution(root.path(), &missing, true).is_err());
        let current = std::env::current_exe().unwrap();
        let file = File::open(&current).unwrap();
        let allowed = vec![(current.file_name().unwrap().to_string_lossy().into_owned(), file_identity(&file).unwrap())];
        audit_loaded_modules(current.parent().unwrap(), &allowed).unwrap();
        assert!(audit_loaded_modules(root.path(), &allowed).is_err());
        root.close().unwrap();
    }
}
