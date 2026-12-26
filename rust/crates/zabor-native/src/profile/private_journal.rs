use super::*;
use crate::profile::private_import::{Gate, JOURNAL as PRIVATE_JOURNAL, PROFILE_DIRECTORY, PROFILE_NAMESPACE};
use backup::Backup;
use zabor_desktop_platform::install_snapshot::{create_namespace_owned_file, require_owned_file};

const HEADER: &[u8] = b"ZPI1";
const ENTROPY: &[u8] = b"zabor-private-migration-intent-v1";
const MAX_INTENT: usize = 65536;

#[derive(Clone, Copy)]
pub enum Consent {
    CopyImport,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ApprovedDigests {
    request: String,
    runtime: String,
    exporter: String,
    bundle: String,
}

impl ApprovedDigests {
    pub fn new(request: &str, runtime: &str, exporter: &str, bundle: &str) -> Result<Self, ImportError> {
        let approvals = Self { request: request.into(), runtime: runtime.into(), exporter: exporter.into(), bundle: bundle.into() };
        approvals.validate()?;
        Ok(approvals)
    }

    fn validate(&self) -> Result<(), ImportError> {
        if !valid_token(&self.request) || self.request != self.request.to_ascii_lowercase()
            || [&self.runtime, &self.exporter, &self.bundle].iter().any(|value| {
                value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                    || value.bytes().all(|byte| byte == b'0')
            }) {
            return Err(ImportError::Invalid);
        }
        Ok(())
    }

    pub fn request(&self) -> &str {
        &self.request
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    export_version: u32,
    consent: String,
    phase: String,
    namespace: String,
    profile_directory: String,
    target: PathBuf,
    source: PathBuf,
    source_inventory_sha256: String,
    owner: String,
    username: String,
    key: Option<String>,
    backup_token: String,
    backup_manifest_sha256: String,
    approvals: ApprovedDigests,
}

pub struct PendingIntent {
    record: Record,
    file: File,
    identity: zabor_desktop_platform::install_lease::FileIdentity,
    snapshot: Snapshot,
    backup: Backup,
    gate: Gate,
}

fn source_digest(snapshot: &Snapshot) -> Result<String, ImportError> {
    inventory_digest(&snapshot.source_inventory)
}

fn inventory_digest(inventory: &BTreeMap<PathBuf, Option<(u64, String)>>) -> Result<String, ImportError> {
    let entries = inventory.iter().map(|(path, entry)| {
        let path = path.to_str().ok_or(ImportError::Path)?.replace('\\', "/");
        Ok((path, entry.clone()))
    }).collect::<Result<BTreeMap<_, _>, ImportError>>()?;
    let bytes = Zeroizing::new(serde_json::to_vec(&entries).map_err(|_| ImportError::Storage)?);
    Ok(hex(&Sha256::digest(&bytes)))
}

pub fn bundle_digest(root: &Path) -> Result<String, ImportError> {
    check_path(root, false)?;
    if !root.is_dir() {
        return Err(ImportError::Path);
    }
    let mut total = 0_u64;
    let mut entries = Vec::new();
    for path in tree_entries(root)? {
        if path.is_dir() {
            continue;
        }
        let (size, sha256) = hash_file(&path)?;
        total = total.checked_add(size).ok_or(ImportError::Invalid)?;
        if total > MAX_SNAPSHOT {
            return Err(ImportError::Invalid);
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| ImportError::Path)?
            .to_str()
            .ok_or(ImportError::Path)?
            .replace('\\', "/");
        if relative.is_empty() || relative.len() > 32768 {
            return Err(ImportError::Path);
        }
        entries.push(format!("{relative}\0{sha256}\n"));
    }
    if entries.is_empty() || entries.len() > 100_000 {
        return Err(ImportError::Invalid);
    }
    entries.sort();
    let mut hash = Sha256::new();
    for entry in entries {
        hash.update(entry.as_bytes());
    }
    Ok(hex(&hash.finalize()))
}

fn encode(record: &Record) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    let plain = Zeroizing::new(serde_json::to_vec(record).map_err(|_| ImportError::Storage)?);
    if plain.len() > MAX_INTENT {
        return Err(ImportError::Invalid);
    }
    let cipher = windows_dpapi::encrypt_data(&plain, windows_dpapi::Scope::User, Some(ENTROPY))
        .map_err(|_| ImportError::Storage)?;
    let mut bytes = Zeroizing::new(HEADER.to_vec());
    bytes.extend_from_slice(&cipher);
    Ok(bytes)
}

fn decode(file: &File) -> Result<Record, ImportError> {
    require_owned_file(file).map_err(|_| ImportError::Path)?;
    let mut input = file;
    input.rewind().map_err(|_| ImportError::Storage)?;
    let mut bytes = Zeroizing::new(Vec::new());
    input.take((MAX_INTENT * 2 + 1) as u64).read_to_end(&mut bytes)
        .map_err(|_| ImportError::Storage)?;
    if bytes.len() > MAX_INTENT * 2 {
        return Err(ImportError::Recovery);
    }
    let cipher = bytes.strip_prefix(HEADER).ok_or(ImportError::Recovery)?;
    let plain = Zeroizing::new(windows_dpapi::decrypt_data(cipher, windows_dpapi::Scope::User, Some(ENTROPY))
        .map_err(|_| ImportError::Recovery)?);
    if plain.len() > MAX_INTENT {
        return Err(ImportError::Recovery);
    }
    serde_json::from_slice(&plain).map_err(|_| ImportError::Recovery)
}

impl PendingIntent {
    pub fn prepare(
        snapshot: Snapshot,
        gate: Gate,
        mut backup: Backup,
        owner: &ImportOwner,
        consent: Consent,
        approvals: ApprovedDigests,
    ) -> Result<Self, ImportError> {
        approvals.validate()?;
        gate.require_clean()?;
        let target = gate.profile_root().to_path_buf();
        if present(&target)? {
            return Err(ImportError::Exists);
        }
        let (backup_token, backup_manifest_sha256) = backup.journal_binding(&snapshot, &gate, owner)?;
        let record = Record {
            version: 1,
            export_version: VERSION,
            consent: match consent { Consent::CopyImport => "copy-import" }.into(),
            phase: "prepared".into(),
            namespace: PROFILE_NAMESPACE.into(),
            profile_directory: PROFILE_DIRECTORY.into(),
            target,
            source: snapshot.source.clone(),
            source_inventory_sha256: source_digest(&snapshot)?,
            owner: owner.user_id.clone(),
            username: owner.username.clone(),
            key: owner.public_key.as_ref().map(fingerprint).transpose()?,
            backup_token,
            backup_manifest_sha256,
            approvals,
        };
        let bytes = encode(&record)?;
        gate.require_clean()?;
        snapshot.verify_source_unchanged()?;
        if present(&record.target)? {
            return Err(ImportError::Exists);
        }
        let path = record.target.parent().ok_or(ImportError::Path)?.join(PRIVATE_JOURNAL);
        let mut file = create_namespace_owned_file(&path).map_err(|_| ImportError::Storage)?;
        file.write_all(&bytes).and_then(|()| file.sync_all()).map_err(|_| ImportError::Storage)?;
        let identity = zabor_desktop_platform::install_lease::file_identity(&file).map_err(|_| ImportError::Path)?;
        drop(file);
        let file = read_handle(&path, false)?;
        let mut intent = Self { record, file, identity, snapshot, backup, gate };
        intent.verify()?;
        Ok(intent)
    }

    pub fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    pub fn request(&self) -> &str {
        &self.record.approvals.request
    }

    pub fn verify(&mut self) -> Result<(), ImportError> {
        let parent = self.gate.profile_root().parent().ok_or(ImportError::Path)?;
        if present(self.gate.profile_root())? || present(&parent.join(crate::profile::private_import::STAGE))? {
            return Err(ImportError::Recovery);
        }
        let path = parent.join(PRIVATE_JOURNAL);
        check_path(&path, false)?;
        let current = read_handle(&path, false)?;
        require_owned_file(&current).map_err(|_| ImportError::Path)?;
        if zabor_desktop_platform::install_lease::file_identity(&current).map_err(|_| ImportError::Path)? != self.identity
            || decode(&current)? != self.record || decode(&self.file)? != self.record
            || self.record.target != self.gate.profile_root()
            || self.record.backup_token != self.backup.token()
            || self.record.source_inventory_sha256 != source_digest(&self.snapshot)? {
            return Err(ImportError::Recovery);
        }
        self.record.approvals.validate()?;
        self.snapshot.verify_source_unchanged()?;
        self.backup.verify()
    }
}

#[cfg(test)]
#[path = "private_journal_tests.rs"]
mod tests;

#[path = "private_publication.rs"]
mod publication;
pub use publication::{PublishedPrivate, StagedPrivate, recover_abort, recover_published, recover_rollback, recover_staged};
