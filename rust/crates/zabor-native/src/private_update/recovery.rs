use super::*;
use crate::private_update::{TrustedManifestKey, installation::VerifiedInstallation, snapshot::VerifiedSnapshot};
use std::collections::BTreeSet;
use std::os::windows::fs::MetadataExt;
use std::time::Duration;
use zabor_desktop_platform::install_lease::{FileIdentity, single_link_file};
use zabor_desktop_platform::install_snapshot::{PinnedSnapshot, pin_namespace};
use zabor_desktop_platform::install_transaction::{delete_empty_verified_dir, delete_verified_file, rename_verified_directory, restore_uninstall_registration};

pub struct Recovery<'a> {
    journal: Journal,
    snapshot: VerifiedSnapshot,
    statement: RetainedInstaller,
    installer: RetainedInstaller,
    expected_installer: crate::private_update::Installer,
    original: Option<ProcessExit>,
    helper: Option<ProcessExit>,
    trust: &'a TrustedManifestKey,
}

fn read_pinned(path: &Path, limit: u64) -> Result<Vec<u8>, Error> {
    let mut file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(path).map_err(|_| Error::Storage)?;
    read(&mut file, limit)
}

pub fn verify_installed_tree(root: &Path, trust: &TrustedManifestKey, expected_version: &str,
    expected_seal: &str, expected_uninstaller_sha256: Option<&str>) -> Result<VerifiedInstallation, Error> {
    let _namespace = pin_namespace(root).map_err(|_| Error::Storage)?;
    let raw = read_pinned(&root.join(".private-admission.json"), 8 * 1024 * 1024)?;
    let signature = read_pinned(&root.join(".private-admission.sig"), 64)?;
    let installation = VerifiedInstallation::verify(&raw, &signature, trust, expected_version)?;
    if installation.seal() != expected_seal { return Err(Error::InstalledState); }
    let owner = read_pinned(&root.join(".private-owner"), 512)?;
    let expected_owner = format!("com.zabor.hybrid-private\n{expected_seal}\nUNSIGNED-LOCAL-NOT-PUBLIC\n");
    if owner != expected_owner.as_bytes() { return Err(Error::InstalledState); }
    let digest_bytes = read_pinned(&root.join(".private-uninstaller.sha256"), 64)?;
    let uninstaller_digest = std::str::from_utf8(&digest_bytes).map_err(|_| Error::Payload)?;
    if !uninstaller_digest.len().eq(&64) || !uninstaller_digest.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
        return Err(Error::Payload);
    }
    if let Some(expected) = expected_uninstaller_sha256 {
        if uninstaller_digest != expected { return Err(Error::Payload); }
    }
    let uninstaller = read_pinned(&root.join("Uninstall.exe"), crate::private_update::MAX_INSTALLER_BYTES)?;
    if crate::private_update::digest(&uninstaller) != uninstaller_digest { return Err(Error::Payload); }
    let mut expected_files = BTreeSet::new();
    for record in installation.payload() {
        let bytes = read_pinned(&root.join(&record.path), record.size)?;
        if bytes.len() as u64 != record.size || crate::private_update::digest(&bytes) != record.sha256 { return Err(Error::Payload); }
        expected_files.insert(record.path.clone());
    }
    expected_files.extend([
        ".private-admission.json".into(),
        ".private-admission.sig".into(),
        ".private-owner".into(),
        ".private-uninstaller.sha256".into(),
        "Uninstall.exe".into(),
    ]);
    let mut expected_dirs = BTreeSet::new();
    for name in &expected_files {
        for (index, byte) in name.bytes().enumerate() {
            if byte == b'/' { expected_dirs.insert(name[..index].to_owned()); }
        }
    }
    let mut queue = vec![root.to_path_buf()];
    while let Some(directory) = queue.pop() {
        let _dir_pins = pin_namespace(&directory).map_err(|_| Error::Storage)?;
        for entry in std::fs::read_dir(&directory).map_err(|_| Error::Storage)? {
            let path = entry.map_err(|_| Error::Storage)?.path();
            let relative = path.strip_prefix(root).map_err(|_| Error::Storage)?.to_str().ok_or(Error::Storage)?.replace('\\', "/");
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
            if metadata.file_attributes() & 0x400 != 0 { return Err(Error::Storage); }
            if metadata.is_dir() {
                if !expected_dirs.remove(&relative) { return Err(Error::Payload); }
                queue.push(path);
            } else if metadata.is_file() {
                let file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(&path).map_err(|_| Error::Storage)?;
                if !single_link_file(&file) || !expected_files.remove(&relative) { return Err(Error::Payload); }
            } else {
                return Err(Error::Payload);
            }
        }
    }
    if !expected_files.is_empty() || !expected_dirs.is_empty() { return Err(Error::Payload); }
    Ok(installation)
}

pub(in super::super) fn delete_verified_tree(root: &Path) -> Result<(), Error> {
    let parent = root.parent().ok_or(Error::Storage)?;
    let _parent_pins = pin_namespace(parent).map_err(|_| Error::Storage)?;
    let mut queue = vec![root.to_path_buf()];
    let mut files = Vec::new();
    let mut directories = Vec::new();
    while let Some(directory) = queue.pop() {
        let metadata = std::fs::symlink_metadata(&directory).map_err(|_| Error::Storage)?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x410 != 0x10 { return Err(Error::Storage); }
        directories.push(directory.clone());
        for entry in std::fs::read_dir(&directory).map_err(|_| Error::Storage)? {
            let path = entry.map_err(|_| Error::Storage)?.path();
            let child_meta = std::fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
            if child_meta.file_attributes() & 0x400 != 0 { return Err(Error::Storage); }
            if child_meta.is_dir() { queue.push(path); }
            else if child_meta.is_file() { files.push(path); }
            else { return Err(Error::Storage); }
        }
    }
    for file in files { delete_verified_file(&file, None).map_err(|_| Error::Storage)?; }
    for directory in directories.into_iter().rev() { delete_empty_verified_dir(&directory).map_err(|_| Error::Storage)?; }
    Ok(())
}

pub(in super::super) fn delete_staged_file_if_present(path: &Path, expected: FileIdentity) -> Result<(), Error> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => delete_verified_file(path, Some(expected)).map_err(|_| Error::Storage),
        Err(_) => Err(Error::Storage),
    }
}

pub(in super::super) fn rollback_to_previous_at(installed_root: &Path, rollback_root: &Path, ownership: &Ownership,
    trust: &TrustedManifestKey, restore_registry: bool) -> Result<(), Error> {
    let has_rollback = match std::fs::symlink_metadata(rollback_root) {
        Ok(meta) if meta.file_attributes() & 0x400 == 0 => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        _ => return Err(Error::Storage),
    };
    if has_rollback {
        verify_installed_tree(rollback_root, trust, &ownership.installed_version, &ownership.installation_seal, None)?;
        let has_installed = match std::fs::symlink_metadata(installed_root) {
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => return Err(Error::Storage),
        };
        if has_installed { delete_verified_tree(installed_root)?; }
        rename_verified_directory(rollback_root, installed_root).map_err(|_| Error::Storage)?;
        verify_installed_tree(installed_root, trust, &ownership.installed_version, &ownership.installation_seal, None)?;
        if restore_registry {
            restore_uninstall_registration(installed_root, &ownership.installed_version, &ownership.installation_seal)
                .map_err(|_| Error::Storage)?;
        }
    } else {
        verify_installed_tree(installed_root, trust, &ownership.installed_version, &ownership.installation_seal, None)?;
    }
    delete_staged_file_if_present(&ownership.installer.path, ownership.installer.identity.file_identity())?;
    delete_staged_file_if_present(&ownership.statement.path, ownership.statement.identity.file_identity())?;
    Ok(())
}

pub fn reconcile_startup_recovery(trust: &TrustedManifestKey, _now: u64) -> Result<(), Error> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
    let ownership_base = local.join(crate::private_update::PROFILE_NAMESPACE).join("update-ownership");
    let snapshots_base = local.join(crate::private_update::PROFILE_NAMESPACE).join("update-helper");
    let installed_root = local.join("Programs/ZABOR Hybrid Private");
    let current_exe = std::env::current_exe().map_err(|_| Error::InstalledState)?;
    reconcile_at(&ownership_base, &snapshots_base, &installed_root, trust, true, &current_exe)
}

pub(crate) fn reconcile_at(ownership_base: &Path, snapshots_base: &Path, installed_root: &Path,
    trust: &TrustedManifestKey, restore_registry: bool, current_exe: &Path) -> Result<(), Error> {
    match std::fs::symlink_metadata(ownership_base) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Error::Storage),
        Ok(_) => {}
    }
    let _ownership_ns = pin_owned_directory(ownership_base).map_err(|_| Error::Storage)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(ownership_base).map_err(|_| Error::Storage)? {
        let entry = entry.map_err(|_| Error::Storage)?;
        let name = entry.file_name().into_string().map_err(|_| Error::Storage)?;
        if !nonce(&name) { return Err(Error::Storage); }
        entries.push((name, entry.path()));
    }
    drop(_ownership_ns);
    for (name, journal_dir) in entries {
        let mut journal = Journal::open_at(&journal_dir)?;
        let expected_snapshot = snapshots_base.join(&name);
        if journal.entry.ownership.snapshot_root != expected_snapshot { return Err(Error::Storage); }
        if matches!(journal.entry.phase, Phase::Refused | Phase::Committed | Phase::RolledBack) {
            if let Some(helper) = &journal.entry.helper {
                if let Some(process) = ProcessExit::open_for_recovery(&helper.identity()).map_err(|_| Error::Busy)? {
                    process.wait_exited(Duration::from_secs(15)).map_err(|_| Error::Busy)?;
                }
            }
            let snapshot_dir = journal.entry.ownership.snapshot_root.clone();
            drop(journal);
            delete_verified_tree(&journal_dir)?;
            if !current_exe.starts_with(&snapshot_dir) && std::fs::symlink_metadata(&snapshot_dir).is_ok() {
                delete_verified_tree(&snapshot_dir)?;
            }
            continue;
        }
        if let Some(helper) = &journal.entry.helper {
            if let Some(process) = ProcessExit::open_for_recovery(&helper.identity()).map_err(|_| Error::Busy)? {
                process.wait_exited(Duration::ZERO).map_err(|_| Error::Busy)?;
            }
        }
        match journal.entry.phase {
            Phase::Prepared | Phase::Helper => {
                let original_id = journal.entry.ownership.original.identity();
                if original_id.process_id != std::process::id() {
                    if let Some(process) = ProcessExit::open_for_recovery(&original_id).map_err(|_| Error::Busy)? {
                        process.wait_exited(Duration::ZERO).map_err(|_| Error::Busy)?;
                    }
                }
                journal.refuse_dead()?;
                let ownership = journal.entry.ownership.clone();
                delete_staged_file_if_present(&ownership.installer.path, ownership.installer.identity.file_identity())?;
                delete_staged_file_if_present(&ownership.statement.path, ownership.statement.identity.file_identity())?;
                drop(journal);
                delete_verified_tree(&journal_dir)?;
                if !current_exe.starts_with(&ownership.snapshot_root) && std::fs::symlink_metadata(&ownership.snapshot_root).is_ok() {
                    delete_verified_tree(&ownership.snapshot_root)?;
                }
            }
            Phase::CommitIntent | Phase::Installing | Phase::VerifyingHealth | Phase::RollingBack => {
                let ownership = journal.entry.ownership.clone();
                if current_exe.starts_with(installed_root) && std::fs::symlink_metadata(&ownership.rollback_root).is_ok() {
                    return Err(Error::InstalledState);
                }
                if journal.entry.phase != Phase::RollingBack { journal.begin_rollback()?; }
                rollback_to_previous_at(installed_root, &ownership.rollback_root, &ownership, trust, restore_registry)?;
                journal.record_rolled_back()?;
                drop(journal);
                delete_verified_tree(&journal_dir)?;
                if !current_exe.starts_with(&ownership.snapshot_root) && std::fs::symlink_metadata(&ownership.snapshot_root).is_ok() {
                    delete_verified_tree(&ownership.snapshot_root)?;
                }
            }
            Phase::Healthy => {
                let ownership = journal.entry.ownership.clone();
                verify_installed_tree(installed_root, trust, &ownership.target_version, &ownership.target_seal, Some(&ownership.target_uninstaller_sha256))?;
                match std::fs::symlink_metadata(&ownership.rollback_root) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Ok(_) => {
                        verify_installed_tree(&ownership.rollback_root, trust, &ownership.installed_version, &ownership.installation_seal, None)?;
                        delete_verified_tree(&ownership.rollback_root)?;
                    }
                    Err(_) => return Err(Error::Storage),
                }
                delete_staged_file_if_present(&ownership.installer.path, ownership.installer.identity.file_identity())?;
                delete_staged_file_if_present(&ownership.statement.path, ownership.statement.identity.file_identity())?;
                journal.record_committed()?;
                drop(journal);
                delete_verified_tree(&journal_dir)?;
                if !current_exe.starts_with(&ownership.snapshot_root) && std::fs::symlink_metadata(&ownership.snapshot_root).is_ok() {
                    delete_verified_tree(&ownership.snapshot_root)?;
                }
            }
            Phase::Refused | Phase::Committed | Phase::RolledBack => unreachable!(),
        }
    }
    Ok(())
}

impl<'a> Recovery<'a> {
    pub fn open(name: &str, trust: &'a TrustedManifestKey, now: u64) -> Result<Self, Error> {
        if !nonce(name) { return Err(Error::Policy); }
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
        let private = local.join(crate::private_update::PROFILE_NAMESPACE);
        let profile = PathBuf::from(std::env::var_os("APPDATA").ok_or(Error::Storage)?)
            .join(crate::private_update::PROFILE_NAMESPACE).join("native-profile");
        let recovery = Self::open_at(&private.join("update-ownership").join(name), &private.join("update-helper").join(name),
            &profile, &local.join("Programs/ZABOR Hybrid Private"), trust, now)?;
        recovery.snapshot.pin().require_private().map_err(|_| Error::InstalledState)?;
        Ok(recovery)
    }

    fn open_at(root: &Path, snapshot_root: &Path, profile_root: &Path, installed_root: &Path,
        trust: &'a TrustedManifestKey, now: u64) -> Result<Self, Error> {
        let journal = Journal::open_at(root)?;
        let ownership = &journal.entry.ownership;
        if root.file_name() != snapshot_root.file_name() || !root.file_name().and_then(|name| name.to_str()).is_some_and(nonce)
            || ownership.snapshot_root != snapshot_root || ownership.original.process_id == 0 || ownership.original.created_at == 0
            || ownership.original.image != installed_root.join(crate::private_update::EXECUTABLE)
            || ownership.statement.path.parent() != Some(profile_root) || ownership.installer.path.parent() != Some(profile_root) {
            return Err(Error::InstalledState);
        }
        let snapshot = VerifiedSnapshot::verify(PinnedSnapshot::pin(snapshot_root).map_err(|_| Error::Storage)?, trust, &ownership.installed_version)?;
        Self::require_snapshot(ownership, &snapshot)?;
        let mut statement = Self::retain(&ownership.statement.path, profile_root)?;
        let raw = read(&mut statement.image, 40 * 1024 * 1024)?;
        let value: Statement = serde_json::from_slice(&raw).map_err(|_| Error::Json)?;
        let (plan, evidence) = value.verify(trust, &ownership.installed_version, profile_root, now)?;
        let mut installer = Self::retain(&ownership.installer.path, profile_root)?;
        installer.revalidate(&plan.target().manifest().installer)?;
        let target = plan.target().manifest();
        if value.statement_path != ownership.statement.path || value.installer_path != ownership.installer.path
            || ownership.target_version != target.version
            || ownership.target_seal != target.release_manifest_sha256
            || ownership.target_uninstaller_sha256 != evidence.uninstaller_sha256()
            || ownership.statement != retained(&statement.path, &statement.image, crate::private_update::digest(&raw))?
            || ownership.installer != retained(&installer.path, &installer.image, target.installer.sha256.clone())?
            || ownership.profile_identity != Identity::from(file_identity(installer._namespace.last().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?)
            || ownership.manifest_sha256 != crate::private_update::digest(&value.manifest)
            || ownership.evidence_sha256 != crate::private_update::digest(&value.evidence)
            || ownership.acceptance_sha256 != crate::private_update::digest(&value.acceptance) { return Err(Error::InstalledState); }
        let original = ProcessExit::open(&ownership.original.identity()).ok();
        let helper = journal.entry.helper.as_ref().and_then(|helper| ProcessExit::open(&helper.identity()).ok());
        Ok(Self { journal, snapshot, statement, installer, expected_installer: target.installer.clone(), original, helper, trust })
    }

    fn retain(path: &Path, profile_root: &Path) -> Result<RetainedInstaller, Error> {
        let namespace = pin_namespace(profile_root).map_err(|_| Error::Storage)?;
        let image = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(path).map_err(|_| Error::Storage)?;
        let mut path = tempfile::TempPath::try_from_path(path).map_err(|_| Error::Storage)?;
        path.disable_cleanup(true);
        Ok(RetainedInstaller { image, path, _namespace: namespace })
    }

    fn require_snapshot(ownership: &Ownership, snapshot: &VerifiedSnapshot) -> Result<(), Error> {
        if ownership.snapshot_root != snapshot.pin().root()
            || ownership.snapshot_identity != Identity::from(snapshot.pin().root_identity().map_err(|_| Error::Storage)?)
            || ownership.snapshot_image_identity != Identity::from(snapshot.pin().image_identity().map_err(|_| Error::Storage)?)
            || ownership.installation_seal != snapshot.installation().seal()
            || ownership.installation_signature_sha256 != crate::private_update::digest(snapshot.installation().signature())
            || ownership.installed_version != snapshot.installation().version() { return Err(Error::InstalledState); }
        Ok(())
    }

    fn refresh(&mut self) -> Result<(), Error> {
        let journal = Journal::open_at(&self.journal.root)?;
        let valid_transition = matches!(
            (self.journal.entry.phase, journal.entry.phase),
            (Phase::Helper, Phase::CommitIntent | Phase::Refused)
                | (Phase::Prepared, Phase::Refused)
                | (Phase::CommitIntent, Phase::Installing | Phase::RollingBack)
                | (Phase::Installing, Phase::VerifyingHealth | Phase::RollingBack)
                | (Phase::VerifyingHealth, Phase::Healthy | Phase::RollingBack)
                | (Phase::Healthy, Phase::Committed)
                | (Phase::RollingBack, Phase::RolledBack)
        );
        if journal.entry.ownership != self.journal.entry.ownership || journal.entry.helper != self.journal.entry.helper
            || (!valid_transition && (journal.entry.phase != self.journal.entry.phase || journal.raw_sha256 != self.journal.raw_sha256)) {
            return Err(Error::Storage);
        }
        self.journal = journal;
        Ok(())
    }

    pub fn disposition(&mut self) -> Result<RecoveryDisposition, Error> {
        self.refresh()?;
        match self.journal.entry.phase {
            Phase::Refused => return Ok(RecoveryDisposition::Refused),
            Phase::Committed => return Ok(RecoveryDisposition::Committed),
            Phase::RolledBack => return Ok(RecoveryDisposition::RolledBack),
            _ => {}
        }
        Ok(self.helper.as_ref().map_or(RecoveryDisposition::RetainUnknown, |process| self.journal.disposition_with_process(process)))
    }

    pub fn wait_precommit_refusal(&mut self, timeout: Duration) -> Result<(), Error> {
        self.refresh()?;
        if self.journal.entry.phase != Phase::Helper { return Err(Error::Policy); }
        self.original.as_ref().ok_or(Error::Busy)?.wait_exited(Duration::ZERO).map_err(|_| Error::Busy)?;
        let process = self.helper.as_ref().ok_or(Error::Busy)?;
        process.wait_exited(timeout).map_err(|error| match error {
            "private-update-original-process-still-running" => Error::Busy,
            _ => Error::Storage,
        })?;
        self.refresh()?;
        if self.journal.entry.phase != Phase::Helper { return Err(Error::Policy); }
        let snapshot = VerifiedSnapshot::verify(PinnedSnapshot::pin(self.snapshot.pin().root()).map_err(|_| Error::Storage)?,
            self.trust, &self.journal.entry.ownership.installed_version)?;
        Self::require_snapshot(&self.journal.entry.ownership, &snapshot)?;
        let raw = read(&mut self.statement.image, 40 * 1024 * 1024)?;
        if self.journal.entry.ownership.statement != retained(&self.statement.path, &self.statement.image, crate::private_update::digest(&raw))? {
            return Err(Error::InstalledState);
        }
        self.installer.revalidate(&self.expected_installer)?;
        self.journal.refuse(self.helper.as_ref().ok_or(Error::Busy)?)
    }
}

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;
