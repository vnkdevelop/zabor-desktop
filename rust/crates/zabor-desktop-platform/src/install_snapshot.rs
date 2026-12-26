use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT};
use windows::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, EqualSid, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, SE_DACL_PROTECTED, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const FAILURE: &str = "private-update-detached-snapshot-rejected";

struct LocalAllocation(*mut std::ffi::c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) { unsafe { let _ = LocalFree(Some(HLOCAL(self.0))); } }
}

fn security(directory: bool) -> Result<LocalAllocation, &'static str> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.map_err(|_| FAILURE)?;
    let token = unsafe { OwnedHandle::from_raw_handle(token.0) };
    let mut size = 0;
    let _ = unsafe { GetTokenInformation(HANDLE(token.as_raw_handle()), TokenUser, None, 0, &mut size) };
    if size < std::mem::size_of::<TOKEN_USER>() as u32 || size > 65536 { return Err(FAILURE); }
    let mut user = vec![0_usize; (size as usize).div_ceil(std::mem::size_of::<usize>())];
    unsafe { GetTokenInformation(HANDLE(token.as_raw_handle()), TokenUser, Some(user.as_mut_ptr().cast()), size, &mut size) }.map_err(|_| FAILURE)?;
    let sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(sid, &mut text) }.map_err(|_| FAILURE)?;
    let _text = LocalAllocation(text.0.cast());
    let sid = unsafe { text.to_string() }.map_err(|_| FAILURE)?;
    let flags = if directory { "OICI" } else { "" };
    let descriptor = format!("O:{sid}D:P(A;{flags};FA;;;{sid})(A;{flags};FA;;;SY)").encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let mut output = PSECURITY_DESCRIPTOR::default();
    unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(descriptor.as_ptr()), SDDL_REVISION_1, &mut output, None) }.map_err(|_| FAILURE)?;
    Ok(LocalAllocation(output.0))
}

pub fn create_owned_directory(path: &Path) -> Result<(), &'static str> {
    if !absolute(path) { return Err(FAILURE); }
    let descriptor = security(true)?;
    let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0, bInheritHandle: false.into() };
    let path = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    unsafe { CreateDirectoryW(PCWSTR(path.as_ptr()), Some(&attributes)) }.map_err(|_| FAILURE)
}

fn protected_object(file: &File, directory: bool) -> Result<(), &'static str> {
    let expected = security(directory)?;
    let mut actual = PSECURITY_DESCRIPTOR::default();
    unsafe { GetSecurityInfo(HANDLE(file.as_raw_handle()), SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
        None, None, None, None, Some(&mut actual)) }.ok().map_err(|_| FAILURE)?;
    let _actual = LocalAllocation(actual.0);
    let mut owner = PSID::default();
    let mut expected_owner = PSID::default();
    let mut defaulted = Default::default();
    let mut control = 0;
    let mut revision = 0;
    let mut present = Default::default();
    let mut acl: *mut ACL = std::ptr::null_mut();
    let mut expected_acl: *mut ACL = std::ptr::null_mut();
    unsafe {
        GetSecurityDescriptorOwner(actual, &mut owner, &mut defaulted).map_err(|_| FAILURE)?;
        GetSecurityDescriptorOwner(PSECURITY_DESCRIPTOR(expected.0), &mut expected_owner, &mut defaulted).map_err(|_| FAILURE)?;
        EqualSid(owner, expected_owner).map_err(|_| FAILURE)?;
        GetSecurityDescriptorControl(actual, &mut control, &mut revision).map_err(|_| FAILURE)?;
        GetSecurityDescriptorDacl(actual, &mut present, &mut acl, &mut defaulted).map_err(|_| FAILURE)?;
    }
    if control & SE_DACL_PROTECTED.0 == 0 || !present.as_bool() || acl.is_null() { return Err(FAILURE); }
    unsafe { GetSecurityDescriptorDacl(PSECURITY_DESCRIPTOR(expected.0), &mut present, &mut expected_acl, &mut defaulted) }.map_err(|_| FAILURE)?;
    if !present.as_bool() || expected_acl.is_null() { return Err(FAILURE); }
    let actual = unsafe { std::slice::from_raw_parts(acl.cast::<u8>(), (*acl).AclSize as usize) };
    let expected = unsafe { std::slice::from_raw_parts(expected_acl.cast::<u8>(), (*expected_acl).AclSize as usize) };
    if actual != expected { return Err(FAILURE); }
    Ok(())
}

pub fn require_owned_file(file: &File) -> Result<(), &'static str> {
    if !crate::install_lease::single_link_file(file) { return Err(FAILURE); }
    protected_object(file, false)
}

pub fn pin_owned_directory(path: &Path) -> Result<Vec<File>, &'static str> {
    let pins = pin_namespace(path)?;
    protected_object(pins.last().ok_or(FAILURE)?, true)?;
    Ok(pins)
}

pub fn create_owned_file(path: &Path) -> Result<File, &'static str> {
    let _namespace = pin_owned_directory(path.parent().ok_or(FAILURE)?)?;
    create_protected_file(path)
}

pub fn create_namespace_owned_file(path: &Path) -> Result<File, &'static str> {
    let _namespace = pin_namespace(path.parent().ok_or(FAILURE)?)?;
    create_protected_file(path)
}

fn create_protected_file(path: &Path) -> Result<File, &'static str> {
    use windows::Win32::Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_WRITE_THROUGH, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ};
    if !absolute(path) { return Err(FAILURE); }
    let descriptor = security(false)?;
    let attributes = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0, bInheritHandle: false.into() };
    let path = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let handle = unsafe { CreateFileW(PCWSTR(path.as_ptr()), FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
        FILE_SHARE_READ, Some(&attributes), CREATE_NEW, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_WRITE_THROUGH, None) }
        .map_err(|_| FAILURE)?;
    let file = File::from(unsafe { OwnedHandle::from_raw_handle(handle.0) });
    require_owned_file(&file)?;
    Ok(file)
}

pub fn absolute(path: &Path) -> bool {
    path.is_absolute() && path.components().all(|part| match part {
        Component::Prefix(prefix) => matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)),
        Component::RootDir | Component::Normal(_) => true,
        Component::CurDir | Component::ParentDir => false,
    })
}

pub fn pin_namespace(path: &Path) -> Result<Vec<File>, &'static str> {
    if !absolute(path) { return Err(FAILURE); }
    let mut pins = Vec::new();
    let mut current = PathBuf::new();
    for part in path.components() {
        current.push(part.as_os_str());
        if matches!(part, Component::Prefix(_)) || !current.is_absolute() { continue; }
        let file = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(&current).map_err(|_| FAILURE)?;
        let metadata = file.metadata().map_err(|_| FAILURE)?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 { return Err(FAILURE); }
        pins.push(file);
    }
    Ok(pins)
}

pub struct PinnedSnapshot {
    root: PathBuf,
    image: PathBuf,
    _image: File,
    _namespace: Vec<File>,
}

impl PinnedSnapshot {
    pub fn pin(root: &Path) -> Result<Self, &'static str> {
        let namespace = pin_namespace(root)?;
        protected_object(namespace.last().ok_or(FAILURE)?, true)?;
        let image = root.join("zabor-hybrid-private.exe");
        let pin = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(&image).map_err(|_| FAILURE)?;
        if !crate::install_lease::single_link_file(&pin) { return Err(FAILURE); }
        Ok(Self { root: root.into(), image, _image: pin, _namespace: namespace })
    }

    pub fn root(&self) -> &Path { &self.root }
    pub fn image(&self) -> &Path { &self.image }

    pub fn root_identity(&self) -> Result<crate::install_lease::FileIdentity, &'static str> {
        crate::install_lease::file_identity(self._namespace.last().ok_or(FAILURE)?)
    }

    pub fn image_identity(&self) -> Result<crate::install_lease::FileIdentity, &'static str> {
        crate::install_lease::file_identity(&self._image)
    }

    pub fn require_private(&self) -> Result<(), &'static str> {
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(FAILURE)?)
            .join("zabor-desktop-hybrid-private/update-helper");
        let name = self.root.file_name().ok_or(FAILURE)?.to_str().ok_or(FAILURE)?;
        let nonce = name.strip_prefix(".private-helper-").ok_or(FAILURE)?;
        if !absolute(&base) || self.root.parent() != Some(base.as_path()) || nonce.len() != 32
            || !nonce.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) { return Err(FAILURE); }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_snapshot_requires_explicit_protected_user_system_acl_and_pins_image_and_namespace() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-snapshot-acl-").tempdir().unwrap();
        let inherited = root.path().join("inherited");
        std::fs::create_dir(&inherited).unwrap();
        std::fs::write(inherited.join("zabor-hybrid-private.exe"), b"non-executable").unwrap();
        assert!(PinnedSnapshot::pin(&inherited).is_err());
        let owned = root.path().join("owned");
        create_owned_directory(&owned).unwrap();
        std::fs::write(owned.join("zabor-hybrid-private.exe"), b"non-executable").unwrap();
        let snapshot = PinnedSnapshot::pin(&owned).unwrap();
        assert!(std::fs::write(snapshot.image(), b"changed").is_err());
        assert!(std::fs::rename(&owned, root.path().join("moved")).is_err());
        assert!(snapshot.require_private().is_err());
        drop(snapshot);
        std::fs::hard_link(owned.join("zabor-hybrid-private.exe"), owned.join("alias.fixture")).unwrap();
        assert!(PinnedSnapshot::pin(&owned).is_err());
        root.close().unwrap();
    }

    #[test]
    fn install_owned_journal_files_have_protected_exact_acl_create_new_and_write_through_handles() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-journal-acl-").tempdir().unwrap();
        let owned = root.path().join("owned");
        create_owned_directory(&owned).unwrap();
        let pins = pin_owned_directory(&owned).unwrap();
        let path = owned.join("journal.enc");
        let mut file = create_owned_file(&path).unwrap();
        use std::io::Write;
        file.write_all(b"protected-test-journal").unwrap();
        file.sync_all().unwrap();
        require_owned_file(&file).unwrap();
        assert!(create_owned_file(&path).is_err());
        assert!(std::fs::write(&path, b"changed").is_err());
        let read = OpenOptions::new().read(true).share_mode(3).open(&path).unwrap();
        require_owned_file(&read).unwrap();
        assert_eq!(crate::install_lease::file_identity(&file).unwrap(), crate::install_lease::file_identity(&read).unwrap());
        drop(read);
        drop(file);
        std::fs::write(owned.join("inherited.enc"), b"inherited").unwrap();
        assert!(require_owned_file(&File::open(owned.join("inherited.enc")).unwrap()).is_err());
        std::fs::hard_link(&path, owned.join("alias.enc")).unwrap();
        assert!(require_owned_file(&File::open(&path).unwrap()).is_err());
        drop(pins);
        root.close().unwrap();
    }

    #[test]
    fn install_owned_namespace_accepts_canonical_disk_paths_without_opening_a_bare_verbatim_prefix() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-canonical-acl-").tempdir().unwrap();
        let owned = root.path().join("owned");
        create_owned_directory(&owned).unwrap();
        let normal = pin_owned_directory(&owned).unwrap();
        let canonical = owned.canonicalize().unwrap();
        let canonical_pins = pin_owned_directory(&canonical).unwrap();
        assert_eq!(crate::install_lease::file_identity(normal.last().unwrap()).unwrap(),
            crate::install_lease::file_identity(canonical_pins.last().unwrap()).unwrap());
        assert!(std::fs::rename(&owned, root.path().join("moved")).is_err());
        drop(canonical_pins);
        drop(normal);
        root.close().unwrap();
    }

    #[test]
    fn namespace_owned_files_protect_the_file_without_rewriting_existing_parent_acl() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-namespace-journal-acl-").tempdir().unwrap();
        let parent = root.path().join("existing-namespace");
        std::fs::create_dir(&parent).unwrap();
        assert!(pin_owned_directory(&parent).is_err());
        assert!(create_owned_file(&parent.join("refused.bin")).is_err());
        let path = parent.join("journal.enc");
        let mut file = create_namespace_owned_file(&path).unwrap();
        use std::io::Write;
        file.write_all(b"encrypted-fixture-only").unwrap();
        file.sync_all().unwrap();
        require_owned_file(&file).unwrap();
        assert!(pin_owned_directory(&parent).is_err());
        assert!(!parent.join("refused.bin").exists());
        assert!(create_namespace_owned_file(&path).is_err());
        assert!(std::fs::write(&path, b"changed").is_err());
        drop(file);
        require_owned_file(&read_pin(&path)).unwrap();
        root.close().unwrap();
    }

    fn read_pin(path: &Path) -> File {
        OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(path).unwrap()
    }
}
