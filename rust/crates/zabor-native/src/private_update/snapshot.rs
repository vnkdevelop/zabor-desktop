use super::{Error, TrustedManifestKey, installation::VerifiedInstallation};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use zabor_desktop_platform::install_snapshot::{PinnedSnapshot, create_owned_directory, pin_namespace};

struct CreatedRoot {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
    cleanup: bool,
}

impl Drop for CreatedRoot {
    fn drop(&mut self) {
        if self.cleanup {
            for path in self.files.iter().rev() { let _ = std::fs::remove_file(path); }
            for path in self.directories.iter().rev() { let _ = std::fs::remove_dir(path); }
        }
    }
}

pub struct DetachedHelper {
    verified: VerifiedSnapshot,
    owner: CreatedRoot,
}

pub struct VerifiedSnapshot {
    pin: PinnedSnapshot,
    installation: VerifiedInstallation,
    _files: Vec<File>,
    _directories: Vec<File>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestProfile {
    id: u16,
    language: u16,
    size: u64,
    sha256: String,
}

fn read(path: &Path, limit: u64) -> Result<(File, Vec<u8>), Error> {
    let mut file = OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(path).map_err(|_| Error::Storage)?;
    if !zabor_desktop_platform::install_lease::single_link_file(&file) { return Err(Error::Storage); }
    let size = file.metadata().map_err(|_| Error::Storage)?.len();
    if size == 0 || size > limit { return Err(Error::Length); }
    let mut bytes = Vec::new();
    Read::by_ref(&mut file).take(limit + 1).read_to_end(&mut bytes).map_err(|_| Error::Storage)?;
    if bytes.len() as u64 != size { return Err(Error::Length); }
    Ok((file, bytes))
}

fn inventory(root: &Path, installation: &VerifiedInstallation) -> Result<Vec<File>, Error> {
    use std::os::windows::fs::MetadataExt;
    let mut expected = installation.payload().iter().map(|record| record.path.clone()).collect::<std::collections::BTreeSet<_>>();
    expected.extend([".private-admission.json".into(), ".private-admission.sig".into()]);
    let mut expected_directories = std::collections::BTreeSet::new();
    for name in &expected {
        for (index, byte) in name.bytes().enumerate() {
            if byte == b'/' { expected_directories.insert(name[..index].to_owned()); }
        }
    }
    let mut queue = vec![root.to_path_buf()];
    let mut pins = Vec::new();
    while let Some(directory) = queue.pop() {
        pins.extend(pin_namespace(&directory).map_err(|_| Error::Storage)?);
        for entry in std::fs::read_dir(&directory).map_err(|_| Error::Storage)? {
            let path = entry.map_err(|_| Error::Storage)?.path();
            let relative = path.strip_prefix(root).map_err(|_| Error::Storage)?.to_str().ok_or(Error::Storage)?.replace('\\', "/");
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
            if metadata.file_attributes() & 0x400 != 0 { return Err(Error::Storage); }
            if metadata.is_dir() {
                if !expected_directories.remove(&relative) { return Err(Error::Payload); }
                queue.push(path);
            } else if !metadata.is_file() || !expected.remove(&relative) { return Err(Error::Payload); }
        }
    }
    if !expected.is_empty() || !expected_directories.is_empty() { return Err(Error::Payload); }
    Ok(pins)
}

impl VerifiedSnapshot {
    pub fn current(trust: &TrustedManifestKey, version: &str) -> Result<Self, Error> {
        let image = std::env::current_exe().map_err(|_| Error::InstalledState)?;
        let pin = PinnedSnapshot::pin(image.parent().ok_or(Error::InstalledState)?).map_err(|_| Error::Storage)?;
        pin.require_private().map_err(|_| Error::InstalledState)?;
        if pin.image() != image { return Err(Error::InstalledState); }
        Self::verify(pin, trust, version)
    }

    pub(crate) fn verify(pin: PinnedSnapshot, trust: &TrustedManifestKey, version: &str) -> Result<Self, Error> {
        let (manifest, raw) = read(&pin.root().join(".private-admission.json"), 8 * 1024 * 1024)?;
        let (signature_file, signature) = read(&pin.root().join(".private-admission.sig"), 64)?;
        let installation = VerifiedInstallation::verify(&raw, &signature, trust, version)?;
        let mut files = vec![manifest, signature_file];
        let mut directories = Vec::new();
        let mut names = std::collections::BTreeSet::new();
        for record in installation.payload() {
            let path = pin.root().join(&record.path);
            if names.insert(path.parent().ok_or(Error::Storage)?.to_path_buf()) {
                directories.extend(pin_namespace(path.parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?);
            }
            let (file, bytes) = read(&path, record.size)?;
            if bytes.len() as u64 != record.size || super::digest(&bytes) != record.sha256 { return Err(Error::Payload); }
            files.push(file);
        }
        directories.extend(inventory(pin.root(), &installation)?);
        Ok(Self { pin, installation, _files: files, _directories: directories })
    }

    pub fn require_original(&self, original: &zabor_desktop_platform::install_lease::ProcessExit) -> Result<(), Error> {
        self.pin.require_private().map_err(|_| Error::InstalledState)?;
        let root = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::InstalledState)?)
            .join("Programs/ZABOR Hybrid Private");
        if original.identity().image != root.join(super::EXECUTABLE) { return Err(Error::InstalledState); }
        let _namespace = pin_namespace(&root).map_err(|_| Error::Storage)?;
        let (_manifest, raw) = read(&root.join(".private-admission.json"), 8 * 1024 * 1024)?;
        let (_signature, signature) = read(&root.join(".private-admission.sig"), 64)?;
        if raw != self.installation.raw() || signature != self.installation.signature() { return Err(Error::InstalledState); }
        let record = self.installation.payload().iter().find(|record| record.path == super::EXECUTABLE).ok_or(Error::Policy)?;
        let (_image, image) = read(&root.join(super::EXECUTABLE), record.size)?;
        if image.len() as u64 != record.size || super::digest(&image) != record.sha256 { return Err(Error::Payload); }
        Ok(())
    }

    pub fn require_preentry(&self) -> Result<(), Error> {
        let _inventory = inventory(self.pin.root(), &self.installation)?;
        let policy: serde_json::Value = serde_json::from_str(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../scripts/hybrid/private-policy.json"))).map_err(|_| Error::Policy)?;
        let system = policy.get("systemDlls").and_then(|value| value.as_array()).ok_or(Error::Policy)?
            .iter().map(|value| value.as_str().ok_or(Error::Policy)).collect::<Result<std::collections::BTreeSet<_>, _>>()?;
        let required = policy.get("requiredPayload").and_then(|value| value.as_array()).ok_or(Error::Policy)?;
        if required.iter().any(|name| !name.as_str().is_some_and(|name| self.installation.payload().iter().any(|record| record.path == name))) { return Err(Error::Payload); }
        let manifests: std::collections::BTreeMap<String, Vec<ManifestProfile>> = serde_json::from_value(policy.get("embeddedManifests").cloned().ok_or(Error::Policy)?).map_err(|_| Error::Policy)?;
        let mut images = std::collections::BTreeMap::new();
        for record in self.installation.payload() {
            if record.path.starts_with("legal/") { continue; }
            let name = record.path.to_ascii_lowercase();
            if record.path.contains('/') || !(record.path == super::EXECUTABLE || name.ends_with(".dll"))
                || system.contains(name.as_str()) || zabor_desktop_platform::install_pe::api_contract(&name) { return Err(Error::Policy); }
            let (_pin, bytes) = read(&self.pin.root().join(&record.path), record.size)?;
            if bytes.len() as u64 != record.size || super::digest(&bytes) != record.sha256 { return Err(Error::Payload); }
            let dependencies = zabor_desktop_platform::install_pe::dependencies(&bytes).map_err(|_| Error::Payload)?;
            if dependencies.dll != name.ends_with(".dll") { return Err(Error::Payload); }
            let expected = manifests.get(&record.path).map(Vec::as_slice).unwrap_or(&[]);
            if expected.len() != dependencies.manifests.len() || expected.iter().zip(&dependencies.manifests).any(|(profile, manifest)|
                profile.id != manifest.id || profile.language != manifest.language || profile.size != manifest.bytes.len() as u64
                    || profile.sha256 != super::digest(&manifest.bytes)) { return Err(Error::Payload); }
            images.insert(name, dependencies);
        }
        let mut system_imports = std::collections::BTreeSet::new();
        for image in images.values() {
            for name in &image.names {
                if images.contains_key(name) { continue; }
                if !system.contains(name.as_str()) && !zabor_desktop_platform::install_pe::api_contract(name) {
                    return Err(Error::Payload);
                }
                system_imports.insert(name.clone());
            }
        }
        zabor_desktop_platform::install_loader::verify_system_and_sxs_resolution(self.pin.root(), &system_imports, true)
            .map_err(|_| Error::Payload)?;
        Ok(())
    }

    pub fn allowed_module_identities(&self) -> Result<Vec<(String, zabor_desktop_platform::install_lease::FileIdentity)>, Error> {
        let mut allowed = Vec::new();
        for record in self.installation.payload() {
            if record.path.starts_with("legal/") { continue; }
            let (file, _) = read(&self.pin.root().join(&record.path), record.size)?;
            let identity = zabor_desktop_platform::install_lease::file_identity(&file).map_err(|_| Error::Storage)?;
            allowed.push((record.path.clone(), identity));
        }
        Ok(allowed)
    }

    pub fn pin(&self) -> &PinnedSnapshot { &self.pin }
    pub fn installation(&self) -> &VerifiedInstallation { &self.installation }

    pub fn retained_pins(&self) -> Result<Vec<&File>, Error> {
        let mut identities = std::collections::BTreeSet::new();
        let mut pins = Vec::new();
        for file in self._files.iter().chain(&self._directories) {
            let identity = zabor_desktop_platform::install_lease::file_identity(file).map_err(|_| Error::Storage)?;
            if identities.insert((identity.volume_serial, identity.file_index)) { pins.push(file); }
        }
        Ok(pins)
    }

    pub fn require_inherited(&self, inherited: &[File]) -> Result<(), Error> {
        let pins = self.retained_pins()?;
        if inherited.len() != pins.len() { return Err(Error::Storage); }
        let mut expected = pins.iter().map(|file| {
            let identity = zabor_desktop_platform::install_lease::file_identity(file).map_err(|_| Error::Storage)?;
            Ok((identity.volume_serial, identity.file_index))
        }).collect::<Result<std::collections::BTreeSet<_>, Error>>()?;
        for file in inherited {
            let identity = zabor_desktop_platform::install_lease::file_identity(file).map_err(|_| Error::Storage)?;
            if !expected.remove(&(identity.volume_serial, identity.file_index)) { return Err(Error::Storage); }
        }
        if !expected.is_empty() { return Err(Error::Storage); }
        Ok(())
    }
}

impl DetachedHelper {
    pub fn create(installation: &VerifiedInstallation, sources: &[File], trust: &TrustedManifestKey) -> Result<Self, Error> {
        if sources.len() != installation.payload().len() { return Err(Error::Payload); }
        let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::Storage)?);
        let mut pins = pin_namespace(&local).map_err(|_| Error::Storage)?;
        let parent = local.join(super::PROFILE_NAMESPACE);
        let base = parent.join("update-helper");
        for path in [&parent, &base] {
            match std::fs::symlink_metadata(path) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => create_owned_directory(path).map_err(|_| Error::Storage)?,
                Err(_) => return Err(Error::Storage),
            }
            pins.extend(pin_namespace(path).map_err(|_| Error::Storage)?);
        }
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).map_err(|_| Error::Storage)?;
        let root = base.join(format!(".private-helper-{}", nonce.iter().map(|byte| format!("{byte:02x}")).collect::<String>()));
        Self::copy_at(&root, installation, sources, trust)
    }

    fn copy_at(root: &Path, installation: &VerifiedInstallation, sources: &[File], trust: &TrustedManifestKey) -> Result<Self, Error> {
        if sources.len() != installation.payload().len() { return Err(Error::Payload); }
        let _namespace = pin_namespace(root.parent().ok_or(Error::Storage)?).map_err(|_| Error::Storage)?;
        create_owned_directory(root).map_err(|_| Error::Storage)?;
        let mut owner = CreatedRoot { files: Vec::new(), directories: vec![root.into()], cleanup: true };
        let mut retained = pin_namespace(root).map_err(|_| Error::Storage)?;
        for (record, source) in installation.payload().iter().zip(sources) {
            if !zabor_desktop_platform::install_lease::single_link_file(source) { return Err(Error::Storage); }
            let path = root.join(&record.path);
            let mut directory = root.to_path_buf();
            let parts = record.path.split('/').collect::<Vec<_>>();
            for part in &parts[..parts.len() - 1] {
                directory.push(part);
                if !owner.directories.contains(&directory) {
                    create_owned_directory(&directory).map_err(|_| Error::Storage)?;
                    owner.directories.push(directory.clone());
                    retained.extend(pin_namespace(&directory).map_err(|_| Error::Storage)?);
                }
            }
            let mut source = source.try_clone().map_err(|_| Error::Storage)?;
            source.rewind().map_err(|_| Error::Storage)?;
            let mut output = OpenOptions::new().write(true).create_new(true).share_mode(0).open(&path).map_err(|_| Error::Storage)?;
            owner.files.push(path);
            let copied = std::io::copy(&mut Read::by_ref(&mut source).take(record.size + 1), &mut output).map_err(|_| Error::Storage)?;
            if copied != record.size { return Err(Error::Payload); }
            output.sync_all().map_err(|_| Error::Storage)?;
        }
        for (name, bytes) in [(".private-admission.json", installation.raw()), (".private-admission.sig", installation.signature())] {
            let path = root.join(name);
            let mut output = OpenOptions::new().write(true).create_new(true).share_mode(0).open(&path).map_err(|_| Error::Storage)?;
            owner.files.push(path);
            output.write_all(bytes).map_err(|_| Error::Storage)?;
            output.sync_all().map_err(|_| Error::Storage)?;
        }
        let pin = PinnedSnapshot::pin(root).map_err(|_| Error::Storage)?;
        let verified = VerifiedSnapshot::verify(pin, trust, installation.version())?;
        Ok(Self { verified, owner })
    }

    pub fn verified(&self) -> &VerifiedSnapshot { &self.verified }
    pub fn retain_for_recovery(&mut self) { self.owner.cleanup = false; }
    pub fn reclaim_cleanup(&mut self) { self.owner.cleanup = true; }
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
