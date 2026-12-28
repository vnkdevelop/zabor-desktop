use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const MANIFEST_NAME: &str = "zabor-hybrid-manifest.json";
pub const MAX_INSTALLER_BYTES: u64 = 1024 * 1024 * 1024;
const API: &str = "https://api.github.com/repos/vnkdevelop/zabor-desktop/releases?per_page=30";
pub type Result<T> = std::result::Result<T, &'static str>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    pub identifier: String,
    pub channel: String,
    pub version: String,
    pub platform: String,
    pub architecture: String,
    pub data_schema: u32,
    pub minimum_data_schema: u32,
    pub maximum_data_schema: u32,
    pub artifact: Artifact,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    pub version: String,
    pub current_version: String,
    pub release_name: String,
    pub release_notes: String,
    pub published_at: String,
    pub download_url: String,
    pub release_url: String,
    pub file_size: u64,
    pub sha256: String,
}

#[derive(Clone)]
pub struct Release {
    pub manifest: Manifest,
    pub info: Info,
}

pub fn version(value: &str) -> Result<semver::Version> {
    if value.len() > 96 { return Err("hybrid-update-version-invalid"); }
    let parsed = semver::Version::parse(value).map_err(|_| "hybrid-update-version-invalid")?;
    if !crate::release::hybrid_version(value) {
        return Err("hybrid-update-channel-rejected");
    }
    Ok(parsed)
}

impl Manifest {
    pub fn validate(&self, current: &str) -> Result<()> {
        let current_parsed = version(current)?;
        let candidate = version(&self.version)?;
        if candidate <= current_parsed { return Err("hybrid-update-not-newer"); }
        let expected_artifact = if candidate.pre.as_str().starts_with("beta.hybrid.") {
            format!("ZABOR-Hybrid-Setup-{}-x64.exe", self.version)
        } else {
            format!("ZABOR-Setup-{}-x64.exe", self.version)
        };
        let channel_ok = if current_parsed.pre.is_empty() {
            candidate.pre.is_empty() && self.channel == "stable"
        } else if candidate.pre.is_empty() {
            self.channel == "stable"
        } else {
            self.channel == "beta" || self.channel == "hybrid-beta"
        };
        if self.manifest_version != 1 || self.identifier != "com.zabor.desktop" || !channel_ok
            || self.platform != "win32" || self.architecture != "x64" || self.data_schema != 1
            || self.minimum_data_schema != 1 || self.maximum_data_schema != 1
            || self.artifact.name != expected_artifact
            || self.artifact.size == 0 || self.artifact.size > MAX_INSTALLER_BYTES
            || self.artifact.sha256.len() != 64 || !self.artifact.sha256.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
            return Err("hybrid-update-manifest-rejected");
        }
        Ok(())
    }
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy()
        .user_agent("ZABOR-Hybrid-Updater").connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(600))
        .build().map_err(|_| "hybrid-update-transport-unavailable")
}

fn allowed(url: &url::Url, initial: &url::Url) -> bool {
    url.scheme() == "https" && url.port().is_none() && url.username().is_empty() && url.password().is_none()
        && url.fragment().is_none() && (url == initial || url.host_str() == Some("release-assets.githubusercontent.com"))
}

async fn response(client: &reqwest::Client, raw: &str, cancel: &CancellationToken) -> Result<reqwest::Response> {
    let initial = url::Url::parse(raw).map_err(|_| "hybrid-update-url-rejected")?;
    let mut current = initial.clone();
    let mut visited = std::collections::BTreeSet::new();
    for _ in 0..=4 {
        if !allowed(&current, &initial) || !visited.insert(current.to_string()) { return Err("hybrid-update-redirect-rejected"); }
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("hybrid-update-cancelled"),
            response = client.get(current.clone()).header(reqwest::header::ACCEPT_ENCODING, "identity").send() => response.map_err(|_| "hybrid-update-network")?,
        };
        if response.status() == reqwest::StatusCode::OK {
            if response.headers().contains_key(reqwest::header::CONTENT_ENCODING) { return Err("hybrid-update-encoding-rejected"); }
            return Ok(response);
        }
        if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) { return Err("hybrid-update-network"); }
        let mut locations = response.headers().get_all(reqwest::header::LOCATION).iter();
        let location = locations.next().ok_or("hybrid-update-redirect-rejected")?.to_str().map_err(|_| "hybrid-update-redirect-rejected")?;
        if locations.next().is_some() || location.len() > 8192 || !location.starts_with("https://")
            || location.bytes().any(|byte| byte <= 32 || byte == 127 || byte == b'\\') { return Err("hybrid-update-redirect-rejected"); }
        current = url::Url::parse(location).map_err(|_| "hybrid-update-redirect-rejected")?;
    }
    Err("hybrid-update-redirect-rejected")
}

async fn bytes(client: &reqwest::Client, url: &str, limit: usize, cancel: &CancellationToken) -> Result<Vec<u8>> {
    let mut response = response(client, url, cancel).await?;
    if response.content_length().is_some_and(|size| size > limit as u64) { return Err("hybrid-update-payload-too-large"); }
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("hybrid-update-cancelled"),
            chunk = response.chunk() => chunk.map_err(|_| "hybrid-update-network")?,
        };
        let Some(chunk) = chunk else { break; };
        if chunk.len() > limit.saturating_sub(bytes.len()) { return Err("hybrid-update-payload-too-large"); }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn check(current: &str, cancel: &CancellationToken) -> Result<Option<Release>> {
    let installed = version(current)?;
    let client = client()?;
    let releases: serde_json::Value = serde_json::from_slice(&bytes(&client, API, 2 * 1024 * 1024, cancel).await?)
        .map_err(|_| "hybrid-update-release-invalid")?;
    let releases = releases.as_array().filter(|releases| releases.len() <= 30).ok_or("hybrid-update-release-invalid")?;
    let selected = releases.iter().filter(|release| release["draft"] == false).filter_map(|release| {
        if installed.pre.is_empty() && release["prerelease"] == true {
            return None;
        }
        let tag = release["tag_name"].as_str()?;
        let parsed = version(tag.strip_prefix('v')?).ok()?;
        if installed.pre.is_empty() && !parsed.pre.is_empty() {
            return None;
        }
        (parsed > installed).then_some((parsed, release))
    }).max_by(|(left, _), (right, _)| left.cmp(right));
    let Some((target, release)) = selected else { return Ok(None); };
    let target = target.to_string();
    let base = format!("https://github.com/vnkdevelop/zabor-desktop/releases/download/v{target}/");
    let assets = release["assets"].as_array().filter(|assets| assets.len() <= 128).ok_or("hybrid-update-release-invalid")?;
    let asset = |name: &str| -> Result<&serde_json::Value> {
        let mut matches = assets.iter().filter(|asset| asset["name"] == name);
        let asset = matches.next().ok_or("hybrid-update-artifact-missing")?;
        if matches.next().is_some() || asset["browser_download_url"] != format!("{base}{name}") { return Err("hybrid-update-artifact-rejected"); }
        Ok(asset)
    };
    asset(MANIFEST_NAME)?;
    let raw = bytes(&client, &format!("{base}{MANIFEST_NAME}"), 32 * 1024, cancel).await?;
    let manifest: Manifest = serde_json::from_slice(&raw).map_err(|_| "hybrid-update-manifest-rejected")?;
    manifest.validate(current)?;
    if manifest.version != target || asset(&manifest.artifact.name)?["size"].as_u64() != Some(manifest.artifact.size) {
        return Err("hybrid-update-artifact-rejected");
    }
    let release_url = format!("https://github.com/vnkdevelop/zabor-desktop/releases/tag/v{target}");
    let field = |name: &str, limit: usize| release[name].as_str().filter(|value| value.len() <= limit).unwrap_or_default().to_owned();
    let info = Info { version: target, current_version: current.into(), release_name: field("name", 4096),
        release_notes: field("body", 65536), published_at: field("published_at", 128),
        download_url: format!("{base}{}", manifest.artifact.name), release_url,
        file_size: manifest.artifact.size, sha256: manifest.artifact.sha256.clone() };
    Ok(Some(Release { manifest, info }))
}

pub struct Staged {
    file: File,
    path: Option<tempfile::TempPath>,
    pub manifest: Manifest,
    _namespace: Vec<File>,
}

pub fn pin_directory(path: &Path) -> Result<Vec<File>> {
    #[cfg(windows)]
    return zabor_desktop_platform::install_snapshot::pin_namespace(path).map_err(|_| "hybrid-update-storage-rejected");
    #[cfg(not(windows))]
    {
    if !path.is_absolute() { return Err("hybrid-update-storage-rejected"); }
    let mut pins = Vec::new();
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        if ancestor.components().any(|part| matches!(part, std::path::Component::CurDir | std::path::Component::ParentDir)) {
            return Err("hybrid-update-storage-rejected");
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        { use std::os::windows::fs::OpenOptionsExt; options.share_mode(3).custom_flags(0x02200000); }
        let pin = options.open(ancestor).map_err(|_| "hybrid-update-storage-rejected")?;
        let metadata = pin.metadata().map_err(|_| "hybrid-update-storage-rejected")?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() { return Err("hybrid-update-storage-rejected"); }
        #[cfg(windows)]
        { use std::os::windows::fs::MetadataExt; if metadata.file_attributes() & 0x400 != 0 { return Err("hybrid-update-storage-rejected"); } }
        pins.push(pin);
    }
    Ok(pins)
    }
}

pub fn verify_file(file: &mut File, manifest: &Manifest) -> Result<()> {
    let metadata = file.metadata().map_err(|_| "hybrid-update-storage-rejected")?;
    if manifest.artifact.size == 0 || manifest.artifact.size > MAX_INSTALLER_BYTES
        || !metadata.is_file() || metadata.len() != manifest.artifact.size { return Err("hybrid-update-size-mismatch"); }
    #[cfg(windows)]
    if !zabor_desktop_platform::install_lease::single_link_file(file) { return Err("hybrid-update-storage-rejected"); }
    file.seek(SeekFrom::Start(0)).map_err(|_| "hybrid-update-storage-rejected")?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let count = file.read(&mut buffer).map_err(|_| "hybrid-update-storage-rejected")?;
        if count == 0 { break; }
        hash.update(&buffer[..count]);
    }
    if format!("{:x}", hash.finalize()) != manifest.artifact.sha256 { return Err("hybrid-update-hash-mismatch"); }
    Ok(())
}

impl Staged {
    pub fn file(&self) -> &File { &self.file }
    pub fn path(&self) -> Result<&Path> { self.path.as_deref().ok_or("hybrid-update-already-transferred") }
    pub fn revalidate(&mut self) -> Result<()> { verify_file(&mut self.file, &self.manifest) }
    pub fn transfer_path(&mut self) -> Result<PathBuf> {
        self.path.take().ok_or("hybrid-update-already-transferred")?.keep().map_err(|_| "hybrid-update-storage-rejected")
    }
}

pub async fn download(release: Release, directory: &Path, cancel: &CancellationToken,
    progress: impl Fn(u64, u64) + Send) -> Result<Staged> {
    let namespace = pin_directory(directory)?;
    let client = client()?;
    let mut response = response(&client, &release.info.download_url, cancel).await?;
    let expected = release.manifest.artifact.size;
    if response.content_length().is_some_and(|size| size != expected) { return Err("hybrid-update-size-mismatch"); }
    let mut file = tempfile::Builder::new().prefix("hybrid-update-").suffix(".exe").tempfile_in(directory)
        .map_err(|_| "hybrid-update-storage-rejected")?;
    let mut transferred = 0;
    let mut notified = std::time::Instant::now();
    progress(0, expected);
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("hybrid-update-cancelled"),
            chunk = response.chunk() => chunk.map_err(|_| "hybrid-update-network")?,
        };
        let Some(chunk) = chunk else { break; };
        transferred += chunk.len() as u64;
        if transferred > expected { return Err("hybrid-update-size-mismatch"); }
        file.write_all(&chunk).map_err(|_| "hybrid-update-storage-rejected")?;
        if notified.elapsed() >= Duration::from_millis(100) { progress(transferred, expected); notified = std::time::Instant::now(); }
    }
    file.as_file().sync_all().map_err(|_| "hybrid-update-storage-rejected")?;
    let path = file.into_temp_path();
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    { use std::os::windows::fs::OpenOptionsExt; options.share_mode(1).custom_flags(0x00200000); }
    let image = options.open(&path).map_err(|_| "hybrid-update-storage-rejected")?;
    let mut staged = Staged { file: image, path: Some(path), manifest: release.manifest, _namespace: namespace };
    staged.revalidate()?;
    if cancel.is_cancelled() { return Err("hybrid-update-cancelled"); }
    progress(expected, expected);
    Ok(staged)
}

pub fn reset_local_data() -> Result<()> {
    let roaming = PathBuf::from(std::env::var_os("APPDATA").ok_or("hybrid-reset-environment-rejected")?);
    let local = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("hybrid-reset-environment-rejected")?);
    let native = roaming.join("zabor-desktop-hybrid/native-profile");
    let webview = local.join("zabor-desktop-hybrid/webview");
    let legacy = roaming.join("zabor-desktop");
    reset_roots(&[native, webview, legacy])
}

fn reset_roots(roots: &[PathBuf]) -> Result<()> {
    use fs2::FileExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use zabor_desktop_platform::install_lease::{FileIdentity, file_identity, single_link_file};
    let mut files: Vec<(PathBuf, FileIdentity)> = Vec::new();
    let mut directories = Vec::new();
    let mut locks = Vec::new();
    let mut pins = Vec::new();
    let mut pending = Vec::new();
    for root in roots {
        match std::fs::symlink_metadata(root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("hybrid-reset-storage-rejected"),
            Ok(_) => {}
        }
        pins.extend(pin_directory(root)?);
        for name in ["profile.lock", ".hybrid-webview.lock"] {
            let path = root.join(name);
            if !path.exists() { continue; }
            let lock = OpenOptions::new().read(true).write(true).share_mode(3).custom_flags(0x00200000)
                .open(path).map_err(|_| "hybrid-reset-profile-busy")?;
            if !single_link_file(&lock) { return Err("hybrid-reset-storage-rejected"); }
            lock.try_lock_exclusive().map_err(|_| "hybrid-reset-profile-busy")?;
            locks.push(lock);
        }
        pending.push((root.clone(), 0));
    }
    while let Some((directory, depth)) = pending.pop() {
        if depth > 64 || files.len() + directories.len() > 65536 { return Err("hybrid-reset-tree-too-large"); }
        pins.extend(pin_directory(&directory)?);
        for entry in std::fs::read_dir(&directory).map_err(|_| "hybrid-reset-storage-rejected")? {
            if files.len() + directories.len() + pending.len() >= 65536 { return Err("hybrid-reset-tree-too-large"); }
            let path = entry.map_err(|_| "hybrid-reset-storage-rejected")?.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|_| "hybrid-reset-storage-rejected")?;
            if metadata.file_attributes() & 0x400 != 0 { return Err("hybrid-reset-storage-rejected"); }
            if metadata.is_dir() { pending.push((path, depth + 1)); }
            else if metadata.is_file() {
                let file = OpenOptions::new().read(true).share_mode(3).custom_flags(0x00200000).open(&path)
                    .map_err(|_| "hybrid-reset-profile-busy")?;
                if !single_link_file(&file) { return Err("hybrid-reset-storage-rejected"); }
                files.push((path, file_identity(&file).map_err(|_| "hybrid-reset-storage-rejected")?));
            } else { return Err("hybrid-reset-storage-rejected"); }
        }
        directories.push(directory);
    }
    drop(locks);
    for (path, identity) in files {
        zabor_desktop_platform::install_transaction::delete_verified_file(&path, Some(identity))
            .map_err(|_| "hybrid-reset-profile-busy")?;
    }
    drop(pins);
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for path in directories {
        zabor_desktop_platform::install_transaction::delete_empty_verified_dir(&path)
            .map_err(|_| "hybrid-reset-profile-busy")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest { manifest_version: 1, identifier: "com.zabor.desktop".into(), channel: "hybrid-beta".into(),
            version: "3.7.2-beta.hybrid.2".into(), platform: "win32".into(), architecture: "x64".into(),
            data_schema: 1, minimum_data_schema: 1, maximum_data_schema: 1,
            artifact: Artifact { name: "ZABOR-Hybrid-Setup-3.7.2-beta.hybrid.2-x64.exe".into(), size: 7, sha256: "a".repeat(64) } }
    }

    #[test]
    fn only_newer_hybrid_versions_and_exact_namespaces_are_admitted() {
        let mut manifest = manifest();
        assert!(manifest.validate("3.7.2-beta.hybrid.1").is_ok());
        assert!(manifest.validate("3.7.2-beta.hybrid.2").is_err());
        let mut release_manifest = self::manifest();
        release_manifest.channel = "stable".into();
        release_manifest.version = "4.0.1".into();
        release_manifest.artifact.name = "ZABOR-Setup-4.0.1-x64.exe".into();
        assert!(release_manifest.validate("4.0.0").is_ok());
        assert!(release_manifest.validate("4.0.1").is_err());
        release_manifest.channel = "beta".into();
        assert!(release_manifest.validate("4.0.0").is_err());
        let mut beta_manifest = self::manifest();
        beta_manifest.channel = "beta".into();
        beta_manifest.version = "4.1.0-beta.1".into();
        beta_manifest.artifact.name = "ZABOR-Setup-4.1.0-beta.1-x64.exe".into();
        assert!(beta_manifest.validate("4.0.0").is_err());
        assert!(beta_manifest.validate("4.0.0-beta.1").is_ok());
        for version in ["3.7.3", "3.7.2-beta.2", "3.7.2-private.2", "3.7.2-beta.hybrid.02", "3.7.2-beta.hybrid.2+other", "4.0.0-beta.0", "4.0.0+other"] {
            assert!(super::version(version).is_err());
        }
        manifest.identifier = "com.zabor.hybrid".into();
        assert!(manifest.validate("3.7.2-beta.hybrid.1").is_err());
        manifest = self::manifest(); manifest.maximum_data_schema = 2;
        assert!(manifest.validate("3.7.2-beta.hybrid.1").is_err());
    }

    #[test]
    fn redirects_never_allow_http_credentials_or_foreign_hosts() {
        let initial = url::Url::parse("https://github.com/vnkdevelop/zabor-desktop/releases/download/v3.7.2-beta.hybrid.2/installer.exe").unwrap();
        assert!(allowed(&initial, &initial));
        for url in ["http://release-assets.githubusercontent.com/a", "https://evil.invalid/a", "https://user@release-assets.githubusercontent.com/a", "https://release-assets.githubusercontent.com/a#x"] {
            assert!(!allowed(&url::Url::parse(url).unwrap(), &initial));
        }
    }

    #[test]
    fn reset_is_explicit_bounded_and_refuses_linked_files_without_touching_siblings() {
        let root = tempfile::Builder::new().prefix("hybrid-reset-test-").tempdir().unwrap();
        let native = root.path().join("native-profile");
        let sibling = root.path().join("protected-original");
        std::fs::create_dir(&native).unwrap();
        std::fs::write(&sibling, b"preserved").unwrap();
        std::fs::hard_link(&sibling, native.join("linked")).unwrap();
        assert!(reset_roots(&[native.clone()]).is_err());
        assert_eq!(std::fs::read(&sibling).unwrap(), b"preserved");
        std::fs::remove_file(native.join("linked")).unwrap();
        std::fs::write(native.join("owned"), b"local").unwrap();
        reset_roots(&[native.clone()]).unwrap();
        assert!(!native.exists());
        assert_eq!(std::fs::read(&sibling).unwrap(), b"preserved");
        root.close().unwrap();
    }
}
