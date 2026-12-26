use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;
use zabor_native::hybrid_update::{self, Info, Manifest, Release, Result, Staged};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    status: &'static str,
    update_info: Option<Info>,
    progress: Option<serde_json::Value>,
    error: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Handoff {
    pub current_version: String,
    pub manifest: Manifest,
    pub source_path: PathBuf,
}

pub struct Runtime {
    version: String,
    directory: PathBuf,
    lane: Arc<Semaphore>,
    cancellation: CancellationToken,
    active: Mutex<Option<CancellationToken>>,
    state: watch::Sender<Snapshot>,
    release: Mutex<Option<Release>>,
    staged: Mutex<Option<Staged>>,
    transferred: Mutex<Option<PathBuf>>,
}

impl Runtime {
    pub fn installed(version: String) -> Result<Arc<Self>> {
        hybrid_update::version(&version)?;
        let directory = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("hybrid-update-storage-rejected")?)
            .join("zabor-desktop-hybrid/updater");
        let parent = directory.parent().ok_or("hybrid-update-storage-rejected")?;
        let _pins = hybrid_update::pin_directory(parent)?;
        if !directory.exists() { std::fs::create_dir(&directory).map_err(|_| "hybrid-update-storage-rejected")?; }
        let _pins = hybrid_update::pin_directory(&directory)?;
        let (state, _) = watch::channel(Snapshot { status: "idle", update_info: None, progress: None, error: None });
        Ok(Arc::new(Self { version, directory, lane: Arc::new(Semaphore::new(1)), cancellation: CancellationToken::new(),
            active: Mutex::new(None), state, release: Mutex::new(None), staged: Mutex::new(None), transferred: Mutex::new(None) }))
    }

    pub fn snapshot(&self) -> Snapshot { self.state.borrow().clone() }
    pub fn subscribe(&self) -> watch::Receiver<Snapshot> { self.state.subscribe() }
    pub fn stop_token(&self) -> CancellationToken { self.cancellation.clone() }

    fn failure(&self, error: &str) {
        zabor_native::flight_recorder::global().record(
            zabor_native::flight_recorder::DiagnosticEventKind::Updater,
            "updater_error",
            error,
        );
        let mut snapshot = self.snapshot(); snapshot.status = "error"; snapshot.error = Some(error.into());
        self.state.send_replace(snapshot);
    }

    async fn begin(self: &Arc<Self>) -> Result<(tokio::sync::OwnedSemaphorePermit, CancellationToken)> {
        let lane = self.lane.clone().try_acquire_owned().map_err(|_| "hybrid-update-busy")?;
        if self.cancellation.is_cancelled() { return Err("hybrid-update-cancelled"); }
        if self.snapshot().status == "installing" { return Err("hybrid-update-busy"); }
        let cancel = self.cancellation.child_token();
        *self.active.lock().map_err(|_| "hybrid-update-state-unavailable")? = Some(cancel.clone());
        Ok((lane, cancel))
    }

    pub async fn check(self: &Arc<Self>) -> Result<serde_json::Value> {
        let (lane, cancel) = self.begin().await?;
        let runtime = self.clone();
        let job = tokio::spawn(async move {
            let _lane = lane;
            let result = hybrid_update::check(&runtime.version, &cancel).await;
            match result {
                Ok(release) => {
                    let info = release.as_ref().map(|release| release.info.clone());
                    *runtime.release.lock().map_err(|_| "hybrid-update-state-unavailable")? = release;
                    runtime.staged.lock().map_err(|_| "hybrid-update-state-unavailable")?.take();
                    runtime.state.send_replace(Snapshot { status: if info.is_some() { "available" } else { "idle" },
                        update_info: info.clone(), progress: None, error: None });
                    Ok(serde_json::json!({"updateAvailable": info.is_some(), "currentVersion":runtime.version,"updateInfo":info}))
                }
                Err(error) => { runtime.failure(error); Err(error) }
            }
        });
        job.await.map_err(|_| "hybrid-update-worker-failed")?
    }

    pub async fn download(self: &Arc<Self>, version: &str) -> Result<serde_json::Value> {
        let (lane, cancel) = self.begin().await?;
        let release = self.release.lock().map_err(|_| "hybrid-update-state-unavailable")?.clone()
            .filter(|release| release.info.version == version).ok_or("hybrid-update-release-required")?;
        let runtime = self.clone();
        let job = tokio::spawn(async move {
            let _lane = lane;
            let mut snapshot = runtime.snapshot(); snapshot.status = "downloading"; snapshot.error = None;
            snapshot.progress = Some(serde_json::json!({"percent":0,"transferred":0,"total":release.info.file_size}));
            runtime.state.send_replace(snapshot);
            let progress_runtime = runtime.clone();
            let result = hybrid_update::download(release, &runtime.directory, &cancel, move |transferred, total| {
                let mut snapshot = progress_runtime.snapshot();
                snapshot.progress = Some(serde_json::json!({"percent":transferred as f64 / total as f64 * 100.0,"transferred":transferred,"total":total}));
                progress_runtime.state.send_replace(snapshot);
            }).await;
            match result {
                Ok(staged) => {
                    *runtime.staged.lock().map_err(|_| "hybrid-update-state-unavailable")? = Some(staged);
                    let mut snapshot = runtime.snapshot(); snapshot.status = "downloaded"; runtime.state.send_replace(snapshot);
                    Ok(serde_json::json!({"success":true}))
                }
                Err(error) => { runtime.failure(error); Err(error) }
            }
        });
        job.await.map_err(|_| "hybrid-update-worker-failed")?
    }

    pub async fn cancel(self: &Arc<Self>) -> Result<()> {
        let runtime = self.clone();
        tokio::spawn(async move { runtime.cancel_owned().await }).await.map_err(|_| "hybrid-update-worker-failed")?
    }

    async fn cancel_owned(&self) -> Result<()> {
        if self.snapshot().status == "installing" { return Err("hybrid-update-busy"); }
        if let Some(active) = self.active.lock().map_err(|_| "hybrid-update-state-unavailable")?.as_ref() { active.cancel(); }
        let _lane = self.lane.acquire().await.map_err(|_| "hybrid-update-state-unavailable")?;
        if self.snapshot().status == "installing" { return Err("hybrid-update-busy"); }
        self.staged.lock().map_err(|_| "hybrid-update-state-unavailable")?.take();
        let mut snapshot = self.snapshot(); snapshot.status = if snapshot.update_info.is_some() { "available" } else { "idle" };
        snapshot.progress = None; snapshot.error = None; self.state.send_replace(snapshot);
        Ok(())
    }

    pub fn prepare_install(&self) -> Result<serde_json::Value> {
        let result = self.prepare_install_owned();
        if let Err(error) = result.as_ref() {
            if *error != "hybrid-update-busy" { self.failure(error); }
        }
        result
    }

    fn prepare_install_owned(&self) -> Result<serde_json::Value> {
        let _lane = self.lane.try_acquire().map_err(|_| "hybrid-update-busy")?;
        if self.cancellation.is_cancelled() || self.snapshot().status != "downloaded" { return Err("hybrid-update-release-required"); }
        let mut staged = self.staged.lock().map_err(|_| "hybrid-update-state-unavailable")?;
        let staged = staged.as_mut().ok_or("hybrid-update-release-required")?;
        staged.revalidate()?;
        let original = zabor_desktop_platform::install_lease::ProcessExit::current().map_err(|_| "hybrid-update-process-rejected")?;
        let installed = zabor_desktop_platform::install_handoff::hybrid_install_root().map_err(|_| "hybrid-update-storage-rejected")?;
        if original.identity().image != installed.join("zabor-hybrid.exe") { return Err("hybrid-update-installed-owner-required"); }
        let helper_path = self.directory.join("zabor-hybrid-updater.exe");
        let _namespace = hybrid_update::pin_directory(&installed)?;
        let mut options = OpenOptions::new();
        { use std::os::windows::fs::OpenOptionsExt; options.read(true).share_mode(1).custom_flags(0x00200000); }
        let mut helper = options.open(installed.join("zabor-hybrid-updater.exe")).map_err(|_| "hybrid-update-helper-missing")?;
        if !zabor_desktop_platform::install_lease::single_link_file(&helper) { return Err("hybrid-update-storage-rejected"); }
        let mut detached = zabor_desktop_platform::install_snapshot::create_namespace_owned_file(&helper_path).map_err(|_| "hybrid-update-helper-busy")?;
        let copied = std::io::copy(&mut helper, &mut detached).and_then(|_| detached.sync_all());
        if copied.is_err() { drop(detached); let _ = std::fs::remove_file(&helper_path); return Err("hybrid-update-storage-rejected"); }
        drop(detached);
        let detached = options.open(&helper_path).map_err(|_| "hybrid-update-storage-rejected")?;
        let path = staged.path()?.to_path_buf();
        let handoff = Handoff { current_version: self.version.clone(), manifest: staged.manifest.clone(), source_path: path.clone() };
        let transfer = (|| {
            let mut metadata = tempfile::Builder::new().prefix("hybrid-handoff-").tempfile_in(&self.directory).map_err(|_| "hybrid-update-storage-rejected")?;
            serde_json::to_writer(&mut metadata, &handoff).map_err(|_| "hybrid-update-state-unavailable")?;
            metadata.flush().map_err(|_| "hybrid-update-storage-rejected")?;
            let mut transfer = zabor_desktop_platform::install_handoff::Transfer::spawn_hybrid(&helper_path, &original, &[staged.file(), metadata.as_file()])?;
                transfer.await_receipt(Duration::from_secs(30))?;
                staged.transfer_path()?;
                *self.transferred.lock().map_err(|_| "hybrid-update-state-unavailable")? = Some(path.clone());
                transfer.commit()
        })();
        drop(detached);
        if transfer.is_err() {
            let _ = std::fs::remove_file(&helper_path);
            return Err("hybrid-update-handoff-failed");
        }
        self.transferred.lock().map_err(|_| "hybrid-update-state-unavailable")?.take();
        let mut snapshot = self.snapshot(); snapshot.status = "installing"; self.state.send_replace(snapshot);
        Ok(serde_json::json!({"success":true}))
    }

    pub async fn close(&self) -> Result<()> {
        self.cancellation.cancel();
        let _lane = self.lane.acquire().await.map_err(|_| "hybrid-update-state-unavailable")?;
        self.staged.lock().map_err(|_| "hybrid-update-state-unavailable")?.take();
        if let Some(path) = self.transferred.lock().map_err(|_| "hybrid-update-state-unavailable")?.take() {
            std::fs::remove_file(path).map_err(|_| "hybrid-update-storage-rejected")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_and_shutdown_join_original_work_without_erasing_profiles() {
        let root = tempfile::Builder::new().prefix("hybrid-standard-updater-test-").tempdir().unwrap();
        let (state, _) = watch::channel(Snapshot { status: "idle", update_info: None, progress: None, error: None });
        let runtime = Arc::new(Runtime { version: "3.7.2-beta.hybrid.2".into(), directory: root.path().into(),
            lane: Arc::new(Semaphore::new(1)), cancellation: CancellationToken::new(), active: Mutex::new(None), state,
            release: Mutex::new(None), staged: Mutex::new(None), transferred: Mutex::new(None) });
        let preserved = root.path().join("settings.json");
        std::fs::write(&preserved, b"preserved").unwrap();
        let (lane, cancellation) = runtime.begin().await.unwrap();
        let observed = runtime.clone();
        let cancel = tokio::spawn(async move { observed.cancel().await });
        cancellation.cancelled().await;
        assert!(!cancel.is_finished());
        assert_eq!(runtime.prepare_install().unwrap_err(), "hybrid-update-busy");
        drop(lane);
        cancel.await.unwrap().unwrap();
        assert_eq!(runtime.prepare_install().unwrap_err(), "hybrid-update-release-required");
        runtime.close().await.unwrap();
        runtime.close().await.unwrap();
        assert_eq!(runtime.check().await.unwrap_err(), "hybrid-update-cancelled");
        assert_eq!(std::fs::read(preserved).unwrap(), b"preserved");
        drop(runtime);
        root.close().unwrap();
    }
}
