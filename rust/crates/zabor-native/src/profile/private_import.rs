use super::import::{ImportError, check_path, directory_guard};
use fs2::FileExt;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const PROFILE_NAMESPACE: &str = "zabor-desktop-hybrid-private";
pub const PROFILE_DIRECTORY: &str = "native-profile";
pub const JOURNAL: &str = ".native-profile.import.pending.json";
pub const STAGE: &str = ".native-profile.import-stage";
pub const STATE: &str = ".native-profile.import-state";
pub const LOCK: &str = ".native-profile.import.lock";

struct Ownership {
    root: PathBuf,
    _lock: File,
    _directories: Vec<File>,
}

#[derive(Clone)]
pub struct Gate {
    ownership: Arc<Ownership>,
}

pub(crate) fn is_private_root(root: &Path) -> bool {
    root.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .eq_ignore_ascii_case(PROFILE_DIRECTORY)
    }) && root.parent().and_then(Path::file_name).is_some_and(|name| {
        name.to_string_lossy()
            .eq_ignore_ascii_case(PROFILE_NAMESPACE)
    })
}

fn present(path: &Path) -> Result<bool, ImportError> {
    check_path(path, true)?;
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(ImportError::Storage),
    }
}

fn require_clean(parent: &Path) -> Result<(), ImportError> {
    if present(&parent.join(JOURNAL))? || present(&parent.join(STAGE))? || present(&parent.join(STATE))? {
        return Err(ImportError::Recovery);
    }
    Ok(())
}

impl Gate {
    pub fn acquire(root: &Path) -> Result<Self, ImportError> {
        let gate = Self::acquire_lease(root, true)?;
        gate.require_clean()?;
        Ok(gate)
    }

    pub(super) fn acquire_pending(root: &Path) -> Result<Self, ImportError> {
        Self::acquire_lease(root, false)
    }

    fn acquire_lease(root: &Path, clean: bool) -> Result<Self, ImportError> {
        if !root.is_absolute() || !is_private_root(root) {
            return Err(ImportError::Path);
        }
        check_path(root, true)?;
        let parent = root.parent().ok_or(ImportError::Path)?;
        if clean { require_clean(parent)?; }
        let mut directories = Vec::new();
        for ancestor in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
            check_path(ancestor, true)?;
            match std::fs::symlink_metadata(ancestor) {
                Ok(metadata) if metadata.is_dir() => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    match std::fs::create_dir(ancestor) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(_) => return Err(ImportError::Storage),
                    }
                }
                Ok(_) => return Err(ImportError::Path),
                Err(_) => return Err(ImportError::Storage),
            }
            if !std::fs::symlink_metadata(ancestor)
                .map_err(|_| ImportError::Storage)?
                .is_dir()
            {
                return Err(ImportError::Path);
            }
            if let Some(directory) = directory_guard(ancestor)? {
                directories.push(directory);
            }
        }
        let parent = parent.canonicalize().map_err(|_| ImportError::Path)?;
        let lock_path = parent.join(LOCK);
        check_path(&lock_path, true)?;
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(3).custom_flags(0x0020_0000);
        }
        let lock = options.open(lock_path).map_err(|_| ImportError::Storage)?;
        #[cfg(windows)]
        if !zabor_desktop_platform::install_lease::single_link_file(&lock) {
            return Err(ImportError::Path);
        }
        lock.try_lock_exclusive().map_err(|_| ImportError::Locked)?;
        if clean { require_clean(&parent)?; }
        let root = parent.join(root.file_name().ok_or(ImportError::Path)?);
        Ok(Self {
            ownership: Arc::new(Ownership {
                root,
                _lock: lock,
                _directories: directories,
            }),
        })
    }

    pub fn profile_root(&self) -> &Path {
        &self.ownership.root
    }

    pub(crate) fn shares_ownership(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.ownership, &other.ownership)
    }

    pub(super) fn require_clean(&self) -> Result<(), ImportError> {
        check_path(self.profile_root(), true)?;
        require_clean(self.profile_root().parent().ok_or(ImportError::Path)?)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::profile::Profile;

    fn temporary() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("zabor-hybrid-private-import-gate-")
            .tempdir()
            .unwrap()
    }

    fn profile(root: &Path) -> PathBuf {
        root.join(PROFILE_NAMESPACE).join(PROFILE_DIRECTORY)
    }

    #[test]
    fn pending_private_transaction_blocks_normal_open_without_creating_profile_or_lock() {
        for marker in [JOURNAL, STAGE] {
            let fixture = temporary();
            let root = profile(fixture.path());
            std::fs::create_dir(root.parent().unwrap()).unwrap();
            std::fs::write(root.parent().unwrap().join(marker), b"unresolved").unwrap();
            assert!(matches!(Gate::acquire(&root), Err(ImportError::Recovery)));
            assert!(Profile::open(&root).is_err());
            assert!(!root.exists());
            assert!(!root.parent().unwrap().join(LOCK).exists());
            assert_eq!(
                std::fs::read_dir(root.parent().unwrap()).unwrap().count(),
                1
            );
            fixture.close().unwrap();
        }
    }

    #[test]
    fn private_gate_retains_original_lease_and_directory_pins_through_profile_ownership() {
        let fixture = temporary();
        let root = profile(fixture.path());
        let gate = Gate::acquire(&root).unwrap();
        assert!(!root.exists());
        let retained = gate.clone();
        let profile = Profile::open_private(gate).unwrap();
        profile
            .write_settings(&serde_json::json!({"language":"ru"}))
            .unwrap();
        assert!(matches!(Gate::acquire(&root), Err(ImportError::Locked)));
        assert!(std::fs::rename(root.parent().unwrap(), fixture.path().join("moved")).is_err());
        drop(retained);
        assert!(matches!(Gate::acquire(&root), Err(ImportError::Locked)));
        drop(profile);
        let reopened = Profile::open(&root).unwrap();
        assert_eq!(reopened.read_settings().unwrap()["language"], "ru");
        drop(reopened);
        fixture.close().unwrap();
    }

    #[test]
    fn unresolved_journal_preserves_existing_private_profile_bytes_and_never_opens_it() {
        let fixture = temporary();
        let root = profile(fixture.path());
        let profile = Profile::open(&root).unwrap();
        profile
            .write_settings(&serde_json::json!({"language":"en"}))
            .unwrap();
        drop(profile);
        let before = std::fs::read(root.join("settings.json")).unwrap();
        let journal = root.parent().unwrap().join(JOURNAL);
        std::fs::write(&journal, b"invalid-or-interrupted").unwrap();
        assert!(Profile::open(&root).is_err());
        assert_eq!(std::fs::read(root.join("settings.json")).unwrap(), before);
        assert_eq!(std::fs::read(&journal).unwrap(), b"invalid-or-interrupted");
        fixture.close().unwrap();
    }

    #[test]
    fn retained_gate_rechecks_pending_state_before_profile_creation() {
        let fixture = temporary();
        let root = profile(fixture.path());
        let gate = Gate::acquire(&root).unwrap();
        std::fs::write(root.parent().unwrap().join(JOURNAL), b"unresolved").unwrap();
        assert!(Profile::open_private(gate).is_err());
        assert!(!root.exists());
        fixture.close().unwrap();
    }

    #[test]
    fn private_pending_state_does_not_gate_or_modify_native_beta_or_neighbor_profiles() {
        let fixture = temporary();
        let root = profile(fixture.path());
        std::fs::create_dir(root.parent().unwrap()).unwrap();
        std::fs::write(root.parent().unwrap().join(JOURNAL), b"unresolved").unwrap();
        for name in [super::super::import::BETA_PROFILE, "owned-neighbor-fixture"] {
            let neighbor = fixture.path().join(name);
            let profile = Profile::open(&neighbor).unwrap();
            profile
                .write_settings(&serde_json::json!({"language":"ru"}))
                .unwrap();
            drop(profile);
            assert!(matches!(Gate::acquire(&neighbor), Err(ImportError::Path)));
            assert_eq!(
                Profile::open(&neighbor).unwrap().read_settings().unwrap()["language"],
                "ru"
            );
        }
        assert!(!root.exists());
        fixture.close().unwrap();
    }

    #[test]
    fn wrong_target_traversal_and_linked_lock_fail_without_redirecting_profile_storage() {
        let fixture = temporary();
        for root in [
            PathBuf::from("relative"),
            fixture
                .path()
                .join(PROFILE_NAMESPACE)
                .join("..\\native-profile"),
            fixture.path().join("native-profile"),
        ] {
            assert!(matches!(Gate::acquire(&root), Err(ImportError::Path)));
        }
        assert_eq!(std::fs::read_dir(fixture.path()).unwrap().count(), 0);
        let root = profile(fixture.path());
        std::fs::create_dir(root.parent().unwrap()).unwrap();
        let sentinel = fixture.path().join("preserved.fixture");
        std::fs::write(&sentinel, b"unchanged").unwrap();
        std::fs::hard_link(&sentinel, root.parent().unwrap().join(LOCK)).unwrap();
        assert!(matches!(Gate::acquire(&root), Err(ImportError::Path)));
        assert!(!root.exists());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"unchanged");
        fixture.close().unwrap();
    }

    #[test]
    fn junction_namespace_never_redirects_gate_or_profile_into_a_neighbor_directory() {
        let fixture = temporary();
        let neighbor = fixture.path().join("owned-neighbor-fixture");
        std::fs::create_dir(&neighbor).unwrap();
        std::fs::write(neighbor.join("preserved.fixture"), b"unchanged").unwrap();
        let junction = fixture.path().join(PROFILE_NAMESPACE);
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(junction.to_string_lossy().replace('/', "\\"))
            .arg(neighbor.to_string_lossy().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(matches!(
            Gate::acquire(&profile(fixture.path())),
            Err(ImportError::Path)
        ));
        assert!(Profile::open(&profile(fixture.path())).is_err());
        assert_eq!(std::fs::read_dir(&neighbor).unwrap().count(), 1);
        assert_eq!(
            std::fs::read(neighbor.join("preserved.fixture")).unwrap(),
            b"unchanged"
        );
        std::fs::remove_dir(junction).unwrap();
        fixture.close().unwrap();
    }
}
