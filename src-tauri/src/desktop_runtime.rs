use crate::account_bridge::{Bridge as Account, DesktopOwner};
use crate::desktop_bridge::{Error, Outcome, Reply};
use crate::desktop_native::{TrayAction, Ui};
use crate::desktop_registry::Registry;
use serde::Serialize;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::watch;

type Completion<T> = watch::Receiver<Option<Result<T, Error>>>;
type LogoutCompletion = watch::Receiver<Option<Result<serde_json::Value, LogoutError>>>;

#[derive(Clone)]
pub(crate) enum LogoutError {
    Account(crate::account_bridge::Error),
    Desktop(Error),
}

impl LogoutError {
    pub(crate) fn value(self) -> serde_json::Value {
        match self {
            Self::Account(error) => serde_json::to_value(error).unwrap_or_else(|_| crate::account_denied()),
            Self::Desktop(error) => serde_json::json!({"code":error.to_string(),"key":"validation.sessionSaveError","minutes":null}),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Metadata {
    pub(crate) protocol: u32,
    pub(crate) generation: Option<u32>,
}

pub(crate) struct Runtime {
    account: Arc<Account>,
    registry: Arc<Registry>,
    ui: Arc<dyn Ui>,
    runtime: tokio::runtime::Handle,
    finishing: Mutex<Option<Completion<()>>>,
    logout: Mutex<Option<LogoutCompletion>>,
}

async fn observe<T: Clone>(mut completion: Completion<T>) -> Result<T, Error> {
    loop {
        if let Some(result) = completion.borrow_and_update().clone() { return result; }
        completion.changed().await.map_err(|_| Error::Runtime)?;
    }
}

impl Runtime {
    pub(crate) fn new(account: Arc<Account>, registry: Arc<Registry>, ui: Arc<dyn Ui>) -> Result<Arc<Self>, Error> {
        account.desktop_owner()?;
        Ok(Arc::new(Self { account, registry, ui, runtime: tokio::runtime::Handle::try_current().map_err(|_| Error::Runtime)?, finishing: Mutex::new(None), logout: Mutex::new(None) }))
    }

    pub(crate) fn tauri(account: Arc<Account>, window: tauri::WebviewWindow) -> Result<Arc<Self>, Error> {
        let owner = account.desktop_owner()?;
        let settings = crate::desktop_bridge::SettingsOwner::preferences(owner.as_ref()).settings().ok_or(Error::Storage)?;
        let strings = zabor_native::tray::get_tray_strings(&settings.language);
        let target = Arc::new(OnceLock::<Weak<Self>>::new());
        let sink = target.clone();
        let (factory, ui) = crate::desktop_native::tauri_services(window, (strings.restore.into(), strings.quit.into()), Arc::new(move |generation, action| {
            if let Some(runtime) = sink.get().and_then(Weak::upgrade) {
                let handle = runtime.runtime.clone();
                handle.spawn(async move { let _ = runtime.tray(generation, action).await; });
            }
        }))?;
        let executable = std::env::current_exe().map_err(|_| Error::Runtime)?;
        let runtime = tauri::async_runtime::block_on(async { Self::new(account, Registry::new(&executable, factory)?, ui) })?;
        target.set(Arc::downgrade(&runtime)).map_err(|_| Error::Runtime)?;
        Ok(runtime)
    }

    pub(crate) fn metadata(&self) -> Result<Metadata, Error> {
        Ok(Metadata { protocol: 1, generation: self.account.desktop_generation()? })
    }

    pub(crate) async fn state(self: &Arc<Self>) -> Result<Metadata, Error> {
        let metadata = self.metadata()?;
        if let Some(generation) = metadata.generation {
            let owner = self.account.desktop_owner()?;
            if owner.generation() != generation { return Err(Error::Stale); }
            self.registry.bind(owner).await?;
        } else if let Some(owner) = self.registry.owner()? {
            if crate::desktop_bridge::SettingsOwner::current(owner.as_ref()) { return Err(Error::Stale); }
            self.registry.unbind(owner).await?;
        }
        if self.metadata()? != metadata { return Err(Error::Stale); }
        Ok(metadata)
    }

    pub(crate) async fn action(self: &Arc<Self>, generation: u32, request: serde_json::Value) -> Result<Reply, Error> {
        crate::desktop_bridge::decode_action(&request)?;
        let owner = self.account.desktop_owner()?;
        if owner.generation() != generation { return Err(Error::Stale); }
        self.registry.bind(owner).await?;
        self.registry.action(generation, request).await
    }

    pub(crate) async fn close(self: &Arc<Self>, explicit: bool) -> Result<Outcome, Error> {
        match self.account.desktop_owner() {
            Ok(owner) => self.close_owner(owner, explicit).await,
            Err(Error::Stale) => self.finish_window(None).await.map(|_| Outcome::Closed),
            Err(error) => Err(error),
        }
    }

    async fn close_owner(self: &Arc<Self>, owner: Arc<DesktopOwner>, explicit: bool) -> Result<Outcome, Error> {
        let generation = owner.generation();
        let result = async {
            let desktop = self.registry.bind(owner.clone()).await?;
            desktop.action(generation, serde_json::json!({"kind": if explicit { "quit" } else { "close" }})).await.map(|reply| reply.result)
        }.await;
        match result {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                eprintln!("desktop close: {error}");
                self.finish_window(Some(owner)).await.map(|_| Outcome::Closed)
            }
        }
    }

    async fn finish_window(self: &Arc<Self>, expected: Option<Arc<DesktopOwner>>) -> Result<(), Error> {
        let (completion, launch) = {
            let mut state = self.finishing.lock().map_err(|_| Error::Runtime)?;
            if let Some(completion) = state.as_ref().filter(|completion| {
                !matches!(*completion.borrow(), Some(Err(_))) || *self.ui.destroyed().borrow()
            }) {
                (completion.clone(), None)
            } else {
                let (completed, completion) = watch::channel(None);
                *state = Some(completion.clone());
                (completion, Some(completed))
            }
        };
        if let Some(completed) = launch {
            let runtime = self.clone();
            self.runtime.spawn(async move {
                let result = async {
                    let account = runtime.account.shutdown_desktop_window(expected.as_deref()).await;
                    if account == Err(Error::Stale) { return account; }
                    let desktop = runtime.registry.retire().await;
                    runtime.destroy().await?;
                    account.and(desktop)
                }.await;
                completed.send_replace(Some(result));
            });
        }
        observe(completion).await
    }

    async fn destroy(&self) -> Result<(), Error> {
        let mut destroyed = self.ui.destroyed();
        if *destroyed.borrow_and_update() { return Ok(()); }
        let (completed, completion) = watch::channel(None);
        let ui = self.ui.clone();
        self.ui.schedule(Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ui.destroy())).unwrap_or(Err(Error::Runtime));
            completed.send_replace(Some(result));
        }))?;
        observe(completion).await?;
        loop {
            if *destroyed.borrow_and_update() { return Ok(()); }
            destroyed.changed().await.map_err(|_| Error::Window)?;
        }
    }

    pub(crate) async fn logout(self: &Arc<Self>) -> Result<serde_json::Value, LogoutError> {
        let (completion, launch) = {
            let mut state = self.logout.lock().map_err(|_| LogoutError::Desktop(Error::Runtime))?;
            if let Some(completion) = state.as_ref().filter(|completion| completion.borrow().is_none()) {
                (completion.clone(), None)
            } else {
                let (completed, completion) = watch::channel(None);
                *state = Some(completion.clone());
                (completion, Some(completed))
            }
        };
        if let Some(completed) = launch {
            let runtime = self.clone();
            let owner = runtime.account.desktop_owner().ok();
            self.runtime.spawn(async move {
                let detach = async { match owner { Some(owner) => runtime.registry.unbind(owner).await, None => Ok(()) } };
                let (account, desktop) = tokio::join!(runtime.account.logout(), detach);
                let result = account.map_err(LogoutError::Account).and_then(|value| desktop.map(|_| value).map_err(LogoutError::Desktop));
                completed.send_replace(Some(result));
            });
        }
        let mut completion = completion;
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| LogoutError::Desktop(Error::Runtime))?;
        }
    }

    async fn tray(self: &Arc<Self>, generation: u32, action: TrayAction) -> Result<(), Error> {
        if action == TrayAction::Quit {
            let owner = self.account.desktop_owner()?;
            if owner.generation() != generation { return Err(Error::Stale); }
            return self.close_owner(owner, true).await.map(|_| ());
        }
        self.registry.action(generation, serde_json::json!({"kind": "restore"})).await.map(|_| ())
    }

    pub(crate) fn request_close(self: &Arc<Self>, explicit: bool) {
        let runtime = self.clone();
        self.runtime.spawn(async move { if let Err(error) = runtime.close(explicit).await { eprintln!("{error}"); } });
    }

    pub(crate) async fn shutdown(self: &Arc<Self>) -> Result<(), Error> {
        let (account, desktop) = tokio::join!(self.account.shutdown(), self.registry.retire());
        account.map_err(|_| Error::Runtime).and(desktop)
    }
}
