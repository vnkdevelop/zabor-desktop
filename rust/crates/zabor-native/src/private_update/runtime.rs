use super::{Error, InstalledState, Installer, TrustedManifestKey, UpgradePlan, VerifiedPrivateRelease};
use crate::profile::Profile;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
#[path = "handoff.rs"]
pub mod handoff;

#[derive(Clone)]
pub struct Feed {
    base: url::Url,
}

impl Feed {
    pub fn from_provisioned_https(value: &str) -> Result<Self, Error> {
        let base = url::Url::parse(value).map_err(|_| Error::Policy)?;
        if value.len() > 2048 || value.trim() != value || value.chars().any(char::is_control)
            || base.scheme() != "https" || base.host_str().is_none() || !base.username().is_empty()
            || base.password().is_some() || base.query().is_some() || base.fragment().is_some()
            || !base.path().ends_with('/') || base.host_str().is_some_and(|host| {
                let host = host.trim_end_matches('.').trim_start_matches('[').trim_end_matches(']');
                host == "localhost" || host.ends_with(".localhost")
                    || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified()
                        || matches!(ip, std::net::IpAddr::V6(ip) if ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())))
            }) {
            return Err(Error::Policy);
        }
        Ok(Self { base })
    }

    fn resource(&self, name: &str) -> Result<url::Url, Error> {
        if name.is_empty() || name == "." || name == ".." || name.len() > 128 || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-._".contains(&byte)) {
            return Err(Error::Policy);
        }
        self.base.join(name).map_err(|_| Error::Policy)
    }
}

fn client() -> Result<reqwest::Client, Error> {
    reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).no_proxy()
        .connect_timeout(Duration::from_secs(10)).timeout(Duration::from_secs(120))
        .build().map_err(|_| Error::Transport)
}

async fn bytes(client: &reqwest::Client, url: url::Url, limit: usize, cancellation: &CancellationToken) -> Result<Vec<u8>, Error> {
    let mut response = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(Error::Cancelled),
        response = client.get(url).header(reqwest::header::ACCEPT_ENCODING, "identity").send() => response.map_err(|_| Error::Transport)?,
    };
    if response.status() != reqwest::StatusCode::OK
        || response.headers().contains_key(reqwest::header::CONTENT_ENCODING)
        || response.content_length().is_some_and(|size| size > limit as u64) {
        return Err(Error::Transport);
    }
    let mut result = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(Error::Cancelled),
            chunk = response.chunk() => chunk.map_err(|_| Error::Transport)?,
        };
        let Some(chunk) = chunk else { break; };
        if chunk.len() > limit.saturating_sub(result.len()) { return Err(Error::Length); }
        result.extend_from_slice(&chunk);
    }
    Ok(result)
}

pub async fn check(feed: &Feed, trust: &TrustedManifestKey, profile: &Profile, now: u64,
    cancellation: &CancellationToken) -> Result<VerifiedPrivateRelease, Error> {
    let started = std::time::Instant::now();
    let client = client()?;
    let raw = bytes(&client, feed.resource("manifest.json")?, super::MAX_MANIFEST_BYTES, cancellation).await?;
    let signature = bytes(&client, feed.resource("manifest.sig")?, 64, cancellation).await?;
    if cancellation.is_cancelled() { return Err(Error::Cancelled); }
    let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
    let release = VerifiedPrivateRelease::verify(&raw, &signature, trust, timestamp, 0)?;
    let floor = profile.private_update_floor(&release).map_err(|_| Error::Storage)?;
    if release.manifest().sequence <= floor { return Err(Error::Replay); }
    Ok(release)
}

fn pin_namespace(directory: &Path) -> Result<Vec<File>, Error> {
    if !directory.is_absolute() { return Err(Error::Storage); }
    let mut current = PathBuf::new();
    let mut retained = Vec::new();
    for component in directory.components() {
        if matches!(component, Component::CurDir | Component::ParentDir) { return Err(Error::Storage); }
        #[cfg(windows)]
        if let Component::Prefix(prefix) = component {
            if !matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)) { return Err(Error::Storage); }
        }
        current.push(component);
        if matches!(component, Component::Prefix(_)) { continue; }
        let metadata = std::fs::symlink_metadata(&current).map_err(|_| Error::Storage)?;
        if metadata.file_type().is_symlink() { return Err(Error::Storage); }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(3).custom_flags(0x02200000);
        }
        let file = options.open(&current).map_err(|_| Error::Storage)?;
        let metadata = file.metadata().map_err(|_| Error::Storage)?;
        if !metadata.is_dir() { return Err(Error::Storage); }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 { return Err(Error::Storage); }
        }
        retained.push(file);
    }
    Ok(retained)
}

struct RetainedInstaller {
    image: File,
    path: tempfile::TempPath,
    _namespace: Vec<File>,
}

impl RetainedInstaller {
    fn retain(file: tempfile::NamedTempFile, installer: &Installer) -> Result<Self, Error> {
        let namespace = pin_namespace(file.path().parent().ok_or(Error::Storage)?)?;
        let path = file.into_temp_path();
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1).custom_flags(0x00200000);
        }
        let image = options.open(&path).map_err(|_| Error::Storage)?;
        let mut retained = Self { image, path, _namespace: namespace };
        retained.revalidate(installer)?;
        Ok(retained)
    }

    fn revalidate(&mut self, installer: &Installer) -> Result<(), Error> {
        use std::io::{Seek, SeekFrom};
        let metadata = self.image.metadata().map_err(|_| Error::Storage)?;
        if !metadata.is_file() { return Err(Error::Storage); }
        #[cfg(windows)]
        if !zabor_desktop_platform::install_lease::single_link_file(&self.image) { return Err(Error::Storage); }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if metadata.nlink() != 1 { return Err(Error::Storage); }
        }
        if installer.size == 0 || installer.size > super::MAX_INSTALLER_BYTES || metadata.len() != installer.size { return Err(Error::Length); }
        self.image.seek(SeekFrom::Start(0)).map_err(|_| Error::Storage)?;
        let mut hash = Sha256::new();
        let mut size = 0_u64;
        let mut buffer = [0; 65536];
        loop {
            let count = self.image.read(&mut buffer).map_err(|_| Error::Storage)?;
            if count == 0 { break; }
            size = size.checked_add(count as u64).ok_or(Error::Length)?;
            if size > installer.size { return Err(Error::Length); }
            hash.update(&buffer[..count]);
        }
        if size != installer.size || format!("{:x}", hash.finalize()) != installer.sha256 { return Err(Error::Payload); }
        Ok(())
    }
}

pub struct StagedInstaller {
    file: RetainedInstaller,
    plan: UpgradePlan,
    evidence: super::evidence::VerifiedEvidence,
}

impl StagedInstaller {
    pub fn plan(&self) -> &UpgradePlan { &self.plan }
    pub fn evidence(&self) -> &super::evidence::VerifiedEvidence { &self.evidence }

    pub fn revalidate(&mut self) -> Result<(), Error> {
        self.file.revalidate(&self.plan.target().manifest().installer)
    }

    pub fn stage_path(&self) -> &Path { &self.file.path }
}

#[cfg(windows)]
pub struct InstallerHandoff {
    installer: Arc<Mutex<StagedInstaller>>,
    original: zabor_desktop_platform::install_lease::ProcessExit,
}

#[cfg(windows)]
impl InstallerHandoff {
    pub fn retain(installer: Arc<Mutex<StagedInstaller>>, original: zabor_desktop_platform::install_lease::ProcessExit,
        now: u64) -> Result<Self, Error> {
        let started = std::time::Instant::now();
        let installed_image = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(Error::InstalledState)?)
            .join("Programs/ZABOR Hybrid Private").join(super::EXECUTABLE);
        if !installed_image.is_absolute() || original.identity().image != installed_image
            || installed_image.components().any(|component| matches!(component, Component::CurDir | Component::ParentDir)
                || matches!(component, Component::Prefix(prefix) if !matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))) {
            return Err(Error::InstalledState);
        }
        {
            let mut retained = installer.lock().map_err(|_| Error::Storage)?;
            retained.revalidate()?;
            let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
            if !super::fresh(retained.plan().target().manifest(), timestamp) { return Err(Error::Freshness); }
        }
        Ok(Self { installer, original })
    }

    pub fn original_identity(&self) -> &zabor_desktop_platform::install_lease::ProcessIdentity { self.original.identity() }

    pub fn after_original_exit(&self, timeout: Duration, now: u64) -> Result<(), Error> {
        let started = std::time::Instant::now();
        self.original.wait_success(timeout).map_err(|error| match error {
            "private-update-original-process-still-running" => Error::Busy,
            "private-update-original-process-drain-failed" => Error::InstalledState,
            _ => Error::Storage,
        })?;
        let mut installer = self.installer.lock().map_err(|_| Error::Storage)?;
        installer.revalidate()?;
        let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
        if !super::fresh(installer.plan().target().manifest(), timestamp) { return Err(Error::Freshness); }
        Ok(())
    }
}

struct Operation {
    cancellation: CancellationToken,
    result: watch::Receiver<Option<Result<Arc<Mutex<StagedInstaller>>, Error>>>,
}

fn retryable(operation: &Operation) -> bool {
    matches!(operation.result.borrow().as_ref(), Some(Err(Error::Transport | Error::Length | Error::Payload | Error::Freshness | Error::Cancelled)))
}

pub struct Downloads {
    directory: PathBuf,
    namespace: Arc<Vec<File>>,
    active: Mutex<Option<Arc<Operation>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl Downloads {
    pub fn new(directory: &Path) -> Result<Self, Error> {
        let namespace = Arc::new(pin_namespace(directory)?);
        Ok(Self { directory: directory.into(), namespace, active: Mutex::new(None), closed: std::sync::atomic::AtomicBool::new(false) })
    }

    pub async fn download(&self, feed: Feed, release: VerifiedPrivateRelease, profile: Arc<Profile>,
        installed_version: String, data_schema: u32, now: u64) -> Result<Arc<Mutex<StagedInstaller>>, Error> {
        self.download_owned(feed, release, profile, (&installed_version, data_schema, now), CancellationToken::new()).await
    }

    pub async fn download_owned(&self, feed: Feed, release: VerifiedPrivateRelease, profile: Arc<Profile>,
        installed: (&str, u32, u64), cancellation: CancellationToken) -> Result<Arc<Mutex<StagedInstaller>>, Error> {
        use std::sync::atomic::Ordering;
        let (installed_version, data_schema, now) = installed;
        let installed_version = installed_version.to_owned();
        let (operation, completed) = {
            let mut active = self.active.lock().map_err(|_| Error::Storage)?;
            if self.closed.load(Ordering::Acquire) { return Err(Error::Cancelled); }
            if active.as_ref().is_some_and(|previous| !retryable(previous)) { return Err(Error::Busy); }
            let (completed, result) = watch::channel(None);
            let operation = Arc::new(Operation { cancellation, result });
            *active = Some(operation.clone());
            (operation, completed)
        };
        let directory = self.directory.clone();
        let namespace = self.namespace.clone();
        let cancellation = operation.cancellation.clone();
        tokio::spawn(async move {
            let _namespace = namespace;
            let result = stage(feed, release, profile, (&installed_version, data_schema), now, directory, cancellation).await
                .map(|staged| Arc::new(Mutex::new(staged)));
            completed.send_replace(Some(result));
        });
        wait(&operation).await
    }

    pub async fn cancel_and_join(&self) -> Result<(), Error> {
        let active = self.active.lock().map_err(|_| Error::Storage)?.clone();
        let Some(active) = active else { return Ok(()); };
        active.cancellation.cancel();
        let result = wait(&active).await;
        let mut current = self.active.lock().map_err(|_| Error::Storage)?;
        if matches!(&result, Ok(_) | Err(Error::Cancelled))
            && current.as_ref().is_some_and(|current| Arc::ptr_eq(current, &active)) { *current = None; }
        match result { Ok(_) | Err(Error::Cancelled) => Ok(()), Err(error) => Err(error) }
    }

    pub async fn close(&self) -> Result<(), Error> {
        self.closed.store(true, std::sync::atomic::Ordering::Release);
        self.cancel_and_join().await
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        if let Ok(active) = self.active.lock() {
            if let Some(active) = active.as_ref() { active.cancellation.cancel(); }
        }
    }
}

async fn wait(operation: &Operation) -> Result<Arc<Mutex<StagedInstaller>>, Error> {
    let mut result = operation.result.clone();
    loop {
        if let Some(result) = result.borrow_and_update().clone() { return result; }
        result.changed().await.map_err(|_| Error::Storage)?;
    }
}

async fn stage(feed: Feed, release: VerifiedPrivateRelease, profile: Arc<Profile>, installed: (&str, u32),
    now: u64, directory: PathBuf, cancellation: CancellationToken) -> Result<StagedInstaller, Error> {
    let started = std::time::Instant::now();
    let (installed_version, data_schema) = installed;
    let highest = profile.private_update_floor(&release).map_err(|_| Error::Storage)?;
    let installed = InstalledState::new(installed_version, data_schema, highest)?;
    let plan = release.prepare(installed, now)?;
    let installer = &plan.target().manifest().installer;
    let client = client()?;
    let raw = bytes(&client, feed.resource("release-manifest.json")?, 8 * 1024 * 1024, &cancellation).await?;
    let acceptance = bytes(&client, feed.resource("installation-acceptance.json")?, super::MAX_MANIFEST_BYTES, &cancellation).await?;
    let evidence = super::evidence::VerifiedEvidence::verify(plan.target(), &raw, &acceptance)?;
    if cancellation.is_cancelled() { return Err(Error::Cancelled); }
    let timestamp = now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?;
    profile.reserve_private_update(plan.target(), installed_version, data_schema, timestamp).map_err(|_| Error::Storage)?;
    let mut response = tokio::select! {
        biased;
        _ = cancellation.cancelled() => return Err(Error::Cancelled),
        result = client.get(feed.resource(&installer.name)?).header(reqwest::header::ACCEPT_ENCODING, "identity").send() => result.map_err(|_| Error::Transport)?,
    };
    if response.status() != reqwest::StatusCode::OK || response.content_length() != Some(installer.size)
        || response.headers().contains_key(reqwest::header::CONTENT_ENCODING) { return Err(Error::Transport); }
    let mut file = tempfile::Builder::new().prefix(".private-installer-").suffix(".exe").tempfile_in(directory).map_err(|_| Error::Storage)?;
    let mut size = 0_u64;
    let mut hash = Sha256::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(Error::Cancelled),
            result = response.chunk() => result.map_err(|_| Error::Transport)?,
        };
        let Some(chunk) = chunk else { break; };
        size = size.checked_add(chunk.len() as u64).ok_or(Error::Length)?;
        if size > installer.size { return Err(Error::Length); }
        hash.update(&chunk);
        file.write_all(&chunk).map_err(|_| Error::Storage)?;
    }
    if cancellation.is_cancelled() { return Err(Error::Cancelled); }
    if !super::fresh(plan.target().manifest(), now.checked_add(started.elapsed().as_secs()).ok_or(Error::Freshness)?) { return Err(Error::Freshness); }
    if size != installer.size || format!("{:x}", hash.finalize()) != installer.sha256 { return Err(Error::Payload); }
    file.as_file().sync_all().map_err(|_| Error::Storage)?;
    let file = RetainedInstaller::retain(file, installer)?;
    let mut staged = StagedInstaller { file, plan, evidence };
    staged.revalidate()?;
    Ok(staged)
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
