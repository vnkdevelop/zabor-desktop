#[cfg(any(debug_assertions, test))]
use crate::private_startup::PROFILE_NAMESPACE;
use crate::private_startup::{absolute_directory, Error};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zabor_native::profile::{Profile, ProfileError};

pub struct Ownership {
    profile: Arc<Profile>,
    webview_root: PathBuf,
    _webview_lock: File,
    _directories: Vec<File>,
}

#[cfg(windows)]
fn directory_chain(path: &Path, create: bool) -> Result<Vec<File>, Error> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    if !absolute_directory(path) {
        return Err(Error::Environment);
    }
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(metadata) if metadata.is_dir() && metadata.file_attributes() & 0x400 == 0 => {}
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(Error::Environment),
        }
    }
    let mut directories = Vec::new();
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if create && !ancestor.exists() {
            match std::fs::create_dir(ancestor) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(Error::Environment),
            }
        }
        let directory = OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x0200_0000 | 0x0020_0000)
            .open(ancestor)
            .map_err(|_| Error::Environment)?;
        let metadata = directory.metadata().map_err(|_| Error::Environment)?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
            return Err(Error::Environment);
        }
        directories.push(directory);
    }
    Ok(directories)
}

#[cfg(not(windows))]
fn directory_chain(_path: &Path, _create: bool) -> Result<Vec<File>, Error> {
    Err(Error::Environment)
}

#[cfg(windows)]
fn webview_lock(webview_root: &Path) -> Result<(PathBuf, File), Error> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let webview_root = webview_root
        .canonicalize()
        .map_err(|_| Error::WebviewUnavailable)?;
    let lock_path = webview_root.join(".hybrid-webview.lock");
    match std::fs::symlink_metadata(&lock_path) {
        Ok(metadata) if metadata.is_file() && metadata.file_attributes() & 0x400 == 0 => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(Error::WebviewUnavailable),
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .custom_flags(0x0020_0000)
        .open(lock_path)
        .map_err(|error| match error.raw_os_error() {
            Some(32 | 33) => Error::WebviewLocked,
            _ => Error::WebviewUnavailable,
        })?;
    let metadata = lock.metadata().map_err(|_| Error::WebviewUnavailable)?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
        return Err(Error::WebviewUnavailable);
    }
    Ok((webview_root, lock))
}

#[cfg(not(windows))]
fn webview_lock(_webview_root: &Path) -> Result<(PathBuf, File), Error> {
    Err(Error::Environment)
}

impl Ownership {
    pub(super) fn open(profile_root: &Path, webview_root: &Path) -> Result<Self, Error> {
        if !absolute_directory(profile_root)
            || !absolute_directory(webview_root)
            || profile_root.starts_with(webview_root)
            || webview_root.starts_with(profile_root)
        {
            return Err(Error::Environment);
        }
        #[cfg(not(feature = "hybrid-standard"))]
        let import_gate = zabor_native::profile::private_import::Gate::acquire(profile_root)
            .map_err(|error| match error {
                zabor_native::profile::import::ImportError::Locked => Error::ProfileLocked,
                _ => Error::ProfileUnavailable,
            })?;
        let mut directories = directory_chain(profile_root, true)?;
        #[cfg(not(feature = "hybrid-standard"))]
        let profile = Profile::open_private(import_gate)
            .map(Arc::new)
            .map_err(|error| match error {
                ProfileError::Locked => Error::ProfileLocked,
                ProfileError::Storage | ProfileError::Secret => Error::ProfileUnavailable,
            })?;
        #[cfg(feature = "hybrid-standard")]
        let profile = Profile::open(profile_root)
            .map(Arc::new)
            .map_err(|error| match error {
                ProfileError::Locked => Error::ProfileLocked,
                ProfileError::Storage | ProfileError::Secret => Error::ProfileUnavailable,
            })?;
        directories.extend(directory_chain(webview_root, true)?);
        let (webview_root, lock) = webview_lock(webview_root)?;
        Ok(Self {
            profile,
            webview_root,
            _webview_lock: lock,
            _directories: directories,
        })
    }

    #[cfg(windows)]
    pub(super) fn adopt(profile: Arc<Profile>, webview_root: &Path) -> Result<Self, Error> {
        let profile_root = profile.root().to_path_buf();
        if !absolute_directory(webview_root)
            || profile_root.starts_with(webview_root)
            || webview_root.starts_with(&profile_root)
        {
            return Err(Error::Environment);
        }
        let mut directories = directory_chain(&profile_root, false)?;
        directories.extend(directory_chain(webview_root, true)?);
        let (webview_root, lock) = webview_lock(webview_root)?;
        Ok(Self {
            profile,
            webview_root,
            _webview_lock: lock,
            _directories: directories,
        })
    }

    pub fn profile(&self) -> Arc<Profile> {
        self.profile.clone()
    }

    pub fn webview_root(&self) -> &Path {
        &self.webview_root
    }

    pub(super) fn matches(&self, configuration: &crate::private_startup::Configuration) -> bool {
        directory_chain(configuration.profile_root(), false).is_ok()
            && directory_chain(configuration.webview_root(), false).is_ok()
            && configuration
                .profile_root()
                .canonicalize()
                .is_ok_and(|root| root == self.profile.root())
            && configuration
                .webview_root()
                .canonicalize()
                .is_ok_and(|root| root == self.webview_root)
    }

    #[cfg(debug_assertions)]
    pub fn fixture(id: &str) -> Result<Self, Error> {
        use std::io::Read;
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::Arguments);
        }
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Environment)?)
            .join("Temp");
        let root = base.join(format!("zabor-hybrid-persistent-{id}"));
        let mut directories = directory_chain(&root, false)?;
        let marker_path = root.join("owned.fixture");
        #[cfg(windows)]
        {
            use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
            let marker = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .custom_flags(0x0020_0000)
                .open(marker_path)
                .map_err(|_| Error::Environment)?;
            let metadata = marker.metadata().map_err(|_| Error::Environment)?;
            if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 {
                return Err(Error::Environment);
            }
            let mut contents = Vec::new();
            (&marker)
                .take(33)
                .read_to_end(&mut contents)
                .map_err(|_| Error::Environment)?;
            if contents != id.as_bytes() {
                return Err(Error::Environment);
            }
            directories.push(marker);
        }
        #[cfg(not(windows))]
        return Err(Error::Environment);
        let profile_root = root
            .join("roaming")
            .join(PROFILE_NAMESPACE)
            .join("native-profile");
        let webview_root = root.join("local").join(PROFILE_NAMESPACE).join("webview");
        let mut owner = Self::open(&profile_root, &webview_root)?;
        owner._directories.extend(directories);
        Ok(owner)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn temporary() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("zabor-hybrid-persistent-owner-")
            .tempdir()
            .unwrap()
    }

    fn roots(root: &Path) -> (PathBuf, PathBuf) {
        (
            root.join("roaming")
                .join(PROFILE_NAMESPACE)
                .join("native-profile"),
            root.join("local").join(PROFILE_NAMESPACE).join("webview"),
        )
    }

    #[test]
    fn paired_owner_pins_original_profile_and_webview_until_final_release_and_preserves_bytes() {
        let root = temporary();
        let (native, webview) = roots(root.path());
        let owner = Ownership::open(&native, &webview).unwrap();
        owner
            .profile()
            .write_settings(&serde_json::json!({"language":"ru"}))
            .unwrap();
        std::fs::write(webview.join("owned-cache.fixture"), b"preserved").unwrap();
        assert!(matches!(
            Ownership::open(&native, &webview),
            Err(Error::ProfileLocked)
        ));
        assert!(std::fs::rename(webview.parent().unwrap(), root.path().join("moved")).is_err());
        assert!(std::fs::rename(native.parent().unwrap(), root.path().join("moved")).is_err());
        drop(owner);
        let reopened = Ownership::open(&native, &webview).unwrap();
        assert_eq!(
            reopened.profile().read_settings().unwrap()["language"],
            "ru"
        );
        assert_eq!(
            std::fs::read(webview.join("owned-cache.fixture")).unwrap(),
            b"preserved"
        );
        drop(reopened);
        root.close().unwrap();
    }

    #[test]
    fn existing_webview_lease_rejects_admission_and_releases_only_the_attempted_native_profile() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = temporary();
        let (native, webview) = roots(root.path());
        drop(Ownership::open(&native, &webview).unwrap());
        let lock = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(webview.join(".hybrid-webview.lock"))
            .unwrap();
        assert!(matches!(
            Ownership::open(&native, &webview),
            Err(Error::WebviewLocked)
        ));
        drop(Profile::open(&native).unwrap());
        drop(lock);
        drop(Ownership::open(&native, &webview).unwrap());
        root.close().unwrap();
    }

    #[cfg(not(feature = "hybrid-standard"))]
    #[test]
    fn pending_private_import_blocks_paired_ownership_before_native_or_webview_creation() {
        for marker in [
            zabor_native::profile::private_import::JOURNAL,
            zabor_native::profile::private_import::STAGE,
        ] {
            let root = temporary();
            let (native, webview) = roots(root.path());
            std::fs::create_dir_all(native.parent().unwrap()).unwrap();
            let pending = native.parent().unwrap().join(marker);
            std::fs::write(&pending, b"unresolved-private-import").unwrap();
            assert!(matches!(
                Ownership::open(&native, &webview),
                Err(Error::ProfileUnavailable)
            ));
            assert!(!native.exists() && !webview.exists());
            assert_eq!(std::fs::read(&pending).unwrap(), b"unresolved-private-import");
            assert_eq!(std::fs::read_dir(native.parent().unwrap()).unwrap().count(), 1);
            root.close().unwrap();
        }
    }

    #[test]
    fn malformed_paths_and_webview_files_fail_closed_without_import_or_cache_erasure() {
        let root = temporary();
        let (native, webview) = roots(root.path());
        for invalid in [
            Path::new("relative"),
            Path::new(r"C:\owned\..\stable"),
            Path::new(r"\\server\share"),
        ] {
            assert!(matches!(
                Ownership::open(invalid, &webview),
                Err(Error::Environment)
            ));
        }
        assert!(matches!(
            Ownership::open(&native, &native),
            Err(Error::Environment)
        ));
        assert!(!native.exists() && !webview.exists());
        std::fs::create_dir_all(&webview).unwrap();
        std::fs::create_dir(webview.join(".hybrid-webview.lock")).unwrap();
        assert!(matches!(
            Ownership::open(&native, &webview),
            Err(Error::WebviewUnavailable)
        ));
        assert!(webview.join(".hybrid-webview.lock").is_dir());
        drop(Profile::open(&native).unwrap());
        root.close().unwrap();
    }

    #[test]
    fn junction_ancestors_never_redirect_webview_or_native_storage_into_another_directory() {
        let root = temporary();
        let (native, webview) = roots(root.path());
        let target = root.path().join("unrelated-owned-fixture");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("preserved.fixture"), b"unchanged").unwrap();
        let junction = root.path().join("local");
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(junction.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(matches!(
            Ownership::open(&native, &webview),
            Err(Error::Environment)
        ));
        assert_eq!(
            std::fs::read(target.join("preserved.fixture")).unwrap(),
            b"unchanged"
        );
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
        std::fs::remove_dir(junction).unwrap();
        root.close().unwrap();
    }

    #[cfg(debug_assertions)]
    #[test]
    fn persistent_fixture_requires_exact_owned_marker_before_native_or_webview_creation() {
        let id = format!(
            "{:032x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Temp");
        let root = tempfile::Builder::new()
            .prefix(&format!("zabor-hybrid-persistent-{id}"))
            .rand_bytes(0)
            .tempdir_in(&base)
            .unwrap();
        assert!(matches!(Ownership::fixture(&id), Err(Error::Environment)));
        std::fs::write(root.path().join("owned.fixture"), b"wrong-owner").unwrap();
        assert!(matches!(Ownership::fixture(&id), Err(Error::Environment)));
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        std::fs::write(root.path().join("owned.fixture"), &id).unwrap();
        let owner = Ownership::fixture(&id).unwrap();
        assert!(std::fs::rename(
            root.path(),
            base.join(format!("zabor-hybrid-persistent-moved-{id}"))
        )
        .is_err());
        assert!(std::fs::write(root.path().join("owned.fixture"), b"replacement").is_err());
        drop(owner);
        root.close().unwrap();
    }
}
