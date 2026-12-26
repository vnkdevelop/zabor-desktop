use std::sync::{Arc, Mutex};
use std::time::Duration;
use serde::Serialize;
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;
use zabor_desktop_platform::install_lease::ProcessExit;
use zabor_native::private_update::{Error, VerifiedPrivateRelease, runtime::{Downloads, Feed, InstallerHandoff, StagedInstaller}};
use zabor_native::profile::Profile;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    version: String,
    current_version: String,
    release_name: String,
    release_notes: String,
    published_at: String,
    download_url: String,
    release_url: String,
    file_size: u64,
    sha256: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    status: &'static str,
    update_info: Option<Info>,
    progress: Option<serde_json::Value>,
    error: Option<String>,
}

pub struct Runtime {
    profile: Arc<Profile>,
    version: String,
    admission: Option<Arc<crate::private_admission::Admission>>,
    downloads: Arc<Downloads>,
    release: Mutex<Option<VerifiedPrivateRelease>>,
    staged: Mutex<Option<Arc<Mutex<StagedInstaller>>>>,
    state: watch::Sender<Snapshot>,
    lane: Arc<Semaphore>,
    cancellation: CancellationToken,
    active: Mutex<Option<CancellationToken>>,
}

fn now() -> Result<u64, Error> {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).map_err(|_| Error::Freshness)
}

fn feed() -> Result<Feed, Error> {
    crate::private_admission::provisioned_feed().map_err(|_| Error::TrustPin)
}

impl Runtime {
    #[cfg(test)]
    pub fn new(profile: Arc<Profile>, version: String) -> Result<Arc<Self>, Error> {
        Self::build(profile, version, None)
    }

    pub fn installed(profile: Arc<Profile>, version: String, admission: Arc<crate::private_admission::Admission>) -> Result<Arc<Self>, Error> {
        Self::build(profile, version, Some(admission))
    }

    fn build(profile: Arc<Profile>, version: String, admission: Option<Arc<crate::private_admission::Admission>>) -> Result<Arc<Self>, Error> {
        zabor_native::private_update::InstalledState::new(&version, 1, 0)?;
        let downloads = Arc::new(Downloads::new(profile.root())?);
        let (state, _) = watch::channel(Snapshot { status: "idle", update_info: None, progress: None, error: None });
        Ok(Arc::new(Self { profile, version, admission, downloads, release: Mutex::new(None), staged: Mutex::new(None),
            state, lane: Arc::new(Semaphore::new(1)), cancellation: CancellationToken::new(), active: Mutex::new(None) }))
    }

    pub fn snapshot(&self) -> Snapshot { self.state.borrow().clone() }
    pub fn subscribe(&self) -> watch::Receiver<Snapshot> { self.state.subscribe() }
    pub fn stop_token(&self) -> CancellationToken { self.cancellation.clone() }

    pub async fn check(self: &Arc<Self>) -> Result<serde_json::Value, Error> {
        let permit = self.lane.clone().try_acquire_owned().map_err(|_| Error::Busy)?;
        let cancellation = self.cancellation.child_token();
        *self.active.lock().map_err(|_| Error::Storage)? = Some(cancellation.clone());
        let runtime = self.clone();
        let (completed, mut completion) = watch::channel(None);
        tokio::spawn(async move {
            let _permit = permit;
            let result = runtime.check_owned(&cancellation).await;
            if let Err(error) = &result { let mut state = runtime.snapshot(); state.status = "error"; state.error = Some(error.to_string()); runtime.state.send_replace(state); }
            completed.send_replace(Some(result));
        });
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| Error::Storage)?;
        }
    }

    async fn check_owned(&self, cancellation: &CancellationToken) -> Result<serde_json::Value, Error> {
        if cancellation.is_cancelled() { return Err(Error::Cancelled); }
        if self.staged.lock().map_err(|_| Error::Storage)?.is_some() { return Err(Error::Busy); }
        self.release.lock().map_err(|_| Error::Storage)?.take();
        let trust = crate::private_admission::provisioned_trust().map_err(|_| Error::TrustPin)?;
        let release = zabor_native::private_update::runtime::check(&feed()?, &trust, &self.profile, now()?, cancellation).await?;
        let installed = zabor_native::private_update::InstalledState::new(&self.version, 1,
            self.profile.private_update_floor(&release).map_err(|_| Error::Storage)?)?;
        let plan = release.prepare(installed, now()?)?;
        let signed = plan.target().manifest();
        let info = Info { version: signed.version.clone(), current_version: self.version.clone(), release_name: "Unsigned private update".into(),
            release_notes: String::new(), published_at: String::new(), download_url: "private-native:verified-installer".into(),
            release_url: String::new(), file_size: signed.installer.size, sha256: signed.installer.sha256.clone() };
        *self.release.lock().map_err(|_| Error::Storage)? = Some(plan.into_release());
        self.state.send_replace(Snapshot { status: "available", update_info: Some(info.clone()), progress: None, error: None });
        Ok(serde_json::json!({"updateAvailable":true,"currentVersion":self.version,"updateInfo":info}))
    }

    pub async fn download(self: &Arc<Self>, version: &str) -> Result<serde_json::Value, Error> {
        let permit = self.lane.clone().try_acquire_owned().map_err(|_| Error::Busy)?;
        let cancellation = self.cancellation.child_token();
        *self.active.lock().map_err(|_| Error::Storage)? = Some(cancellation.clone());
        let runtime = self.clone();
        let version = version.to_owned();
        let (completed, mut completion) = watch::channel(None);
        tokio::spawn(async move {
            let _permit = permit;
            let result = runtime.download_owned(&version, cancellation).await;
            if let Err(error) = &result { let mut state = runtime.snapshot(); state.status = "error"; state.error = Some(error.to_string()); runtime.state.send_replace(state); }
            completed.send_replace(Some(result));
        });
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| Error::Storage)?;
        }
    }

    async fn download_owned(&self, version: &str, cancellation: CancellationToken) -> Result<serde_json::Value, Error> {
        if cancellation.is_cancelled() { return Err(Error::Cancelled); }
        let provisioned_feed = feed()?;
        let timestamp = now()?;
        let release = self.release.lock().map_err(|_| Error::Storage)?.take().ok_or(Error::Policy)?;
        if release.manifest().version != version { *self.release.lock().map_err(|_| Error::Storage)? = Some(release); return Err(Error::Policy); }
        let mut state = self.snapshot(); state.status = "downloading"; state.error = None; self.state.send_replace(state);
        let result = self.downloads.download_owned(provisioned_feed, release, self.profile.clone(), (&self.version, 1, timestamp), cancellation).await;
        match result {
            Ok(staged) => {
                *self.staged.lock().map_err(|_| Error::Storage)? = Some(staged);
                let mut state = self.snapshot(); state.status = "downloaded"; self.state.send_replace(state);
                Ok(serde_json::json!({"success":true}))
            }
            Err(error) => { let mut state = self.snapshot(); state.status = "error"; state.error = Some(error.to_string()); self.state.send_replace(state); Err(error) }
        }
    }

    pub async fn cancel(self: &Arc<Self>) -> Result<(), Error> {
        let runtime = self.clone();
        let (completed, mut completion) = watch::channel(None);
        tokio::spawn(async move { completed.send_replace(Some(runtime.cancel_owned().await)); });
        loop {
            if let Some(result) = *completion.borrow_and_update() { return result; }
            completion.changed().await.map_err(|_| Error::Storage)?;
        }
    }

    async fn cancel_owned(&self) -> Result<(), Error> {
        if let Some(active) = self.active.lock().map_err(|_| Error::Storage)?.as_ref() { active.cancel(); }
        self.downloads.cancel_and_join().await?;
        let _lane = self.lane.acquire().await.map_err(|_| Error::Storage)?;
        self.downloads.cancel_and_join().await?;
        self.staged.lock().map_err(|_| Error::Storage)?.take();
        let mut state = self.snapshot(); state.status = "idle"; state.progress = None; state.error = None; self.state.send_replace(state);
        Ok(())
    }

    pub fn prepare_install(&self) -> Result<serde_json::Value, Error> {
        let _lane = self.lane.try_acquire().map_err(|_| Error::Busy)?;
        let admission = self.admission.as_ref().ok_or(Error::Policy)?;
        let staged = self.staged.lock().map_err(|_| Error::Storage)?.clone().ok_or(Error::Policy)?;
        {
            let mut retained = staged.lock().map_err(|_| Error::Storage)?;
            retained.revalidate()?;
            if now()? >= retained.plan().target().manifest().expires_at { return Err(Error::Freshness); }
        }
        let helper = admission.detached_helper().map_err(|_| Error::Storage)?;
        let original = ProcessExit::current().map_err(|_| Error::Storage)?;
        let handoff = InstallerHandoff::retain(staged, original, now()?)?;
        let mut sender = handoff.transfer(helper, &self.version, now()?)?;
        sender.await_receipt(Duration::from_secs(30))?;
        sender.commit(now()?)?;
        Ok(serde_json::json!({"success":true}))
    }

    pub async fn close(&self) -> Result<(), Error> {
        self.cancellation.cancel();
        let download = self.downloads.close().await;
        let _lane = self.lane.acquire().await.map_err(|_| Error::Storage)?;
        let cancelled = self.downloads.close().await;
        self.staged.lock().map_err(|_| Error::Storage)?.take();
        download.and(cancelled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancel_joins_original_lane_and_closes_without_profile_reset_or_installer_execution() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-updater-runtime-").tempdir().unwrap();
        let profile = Arc::new(Profile::open(root.path()).unwrap());
        profile.write_settings(&serde_json::json!({"preserved":"original"})).unwrap();
        assert!(matches!(Runtime::new(profile.clone(), "3.8.0-rust".into()), Err(Error::InstalledState)));
        let runtime = Runtime::new(profile.clone(), "3.7.2-private.1".into()).unwrap();
        let permit = runtime.lane.clone().acquire_owned().await.unwrap();
        let active = runtime.cancellation.child_token();
        *runtime.active.lock().unwrap() = Some(active.clone());
        let observed = runtime.clone();
        let cancel = tokio::spawn(async move { observed.cancel().await });
        active.cancelled().await;
        assert!(!cancel.is_finished());
        assert!(matches!(runtime.prepare_install(), Err(Error::Busy)));
        drop(permit);
        cancel.await.unwrap().unwrap();
        assert!(matches!(runtime.prepare_install(), Err(Error::Policy)));
        assert_eq!(runtime.snapshot().status, "idle");
        runtime.close().await.unwrap();
        runtime.close().await.unwrap();
        assert!(matches!(runtime.check().await, Err(Error::Cancelled)));
        assert_eq!(profile.read_settings().unwrap()["preserved"], "original");
        assert_eq!(profile.private_update_state().unwrap(), None);
        drop(runtime);
        drop(profile);
        root.close().unwrap();
    }
}
