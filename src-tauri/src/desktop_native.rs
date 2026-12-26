use crate::desktop_bridge::{Backend, Error, Work, AUTOSTART_VALUE_NAME, BEFORE_QUIT_EVENT, VISIBILITY_EVENT};
use crate::desktop_registry::{BackendFactory, Lease};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager, WebviewWindow};
use tokio::sync::watch;

pub(crate) type Task = Box<dyn FnOnce() + Send>;
pub(crate) type TraySink = Arc<dyn Fn(u32, TrayAction) + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayAction { Restore, Quit, Unavailable }

pub(crate) trait Ui: Send + Sync {
    fn schedule(&self, task: Task) -> Result<(), Error>;
    fn hide(&self) -> Result<(), Error>;
    fn restore(&self) -> Result<(), Error>;
    fn visibility(&self, generation: u32, hidden: bool) -> Result<(), Error>;
    fn before_quit(&self, generation: u32, request: u32) -> Result<(), Error>;
    fn tray(&self, id: u64, event: Arc<dyn Fn(TrayAction) + Send + Sync>) -> Result<bool, Error>;
    fn remove_tray(&self, id: u64) -> Result<(), Error>;
    fn destroy(&self) -> Result<(), Error>;
    fn destroyed(&self) -> watch::Receiver<bool>;
    fn open_external(&self, _url: &zabor_desktop_platform::external_url::ExternalUrl) -> Result<bool, Error> { Err(Error::Owner) }
}

pub(crate) trait Startup: Send + Sync {
    fn command(&self) -> Result<Option<String>, Error>;
    fn compare_exchange(&self, expected: Option<&str>, replacement: Option<&str>) -> Result<bool, Error>;
}

struct NativeStartup;

impl Startup for NativeStartup {
    fn command(&self) -> Result<Option<String>, Error> {
        zabor_desktop_platform::autostart::command(AUTOSTART_VALUE_NAME).map_err(|_| Error::Registry)
    }
    fn compare_exchange(&self, expected: Option<&str>, replacement: Option<&str>) -> Result<bool, Error> {
        zabor_desktop_platform::autostart::compare_exchange(AUTOSTART_VALUE_NAME, expected, replacement).map_err(|_| Error::Registry)
    }
}

#[derive(Clone)]
struct Request {
    id: u32,
    completion: watch::Sender<Option<Result<(), Error>>>,
}

struct QuitState {
    next: u32,
    pending: Option<Request>,
    retired: bool,
    ready: bool,
}

#[derive(Clone, Copy)]
enum Admission { Current, Cleanup, Terminal }

pub(crate) struct NativeBackend {
    lease: Arc<Lease>,
    ui: Arc<dyn Ui>,
    startup: Arc<dyn Startup>,
    tray_id: u64,
    sink: TraySink,
    quit: Arc<Mutex<QuitState>>,
    runtime: tokio::runtime::Handle,
}

impl NativeBackend {
    pub(crate) fn new(lease: Arc<Lease>, ui: Arc<dyn Ui>, startup: Arc<dyn Startup>, sink: TraySink) -> Result<Arc<Self>, Error> {
        static NEXT: Mutex<u64> = Mutex::new(0);
        let tray_id = {
            let mut next = NEXT.lock().map_err(|_| Error::Runtime)?;
            *next = next.checked_add(1).ok_or(Error::Runtime)?;
            *next
        };
        Ok(Arc::new(Self { lease, ui, startup, tray_id, sink, runtime: tokio::runtime::Handle::try_current().map_err(|_| Error::Runtime)?, quit: Arc::new(Mutex::new(QuitState { next: 0, pending: None, retired: false, ready: false })) }))
    }

    fn dispatch<T: Clone + Send + Sync + 'static>(&self, admission: Admission, edit: impl FnOnce(&dyn Ui) -> Result<T, Error> + Send + 'static) -> Work<T> {
        let lease = self.lease.clone();
        let ui = self.ui.clone();
        Box::pin(async move {
            let (completed, completion) = watch::channel(None);
            let window = ui.clone();
            ui.schedule(Box::new(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match admission {
                    Admission::Current => lease.current(|| edit(window.as_ref())),
                    Admission::Cleanup => lease.cleanup(|| edit(window.as_ref())),
                    Admission::Terminal => lease.terminal(|| edit(window.as_ref())),
                })).unwrap_or(Err(Error::Runtime));
                completed.send_replace(Some(result));
            }))?;
            observe(completion).await
        })
    }

    fn registry(&self, name: &'static str, expected: Option<String>, replacement: Option<String>, cleanup: bool) -> Work<bool> {
        if name != AUTOSTART_VALUE_NAME { return Box::pin(async { Err(Error::Request) }); }
        let startup = self.startup.clone(); let lease = self.lease.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let edit = || startup.compare_exchange(expected.as_deref(), replacement.as_deref());
                if cleanup { lease.cleanup(edit) } else { lease.current(edit) }
            }).await.map_err(|_| Error::Runtime)?
        })
    }
}

async fn observe<T: Clone>(mut completion: watch::Receiver<Option<Result<T, Error>>>) -> Result<T, Error> {
    loop {
        if let Some(result) = completion.borrow_and_update().clone() { return result; }
        completion.changed().await.map_err(|_| Error::Runtime)?;
    }
}

impl Backend for NativeBackend {
    fn open_external(&self, url: String) -> Work<bool> {
        match zabor_desktop_platform::external_url::ExternalUrl::parse(&url) {
            Ok(url) => self.dispatch(Admission::Current, move |ui| ui.open_external(&url)),
            Err(_) => Box::pin(async { Ok(false) }),
        }
    }
    fn autostart_command(&self, name: &'static str) -> Work<Option<String>> {
        if name != AUTOSTART_VALUE_NAME { return Box::pin(async { Err(Error::Request) }); }
        let startup = self.startup.clone(); let lease = self.lease.clone();
        Box::pin(async move { tokio::task::spawn_blocking(move || lease.current(|| startup.command())).await.map_err(|_| Error::Runtime)? })
    }
    fn replace_autostart(&self, name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        self.registry(name, expected, replacement, false)
    }
    fn rollback_autostart(&self, name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        self.registry(name, expected, replacement, true)
    }
    fn tray_ready(&self) -> Work<bool> {
        let id = self.tray_id; let sink = self.sink.clone(); let weak = Arc::downgrade(&self.lease);
        let generation = self.lease.generation();
        let runtime = self.runtime.clone();
        self.dispatch(Admission::Current, move |ui| ui.tray(id, Arc::new(move |action| {
            let weak = weak.clone(); let sink = sink.clone();
            runtime.spawn(async move {
                if let Some(lease) = weak.upgrade() { let _ = lease.notification(move || { sink(generation, action); Ok(()) }).await; }
            });
        })))
    }
    fn hide(&self) -> Work<()> {
        let generation = self.lease.generation();
        self.dispatch(Admission::Current, move |ui| {
            ui.hide()?;
            if let Err(error) = ui.visibility(generation, true) {
                let restored = ui.restore();
                restored?;
                return Err(error);
            }
            Ok(())
        })
    }
    fn restore(&self) -> Work<()> {
        let generation = self.lease.generation();
        self.dispatch(Admission::Current, move |ui| { ui.restore()?; ui.visibility(generation, false) })
    }
    fn before_quit(&self, generation: u32) -> Work<()> {
        if generation != self.lease.generation() { return Box::pin(async { Err(Error::Stale) }); }
        let quit = self.quit.clone();
        let retired = self.lease.retired();
        let request = self.dispatch(Admission::Current, move |ui| {
            let mut state = quit.lock().map_err(|_| Error::Runtime)?;
            if state.retired { return Err(Error::Stale); }
            if let Some(request) = &state.pending { return Ok(request.clone()); }
            state.next = state.next.checked_add(1).ok_or(Error::Runtime)?;
            let (completion, _) = watch::channel(None);
            let request = Request { id: state.next, completion };
            state.pending = Some(request.clone());
            if state.ready {
                if let Err(error) = ui.before_quit(generation, request.id) {
                    request.completion.send_replace(Some(Err(error)));
                    return Err(error);
                }
            }
            Ok(request)
        });
        Box::pin(async move {
            let request = request.await?;
            tokio::select! {
                biased;
                _ = retired.cancelled() => Err(Error::Stale),
                result = tokio::time::timeout(std::time::Duration::from_secs(5), observe(request.completion.subscribe())) => match result {
                    Ok(Err(Error::Storage)) | Err(_) => Ok(()),
                    Ok(result) => result,
                },
            }
        })
    }
    fn before_quit_ready(&self, generation: u32, request: u32) -> Work<()> {
        if generation != self.lease.generation() || request == 0 { return Box::pin(async { Err(Error::Stale) }); }
        let quit = self.quit.clone();
        self.dispatch(Admission::Current, move |_| {
            let state = quit.lock().map_err(|_| Error::Runtime)?;
            if state.retired { return Err(Error::Stale); }
            let pending = state.pending.as_ref().filter(|pending| pending.id == request).ok_or(Error::Stale)?;
            if pending.completion.borrow().is_some() { return Err(Error::Stale); }
            pending.completion.send_replace(Some(Ok(())));
            Ok(())
        })
    }
    fn renderer_ready(&self, generation: u32) -> Work<()> {
        if generation != self.lease.generation() { return Box::pin(async { Err(Error::Stale) }); }
        let quit = self.quit.clone();
        self.dispatch(Admission::Current, move |ui| {
            let mut state = quit.lock().map_err(|_| Error::Runtime)?;
            if state.retired { return Err(Error::Stale); }
            if state.ready { return Ok(()); }
            state.ready = true;
            if let Some(request) = &state.pending {
                if request.completion.borrow().is_none() {
                    if let Err(error) = ui.before_quit(generation, request.id) {
                        request.completion.send_replace(Some(Err(error)));
                        return Err(error);
                    }
                }
            }
            Ok(())
        })
    }
    fn before_quit_failed(&self, generation: u32, request: u32) -> Work<()> {
        if generation != self.lease.generation() || request == 0 { return Box::pin(async { Err(Error::Stale) }); }
        let quit = self.quit.clone();
        self.dispatch(Admission::Current, move |_| {
            let state = quit.lock().map_err(|_| Error::Runtime)?;
            if state.retired { return Err(Error::Stale); }
            let pending = state.pending.as_ref().filter(|pending| pending.id == request).ok_or(Error::Stale)?;
            if pending.completion.borrow().is_some() { return Err(Error::Stale); }
            pending.completion.send_replace(Some(Err(Error::Storage)));
            Ok(())
        })
    }
    fn finish(&self) -> Work<()> {
        let destroyed = self.ui.destroyed();
        let close = self.dispatch(Admission::Terminal, |ui| ui.destroy());
        Box::pin(async move {
            close.await?;
            let mut destroyed = destroyed;
            loop {
                if *destroyed.borrow_and_update() { return Ok(()); }
                destroyed.changed().await.map_err(|_| Error::Window)?;
            }
        })
    }
    fn retire(&self) -> Work<()> {
        let id = self.tray_id; let quit = self.quit.clone();
        self.dispatch(Admission::Cleanup, move |ui| {
            let mut state = quit.lock().map_err(|_| Error::Runtime)?;
            state.retired = true;
            if let Some(pending) = &state.pending {
                if pending.completion.borrow().is_none() { pending.completion.send_replace(Some(Err(Error::Stale))); }
            }
            ui.remove_tray(id)
        })
    }
}

thread_local! {
    static TRAYS: RefCell<BTreeMap<u64, zabor_desktop_platform::tray::Tray>> = const { RefCell::new(BTreeMap::new()) };
}

struct TauriUi {
    window: WebviewWindow,
    owner: std::thread::ThreadId,
    handle: usize,
    destroyed: watch::Sender<bool>,
    labels: (String, String),
}

impl TauriUi {
    fn new(window: WebviewWindow, labels: (String, String)) -> Result<Arc<Self>, Error> {
        if window.label() != "main" { return Err(Error::Window); }
        let handle = window.hwnd().map_err(|_| Error::Window)?.0 as usize;
        let (destroyed, _) = watch::channel(false);
        let ui = Arc::new(Self { window, handle, destroyed, labels, owner: std::thread::current().id() });
        let weak = Arc::downgrade(&ui);
        ui.window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                if let Some(ui) = weak.upgrade() { ui.destroyed.send_replace(true); }
            }
        });
        Ok(ui)
    }
    fn thread(&self) -> Result<(), Error> {
        if std::thread::current().id() == self.owner { Ok(()) } else { Err(Error::Runtime) }
    }
    fn valid(&self) -> Result<(), Error> {
        self.thread()?;
        if *self.destroyed.borrow() || self.window.hwnd().map_err(|_| Error::Window)?.0 as usize != self.handle { return Err(Error::Window); }
        crate::authorize(&self.window).map_err(|_| Error::Window)
    }
}

impl Ui for TauriUi {
    fn open_external(&self, url: &zabor_desktop_platform::external_url::ExternalUrl) -> Result<bool, Error> {
        self.valid()?;
        Ok(url.open(self.handle).is_ok())
    }
    fn schedule(&self, task: Task) -> Result<(), Error> {
        self.window.app_handle().run_on_main_thread(task).map_err(|_| Error::Window)
    }
    fn hide(&self) -> Result<(), Error> { self.valid()?; self.window.hide().map_err(|_| Error::Window) }
    fn restore(&self) -> Result<(), Error> {
        self.valid()?;
        self.window.unminimize().map_err(|_| Error::Window)?;
        self.window.show().map_err(|_| Error::Window)?;
        self.window.set_focus().map_err(|_| Error::Window)
    }
    fn visibility(&self, generation: u32, hidden: bool) -> Result<(), Error> {
        self.valid()?;
        self.window.emit_to("main", VISIBILITY_EVENT, serde_json::json!({"generation":generation,"hidden":hidden})).map_err(|_| Error::Window)
    }
    fn before_quit(&self, generation: u32, request: u32) -> Result<(), Error> {
        self.valid()?;
        self.window.emit_to("main", BEFORE_QUIT_EVENT, serde_json::json!({"generation":generation,"request":request})).map_err(|_| Error::Window)
    }
    fn tray(&self, id: u64, event: Arc<dyn Fn(TrayAction) + Send + Sync>) -> Result<bool, Error> {
        self.valid()?;
        TRAYS.with(|trays| {
            let mut trays = trays.borrow_mut();
            if let std::collections::btree_map::Entry::Vacant(entry) = trays.entry(id) {
                let tray = zabor_desktop_platform::tray::Tray::new(&self.labels.0, &self.labels.1, move |action| {
                    event(match action {
                        zabor_desktop_platform::tray::Event::Restore => TrayAction::Restore,
                        zabor_desktop_platform::tray::Event::Quit => TrayAction::Quit,
                        zabor_desktop_platform::tray::Event::Unavailable => TrayAction::Unavailable,
                    });
                }).map_err(|_| Error::Window)?;
                entry.insert(tray);
            }
            Ok(trays.get(&id).is_some_and(zabor_desktop_platform::tray::Tray::ready))
        })
    }
    fn remove_tray(&self, id: u64) -> Result<(), Error> {
        self.thread()?;
        TRAYS.with(|trays| { trays.borrow_mut().remove(&id); });
        if !*self.destroyed.borrow() && !self.window.is_visible().map_err(|_| Error::Window)? { self.restore()?; }
        Ok(())
    }
    fn destroy(&self) -> Result<(), Error> { self.valid()?; self.window.destroy().map_err(|_| Error::Window) }
    fn destroyed(&self) -> watch::Receiver<bool> { self.destroyed.subscribe() }
}

pub(crate) fn tauri_services(window: WebviewWindow, labels: (String, String), sink: TraySink) -> Result<(Arc<BackendFactory>, Arc<dyn Ui>), Error> {
    let ui = TauriUi::new(window, labels)?;
    let startup = Arc::new(NativeStartup);
    let window = ui.clone();
    let factory: Arc<BackendFactory> = Arc::new(move |lease| NativeBackend::new(lease, window.clone(), startup.clone(), sink.clone()).map(|backend| backend as Arc<dyn Backend>));
    Ok((factory, ui))
}
