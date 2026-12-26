use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use zabor_native::private_update::{TrustedManifestKey, installation::VerifiedInstallation, snapshot::DetachedHelper};

pub struct Admission {
    _lease: zabor_desktop_platform::install_lease::InstallLease,
    _files: Vec<File>,
    _directories: Vec<File>,
    version: String,
    seal: String,
    installation: VerifiedInstallation,
}

pub fn provisioned_trust() -> Result<TrustedManifestKey, &'static str> {
    let provisioning = provisioned_configuration()?;
    let key = provisioning.get("publicKeySec1").and_then(|value| value.as_str()).ok_or("private-update-independent-public-key-required")?;
    let pin = provisioning.get("publicKeySha256").and_then(|value| value.as_str()).ok_or("private-update-independent-public-pin-required")?;
    if key.len() != 130 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) { return Err("private-update-public-key-invalid"); }
    let bytes: Result<Vec<_>, _> = (0..65).map(|index| u8::from_str_radix(&key[index * 2..index * 2 + 2], 16)).collect();
    TrustedManifestKey::from_pinned_sec1(&bytes.map_err(|_| "private-update-public-key-invalid")?, pin).map_err(|_| "private-update-public-pin-invalid")
}

pub fn provisioned_feed() -> Result<zabor_native::private_update::runtime::Feed, &'static str> {
    let provisioning = provisioned_configuration()?;
    let feed = provisioning.get("feed").and_then(|value| value.as_str()).ok_or("private-update-independent-feed-required")?;
    zabor_native::private_update::runtime::Feed::from_provisioned_https(feed).map_err(|_| "private-update-independent-feed-invalid")
}

fn provisioned_configuration() -> Result<serde_json::Value, &'static str> {
    serde_json::from_str(include_str!(concat!(env!("OUT_DIR"), "/private-update-provisioning.json")))
        .map_err(|_| "private-update-provisioning-invalid")
}

fn pinned_file(path: &Path, limit: u64) -> Result<(File, Vec<u8>), &'static str> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    for ancestor in path.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor).map_err(|_| "private-install-admission-file-unavailable")?;
        if metadata.file_attributes() & 0x400 != 0 { return Err("private-install-admission-reparse-rejected"); }
    }
    let mut file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(path).map_err(|_| "private-install-admission-file-unavailable")?;
    let metadata = file.metadata().map_err(|_| "private-install-admission-file-unavailable")?;
    if !metadata.is_file() || metadata.file_attributes() & 0x400 != 0 || metadata.len() == 0 || metadata.len() > limit
        || !zabor_desktop_platform::install_lease::single_link_file(&file) { return Err("private-install-admission-file-invalid"); }
    let mut bytes = Vec::new();
    file.by_ref().take(limit + 1).read_to_end(&mut bytes).map_err(|_| "private-install-admission-read-failed")?;
    if bytes.len() as u64 != metadata.len() { return Err("private-install-admission-length-mismatch"); }
    Ok((file, bytes))
}

impl Admission {
    pub fn current(version: &str) -> Result<Self, &'static str> {
        let trust = provisioned_trust()?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| "private-update-recovery-clock-invalid")?.as_secs();
        zabor_native::private_update::runtime::handoff::reconcile_startup_recovery(&trust, now).map_err(|_| "private-update-durable-recovery-required")?;
        Self::open(&trust, version, true)
    }

    pub fn current_for_health(version: &str) -> Result<Self, &'static str> {
        Self::open(&provisioned_trust()?, version, false)
    }

    fn open(trust: &TrustedManifestKey, version: &str, require_idle: bool) -> Result<Self, &'static str> {
        let lease = zabor_desktop_platform::install_lease::InstallLease::private_client().map_err(|_| "private-install-lease-in-use")?;
        if require_idle { zabor_native::private_update::runtime::handoff::require_idle_recovery().map_err(|_| "private-update-durable-recovery-required")?; }
        let local = std::env::var_os("LOCALAPPDATA").ok_or("private-install-local-root-required")?;
        let root = PathBuf::from(local).join("Programs/ZABOR Hybrid Private");
        if !crate::private_startup::absolute_directory(&root) { return Err("private-install-absolute-local-root-required"); }
        let mut directories = Vec::new();
        let mut current = PathBuf::new();
        for component in root.components() {
            current.push(component.as_os_str());
            if !current.is_absolute() { continue; }
            directories.push(pin_directory(&current)?);
        }
        let executable = root.join(zabor_native::private_update::EXECUTABLE);
        if std::env::current_exe().map_err(|_| "private-install-current-image-unavailable")? != executable { return Err("private-install-exact-executing-image-required"); }
        let (manifest_file, raw) = pinned_file(&root.join(".private-admission.json"), 8 * 1024 * 1024)?;
        let (signature_file, signature) = pinned_file(&root.join(".private-admission.sig"), 64)?;
        let installation = VerifiedInstallation::verify(&raw, &signature, trust, version).map_err(|_| "private-install-manifest-policy-rejected")?;
        let mut files = vec![manifest_file, signature_file];
        let mut names = std::collections::BTreeSet::new();
        let mut pinned = std::collections::BTreeSet::new();
        for record in installation.payload() {
            zabor_native::private_update::evidence::validate_payload_file(record).map_err(|_| "private-install-payload-path-rejected")?;
            if !names.insert(record.path.to_ascii_lowercase()) { return Err("private-install-payload-path-rejected"); }
            let mut directory = root.clone();
            let parts: Vec<_> = record.path.split('/').collect();
            for part in &parts[..parts.len() - 1] {
                directory.push(part);
                if pinned.insert(directory.clone()) { directories.push(pin_directory(&directory)?); }
            }
            let (file, bytes) = pinned_file(&root.join(&record.path), record.size)?;
            if bytes.len() as u64 != record.size || zabor_native::private_update::digest(&bytes) != record.sha256 { return Err("private-install-payload-hash-rejected"); }
            files.push(file);
        }
        if !installation.payload().iter().any(|record| record.path == zabor_native::private_update::EXECUTABLE) { return Err("private-install-image-not-authenticated"); }
        let seal = zabor_native::private_update::digest(&raw);
        let (marker, marker_bytes) = pinned_file(&root.join(".private-owner"), 512)?;
        if marker_bytes != format!("com.zabor.hybrid-private\n{seal}\nUNSIGNED-LOCAL-NOT-PUBLIC\n").as_bytes() { return Err("private-install-owner-marker-rejected"); }
        files.push(marker);
        Ok(Self { _lease: lease, _files: files, _directories: directories, version: version.into(), seal, installation })
    }

    pub fn version(&self) -> &str { &self.version }

    pub fn seal(&self) -> &str { &self.seal }

    pub fn detached_helper(&self) -> Result<DetachedHelper, &'static str> {
        DetachedHelper::create(&self.installation, &self._files[2..2 + self.installation.payload().len()], &provisioned_trust()?)
            .map_err(|_| "private-update-detached-helper-admission-rejected")
    }

    pub fn audit_loaded_modules(&self) -> Result<(), &'static str> {
        let local = std::env::var_os("LOCALAPPDATA").ok_or("private-install-local-root-required")?;
        let root = PathBuf::from(local).join("Programs/ZABOR Hybrid Private");
        let allowed = self.installation.payload().iter().zip(&self._files[2..2 + self.installation.payload().len()])
            .map(|(record, file)| Ok((record.path.clone(), zabor_desktop_platform::install_lease::file_identity(file)?)))
            .collect::<Result<Vec<_>, &'static str>>()?;
        zabor_desktop_platform::install_loader::audit_loaded_modules(&root, &allowed)
    }
}

fn pin_directory(path: &Path) -> Result<File, &'static str> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(path).map_err(|_| "private-install-directory-pin-required")?;
    let metadata = directory.metadata().map_err(|_| "private-install-directory-pin-required")?;
    if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 { return Err("private-install-directory-reparse-rejected"); }
    Ok(directory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_handle_read_rejects_hardlinks_and_pins_bytes_until_original_release() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-admission-file-").tempdir().unwrap();
        let path = root.path().join("owned.fixture");
        std::fs::write(&path, b"owned").unwrap();
        std::fs::hard_link(&path, root.path().join("alias.fixture")).unwrap();
        assert!(pinned_file(&path, 5).is_err());
        std::fs::remove_file(root.path().join("alias.fixture")).unwrap();
        assert!(pinned_file(&path, 4).is_err());
        let (file, bytes) = pinned_file(&path, 5).unwrap();
        assert_eq!(bytes, b"owned");
        assert!(std::fs::write(&path, b"changed").is_err());
        assert!(std::fs::rename(&path, root.path().join("moved")).is_err());
        drop(file);
        std::fs::write(&path, b"changed").unwrap();
        let directory = pin_directory(root.path()).unwrap();
        assert!(std::fs::rename(root.path(), root.path().with_extension("moved")).is_err());
        drop(directory);
        root.close().unwrap();
    }
}
