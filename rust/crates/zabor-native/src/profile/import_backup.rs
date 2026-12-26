use super::*;
use crate::profile::private_import::Gate;
use zabor_desktop_platform::install_snapshot::{
    create_owned_directory, create_owned_file, pin_owned_directory, require_owned_file,
};

const STORE: &str = "migration-backups";
const RESTORES: &str = "migration-restores";
const MANIFEST: &str = "backup.enc";
const ENTROPY: &[u8] = b"zabor-private-migration-backup-v1";
const CHUNK: usize = 1024 * 1024;
const MAX_MANIFEST: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    size: Option<u64>,
    sha256: Option<String>,
    ciphertext_sha256: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    version: u32,
    token: String,
    owner: String,
    username: String,
    key: Option<String>,
    entries: Vec<Entry>,
}

pub struct Backup {
    root: PathBuf,
    manifest: Manifest,
    _gate: Gate,
    _directories: Vec<File>,
    files: BTreeMap<usize, File>,
    _manifest: File,
}

pub struct RestoredCopy {
    root: PathBuf,
    _gate: Gate,
    _directories: Vec<File>,
}

fn owned_directory(path: &Path) -> Result<Vec<File>, ImportError> {
    check_path(path, true)?;
    if !present(path)? {
        create_owned_directory(path).map_err(|_| ImportError::Storage)?;
    }
    pin_owned_directory(path).map_err(|_| ImportError::Path)
}

fn new_directory(path: &Path) -> Result<Vec<File>, ImportError> {
    check_path(path, true)?;
    if present(path)? {
        return Err(ImportError::Exists);
    }
    create_owned_directory(path).map_err(|_| ImportError::Storage)?;
    pin_owned_directory(path).map_err(|_| ImportError::Path)
}

fn encrypted(bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    windows_dpapi::encrypt_data(bytes, windows_dpapi::Scope::User, Some(ENTROPY))
        .map(Zeroizing::new)
        .map_err(|_| ImportError::Storage)
}

fn decrypted(bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    windows_dpapi::decrypt_data(bytes, windows_dpapi::Scope::User, Some(ENTROPY))
        .map(Zeroizing::new)
        .map_err(|_| ImportError::Invalid)
}

fn path_string(path: &Path) -> Result<String, ImportError> {
    path.to_str()
        .map(|path| path.replace('\\', "/"))
        .ok_or(ImportError::Path)
}

fn safe_relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32768
        && !value.contains(['\\', ':'])
        && value.split('/').all(|part| {
            !part.is_empty()
                && part != "."
                && part != ".."
                && !part.ends_with(['.', ' '])
                && !part.chars().any(char::is_control)
        })
}

pub(super) fn digest(file: &File, max: u64) -> Result<String, ImportError> {
    let mut input = file;
    input.rewind().map_err(|_| ImportError::Storage)?;
    let mut input = input.take(max + 1);
    let mut buffer = Zeroizing::new([0_u8; 65536]);
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    loop {
        let count = input.read(&mut buffer[..]).map_err(|_| ImportError::Storage)?;
        if count == 0 {
            break;
        }
        size += count as u64;
        if size > max {
            return Err(ImportError::Invalid);
        }
        hash.update(&buffer[..count]);
    }
    Ok(hex(&hash.finalize()))
}

fn frame(token: &str, index: usize, offset: u64) -> Vec<u8> {
    let mut header = token.as_bytes().to_vec();
    header.extend_from_slice(&(index as u64).to_le_bytes());
    header.extend_from_slice(&offset.to_le_bytes());
    header
}

impl Backup {
    pub fn create(snapshot: &Snapshot, gate: &Gate, owner: &ImportOwner) -> Result<Self, ImportError> {
        gate.require_clean()?;
        snapshot.verify_source_unchanged()?;
        let parent = gate.profile_root().parent().ok_or(ImportError::Path)?;
        if parent.starts_with(&snapshot.source) || snapshot.source.starts_with(parent)
            || parent.starts_with(snapshot.root())
            || snapshot.root().starts_with(parent.join(STORE)) {
            return Err(ImportError::Path);
        }
        let mut directories = owned_directory(&parent.join(STORE))?;
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| ImportError::Storage)?;
        let token = hex(&nonce);
        let root = parent.join(STORE).join(format!(".backup-{token}"));
        directories.extend(new_directory(&root)?);
        let mut inputs = Vec::new();
        for (relative, expected) in &snapshot.source_inventory {
            let name = path_string(relative)?;
            if !safe_relative(&name) {
                return Err(ImportError::Path);
            }
            let input = read_handle(&snapshot.source.join(relative), expected.is_none())?;
            if expected.is_some() && !zabor_desktop_platform::install_lease::single_link_file(&input) {
                return Err(ImportError::Path);
            }
            inputs.push((name, expected, input));
        }
        snapshot.verify_source_unchanged()?;
        let mut entries = Vec::new();
        for (index, (name, expected, input)) in inputs.iter().enumerate() {
            let mut input = input;
            let Some((size, expected_hash)) = expected else {
                entries.push(Entry {
                    path: name.clone(), size: None, sha256: None, ciphertext_sha256: None,
                });
                continue;
            };
            let mut output = create_owned_file(&root.join(format!("{index:08}.enc")))
                .map_err(|_| ImportError::Storage)?;
            let mut offset = 0_u64;
            let mut hash = Sha256::new();
            let mut buffer = Zeroizing::new(vec![0_u8; CHUNK]);
            loop {
                let count = input.read(&mut buffer[..]).map_err(|_| ImportError::Storage)?;
                if count == 0 {
                    break;
                }
                if offset + count as u64 > *size {
                    return Err(ImportError::Locked);
                }
                hash.update(&buffer[..count]);
                let mut plain = Zeroizing::new(frame(&token, index, offset));
                plain.extend_from_slice(&buffer[..count]);
                let cipher = encrypted(&plain)?;
                output.write_all(&(cipher.len() as u32).to_le_bytes())
                    .and_then(|()| output.write_all(&cipher))
                    .map_err(|_| ImportError::Storage)?;
                offset += count as u64;
            }
            if offset != *size || hex(&hash.finalize()) != *expected_hash {
                return Err(ImportError::Locked);
            }
            output.sync_all().map_err(|_| ImportError::Storage)?;
            entries.push(Entry {
                path: name.clone(), size: Some(*size), sha256: Some(expected_hash.clone()),
                ciphertext_sha256: Some(digest(&output, MAX_SNAPSHOT * 2)?),
            });
        }
        snapshot.verify_source_unchanged()?;
        let manifest = Manifest {
            version: 1, token: token.clone(), owner: owner.user_id.clone(),
            username: owner.username.clone(), key: owner.public_key.as_ref().map(fingerprint).transpose()?,
            entries,
        };
        let plain = Zeroizing::new(serde_json::to_vec(&manifest).map_err(|_| ImportError::Storage)?);
        if plain.len() > MAX_MANIFEST {
            return Err(ImportError::Invalid);
        }
        let cipher = encrypted(&plain)?;
        let mut output = create_owned_file(&root.join(MANIFEST)).map_err(|_| ImportError::Storage)?;
        output.write_all(&cipher).and_then(|()| output.sync_all()).map_err(|_| ImportError::Storage)?;
        drop(output);
        drop(directories);
        Self::open(gate, &token, owner)
    }

    pub fn open(gate: &Gate, token: &str, owner: &ImportOwner) -> Result<Self, ImportError> {
        gate.require_clean()?;
        Self::open_checked(gate, token, owner)
    }

    pub(super) fn open_journal_bound(gate: &Gate, token: &str, owner: &ImportOwner, manifest_hash: &str) -> Result<Self, ImportError> {
        let backup = Self::open_checked(gate, token, owner)?;
        if digest(&backup._manifest, (MAX_MANIFEST * 2) as u64)? != manifest_hash {
            return Err(ImportError::Recovery);
        }
        Ok(backup)
    }

    fn open_checked(gate: &Gate, token: &str, owner: &ImportOwner) -> Result<Self, ImportError> {
        if !valid_token(token) || token != token.to_ascii_lowercase() {
            return Err(ImportError::Invalid);
        }
        let root = gate.profile_root().parent().ok_or(ImportError::Path)?
            .join(STORE).join(format!(".backup-{token}"));
        check_path(&root, false)?;
        let directories = pin_owned_directory(&root).map_err(|_| ImportError::Path)?;
        let manifest_file = read_handle(&root.join(MANIFEST), false)?;
        require_owned_file(&manifest_file).map_err(|_| ImportError::Path)?;
        let mut ciphertext = Zeroizing::new(Vec::new());
        (&manifest_file).take((MAX_MANIFEST * 2 + 1) as u64).read_to_end(&mut ciphertext)
            .map_err(|_| ImportError::Storage)?;
        if ciphertext.len() > MAX_MANIFEST * 2 {
            return Err(ImportError::Invalid);
        }
        let plaintext = decrypted(&ciphertext)?;
        if plaintext.len() > MAX_MANIFEST {
            return Err(ImportError::Invalid);
        }
        let manifest: Manifest = serde_json::from_slice(&plaintext).map_err(|_| ImportError::Invalid)?;
        if manifest.version != 1 || manifest.token != token || manifest.owner != owner.user_id
            || manifest.username != owner.username
            || manifest.key != owner.public_key.as_ref().map(fingerprint).transpose()?
            || manifest.entries.len() > 100_000 {
            return Err(ImportError::Invalid);
        }
        let mut paths = BTreeSet::new();
        let mut expected_files = BTreeSet::from([root.join(MANIFEST)]);
        let mut files = BTreeMap::new();
        let mut total = 0_u64;
        for (index, entry) in manifest.entries.iter().enumerate() {
            if !safe_relative(&entry.path) || !paths.insert(entry.path.to_ascii_lowercase()) {
                return Err(ImportError::Path);
            }
            match (&entry.size, &entry.sha256, &entry.ciphertext_sha256) {
                (Some(size), Some(sha), Some(cipher)) if valid_hash(sha) && valid_hash(cipher) => {
                    total = total.checked_add(*size).ok_or(ImportError::Invalid)?;
                    if total > MAX_SNAPSHOT {
                        return Err(ImportError::Invalid);
                    }
                    let path = root.join(format!("{index:08}.enc"));
                    let file = read_handle(&path, false)?;
                    require_owned_file(&file).map_err(|_| ImportError::Path)?;
                    if digest(&file, MAX_SNAPSHOT * 2)? != *cipher {
                        return Err(ImportError::Invalid);
                    }
                    expected_files.insert(path);
                    files.insert(index, file);
                }
                (None, None, None) => {}
                _ => return Err(ImportError::Invalid),
            }
        }
        let folders = manifest.entries.iter().filter(|entry| entry.size.is_none())
            .map(|entry| entry.path.as_str()).collect::<BTreeSet<_>>();
        for entry in &manifest.entries {
            let parent = Path::new(&entry.path).parent().ok_or(ImportError::Path)?;
            if !parent.as_os_str().is_empty() {
                let parent = path_string(parent)?;
                if !folders.contains(parent.as_str()) {
                    return Err(ImportError::Path);
                }
            }
        }
        if tree_entries(&root)?.into_iter().collect::<BTreeSet<_>>() != expected_files {
            return Err(ImportError::Invalid);
        }
        let mut backup = Self { root, manifest, _gate: gate.clone(), _directories: directories, files, _manifest: manifest_file };
        backup.verify()?;
        Ok(backup)
    }

    pub fn token(&self) -> &str {
        &self.manifest.token
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(super) fn manifest_digest(&self) -> Result<String, ImportError> {
        digest(&self._manifest, (MAX_MANIFEST * 2) as u64)
    }

    pub(super) fn journal_binding(
        &mut self,
        snapshot: &Snapshot,
        gate: &Gate,
        owner: &ImportOwner,
    ) -> Result<(String, String), ImportError> {
        gate.require_clean()?;
        if !self._gate.shares_ownership(gate)
            || self.manifest.owner != owner.user_id
            || self.manifest.username != owner.username
            || self.manifest.key != owner.public_key.as_ref().map(fingerprint).transpose()?
            || self.manifest.entries.len() != snapshot.source_inventory.len()
        {
            return Err(ImportError::Invalid);
        }
        let expected = snapshot.source_inventory.iter()
            .map(|(path, entry)| Ok((path_string(path)?, entry.clone())))
            .collect::<Result<BTreeMap<_, _>, ImportError>>()?;
        let actual = self.manifest.entries.iter()
            .map(|entry| (entry.path.clone(), entry.size.zip(entry.sha256.clone())))
            .collect::<BTreeMap<_, _>>();
        if actual != expected {
            return Err(ImportError::Invalid);
        }
        snapshot.verify_source_unchanged()?;
        self.verify()?;
        Ok((self.manifest.token.clone(), digest(&self._manifest, (MAX_MANIFEST * 2) as u64)?))
    }

    fn copy_file(&self, index: usize, output: &mut impl Write) -> Result<(), ImportError> {
        let entry = self.manifest.entries.get(index).ok_or(ImportError::Invalid)?;
        let size = entry.size.ok_or(ImportError::Invalid)?;
        let mut input = self.files.get(&index).ok_or(ImportError::Invalid)?;
        input.rewind().map_err(|_| ImportError::Storage)?;
        let mut hash = Sha256::new();
        let mut offset = 0_u64;
        while offset < size {
            let mut length = [0_u8; 4];
            input.read_exact(&mut length).map_err(|_| ImportError::Invalid)?;
            let length = u32::from_le_bytes(length) as usize;
            if length == 0 || length > CHUNK + 65536 {
                return Err(ImportError::Invalid);
            }
            let mut cipher = Zeroizing::new(vec![0_u8; length]);
            input.read_exact(&mut cipher).map_err(|_| ImportError::Invalid)?;
            let plain = decrypted(&cipher)?;
            let header = frame(&self.manifest.token, index, offset);
            let bytes = plain.strip_prefix(header.as_slice()).ok_or(ImportError::Invalid)?;
            if bytes.is_empty() || bytes.len() > CHUNK || offset + bytes.len() as u64 > size {
                return Err(ImportError::Invalid);
            }
            output.write_all(bytes).map_err(|_| ImportError::Storage)?;
            hash.update(bytes);
            offset += bytes.len() as u64;
        }
        let mut extra = [0_u8; 1];
        if input.read(&mut extra).map_err(|_| ImportError::Storage)? != 0
            || Some(hex(&hash.finalize())) != entry.sha256 {
            return Err(ImportError::Invalid);
        }
        Ok(())
    }

    pub fn verify(&mut self) -> Result<(), ImportError> {
        for index in self.files.keys() {
            self.copy_file(*index, &mut std::io::sink())?;
        }
        Ok(())
    }

    pub fn restore_copy(&mut self, owner: &ImportOwner) -> Result<RestoredCopy, ImportError> {
        self._gate.require_clean()?;
        if self.manifest.owner != owner.user_id || self.manifest.username != owner.username
            || self.manifest.key != owner.public_key.as_ref().map(fingerprint).transpose()? {
            return Err(ImportError::Invalid);
        }
        let parent = self._gate.profile_root().parent().ok_or(ImportError::Path)?;
        let mut directories = owned_directory(&parent.join(RESTORES))?;
        let mut nonce = [0_u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| ImportError::Storage)?;
        let root = parent.join(RESTORES).join(format!(".restored-{}", hex(&nonce)));
        directories.extend(new_directory(&root)?);
        let mut folders = self.manifest.entries.iter().filter(|entry| entry.size.is_none()).collect::<Vec<_>>();
        folders.sort_by_key(|entry| entry.path.split('/').count());
        for entry in folders {
            directories.extend(new_directory(&root.join(&entry.path))?);
        }
        for index in self.files.keys() {
            let entry = &self.manifest.entries[*index];
            let mut output = create_owned_file(&root.join(&entry.path)).map_err(|_| ImportError::Storage)?;
            self.copy_file(*index, &mut output)?;
            output.sync_all().map_err(|_| ImportError::Storage)?;
        }
        Ok(RestoredCopy { root, _gate: self._gate.clone(), _directories: directories })
    }
}

impl RestoredCopy {
    pub fn root(&self) -> &Path {
        &self.root
    }
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
#[path = "import_backup_tests.rs"]
mod tests;
