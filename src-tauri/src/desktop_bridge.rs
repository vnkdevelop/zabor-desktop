use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::{Component, Path};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;
use zabor_native::audio_preferences::AudioPreferences;
use zabor_native::profile::Profile;

#[cfg(not(feature = "hybrid-standard"))]
pub const AUTOSTART_VALUE_NAME: &str = "zabor-hybrid-private";
#[cfg(feature = "hybrid-standard")]
pub const AUTOSTART_VALUE_NAME: &str = "zabor-hybrid";
pub const BEFORE_QUIT_EVENT: &str = "hybrid-desktop-before-quit";
pub const VISIBILITY_EVENT: &str = "hybrid-desktop-visibility";
const MAX_REQUEST_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Request,
    Owner,
    Stale,
    Closed,
    Busy,
    Storage,
    Registry,
    Rollback,
    Window,
    Runtime,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Request => "desktop-request-invalid",
            Self::Owner => "desktop-original-owner-required",
            Self::Stale => "desktop-owner-retired",
            Self::Closed => "desktop-owner-closed",
            Self::Busy => "desktop-operation-busy",
            Self::Storage => "desktop-original-settings-unavailable",
            Self::Registry => "desktop-private-autostart-failed",
            Self::Rollback => "desktop-private-autostart-rollback-failed",
            Self::Window => "desktop-window-operation-failed",
            Self::Runtime => "desktop-original-task-incomplete",
        })
    }
}

impl std::error::Error for Error {}

pub type Work<T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'static>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreferenceChange {
    OpenAtLogin(bool),
    MinimizeToTray(bool),
    RelayOnly(bool),
}

pub trait SettingsOwner: Send + Sync {
    fn preferences(&self) -> &Arc<AudioPreferences>;
    fn profile(&self) -> &Arc<Profile>;
    fn current(&self) -> bool;
    fn persist_durable(&self, change: PreferenceChange) -> Work<()>;
    fn shutdown(&self) -> Work<()>;
}

pub(crate) trait Admission: Send + Sync {
    fn commit(&self, edit: &mut dyn FnMut() -> bool) -> Result<(), Error>;
}

#[cfg(test)]
struct ApplicationAdmission {
    application: Arc<zabor_native::application::Application>,
}

#[cfg(test)]
impl Admission for ApplicationAdmission {
    fn commit(&self, edit: &mut dyn FnMut() -> bool) -> Result<(), Error> {
        if self.application.stop_token().is_cancelled() { return Err(Error::Stale); }
        if edit() { Ok(()) } else { Err(Error::Storage) }
    }
}

#[cfg(test)]
pub fn persist_original_desktop(
    application: Arc<zabor_native::application::Application>,
    profile: Arc<Profile>,
    change: PreferenceChange,
) -> Work<()> {
    let admission = Arc::new(ApplicationAdmission { application: application.clone() });
    persist_admitted_desktop(application, profile, change, admission)
}

pub(crate) fn persist_admitted_desktop(
    application: Arc<zabor_native::application::Application>,
    profile: Arc<Profile>,
    change: PreferenceChange,
    admission: Arc<dyn Admission>,
) -> Work<()> {
    Box::pin(async move {
        if matches!(change, PreferenceChange::RelayOnly(_)) { return Err(Error::Owner); }
        admission.commit(&mut || true)?;
        let preferences = &application.audio_preferences;
        let original = preferences.local_save(&profile).ok_or(Error::Storage)?;
        preferences.wait_local(original).await.map_err(|_| Error::Storage)?;
        let mut receipt = None;
        admission.commit(&mut || {
            receipt = match change {
                PreferenceChange::OpenAtLogin(value) => preferences.save_desktop(&profile, "openAtLogin", value),
                PreferenceChange::MinimizeToTray(value) => preferences.save_desktop(&profile, "minimizeToTray", value),
                PreferenceChange::RelayOnly(_) => None,
            };
            receipt.is_some()
        })?;
        let receipt = receipt.ok_or(Error::Storage)?;
        preferences.wait_local(receipt).await.map_err(|_| Error::Storage)
    })
}

pub trait Backend: Send + Sync {
    fn autostart_command(&self, value_name: &'static str) -> Work<Option<String>>;
    fn replace_autostart(
        &self,
        value_name: &'static str,
        expected: Option<String>,
        replacement: Option<String>,
    ) -> Work<bool>;
    fn rollback_autostart(&self, value_name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        self.replace_autostart(value_name, expected, replacement)
    }
    fn tray_ready(&self) -> Work<bool>;
    fn hide(&self) -> Work<()>;
    fn restore(&self) -> Work<()>;
    fn before_quit(&self, generation: u32) -> Work<()>;
    fn before_quit_ready(&self, generation: u32, request: u32) -> Work<()>;
    fn renderer_ready(&self, _generation: u32) -> Work<()> { Box::pin(async { Err(Error::Owner) }) }
    fn before_quit_failed(&self, _generation: u32, _request: u32) -> Work<()> { Box::pin(async { Err(Error::Owner) }) }
    fn finish(&self) -> Work<()>;
    fn retire(&self) -> Work<()>;
    fn open_external(&self, _url: String) -> Work<bool> { Box::pin(async { Err(Error::Owner) }) }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Action {
    Snapshot {},
    SetAutoLaunch { enabled: bool },
    SetMinimizeToTray { enabled: bool },
    SetRelayOnly { enabled: bool },
    Close {},
    Quit {},
    Restore {},
    BeforeQuitReady { request: u32 },
    BeforeQuitFailed { request: u32 },
    RendererReady {},
    OpenExternal { url: String },
}

pub(crate) fn decode_action(request: &serde_json::Value) -> Result<Action, Error> {
    let limit = if request.get("kind").and_then(serde_json::Value::as_str) == Some("open-external") { 4096 } else { MAX_REQUEST_BYTES };
    if serde_json::to_vec(request).map_err(|_| Error::Request)?.len() > limit { return Err(Error::Request); }
    serde_json::from_value(request.clone()).map_err(|_| Error::Request)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub open_at_login: bool,
    pub minimize_to_tray: bool,
    pub relay_only: bool,
    pub tray_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Outcome {
    Snapshot { settings: Snapshot },
    Saved { settings: Snapshot },
    Hidden,
    Restored,
    Closed,
    BeforeQuitReady,
    BeforeQuitFailed,
    RendererReady,
    ExternalOpened { opened: bool },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    pub generation: u32,
    pub result: Outcome,
}

type Completion = watch::Receiver<Option<Result<Reply, Error>>>;

struct State {
    job: Option<JoinHandle<Result<Reply, Error>>>,
    completion: Option<Completion>,
    retirement: Option<Result<(), Error>>,
}

pub struct Bridge {
    generation: u32,
    command: String,
    owner: Arc<dyn SettingsOwner>,
    backend: Arc<dyn Backend>,
    state: Mutex<State>,
    closing: AtomicBool,
    explicit_quit: AtomicBool,
    failed: AtomicBool,
    retired: AtomicBool,
    failure: std::sync::Mutex<Option<Error>>,
}

pub fn autostart_command(executable: &Path) -> Result<String, Error> {
    let value = executable.to_str().ok_or(Error::Request)?;
    if value.is_empty()
        || value.len() > 32700
        || value.contains('"')
        || value.chars().any(char::is_control)
        || value
            .split(['\\', '/'])
            .any(|part| matches!(part, "." | ".."))
        || !executable.is_absolute()
        || !executable.components().all(|component| match component {
            Component::Prefix(prefix) => matches!(
                prefix.kind(),
                std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
            ),
            Component::RootDir => true,
            Component::Normal(name) => name.to_str().is_some_and(|name| {
                !name.contains(':') && name.trim() == name && !name.ends_with('.')
            }),
            Component::CurDir | Component::ParentDir => false,
        })
        || executable
            .extension()
            .and_then(|extension| extension.to_str())
            .is_none_or(|extension| !extension.eq_ignore_ascii_case("exe"))
    {
        return Err(Error::Request);
    }
    Ok(format!("\"{value}\" --minimized"))
}

impl Bridge {
    pub fn new(
        generation: u32,
        executable: &Path,
        owner: Arc<dyn SettingsOwner>,
        backend: Arc<dyn Backend>,
    ) -> Result<Arc<Self>, Error> {
        let profile = owner.profile().root();
        if generation == 0
            || profile
                .file_name()
                .is_none_or(|name| name != "native-profile")
            || profile
                .parent()
                .and_then(Path::file_name)
                .is_none_or(|name| name != if cfg!(feature = "hybrid-standard") { "zabor-desktop-hybrid" } else { "zabor-desktop-hybrid-private" })
            || !owner.current()
            || owner.preferences().settings().is_none()
        {
            return Err(Error::Owner);
        }
        Ok(Arc::new(Self {
            generation,
            command: autostart_command(executable)?,
            owner,
            backend,
            state: Mutex::new(State {
                job: None,
                completion: None,
                retirement: None,
            }),
            closing: AtomicBool::new(false),
            explicit_quit: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            failure: std::sync::Mutex::new(None),
        }))
    }

    fn current(&self) -> Result<(), Error> {
        if self.retired.load(Ordering::Acquire) || !self.owner.current() {
            return Err(Error::Stale);
        }
        if self.failed.load(Ordering::Acquire) {
            return Err(Error::Storage);
        }
        Ok(())
    }

    async fn snapshot(&self) -> Result<Snapshot, Error> {
        self.current()?;
        let preferences = self.owner.preferences();
        let settings = preferences.settings().ok_or(Error::Storage)?;
        let desktop = preferences.desktop();
        if preferences.settings().is_none() {
            return Err(Error::Storage);
        }
        let stored = self.backend.autostart_command(AUTOSTART_VALUE_NAME).await?;
        if stored.as_deref().is_some_and(|stored| stored != self.command)
            || desktop.open_at_login != (stored.as_deref() == Some(self.command.as_str()))
        { return Err(Error::Registry); }
        let tray_ready = self.backend.tray_ready().await?;
        self.current()?;
        Ok(Snapshot {
            open_at_login: stored.as_deref() == Some(self.command.as_str()),
            minimize_to_tray: desktop.minimize_to_tray,
            relay_only: settings.relay_only,
            tray_ready,
        })
    }

    fn change_current(&self, change: PreferenceChange) -> Result<bool, Error> {
        self.current()?;
        let preferences = self.owner.preferences();
        let settings = preferences.settings().ok_or(Error::Storage)?;
        let desktop = preferences.desktop();
        if preferences.settings().is_none() {
            return Err(Error::Storage);
        }
        Ok(match change {
            PreferenceChange::OpenAtLogin(value) => desktop.open_at_login == value,
            PreferenceChange::MinimizeToTray(value) => desktop.minimize_to_tray == value,
            PreferenceChange::RelayOnly(value) => settings.relay_only == value,
        })
    }

    pub(crate) async fn recover(&self) -> Result<(), Error> {
        self.current()?;
        let preferences = self.owner.preferences();
        let desktop = preferences.durable_desktop(self.owner.profile().clone()).await.map_err(|_| Error::Storage)?;
        self.current()?;
        let stored = self.backend.autostart_command(AUTOSTART_VALUE_NAME).await?;
        self.current()?;
        if stored.as_deref().is_some_and(|stored| stored != self.command) { return Err(Error::Registry); }
        let replacement = desktop.open_at_login.then(|| self.command.clone());
        if stored != replacement && !self.backend.replace_autostart(AUTOSTART_VALUE_NAME, stored, replacement.clone()).await? {
            return Err(Error::Registry);
        }
        self.current()?;
        let current = self.backend.autostart_command(AUTOSTART_VALUE_NAME).await?;
        let durable = preferences.durable_desktop(self.owner.profile().clone()).await.map_err(|_| Error::Storage)?;
        self.current()?;
        if current != replacement || durable != desktop { return Err(Error::Registry); }
        Ok(())
    }

    async fn save(&self, change: PreferenceChange) -> Result<Reply, Error> {
        self.current()?;
        let registry = if let PreferenceChange::OpenAtLogin(enabled) = change {
            let previous = self.backend.autostart_command(AUTOSTART_VALUE_NAME).await?;
            self.current()?;
            if previous.as_deref().is_some_and(|previous| previous != self.command) { return Err(Error::Registry); }
            let replacement = enabled.then(|| self.command.clone());
            if !self
                .backend
                .replace_autostart(AUTOSTART_VALUE_NAME, previous.clone(), replacement.clone())
                .await?
            {
                return Err(Error::Registry);
            }
            Some((previous, replacement))
        } else {
            None
        };
        let mut durable = false;
        let saved = async {
            self.current()?;
            self.owner.persist_durable(change).await?;
            durable = true;
            if !self.change_current(change)? {
                return Err(Error::Storage);
            }
            let settings = self.snapshot().await?;
            if let PreferenceChange::OpenAtLogin(enabled) = change {
                if settings.open_at_login != enabled {
                    return Err(Error::Registry);
                }
            }
            Ok(self.reply(Outcome::Saved { settings }))
        }
        .await;
        if saved.is_err() {
            self.failed.store(true, Ordering::Release);
            if let Some((previous, replacement)) = registry.filter(|_| !durable) {
                if !matches!(
                    self.backend
                        .rollback_autostart(AUTOSTART_VALUE_NAME, replacement, previous)
                        .await,
                    Ok(true)
                ) {
                    return Err(Error::Rollback);
                }
            }
        }
        saved
    }

    fn reply(&self, result: Outcome) -> Reply {
        Reply {
            generation: self.generation,
            result,
        }
    }

    async fn execute(&self, action: Action) -> Result<Reply, Error> {
        self.current()?;
        match action {
            Action::Snapshot {} => Ok(self.reply(Outcome::Snapshot {
                settings: self.snapshot().await?,
            })),
            Action::SetAutoLaunch { enabled } => {
                self.save(PreferenceChange::OpenAtLogin(enabled)).await
            }
            Action::SetMinimizeToTray { enabled } => {
                self.save(PreferenceChange::MinimizeToTray(enabled)).await
            }
            Action::SetRelayOnly { enabled } => {
                self.save(PreferenceChange::RelayOnly(enabled)).await
            }
            Action::Restore {} => {
                self.backend.restore().await?;
                self.current()?;
                Ok(self.reply(Outcome::Restored))
            }
            Action::OpenExternal { url } => {
                let opened = self.backend.open_external(url).await?;
                self.current()?;
                Ok(self.reply(Outcome::ExternalOpened { opened }))
            }
            _ => Err(Error::Request),
        }
    }

    async fn finish(&self, notify: bool) -> Result<Reply, Error> {
        if self.retired.load(Ordering::Acquire) { return Err(Error::Stale); }
        if !self.owner.current() {
            self.owner.shutdown().await?;
            return Err(Error::Stale);
        }
        if !self.explicit_quit.load(Ordering::Acquire)
            && !self.failed.load(Ordering::Acquire)
            && self.owner.current()
            && self.owner.preferences().settings().is_some()
            && self.owner.preferences().desktop().minimize_to_tray
            && self.backend.tray_ready().await?
        {
            if self.retired.load(Ordering::Acquire) { return Err(Error::Stale); }
            if !self.owner.current() {
                self.owner.shutdown().await?;
                return Err(Error::Stale);
            }
            self.backend.hide().await?;
            if !self.explicit_quit.load(Ordering::Acquire) {
                self.current()?;
                self.closing.store(false, Ordering::Release);
                return Ok(self.reply(Outcome::Hidden));
            }
        }
        let notification = if notify {
            self.backend.before_quit(self.generation).await
        } else {
            Ok(())
        };
        if self.retired.load(Ordering::Acquire) { return Err(Error::Stale); }
        let shutdown = self.owner.shutdown().await;
        shutdown?;
        notification?;
        self.backend.finish().await?;
        Ok(self.reply(Outcome::Closed))
    }

    async fn observe(mut completed: Completion) -> Result<Reply, Error> {
        loop {
            if let Some(result) = completed.borrow_and_update().clone() {
                return result;
            }
            completed.changed().await.map_err(|_| Error::Runtime)?;
        }
    }

    fn spawn(self: &Arc<Self>, state: &mut State, work: Work<Reply>) -> Completion {
        let (sender, completed) = watch::channel(None);
        let bridge = self.clone();
        state.job = Some(tokio::spawn(async move {
            let result = work.await;
            if let Err(error) = result {
                bridge.record_failure(error);
            }
            sender.send_replace(Some(result.clone()));
            result
        }));
        state.completion = Some(completed.clone());
        completed
    }

    fn record_failure(&self, error: Error) {
        self.failed.store(true, Ordering::Release);
        if error != Error::Stale {
            if let Ok(mut failure) = self.failure.lock() { failure.get_or_insert(error); }
        }
    }

    pub(crate) fn seal_for_retirement(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub(crate) async fn retire(self: &Arc<Self>) -> Result<(), Error> {
        self.seal_for_retirement();
        let mut state = self.state.lock().await;
        if let Some(result) = state.retirement { return result; }
        let joined = match state.job.take() {
            Some(job) => job.await.map_err(|_| Error::Runtime).and_then(|result| result).map(|_| ()),
            None => Ok(()),
        };
        let joined = if joined == Err(Error::Stale) { Ok(()) } else { joined };
        let failure = *self.failure.lock().map_err(|_| Error::Runtime)?;
        let result = failure.map_or(joined, Err);
        state.retirement = Some(result);
        result
    }

    pub async fn action(
        self: &Arc<Self>,
        generation: u32,
        request: serde_json::Value,
    ) -> Result<Reply, Error> {
        if generation != self.generation {
            return Err(Error::Stale);
        }
        let action = decode_action(&request)?;
        if let Action::RendererReady {} = action {
            if self.retired.load(Ordering::Acquire) || !self.owner.current() { return Err(Error::Stale); }
            self.backend.renderer_ready(generation).await?;
            if self.retired.load(Ordering::Acquire) || !self.owner.current() { return Err(Error::Stale); }
            return Ok(self.reply(Outcome::RendererReady));
        }
        if let Action::BeforeQuitReady { request } | Action::BeforeQuitFailed { request } = action {
            if request == 0 || self.retired.load(Ordering::Acquire) || !self.closing.load(Ordering::Acquire) || !self.owner.current() {
                return Err(Error::Stale);
            }
            if matches!(action, Action::BeforeQuitReady { .. }) {
                self.backend.before_quit_ready(generation, request).await?;
                return Ok(self.reply(Outcome::BeforeQuitReady));
            }
            self.backend.before_quit_failed(generation, request).await?;
            return Ok(self.reply(Outcome::BeforeQuitFailed));
        }
        if matches!(action, Action::Close {} | Action::Quit {}) {
            return self.close(matches!(action, Action::Quit {}), true).await;
        }
        self.current()?;
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        let mut state = self.state.lock().await;
        if self.closing.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        if state.job.as_ref().is_some_and(|job| !job.is_finished()) {
            return Err(Error::Busy);
        }
        if let Some(previous) = state.job.take() {
            let joined = previous
                .await
                .map_err(|_| Error::Runtime)
                .and_then(|result| result);
            if let Err(error) = joined {
                self.record_failure(error);
                return Err(error);
            }
        }
        self.current()?;
        tokio::runtime::Handle::try_current().map_err(|_| Error::Runtime)?;
        let bridge = self.clone();
        let completed = self.spawn(
            &mut state,
            Box::pin(async move { bridge.execute(action).await }),
        );
        drop(state);
        Self::observe(completed).await
    }

    async fn close(self: &Arc<Self>, explicit: bool, notify: bool) -> Result<Reply, Error> {
        let mut state = self.state.lock().await;
        if self.retired.load(Ordering::Acquire) { return Err(Error::Stale); }
        if notify && !self.owner.current() {
            return Err(Error::Stale);
        }
        if explicit {
            self.explicit_quit.store(true, Ordering::Release);
        }
        if self.closing.load(Ordering::Acquire) {
            let completed = state.completion.clone().ok_or(Error::Runtime)?;
            drop(state);
            return Self::observe(completed).await;
        }
        tokio::runtime::Handle::try_current().map_err(|_| Error::Runtime)?;
        self.closing.store(true, Ordering::Release);
        let previous = state.job.take();
        let bridge = self.clone();
        let completed = self.spawn(
            &mut state,
            Box::pin(async move {
                let preceding = match previous {
                    Some(previous) => previous
                        .await
                        .map_err(|_| Error::Runtime)
                        .and_then(|result| result),
                    None => Ok(bridge.reply(Outcome::Hidden)),
                };
                if preceding.is_err() {
                    bridge.failed.store(true, Ordering::Release);
                }
                let result = bridge.finish(notify).await;
                preceding?;
                result
            }),
        );
        drop(state);
        Self::observe(completed).await
    }

    #[cfg(test)]
    pub async fn shutdown(self: &Arc<Self>) -> Result<(), Error> {
        let result = self.close(true, false).await;
        let mut state = self.state.lock().await;
        if let Some(job) = state.job.take() {
            let joined = job.await.map_err(|_| Error::Runtime)?;
            joined?;
        }
        result.map(|_| ())
    }
}

#[cfg(test)]
#[path = "desktop_bridge_tests.rs"]
mod tests;
