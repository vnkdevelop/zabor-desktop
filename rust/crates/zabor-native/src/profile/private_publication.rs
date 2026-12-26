use super::*;
use crate::profile::private_import::{STAGE, STATE};
use serde::de::DeserializeOwned;
use zabor_desktop_platform::install_lease::{FileIdentity, file_identity};
use zabor_desktop_platform::install_snapshot::{create_owned_directory, create_owned_file, pin_owned_directory};
use zabor_desktop_platform::install_transaction::{delete_verified_file, rename_verified_directory_identity};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Progress {
    version: u32,
    request: String,
    intent_sha256: String,
    phase: String,
    stage_volume: u32,
    stage_index: u64,
    files: BTreeMap<PathBuf, Option<(u64, String)>>,
}

struct Transaction {
    record: Record,
    record_path: PathBuf,
    file: Option<File>,
    identity: FileIdentity,
    snapshot: Option<Snapshot>,
    backup: Backup,
    gate: Gate,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Aborted {
    version: u32,
    request: String,
    phase: String,
}

pub struct StagedPrivate {
    transaction: Transaction,
    progress: Progress,
    pins: Vec<File>,
}

pub struct PublishedPrivate {
    transaction: Transaction,
    progress: Progress,
    pins: Vec<File>,
}

impl Progress {
    fn identity(&self) -> FileIdentity {
        FileIdentity { volume_serial: self.stage_volume, file_index: self.stage_index }
    }
}

fn profile_inventory(root: &Path) -> Result<BTreeMap<PathBuf, Option<(u64, String)>>, ImportError> {
    let mut entries = BTreeMap::new();
    for path in tree_entries(root)? {
        if path == root.join("profile.lock") {
            if !path.is_file() || std::fs::metadata(&path).map_err(|_| ImportError::Path)?.len() != 0 {
                return Err(ImportError::Path);
            }
            continue;
        }
        entries.insert(path.strip_prefix(root).map_err(|_| ImportError::Path)?.to_path_buf(),
            if path.is_dir() { None } else { Some(hash_file(&path)?) });
    }
    Ok(entries)
}

fn write_record<T: Serialize>(path: &Path, value: &T) -> Result<(), ImportError> {
    let plain = Zeroizing::new(serde_json::to_vec(value).map_err(|_| ImportError::Storage)?);
    if plain.len() > 32 * 1024 * 1024 { return Err(ImportError::Invalid); }
    let cipher = windows_dpapi::encrypt_data(&plain, windows_dpapi::Scope::User, Some(ENTROPY)).map_err(|_| ImportError::Storage)?;
    let mut file = create_owned_file(path).map_err(|_| ImportError::Storage)?;
    file.write_all(HEADER).and_then(|()| file.write_all(&cipher)).and_then(|()| file.sync_all()).map_err(|_| ImportError::Storage)
}

fn read_record<T: DeserializeOwned>(path: &Path) -> Result<T, ImportError> {
    let mut file = read_handle(path, false)?;
    require_owned_file(&file).map_err(|_| ImportError::Path)?;
    let mut bytes = Zeroizing::new(Vec::new());
    (&mut file).take(64 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|_| ImportError::Storage)?;
    if bytes.len() > 64 * 1024 * 1024 { return Err(ImportError::Recovery); }
    let cipher = bytes.strip_prefix(HEADER).ok_or(ImportError::Recovery)?;
    let plain = Zeroizing::new(windows_dpapi::decrypt_data(cipher, windows_dpapi::Scope::User, Some(ENTROPY)).map_err(|_| ImportError::Recovery)?);
    if plain.len() > 32 * 1024 * 1024 { return Err(ImportError::Recovery); }
    serde_json::from_slice(&plain).map_err(|_| ImportError::Recovery)
}

fn read_progress(path: &Path) -> Result<Progress, ImportError> {
    read_record(path)
}

impl Transaction {
    fn parent(&self) -> Result<&Path, ImportError> {
        self.gate.profile_root().parent().ok_or(ImportError::Path)
    }

    fn verify_record(&mut self) -> Result<(), ImportError> {
        let file = read_handle(&self.record_path, false)?;
        if file_identity(&file).map_err(|_| ImportError::Path)? != self.identity
            || decode(&file)? != self.record
            || decode(self.file.as_ref().ok_or(ImportError::Recovery)?)? != self.record
            || self.record.target != self.gate.profile_root()
            || self.record.backup_token != self.backup.token()
            || self.record.backup_manifest_sha256 != self.backup.manifest_digest()? {
            return Err(ImportError::Recovery);
        }
        self.backup.verify()
    }

    fn verify(&mut self) -> Result<(), ImportError> {
        self.verify_record()?;
        if inventory_digest(&inventory(&self.record.source)?)? != self.record.source_inventory_sha256 {
            return Err(ImportError::Recovery);
        }
        if let Some(snapshot) = &self.snapshot { snapshot.verify_source_unchanged()?; }
        Ok(())
    }

    fn verify_progress(&mut self, progress: &Progress, root: &Path) -> Result<Vec<File>, ImportError> {
        self.verify_progress_inner(progress, root, true)
    }

    fn verify_progress_record(&mut self, progress: &Progress, root: &Path) -> Result<Vec<File>, ImportError> {
        self.verify_progress_inner(progress, root, false)
    }

    fn verify_progress_inner(&mut self, progress: &Progress, root: &Path, source: bool) -> Result<Vec<File>, ImportError> {
        if source { self.verify()?; } else { self.verify_record()?; }
        if progress.version != 1 || progress.request != self.record.approvals.request
            || progress.intent_sha256 != backup::digest(self.file.as_ref().ok_or(ImportError::Recovery)?, (MAX_INTENT * 2) as u64)?
            || progress.files != profile_inventory(root)? {
            return Err(ImportError::Recovery);
        }
        let mut pins = pin_owned_directory(root).map_err(|_| ImportError::Path)?;
        if file_identity(pins.last().ok_or(ImportError::Path)?).map_err(|_| ImportError::Path)? != progress.identity() {
            return Err(ImportError::Recovery);
        }
        for path in tree_entries(root)? {
            if path != root.join("profile.lock") { pins.push(read_handle(&path, path.is_dir())?); }
        }
        if progress.files != profile_inventory(root)? { return Err(ImportError::Recovery); }
        if present(&root.join(".session-commit.pending"))? {
            return Err(ImportError::Recovery);
        }
        let inventory = profile_inventory(root)?;
        if inventory.keys().any(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
            name.ends_with("-wal") || name.ends_with("-shm") || name.ends_with("-journal")
        })) {
            return Err(ImportError::Recovery);
        }
        Ok(pins)
    }

    fn finish<T: Serialize + DeserializeOwned + PartialEq>(mut self, phase: &str, marker: &T) -> Result<(), ImportError> {
        self.verify_record()?;
        let state = self.parent()?.join(STATE);
        let path = state.join(format!("{phase}.enc"));
        if present(&path)? {
            if read_record::<T>(&path)? != *marker { return Err(ImportError::Recovery); }
        } else { write_record(&path, marker)?; }
        let state_pin = pin_owned_directory(&state).map_err(|_| ImportError::Path)?;
        let state_identity = file_identity(state_pin.last().ok_or(ImportError::Path)?).map_err(|_| ImportError::Path)?;
        let destination = self.parent()?.join(format!(".native-profile.import-{phase}-{}", self.record.approvals.request));
        if present(&destination)? { return Err(ImportError::Exists); }
        drop(self.file.take());
        if self.record_path.file_name().is_some_and(|name| name == std::ffi::OsStr::new(PRIVATE_JOURNAL)) {
            delete_verified_file(&self.record_path, Some(self.identity)).map_err(|_| ImportError::Storage)?;
        }
        drop(state_pin);
        rename_verified_directory_identity(&state, &destination, state_identity).map_err(|_| ImportError::Storage)
    }
}

impl PendingIntent {
    pub fn stage(self, exported: &Zeroizing<Vec<u8>>, owner: &ImportOwner, credentials: &Credentials, now: i64) -> Result<StagedPrivate, ImportError> {
        let mut intent = self;
        intent.verify()?;
        if now <= 0 || owner.user_id != intent.record.owner || owner.username != intent.record.username
            || owner.public_key.as_ref().map(fingerprint).transpose()? != intent.record.key { return Err(ImportError::Invalid); }
        let data = validate_export(exported, owner)?;
        let parent = intent.gate.profile_root().parent().ok_or(ImportError::Path)?;
        if parent.starts_with(&intent.record.source) || intent.record.source.starts_with(parent)
            || parent.starts_with(intent.snapshot.root()) || intent.snapshot.root().starts_with(parent) {
            return Err(ImportError::Path);
        }
        let state = parent.join(STATE);
        let stage = parent.join(STAGE);
        if present(&state)? || present(&stage)? { return Err(ImportError::Recovery); }
        create_owned_directory(&state).map_err(|_| ImportError::Storage)?;
        let mut bytes = Zeroizing::new(Vec::new());
        (&intent.file).rewind().map_err(|_| ImportError::Storage)?;
        (&intent.file).take((MAX_INTENT * 2 + 1) as u64).read_to_end(&mut bytes).map_err(|_| ImportError::Storage)?;
        let mut copy = create_owned_file(&state.join("intent.enc")).map_err(|_| ImportError::Storage)?;
        copy.write_all(&bytes).and_then(|()| copy.sync_all()).map_err(|_| ImportError::Storage)?;
        drop(copy);
        create_owned_directory(&stage).map_err(|_| ImportError::Storage)?;
        build_stage_authorized(&intent.snapshot, &stage, &data, owner, now, credentials)?;
        intent.snapshot.verify_source_unchanged()?;
        let stage_pins = pin_owned_directory(&stage).map_err(|_| ImportError::Path)?;
        let progress = Progress { version: 1, request: intent.record.approvals.request.clone(),
            intent_sha256: backup::digest(&intent.file, (MAX_INTENT * 2) as u64)?, phase: "staged".into(),
            stage_volume: file_identity(stage_pins.last().ok_or(ImportError::Path)?).map_err(|_| ImportError::Path)?.volume_serial,
            stage_index: file_identity(stage_pins.last().ok_or(ImportError::Path)?).map_err(|_| ImportError::Path)?.file_index, files: profile_inventory(&stage)? };
        write_record(&state.join("staged.enc"), &progress)?;
        let PendingIntent { record, file, identity, snapshot, backup, gate } = intent;
        let record_path = gate.profile_root().parent().ok_or(ImportError::Path)?.join(PRIVATE_JOURNAL);
        let mut transaction = Transaction { record, record_path, file: Some(file), identity, snapshot: Some(snapshot), backup, gate };
        let pins = transaction.verify_progress(&progress, &stage)?;
        Ok(StagedPrivate { transaction, progress, pins })
    }
}

impl StagedPrivate {
    pub fn publish(mut self, accept: impl Fn() -> bool) -> Result<PublishedPrivate, ImportError> {
        let source = self.transaction.parent()?.join(STAGE);
        let target = self.transaction.gate.profile_root().to_path_buf();
        self.transaction.verify_progress(&self.progress, &source)?;
        if !accept() { return Err(ImportError::Export); }
        self.pins.clear();
        rename_verified_directory_identity(&source, &target, self.progress.identity()).map_err(|_| ImportError::Storage)?;
        let pins = self.transaction.verify_progress(&self.progress, &target)?;
        self.progress.phase = "published".into();
        write_record(&self.transaction.parent()?.join(STATE).join("published.enc"), &self.progress)?;
        if !accept() { return Err(ImportError::Export); }
        Ok(PublishedPrivate { transaction: self.transaction, progress: self.progress, pins })
    }

    pub fn abort(mut self) -> Result<(), ImportError> {
        let source = self.transaction.parent()?.join(STAGE);
        self.transaction.verify_progress_record(&self.progress, &source)?;
        self.pins.clear();
        let destination = self.transaction.parent()?.join(format!(".native-profile.import-quarantine-{}", self.progress.request));
        rename_verified_directory_identity(&source, &destination, self.progress.identity()).map_err(|_| ImportError::Storage)?;
        let aborted = Aborted { version: 1, request: self.progress.request.clone(), phase: "aborted".into() };
        self.transaction.finish("aborted", &aborted)
    }
}

impl PublishedPrivate {
    pub(crate) fn admitted_gate(&mut self) -> Result<Gate, ImportError> {
        let target = self.transaction.gate.profile_root().to_path_buf();
        self.transaction.verify_progress(&self.progress, &target)?;
        if self.progress.phase != "published" { return Err(ImportError::Recovery); }
        Ok(self.transaction.gate.clone())
    }

    pub fn open_profile(&mut self) -> Result<Profile, ImportError> {
        Profile::open_private_publication(self).map_err(Into::into)
    }

    pub fn commit(mut self) -> Result<(), ImportError> {
        let target = self.transaction.gate.profile_root().to_path_buf();
        self.transaction.verify_progress(&self.progress, &target)?;
        self.pins.clear();
        self.progress.phase = "committed".into();
        self.transaction.finish("committed", &self.progress)
    }

    pub fn rollback(mut self) -> Result<(), ImportError> {
        let target = self.transaction.gate.profile_root().to_path_buf();
        self.transaction.verify_progress(&self.progress, &target)?;
        self.pins.clear();
        let destination = self.transaction.parent()?.join(format!(".native-profile.import-quarantine-{}", self.progress.request));
        rename_verified_directory_identity(&target, &destination, self.progress.identity()).map_err(|_| ImportError::Storage)?;
        let aborted = Aborted { version: 1, request: self.progress.request.clone(), phase: "aborted".into() };
        self.transaction.finish("aborted", &aborted)
    }
}

fn recover_transaction(root: &Path, owner: &ImportOwner, request: &str, consent: Consent) -> Result<Transaction, ImportError> {
    let _ = consent;
    if !valid_token(request) { return Err(ImportError::Invalid); }
    let gate = Gate::acquire_pending(root)?;
    let parent = gate.profile_root().parent().ok_or(ImportError::Path)?;
    let journal = parent.join(PRIVATE_JOURNAL);
    let retained = parent.join(STATE).join("intent.enc");
    let record_path = if present(&journal)? {
        journal
    } else if present(&retained)? {
        retained
    } else {
        return Err(ImportError::Recovery);
    };
    let file = read_handle(&record_path, false)?;
    let identity = file_identity(&file).map_err(|_| ImportError::Path)?;
    let record = decode(&file)?;
    if record.version != 1 || record.export_version != VERSION || record.phase != "prepared"
        || record.consent != "copy-import" || record.namespace != PROFILE_NAMESPACE || record.profile_directory != PROFILE_DIRECTORY
        || record.target != gate.profile_root() || record.owner != owner.user_id || record.username != owner.username
        || record.key != owner.public_key.as_ref().map(fingerprint).transpose()? || record.approvals.request != request {
        return Err(ImportError::Recovery);
    }
    record.approvals.validate()?;
    let backup = Backup::open_journal_bound(&gate, &record.backup_token, owner, &record.backup_manifest_sha256)?;
    let mut transaction = Transaction { record, record_path, file: Some(file), identity, snapshot: None, backup, gate };
    transaction.verify()?;
    Ok(transaction)
}

pub fn recover_rollback(root: &Path, owner: &ImportOwner, request: &str, consent: Consent) -> Result<(), ImportError> {
    let mut transaction = recover_transaction(root, owner, request, consent)?;
    let parent = transaction.parent()?.to_path_buf();
    let target = transaction.gate.profile_root().to_path_buf();
    if present(&parent.join(STAGE))? { return Err(ImportError::Recovery); }
    let quarantine = parent.join(format!(".native-profile.import-quarantine-{request}"));
    let progress = if present(&parent.join(STATE).join("published.enc"))? {
        Some(read_progress(&parent.join(STATE).join("published.enc"))?)
    } else if present(&parent.join(STATE).join("staged.enc"))? {
        let mut progress = read_progress(&parent.join(STATE).join("staged.enc"))?;
        progress.phase = "published".into();
        Some(progress)
    } else {
        None
    };
    match (present(&target)?, present(&quarantine)?) {
        (true, false) => {
            let progress = progress.ok_or(ImportError::Recovery)?;
            transaction.verify_progress_record(&progress, &target)?;
            rename_verified_directory_identity(&target, &quarantine, progress.identity()).map_err(|_| ImportError::Storage)?;
        }
        (false, true) => {
            let progress = progress.ok_or(ImportError::Recovery)?;
            transaction.verify_progress_record(&progress, &quarantine)?;
        }
        (false, false) if progress.is_none() => {}
        _ => return Err(ImportError::Recovery),
    }
    let aborted = Aborted { version: 1, request: request.into(), phase: "aborted".into() };
    transaction.finish("aborted", &aborted)
}

pub fn recover_abort(root: &Path, owner: &ImportOwner, request: &str, consent: Consent) -> Result<(), ImportError> {
    let mut transaction = recover_transaction(root, owner, request, consent)?;
    let parent = transaction.parent()?.to_path_buf();
    let target = transaction.gate.profile_root().to_path_buf();
    if present(&parent.join(STATE).join("published.enc"))? || present(&target)? {
        return Err(ImportError::Recovery);
    }
    let stage = parent.join(STAGE);
    if !present(&stage)? {
        let aborted = Aborted { version: 1, request: request.into(), phase: "aborted".into() };
        return transaction.finish("aborted", &aborted);
    }
    let identity = if present(&parent.join(STATE).join("staged.enc"))? {
        let progress: Progress = read_record(&parent.join(STATE).join("staged.enc"))?;
        if progress.phase != "staged" { return Err(ImportError::Recovery); }
        transaction.verify_progress_record(&progress, &stage)?;
        progress.identity()
    } else {
        transaction.verify_record()?;
        tree_entries(&stage)?;
        let pins = pin_owned_directory(&stage).map_err(|_| ImportError::Path)?;
        file_identity(pins.last().ok_or(ImportError::Path)?).map_err(|_| ImportError::Path)?
    };
    let destination = parent.join(format!(".native-profile.import-quarantine-{request}"));
    if present(&destination)? { return Err(ImportError::Exists); }
    rename_verified_directory_identity(&stage, &destination, identity).map_err(|_| ImportError::Storage)?;
    let aborted = Aborted { version: 1, request: request.into(), phase: "aborted".into() };
    transaction.finish("aborted", &aborted)
}

pub fn recover_staged(root: &Path, owner: &ImportOwner, request: &str, consent: Consent) -> Result<StagedPrivate, ImportError> {
    let mut transaction = recover_transaction(root, owner, request, consent)?;
    let parent = transaction.parent()?;
    if present(transaction.gate.profile_root())? || present(&parent.join(STATE).join("published.enc"))? { return Err(ImportError::Recovery); }
    let progress = read_progress(&parent.join(STATE).join("staged.enc"))?;
    if progress.phase != "staged" { return Err(ImportError::Recovery); }
    let stage = parent.join(STAGE);
    let pins = transaction.verify_progress(&progress, &stage)?;
    Ok(StagedPrivate { transaction, progress, pins })
}

pub fn recover_published(root: &Path, owner: &ImportOwner, request: &str, consent: Consent) -> Result<PublishedPrivate, ImportError> {
    let mut transaction = recover_transaction(root, owner, request, consent)?;
    let parent = transaction.parent()?;
    if present(&parent.join(STAGE))? { return Err(ImportError::Recovery); }
    let published = parent.join(STATE).join("published.enc");
    let mut progress = read_progress(&parent.join(STATE).join("staged.enc"))?;
    if progress.phase != "staged" { return Err(ImportError::Recovery); }
    progress.phase = "published".into();
    if present(&published)? && read_progress(&published)? != progress { return Err(ImportError::Recovery); }
    let target = transaction.gate.profile_root().to_path_buf();
    let pins = transaction.verify_progress(&progress, &target)?;
    if !present(&published)? { write_record(&published, &progress)?; }
    Ok(PublishedPrivate { transaction, progress, pins })
}

#[cfg(test)]
#[path = "private_publication_tests.rs"]
mod tests;
