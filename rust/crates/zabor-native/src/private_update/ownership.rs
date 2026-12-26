use super::{read, Error, RetainedInstaller, Statement};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use zabor_desktop_platform::install_lease::{ProcessExit, ProcessIdentity, file_identity};
use zabor_desktop_platform::install_snapshot::{create_owned_directory, create_owned_file, pin_owned_directory, require_owned_file};

pub(super) const ENTROPY: &[u8] = b"ZABOR-HYBRID-PRIVATE-OWNERSHIP-V1\0";
const LIMIT: u64 = 65536;
const NAMES: [&str; 10] = [
    "0-prepared.enc",
    "1-helper.enc",
    "2-commit.enc",
    "2-refused.enc",
    "3-installing.enc",
    "4-verifying.enc",
    "5-healthy.enc",
    "5-rollback.enc",
    "6-committed.enc",
    "6-rolled-back.enc",
];

#[path = "recovery.rs"]
pub(super) mod recovery;
pub use recovery::Recovery;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Process {
    process_id: u32,
    created_at: u64,
    image: PathBuf,
}

impl From<&ProcessIdentity> for Process {
    fn from(value: &ProcessIdentity) -> Self {
        Self { process_id: value.process_id, created_at: value.created_at, image: value.image.clone() }
    }
}

impl Process {
    fn identity(&self) -> ProcessIdentity {
        ProcessIdentity { process_id: self.process_id, created_at: self.created_at, image: self.image.clone() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Identity {
    volume_serial: u32,
    file_index: u64,
}

impl From<zabor_desktop_platform::install_lease::FileIdentity> for Identity {
    fn from(value: zabor_desktop_platform::install_lease::FileIdentity) -> Self {
        Self { volume_serial: value.volume_serial, file_index: value.file_index }
    }
}

impl Identity {
    pub(super) fn file_identity(&self) -> zabor_desktop_platform::install_lease::FileIdentity {
        zabor_desktop_platform::install_lease::FileIdentity { volume_serial: self.volume_serial, file_index: self.file_index }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RetainedFile {
    pub(super) path: PathBuf,
    pub(super) identity: Identity,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Ownership {
    original: Process,
    snapshot_root: PathBuf,
    snapshot_identity: Identity,
    snapshot_image_identity: Identity,
    pub(super) installation_seal: String,
    installation_signature_sha256: String,
    pub(super) installed_version: String,
    pub(super) target_version: String,
    pub(super) target_seal: String,
    pub(super) target_uninstaller_sha256: String,
    pub(super) rollback_root: PathBuf,
    pub(super) statement: RetainedFile,
    pub(super) installer: RetainedFile,
    profile_identity: Identity,
    manifest_sha256: String,
    evidence_sha256: String,
    acceptance_sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Phase {
    Prepared,
    Helper,
    CommitIntent,
    Refused,
    Installing,
    VerifyingHealth,
    Healthy,
    RollingBack,
    Committed,
    RolledBack,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    schema_version: u32,
    phase: Phase,
    previous_sha256: String,
    ownership: Ownership,
    helper: Option<Process>,
}

pub(super) struct Journal {
    root: PathBuf,
    _namespace: Vec<File>,
    files: Vec<(PathBuf, File)>,
    entry: Entry,
    raw_sha256: String,
    faulted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryDisposition {
    RetainUnknown,
    RetainLive,
    InstalledHealthRecoveryRequired,
    Refused,
    Committed,
    RolledBack,
}

fn directory(parent: &Path, name: &str) -> Result<PathBuf, Error> {
    let path = parent.join(name);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => create_owned_directory(&path).map_err(|_| Error::Storage)?,
        Err(_) => return Err(Error::Storage),
    }
    drop(pin_owned_directory(&path).map_err(|_| Error::Storage)?);
    Ok(path)
}

fn private_root(snapshot: &crate::private_update::snapshot::VerifiedSnapshot) -> Result<PathBuf, Error> {
    snapshot.pin().require_private().map_err(|_| Error::InstalledState)?;
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
    let parent = local.join(crate::private_update::PROFILE_NAMESPACE);
    let base = parent.join("update-ownership");
    Ok(base.join(snapshot.pin().root().file_name().ok_or(Error::Storage)?))
}

fn nonce(name: &str) -> bool {
    name.strip_prefix(".private-helper-").is_some_and(|value| value.len() == 32
        && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
}

fn settled(disposition: RecoveryDisposition) -> bool {
    matches!(disposition, RecoveryDisposition::Refused | RecoveryDisposition::Committed | RecoveryDisposition::RolledBack)
}

pub(super) fn require_idle() -> Result<(), Error> { require_idle_except(None) }

fn require_idle_except(except: Option<&Path>) -> Result<(), Error> {
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
    let base = local.join(crate::private_update::PROFILE_NAMESPACE).join("update-ownership");
    let snapshots = local.join(crate::private_update::PROFILE_NAMESPACE).join("update-helper");
    let _local = zabor_desktop_platform::install_snapshot::pin_namespace(&local).map_err(|_| Error::Storage)?;
    match std::fs::symlink_metadata(base.parent().ok_or(Error::Storage)?) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return require_no_orphans(&snapshots, &base, except),
        Err(_) => return Err(Error::Storage),
        Ok(_) => { drop(zabor_desktop_platform::install_snapshot::pin_namespace(base.parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?); }
    }
    match std::fs::symlink_metadata(&base) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return require_no_orphans(&snapshots, &base, except),
        Err(_) => return Err(Error::Storage),
        Ok(_) => {}
    }
    require_idle_at(&base, &snapshots)?;
    require_no_orphans(&snapshots, &base, except)
}

fn require_no_orphans(snapshots: &Path, journals: &Path, except: Option<&Path>) -> Result<(), Error> {
    match std::fs::symlink_metadata(snapshots) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Error::Storage),
        Ok(_) => {}
    }
    let _namespace = zabor_desktop_platform::install_snapshot::pin_namespace(snapshots).map_err(|_| Error::Storage)?;
    for entry in std::fs::read_dir(snapshots).map_err(|_| Error::Storage)? {
        let entry = entry.map_err(|_| Error::Storage)?;
        let path = entry.path();
        if !entry.file_name().to_str().is_some_and(nonce) { return Err(Error::Storage); }
        let _snapshot = pin_owned_directory(&path).map_err(|_| Error::Storage)?;
        if except == Some(path.as_path()) { continue; }
        let journal = Journal::open_at(&journals.join(entry.file_name()))?;
        if journal.entry.ownership.snapshot_root != path || !settled(journal.disposition()) { return Err(Error::Busy); }
    }
    Ok(())
}

fn require_idle_at(base: &Path, snapshots: &Path) -> Result<(), Error> {
    let _namespace = pin_owned_directory(base).map_err(|_| Error::Storage)?;
    for entry in std::fs::read_dir(base).map_err(|_| Error::Storage)? {
        let entry = entry.map_err(|_| Error::Storage)?;
        if !entry.file_name().to_str().is_some_and(nonce) { return Err(Error::Storage); }
        let journal = Journal::open_at(&entry.path())?;
        if journal.entry.ownership.snapshot_root != snapshots.join(entry.file_name()) { return Err(Error::Storage); }
        if !settled(journal.disposition()) { return Err(Error::Busy); }
    }
    Ok(())
}

fn retained(path: &Path, file: &File, sha256: String) -> Result<RetainedFile, Error> {
    Ok(RetainedFile { path: path.into(), identity: file_identity(file).map_err(|_| Error::Storage)?.into(), sha256 })
}

impl Journal {
    pub(super) fn prepare(snapshot: &crate::private_update::snapshot::VerifiedSnapshot, original: &ProcessExit,
        statement: &RetainedInstaller, installer: &super::StagedInstaller, raw: &[u8]) -> Result<Self, Error> {
        require_idle_except(Some(snapshot.pin().root()))?;
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
        let rollback_root = local.join("Programs").join(format!("ZABOR Hybrid Private.rollback-{}", snapshot.installation().seal()));
        let profile = installer.file._namespace.last().ok_or(Error::Storage)?;
        let value: Statement = serde_json::from_slice(raw).map_err(|_| Error::Json)?;
        let target = installer.plan.target().manifest();
        let ownership = Ownership {
            original: original.identity().into(), snapshot_root: snapshot.pin().root().into(),
            snapshot_identity: snapshot.pin().root_identity().map_err(|_| Error::Storage)?.into(),
            snapshot_image_identity: snapshot.pin().image_identity().map_err(|_| Error::Storage)?.into(),
            installation_seal: snapshot.installation().seal().into(),
            installation_signature_sha256: crate::private_update::digest(snapshot.installation().signature()),
            installed_version: snapshot.installation().version().into(),
            target_version: target.version.clone(),
            target_seal: target.release_manifest_sha256.clone(),
            target_uninstaller_sha256: installer.evidence.uninstaller_sha256().into(),
            rollback_root,
            statement: retained(&statement.path, &statement.image, crate::private_update::digest(raw))?,
            installer: retained(installer.stage_path(), &installer.file.image, target.installer.sha256.clone())?,
            profile_identity: file_identity(profile).map_err(|_| Error::Storage)?.into(),
            manifest_sha256: crate::private_update::digest(&value.manifest),
            evidence_sha256: crate::private_update::digest(&value.evidence),
            acceptance_sha256: crate::private_update::digest(&value.acceptance),
        };
        let root = private_root(snapshot)?;
        let base = root.parent().ok_or(Error::Storage)?;
        drop(directory(base.parent().ok_or(Error::Storage)?, "update-ownership")?);
        Self::create_at(&root, ownership)
    }

    fn create_at(root: &Path, ownership: Ownership) -> Result<Self, Error> {
        let _parent = pin_owned_directory(root.parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?;
        create_owned_directory(root).map_err(|_| Error::Storage)?;
        let namespace = pin_owned_directory(root).map_err(|_| Error::Storage)?;
        let entry = Entry { schema_version: 1, phase: Phase::Prepared, previous_sha256: String::new(), ownership, helper: None };
        let mut journal = Self { root: root.into(), _namespace: namespace, files: Vec::new(), entry, raw_sha256: String::new(), faulted: false };
        journal.persist(NAMES[0])?;
        Ok(journal)
    }

    fn persist(&mut self, name: &str) -> Result<(), Error> {
        if self.faulted { return Err(Error::Storage); }
        self.faulted = true;
        let raw = serde_json::to_vec(&self.entry).map_err(|_| Error::Json)?;
        if raw.len() > LIMIT as usize { return Err(Error::Length); }
        let encrypted = windows_dpapi::encrypt_data(&raw, windows_dpapi::Scope::User, Some(ENTROPY)).map_err(|_| Error::Storage)?;
        let mut bytes = b"ZHO1".to_vec();
        bytes.extend(encrypted);
        if bytes.len() > LIMIT as usize { return Err(Error::Length); }
        let path = self.root.join(name);
        let mut file = create_owned_file(&path).map_err(|_| Error::Storage)?;
        file.write_all(&bytes).map_err(|_| Error::Storage)?;
        file.sync_all().map_err(|_| Error::Storage)?;
        if read(&mut file, LIMIT)? != bytes { return Err(Error::Storage); }
        let identity = file_identity(&file).map_err(|_| Error::Storage)?;
        drop(file);
        let mut retained = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(&path).map_err(|_| Error::Storage)?;
        require_owned_file(&retained).map_err(|_| Error::Storage)?;
        if file_identity(&retained).map_err(|_| Error::Storage)? != identity || read(&mut retained, LIMIT)? != bytes { return Err(Error::Storage); }
        self.files.push((path, retained));
        self.raw_sha256 = crate::private_update::digest(&raw);
        self.faulted = false;
        Ok(())
    }

    fn advance(&mut self, phase: Phase, name: &str) -> Result<(), Error> {
        self.entry.previous_sha256 = self.raw_sha256.clone();
        self.entry.phase = phase;
        self.persist(name)
    }

    pub(super) fn record_helper(&mut self, helper: &ProcessIdentity) -> Result<(), Error> {
        if self.entry.phase != Phase::Prepared || helper.image != self.entry.ownership.snapshot_root.join(crate::private_update::EXECUTABLE)
            || helper.process_id == self.entry.ownership.original.process_id || helper.created_at == 0 { return Err(Error::InstalledState); }
        self.entry.helper = Some(helper.into());
        self.advance(Phase::Helper, NAMES[1])
    }

    pub(super) fn commit_intent(&mut self) -> Result<(), Error> {
        if self.entry.phase != Phase::Helper { return Err(Error::Policy); }
        self.advance(Phase::CommitIntent, NAMES[2])
    }

    pub(super) fn refuse(&mut self, helper: &ProcessExit) -> Result<(), Error> {
        if self.entry.phase != Phase::Helper || self.entry.helper.as_ref() != Some(&Process::from(helper.identity()))
            || helper.wait_exited(std::time::Duration::ZERO).is_err() { return Err(Error::Busy); }
        self.advance(Phase::Refused, NAMES[3])
    }

    pub(super) fn refuse_dead(&mut self) -> Result<(), Error> {
        match self.entry.phase {
            Phase::Prepared => {
                if self.entry.helper.is_some() { return Err(Error::Storage); }
                self.advance(Phase::Refused, NAMES[3])
            }
            Phase::Helper => {
                let helper = self.entry.helper.as_ref().ok_or(Error::Storage)?;
                if let Some(process) = ProcessExit::open_for_recovery(&helper.identity()).map_err(|_| Error::Busy)? {
                    process.wait_exited(std::time::Duration::ZERO).map_err(|_| Error::Busy)?;
                }
                self.advance(Phase::Refused, NAMES[3])
            }
            _ => Err(Error::Policy),
        }
    }

    pub(super) fn begin_installing(&mut self) -> Result<(), Error> {
        if self.entry.phase != Phase::CommitIntent { return Err(Error::Policy); }
        self.advance(Phase::Installing, NAMES[4])
    }

    pub(super) fn begin_verifying(&mut self) -> Result<(), Error> {
        if self.entry.phase != Phase::Installing { return Err(Error::Policy); }
        self.advance(Phase::VerifyingHealth, NAMES[5])
    }

    pub(super) fn record_healthy(&mut self) -> Result<(), Error> {
        if self.entry.phase != Phase::VerifyingHealth { return Err(Error::Policy); }
        self.advance(Phase::Healthy, NAMES[6])
    }

    pub(super) fn begin_rollback(&mut self) -> Result<(), Error> {
        if !matches!(self.entry.phase, Phase::CommitIntent | Phase::Installing | Phase::VerifyingHealth) { return Err(Error::Policy); }
        self.advance(Phase::RollingBack, NAMES[7])
    }

    pub(super) fn ownership(&self) -> &Ownership { &self.entry.ownership }

    pub(super) fn ensure_rollback(&mut self) -> Result<(), Error> {
        if self.entry.phase == Phase::RollingBack { return Ok(()); }
        self.begin_rollback()
    }

    pub(super) fn record_committed(&mut self) -> Result<(), Error> {
        if self.entry.phase != Phase::Healthy { return Err(Error::Policy); }
        self.advance(Phase::Committed, NAMES[8])
    }

    pub(super) fn record_rolled_back(&mut self) -> Result<(), Error> {
        if self.entry.phase != Phase::RollingBack { return Err(Error::Policy); }
        self.advance(Phase::RolledBack, NAMES[9])
    }

    pub(super) fn open_at(root: &Path) -> Result<Self, Error> {
        let namespace = pin_owned_directory(root).map_err(|_| Error::Storage)?;
        let mut names = std::fs::read_dir(root).map_err(|_| Error::Storage)?
            .map(|entry| entry.map_err(|_| Error::Storage).and_then(|entry| entry.file_name().into_string().map_err(|_| Error::Storage)))
            .collect::<Result<Vec<_>, _>>()?;
        names.sort();
        let expected: Vec<&str> = match names.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            ["0-prepared.enc"] => vec![NAMES[0]],
            ["0-prepared.enc", "2-refused.enc"] => vec![NAMES[0], NAMES[3]],
            ["0-prepared.enc", "1-helper.enc"] => vec![NAMES[0], NAMES[1]],
            ["0-prepared.enc", "1-helper.enc", "2-refused.enc"] => vec![NAMES[0], NAMES[1], NAMES[3]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc"] => vec![NAMES[0], NAMES[1], NAMES[2]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "4-verifying.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[5]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "4-verifying.enc", "5-healthy.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[5], NAMES[6]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "4-verifying.enc", "5-healthy.enc", "6-committed.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[5], NAMES[6], NAMES[8]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "5-rollback.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[7]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "5-rollback.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[7]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "4-verifying.enc", "5-rollback.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[5], NAMES[7]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "5-rollback.enc", "6-rolled-back.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[7], NAMES[9]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "5-rollback.enc", "6-rolled-back.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[7], NAMES[9]],
            ["0-prepared.enc", "1-helper.enc", "2-commit.enc", "3-installing.enc", "4-verifying.enc", "5-rollback.enc", "6-rolled-back.enc"] => vec![NAMES[0], NAMES[1], NAMES[2], NAMES[4], NAMES[5], NAMES[7], NAMES[9]],
            _ => return Err(Error::Storage),
        };
        let mut previous: Option<Entry> = None;
        let mut previous_sha256 = String::new();
        let mut files = Vec::new();
        for name in expected {
            let path = root.join(name);
            let mut file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(&path).map_err(|_| Error::Storage)?;
            require_owned_file(&file).map_err(|_| Error::Storage)?;
            let bytes = read(&mut file, LIMIT)?;
            let encrypted = bytes.strip_prefix(b"ZHO1").ok_or(Error::Storage)?;
            let raw = windows_dpapi::decrypt_data(encrypted, windows_dpapi::Scope::User, Some(ENTROPY)).map_err(|_| Error::Storage)?;
            let entry: Entry = serde_json::from_slice(&raw).map_err(|_| Error::Json)?;
            let phase = match name {
                "0-prepared.enc" => Phase::Prepared,
                "1-helper.enc" => Phase::Helper,
                "2-commit.enc" => Phase::CommitIntent,
                "2-refused.enc" => Phase::Refused,
                "3-installing.enc" => Phase::Installing,
                "4-verifying.enc" => Phase::VerifyingHealth,
                "5-healthy.enc" => Phase::Healthy,
                "5-rollback.enc" => Phase::RollingBack,
                "6-committed.enc" => Phase::Committed,
                "6-rolled-back.enc" => Phase::RolledBack,
                _ => return Err(Error::Storage),
            };
            if entry.schema_version != 1 || entry.previous_sha256 != previous_sha256 || entry.phase != phase { return Err(Error::Storage); }
            match &previous {
                None if entry.phase == Phase::Prepared && entry.helper.is_none() => {}
                Some(prev) if prev.ownership == entry.ownership => match (prev.phase, entry.phase) {
                    (Phase::Prepared, Phase::Helper) => {
                        if !entry.helper.as_ref().is_some_and(|helper| helper.process_id != entry.ownership.original.process_id
                            && helper.created_at != 0 && helper.image == entry.ownership.snapshot_root.join(crate::private_update::EXECUTABLE)) {
                            return Err(Error::Storage);
                        }
                    }
                    (Phase::Prepared, Phase::Refused) => {
                        if entry.helper.is_some() { return Err(Error::Storage); }
                    }
                    (Phase::Helper, Phase::CommitIntent | Phase::Refused)
                    | (Phase::CommitIntent, Phase::Installing | Phase::RollingBack)
                    | (Phase::Installing, Phase::VerifyingHealth | Phase::RollingBack)
                    | (Phase::VerifyingHealth, Phase::Healthy | Phase::RollingBack)
                    | (Phase::Healthy, Phase::Committed)
                    | (Phase::RollingBack, Phase::RolledBack) => {
                        if entry.helper != prev.helper { return Err(Error::Storage); }
                    }
                    _ => return Err(Error::Storage),
                },
                _ => return Err(Error::Storage),
            }
            previous_sha256 = crate::private_update::digest(&raw);
            previous = Some(entry);
            files.push((path, file));
        }
        Ok(Self { root: root.into(), _namespace: namespace, files, entry: previous.ok_or(Error::Storage)?, raw_sha256: previous_sha256, faulted: false })
    }

    pub(super) fn receive(snapshot: &crate::private_update::snapshot::VerifiedSnapshot, original: &ProcessExit,
        statement_retained: &RetainedInstaller, installer: &RetainedInstaller, statement: (&Statement, &[u8]),
        evidence: &crate::private_update::evidence::VerifiedEvidence, plan: &crate::private_update::UpgradePlan) -> Result<Self, Error> {
        let (value, raw) = statement;
        let target = plan.target().manifest();
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
        let rollback_root = local.join("Programs").join(format!("ZABOR Hybrid Private.rollback-{}", snapshot.installation().seal()));
        let journal = Self::open_at(&private_root(snapshot)?)?;
        let ownership = &journal.entry.ownership;
        let current = ProcessExit::current().map_err(|_| Error::Storage)?;
        if !matches!(journal.entry.phase, Phase::Helper | Phase::CommitIntent)
            || journal.entry.helper.as_ref() != Some(&Process::from(current.identity()))
            || ownership.original != Process::from(original.identity())
            || ownership.snapshot_root != snapshot.pin().root()
            || ownership.snapshot_identity != Identity::from(snapshot.pin().root_identity().map_err(|_| Error::Storage)?)
            || ownership.snapshot_image_identity != Identity::from(snapshot.pin().image_identity().map_err(|_| Error::Storage)?)
            || ownership.installation_seal != snapshot.installation().seal()
            || ownership.installation_signature_sha256 != crate::private_update::digest(snapshot.installation().signature())
            || ownership.installed_version != snapshot.installation().version()
            || ownership.target_version != target.version
            || ownership.target_seal != target.release_manifest_sha256
            || ownership.target_uninstaller_sha256 != evidence.uninstaller_sha256()
            || ownership.rollback_root != rollback_root
            || ownership.statement != retained(&statement_retained.path, &statement_retained.image, crate::private_update::digest(raw))?
            || ownership.installer != retained(&installer.path, &installer.image, target.installer.sha256.clone())?
            || ownership.profile_identity != Identity::from(file_identity(installer._namespace.last().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?)
            || ownership.manifest_sha256 != crate::private_update::digest(&value.manifest)
            || ownership.evidence_sha256 != crate::private_update::digest(&value.evidence)
            || ownership.acceptance_sha256 != crate::private_update::digest(&value.acceptance) { return Err(Error::InstalledState); }
        Ok(journal)
    }

    pub(super) fn require_commit(&mut self) -> Result<(), Error> {
        let refreshed = Self::open_at(&self.root)?;
        if refreshed.entry.ownership != self.entry.ownership || refreshed.entry.helper != self.entry.helper
            || refreshed.entry.phase != Phase::CommitIntent { return Err(Error::Policy); }
        *self = refreshed;
        Ok(())
    }

    pub(super) fn disposition(&self) -> RecoveryDisposition {
        if self.faulted { return RecoveryDisposition::RetainUnknown; }
        match self.entry.phase {
            Phase::Refused => return RecoveryDisposition::Refused,
            Phase::Committed => return RecoveryDisposition::Committed,
            Phase::RolledBack => return RecoveryDisposition::RolledBack,
            _ => {}
        }
        let Some(helper) = &self.entry.helper else { return RecoveryDisposition::RetainUnknown; };
        let Ok(process) = ProcessExit::open(&helper.identity()) else { return RecoveryDisposition::RetainUnknown; };
        self.disposition_with_process(&process)
    }

    fn disposition_with_process(&self, process: &ProcessExit) -> RecoveryDisposition {
        if self.faulted || self.entry.helper.as_ref() != Some(&Process::from(process.identity())) {
            return RecoveryDisposition::RetainUnknown;
        }
        match self.entry.phase {
            Phase::Refused => return RecoveryDisposition::Refused,
            Phase::Committed => return RecoveryDisposition::Committed,
            Phase::RolledBack => return RecoveryDisposition::RolledBack,
            _ => {}
        }
        match process.wait_exited(std::time::Duration::ZERO) {
            Err("private-update-original-process-still-running") => RecoveryDisposition::RetainLive,
            Ok(_) if matches!(self.entry.phase, Phase::CommitIntent | Phase::Installing | Phase::VerifyingHealth | Phase::Healthy | Phase::RollingBack) => {
                RecoveryDisposition::InstalledHealthRecoveryRequired
            }
            _ => RecoveryDisposition::RetainUnknown,
        }
    }
}

#[cfg(test)]
#[path = "ownership_tests.rs"]
mod tests;
