use super::*;
use crate::desktop_bridge::{Backend, Error as DesktopError, SettingsOwner, AUTOSTART_VALUE_NAME};
use crate::desktop_native::{NativeBackend, Startup, Task, TrayAction, Ui};
use crate::desktop_registry::{BackendFactory, Registry};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::time::timeout;

type TrayCallback = Arc<dyn Fn(TrayAction) + Send + Sync>;

struct Window {
    held: AtomicBool,
    queue_failed: AtomicBool,
    emit_failed: AtomicBool,
    visible: AtomicBool,
    scheduled: AtomicUsize,
    hides: AtomicUsize,
    restores: AtomicUsize,
    destroys: AtomicUsize,
    observe_destroy: AtomicBool,
    destroyed: watch::Sender<bool>,
    tasks: Mutex<VecDeque<Task>>,
    visibility: Mutex<Vec<(u32, bool)>>,
    quit: Mutex<Vec<(u32, u32)>>,
    trays: Mutex<BTreeMap<u64, TrayCallback>>,
    retired: AtomicUsize,
    reentrant: Mutex<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    reentrant_tray: AtomicBool,
    external: Mutex<Vec<String>>,
    external_opened: AtomicBool,
}

impl Window {
    fn new() -> Arc<Self> {
        let (destroyed, _) = watch::channel(false);
        Arc::new(Self {
            held: AtomicBool::new(false), queue_failed: AtomicBool::new(false), emit_failed: AtomicBool::new(false),
            visible: AtomicBool::new(true), scheduled: AtomicUsize::new(0), hides: AtomicUsize::new(0),
            restores: AtomicUsize::new(0), destroys: AtomicUsize::new(0), observe_destroy: AtomicBool::new(true),
            destroyed, tasks: Mutex::new(VecDeque::new()), visibility: Mutex::new(Vec::new()), quit: Mutex::new(Vec::new()),
            trays: Mutex::new(BTreeMap::new()), retired: AtomicUsize::new(0),
            reentrant: Mutex::new(None),
            reentrant_tray: AtomicBool::new(false),
            external: Mutex::new(Vec::new()), external_opened: AtomicBool::new(true),
        })
    }
    fn release(&self) {
        self.held.store(false, Ordering::Release);
        loop {
            let task = self.tasks.lock().unwrap().pop_front();
            if let Some(task) = task { task(); } else { break; }
        }
    }
}

impl Ui for Window {
    fn open_external(&self, url: &zabor_desktop_platform::external_url::ExternalUrl) -> Result<bool, DesktopError> {
        self.external.lock().unwrap().push(url.as_str().to_owned());
        Ok(self.external_opened.load(Ordering::Acquire))
    }
    fn schedule(&self, task: Task) -> Result<(), DesktopError> {
        self.scheduled.fetch_add(1, Ordering::AcqRel);
        if self.queue_failed.load(Ordering::Acquire) { return Err(DesktopError::Window); }
        if self.held.load(Ordering::Acquire) { self.tasks.lock().unwrap().push_back(task); } else { task(); }
        Ok(())
    }
    fn hide(&self) -> Result<(), DesktopError> {
        self.hides.fetch_add(1, Ordering::AcqRel); self.visible.store(false, Ordering::Release); Ok(())
    }
    fn restore(&self) -> Result<(), DesktopError> {
        if self.reentrant.lock().unwrap().as_ref().is_some_and(|check| !check()) { return Err(DesktopError::Runtime); }
        self.restores.fetch_add(1, Ordering::AcqRel); self.visible.store(true, Ordering::Release); Ok(())
    }
    fn visibility(&self, generation: u32, hidden: bool) -> Result<(), DesktopError> {
        if self.emit_failed.load(Ordering::Acquire) { return Err(DesktopError::Window); }
        self.visibility.lock().unwrap().push((generation, hidden)); Ok(())
    }
    fn before_quit(&self, generation: u32, request: u32) -> Result<(), DesktopError> {
        if self.emit_failed.load(Ordering::Acquire) { return Err(DesktopError::Window); }
        self.quit.lock().unwrap().push((generation, request)); Ok(())
    }
    fn tray(&self, id: u64, event: Arc<dyn Fn(TrayAction) + Send + Sync>) -> Result<bool, DesktopError> {
        if self.reentrant_tray.load(Ordering::Acquire) { event(TrayAction::Restore); }
        self.trays.lock().unwrap().entry(id).or_insert(event); Ok(true)
    }
    fn remove_tray(&self, id: u64) -> Result<(), DesktopError> {
        self.retired.fetch_add(1, Ordering::AcqRel); self.trays.lock().unwrap().remove(&id); Ok(())
    }
    fn destroy(&self) -> Result<(), DesktopError> {
        self.destroys.fetch_add(1, Ordering::AcqRel);
        if self.observe_destroy.load(Ordering::Acquire) { self.destroyed.send_replace(true); }
        Ok(())
    }
    fn destroyed(&self) -> watch::Receiver<bool> { self.destroyed.subscribe() }
}

#[derive(Default)]
struct Settings {
    value: Mutex<Option<String>>,
    writes: AtomicUsize,
    failed: AtomicBool,
    after_read: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    before_replace: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    after_replace: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Startup for Settings {
    fn command(&self) -> Result<Option<String>, DesktopError> {
        let value = self.value.lock().unwrap().clone();
        let callback = self.after_read.lock().unwrap().take();
        if let Some(callback) = callback { callback(); }
        Ok(value)
    }
    fn compare_exchange(&self, expected: Option<&str>, replacement: Option<&str>) -> Result<bool, DesktopError> {
        let callback = self.before_replace.lock().unwrap().take();
        if let Some(callback) = callback { callback(); }
        if self.failed.load(Ordering::Acquire) { return Err(DesktopError::Registry); }
        let mut value = self.value.lock().unwrap();
        if value.as_deref() != expected { return Ok(false); }
        *value = replacement.map(str::to_owned); self.writes.fetch_add(1, Ordering::AcqRel);
        drop(value);
        let callback = self.after_replace.lock().unwrap().take();
        if let Some(callback) = callback { callback(); }
        Ok(true)
    }
}

struct Harness {
    ui: Arc<Window>,
    startup: Arc<Settings>,
    backends: Mutex<Vec<Arc<NativeBackend>>>,
    events: Mutex<Vec<(u32, TrayAction)>>,
}

impl Harness {
    fn new() -> Arc<Self> {
        Arc::new(Self { ui: Window::new(), startup: Arc::new(Settings::default()), backends: Mutex::new(Vec::new()), events: Mutex::new(Vec::new()) })
    }
    fn registry(self: &Arc<Self>) -> Arc<Registry> {
        let harness = self.clone();
        let factory: Arc<BackendFactory> = Arc::new(move |lease| {
            let events = Arc::downgrade(&harness);
            let backend = NativeBackend::new(lease, harness.ui.clone(), harness.startup.clone(), Arc::new(move |generation, action| {
                if let Some(events) = events.upgrade() { events.events.lock().unwrap().push((generation, action)); }
            }))?;
            harness.backends.lock().unwrap().push(backend.clone());
            Ok(backend)
        });
        Registry::new(std::path::Path::new(r"C:\Owned Test\private.exe"), factory).unwrap()
    }
}

async fn until(check: impl Fn() -> bool) {
    timeout(Duration::from_secs(3), async { while !check() { tokio::task::yield_now().await; } }).await.unwrap();
}

#[tokio::test]
async fn queued_native_restore_checks_original_lease_at_effect_site_and_retirement_keeps_the_callback() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    harness.ui.held.store(true, Ordering::Release);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"restore"}))).await.is_err());
    until(|| harness.ui.scheduled.load(Ordering::Acquire) >= 1).await;
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    until(|| harness.ui.scheduled.load(Ordering::Acquire) >= 2).await;
    assert_eq!(harness.ui.restores.load(Ordering::Acquire), 0);
    harness.ui.release(); registry.retire().await.unwrap();
    assert_eq!(harness.ui.restores.load(Ordering::Acquire), 0);
    assert!(owner.current()); assert!(harness.ui.tasks.lock().unwrap().is_empty());
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn original_native_hide_restore_visibility_and_tray_callbacks_are_exact_generation_scoped() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let hidden = registry.action(owner.generation(), json!({"kind":"close"})).await.unwrap();
    assert_eq!(hidden.result, crate::desktop_bridge::Outcome::Hidden);
    assert!(!harness.ui.visible.load(Ordering::Acquire));
    assert_eq!(harness.ui.visibility.lock().unwrap().as_slice(), &[(owner.generation(), true)]);
    let callback = harness.ui.trays.lock().unwrap().values().next().unwrap().clone();
    callback(TrayAction::Restore);
    until(|| harness.events.lock().unwrap().len() == 1).await;
    assert_eq!(harness.events.lock().unwrap().as_slice(), &[(owner.generation(), TrayAction::Restore)]);
    registry.action(owner.generation(), json!({"kind":"restore"})).await.unwrap();
    assert!(harness.ui.visible.load(Ordering::Acquire));
    registry.retire().await.unwrap();
    callback(TrayAction::Quit); callback(TrayAction::Unavailable);
    assert_eq!(harness.events.lock().unwrap().len(), 1);
    assert!(harness.ui.trays.lock().unwrap().is_empty());
    assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 0);
    bridge.shutdown().await.unwrap();
    drop(callback); drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn native_before_quit_waits_for_exact_ack_and_original_window_destruction_not_queue_success() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    registry.action(owner.generation(), json!({"kind":"renderer-ready"})).await.unwrap();
    harness.ui.observe_destroy.store(false, Ordering::Release);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"quit"}))).await.is_err());
    until(|| !harness.ui.quit.lock().unwrap().is_empty()).await;
    let (generation, request) = harness.ui.quit.lock().unwrap()[0];
    assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 0);
    assert!(owner.current());
    assert_eq!(registry.action(generation, json!({"kind":"before-quit-ready","request":request+1})).await, Err(DesktopError::Stale));
    registry.action(generation, json!({"kind":"before-quit-ready","request":request})).await.unwrap();
    until(|| harness.ui.destroys.load(Ordering::Acquire) == 1).await;
    assert!(!owner.current());
    assert!(timeout(Duration::from_millis(30), desktop.shutdown()).await.is_err());
    harness.ui.destroyed.send_replace(true);
    desktop.shutdown().await.unwrap();
    assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 1);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn native_before_quit_retirement_never_turns_a_cancelled_notification_into_account_shutdown() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    registry.action(owner.generation(), json!({"kind":"renderer-ready"})).await.unwrap();
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"quit"}))).await.is_err());
    until(|| !harness.ui.quit.lock().unwrap().is_empty()).await;
    registry.retire().await.unwrap();
    assert!(owner.current()); assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 0);
    assert_eq!(harness.ui.retired.load(Ordering::Acquire), 1);
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn native_close_before_renderer_subscription_keeps_one_pending_request_until_exact_renderer_ready() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"quit"}))).await.is_err());
    let early = harness.ui.quit.lock().unwrap().len();
    let ready = registry.action(owner.generation(), json!({"kind":"renderer-ready"})).await;
    let pending = harness.ui.quit.lock().unwrap().first().copied();
    if let Some((generation, request)) = pending {
        registry.action(generation, json!({"kind":"before-quit-ready","request":request})).await.unwrap();
        desktop.shutdown().await.unwrap();
    }
    let retirement = registry.retire().await;
    let shutdown = bridge.shutdown().await;
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert_eq!(early, 0); assert!(ready.is_ok()); assert!(retirement.is_ok()); assert!(shutdown.is_ok());
}

#[tokio::test]
async fn native_renderer_ready_is_single_shot_and_negative_ack_still_closes_the_window() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let generation = owner.generation();
    assert!(timeout(Duration::from_millis(30), registry.action(generation, json!({"kind":"quit"}))).await.is_err());
    assert_eq!(registry.action(generation + 1, json!({"kind":"renderer-ready"})).await, Err(DesktopError::Stale));
    registry.action(generation, json!({"kind":"renderer-ready"})).await.unwrap();
    registry.action(generation, json!({"kind":"renderer-ready"})).await.unwrap();
    let notifications = harness.ui.quit.lock().unwrap().len();
    let request = harness.ui.quit.lock().unwrap()[0].1;
    assert_eq!(registry.action(generation, json!({"kind":"before-quit-failed","request":request+1})).await, Err(DesktopError::Stale));
    registry.action(generation, json!({"kind":"before-quit-failed","request":request})).await.unwrap();
    let finish = desktop.shutdown().await;
    assert_eq!(registry.action(generation, json!({"kind":"before-quit-ready","request":request})).await, Err(DesktopError::Stale));
    assert_eq!(registry.action(generation, json!({"kind":"before-quit-failed","request":request})).await, Err(DesktopError::Stale));
    let destroyed = harness.ui.destroys.load(Ordering::Acquire);
    let current = owner.current();
    let retired = registry.retire().await;
    let shutdown = bridge.shutdown().await;
    assert_eq!(persistent.profile().load_session().unwrap().unwrap().user_id, "owner");
    assert_eq!(bridge.events(generation).await.unwrap_err().code, "closed");
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert_eq!(notifications, 1); assert_eq!(finish, Ok(())); assert_eq!(destroyed, 1); assert!(!current);
    assert_eq!(retired, Ok(())); assert!(shutdown.is_ok());
}

#[tokio::test]
async fn native_deferred_notification_failure_completes_the_pending_quit_instead_of_leaving_it_waiting() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"quit"}))).await.is_err());
    harness.ui.emit_failed.store(true, Ordering::Release);
    let ready = registry.action(owner.generation(), json!({"kind":"renderer-ready"})).await;
    let finish = timeout(Duration::from_millis(100), desktop.shutdown()).await;
    let retired = registry.retire().await;
    let shutdown = bridge.shutdown().await;
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert_eq!(ready, Err(DesktopError::Window)); assert_eq!(finish, Ok(Err(DesktopError::Runtime)));
    assert_eq!(retired, Err(DesktopError::Runtime));
    assert_eq!(shutdown.unwrap_err().code, "desktop-effect-cleanup-incomplete");
}

mod runtime {
    include!("desktop_runtime_tests.rs");
}

#[tokio::test]
async fn visibility_notification_failure_restores_the_only_window_and_remains_a_cleanup_failure() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    harness.ui.emit_failed.store(true, Ordering::Release);
    assert_eq!(registry.action(owner.generation(), json!({"kind":"close"})).await, Err(DesktopError::Window));
    assert!(harness.ui.visible.load(Ordering::Acquire));
    assert_eq!(harness.ui.restores.load(Ordering::Acquire), 1);
    assert_eq!(registry.retire().await, Err(DesktopError::Window));
    assert!(owner.current());
    assert_eq!(bridge.shutdown().await.unwrap_err().code, "desktop-effect-cleanup-incomplete");
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn native_autostart_uses_private_conditional_storage_and_the_original_settings_writer() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let saved = registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await.unwrap();
    assert!(matches!(saved.result, crate::desktop_bridge::Outcome::Saved { settings } if settings.open_at_login));
    assert_eq!(persistent.profile().read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(harness.startup.value.lock().unwrap().as_deref(), Some(r#""C:\Owned Test\private.exe" --minimized"#));
    let native = harness.backends.lock().unwrap()[0].clone();
    assert_eq!(native.replace_autostart("ZABOR", None, None).await, Err(DesktopError::Request));
    assert_eq!(native.replace_autostart(AUTOSTART_VALUE_NAME, None, None).await, Ok(false));
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 1);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(native); drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn queue_submission_failure_never_runs_a_native_effect_or_fabricates_a_finished_cleanup() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    harness.ui.queue_failed.store(true, Ordering::Release);
    assert_eq!(registry.action(owner.generation(), json!({"kind":"restore"})).await, Err(DesktopError::Window));
    assert_eq!(harness.ui.restores.load(Ordering::Acquire), 0);
    assert_eq!(registry.retire().await, Err(DesktopError::Window));
    assert_eq!(harness.ui.retired.load(Ordering::Acquire), 0);
    assert!(owner.current());
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn native_window_effects_allow_reentrant_account_events_without_holding_the_account_mutex() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let account = Arc::downgrade(&bridge);
    *harness.ui.reentrant.lock().unwrap() = Some(Arc::new(move || account.upgrade().is_some_and(|account| account.state.try_lock().is_ok())));
    let restored = registry.action(owner.generation(), json!({"kind":"restore"})).await;
    let retired = registry.retire().await;
    let shutdown = bridge.shutdown().await;
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(matches!(restored, Ok(reply) if reply.result == crate::desktop_bridge::Outcome::Restored));
    assert!(retired.is_ok()); assert!(shutdown.is_ok());
}

#[tokio::test]
async fn exact_original_session_cleanup_joins_an_admitted_native_effect_before_replacement() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let entered = Arc::new(Notify::new()); let signal = entered.clone();
    let (release, waiting) = std::sync::mpsc::channel();
    let running = owner.clone();
    let effect = tokio::task::spawn_blocking(move || running.effect(|| {
        signal.notify_one(); waiting.recv().map_err(|_| DesktopError::Runtime)?; Ok(())
    }));
    entered.notified().await;
    let cleanup = bridge.retire(false, false).unwrap().unwrap();
    assert!(!owner.current());
    assert!(timeout(Duration::from_millis(30), cleanup.wait()).await.is_err());
    assert!(timeout(Duration::from_millis(30), bridge.session(bridge.revision().unwrap())).await.is_err());
    release.send(()).unwrap(); effect.await.unwrap().unwrap(); cleanup.wait().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
    assert!(!replacement.application.stop_token().is_cancelled());
    assert!(matches!(owner.effect(|| Ok(())), Err(DesktopError::Stale)));
    bridge.shutdown().await.unwrap();
    drop(replacement); drop(cleanup); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn aborted_native_effect_is_sticky_in_original_cleanup_without_poisoning_account_admission_mutex() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner.effect::<()>(|| panic!("owned native effect fixture"))));
    assert!(result.is_err());
    assert!(bridge.state.lock().is_ok());
    assert_eq!(owner.effect(|| Ok(())), Err(DesktopError::Runtime));
    let cleanup = bridge.retire(false, false).unwrap().unwrap();
    assert_eq!(cleanup.wait().await.unwrap_err().code, "desktop-effect-cleanup-incomplete");
    assert!(matches!(bridge.session(bridge.revision().unwrap()).await, Err(error) if error.code == "desktop-effect-cleanup-incomplete"));
    assert_eq!(bridge.shutdown().await.unwrap_err().code, "desktop-effect-cleanup-incomplete");
    drop(cleanup); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn a_tray_callback_during_native_preparation_is_retained_without_reentering_the_scope_mutex() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    harness.ui.reentrant_tray.store(true, Ordering::Release);
    registry.action(owner.generation(), json!({"kind":"snapshot"})).await.unwrap();
    until(|| harness.events.lock().unwrap().len() == 1).await;
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn durable_autostart_save_retired_at_final_snapshot_keeps_profile_and_run_value_consistent() {
    for enabled in [true, false] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
        if !enabled {
            registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await.unwrap();
        }
        let scheduled = harness.ui.scheduled.load(Ordering::Acquire);
        harness.ui.held.store(true, Ordering::Release);
        let pending_registry = registry.clone(); let generation = owner.generation();
        let pending = tokio::spawn(async move { pending_registry.action(generation, json!({"kind":"set-auto-launch","enabled":enabled})).await });
        until(|| harness.ui.scheduled.load(Ordering::Acquire) > scheduled).await;
        let durable = persistent.profile().read_settings().unwrap()["nativeDesktop"]["openAtLogin"].clone();
        let cleanup = bridge.retire(false, false).unwrap().unwrap();
        harness.ui.release();
        let result = pending.await.unwrap();
        let stored = harness.startup.value.lock().unwrap().is_some();
        let retirement = registry.retire().await;
        cleanup.wait().await.unwrap(); bridge.shutdown().await.unwrap();
        drop(cleanup); drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
        assert_eq!(durable, json!(enabled));
        assert_eq!(result, Err(DesktopError::Stale));
        assert_eq!(retirement, Ok(()));
        assert_eq!(stored, enabled);
    }
}

#[tokio::test]
async fn autostart_retirement_after_run_mutation_before_profile_admission_rolls_back_only_its_exact_value() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    *harness.startup.value.lock().unwrap() = Some(r#""C:\Owned Test\private.exe" --minimized"#.into());
    let retired = Arc::downgrade(&bridge);
    *harness.startup.after_replace.lock().unwrap() = Some(Box::new(move || {
        retired.upgrade().unwrap().retire(false, false).unwrap();
    }));
    let result = registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await;
    assert_eq!(result, Err(DesktopError::Stale));
    assert!(!owner.preferences().desktop().open_at_login);
    assert_eq!(harness.startup.value.lock().unwrap().as_deref(), Some(r#""C:\Owned Test\private.exe" --minimized"#));
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 2);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    assert_ne!(persistent.profile().read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn durable_autostart_save_snapshot_submission_failure_keeps_both_stores_and_remains_failed() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    harness.ui.queue_failed.store(true, Ordering::Release);
    let result = registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await;
    assert_eq!(result, Err(DesktopError::Window));
    assert_eq!(persistent.profile().read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(harness.startup.value.lock().unwrap().as_deref(), Some(r#""C:\Owned Test\private.exe" --minimized"#));
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 1);
    harness.ui.queue_failed.store(false, Ordering::Release);
    assert_eq!(desktop.action(owner.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Storage));
    assert_eq!(registry.retire().await, Err(DesktopError::Window));
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn dropped_durable_save_observer_and_rebind_wait_for_old_snapshot_without_rolling_back_replacement_data() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile(); let credentials = std::fs::read(profile.root().join("session.enc")).unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let old = registry.bind(owner.clone()).await.unwrap();
    harness.ui.held.store(true, Ordering::Release);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true}))).await.is_err());
    until(|| harness.ui.scheduled.load(Ordering::Acquire) > 0).await;
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    let cleanup = bridge.retire(false, false).unwrap().unwrap(); cleanup.wait().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let next = bridge.desktop_owner().unwrap();
    assert!(next.preferences().desktop().open_at_login);
    assert!(timeout(Duration::from_millis(30), registry.bind(next.clone())).await.is_err());
    assert!(timeout(Duration::from_millis(30), registry.bind(bridge.desktop_owner().unwrap())).await.is_err());
    assert_eq!(harness.backends.lock().unwrap().len(), 1);
    assert_eq!(registry.action(next.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Stale));
    harness.ui.release(); let installed = registry.bind(next.clone()).await.unwrap();
    assert_eq!(harness.backends.lock().unwrap().len(), 2);
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 1);
    assert_eq!(old.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":false})).await, Err(DesktopError::Stale));
    assert!(matches!(owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(false)).await, Err(DesktopError::Stale)));
    assert!(next.current()); assert!(!replacement.application.stop_token().is_cancelled());
    let snapshot = registry.action(next.generation(), json!({"kind":"snapshot"})).await.unwrap();
    assert!(matches!(snapshot.result, crate::desktop_bridge::Outcome::Snapshot { settings } if settings.open_at_login));
    let saved = registry.action(next.generation(), json!({"kind":"set-auto-launch","enabled":false})).await.unwrap();
    assert!(matches!(saved.result, crate::desktop_bridge::Outcome::Saved { settings } if !settings.open_at_login));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    assert!(harness.startup.value.lock().unwrap().is_none());
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 2);
    assert_eq!(std::fs::read(profile.root().join("session.enc")).unwrap(), credentials);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(installed); drop(next); drop(replacement); drop(cleanup); drop(old); drop(registry); drop(harness); drop(owner); drop(profile); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn actual_settings_writer_failure_rolls_back_run_value_and_blocks_later_acceptance_even_after_unlock() {
    use std::os::windows::fs::OpenOptionsExt;
    for conflict in [false, true] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap(); let profile = persistent.profile();
        let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
        let previous = profile.read_settings().unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(profile.root().join("settings.json")).unwrap();
        if conflict {
            let startup = Arc::downgrade(&harness.startup);
            *harness.startup.after_replace.lock().unwrap() = Some(Box::new(move || {
                *startup.upgrade().unwrap().value.lock().unwrap() = Some("foreign-newer-command".into());
            }));
        }
        let result = registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await;
        assert_eq!(result, Err(if conflict { DesktopError::Rollback } else { DesktopError::Storage }));
        assert_eq!(profile.read_settings().unwrap(), previous);
        assert_eq!(harness.startup.value.lock().unwrap().as_deref(), conflict.then_some("foreign-newer-command"));
        assert_eq!(harness.startup.writes.load(Ordering::Acquire), if conflict { 1 } else { 2 });
        drop(held);
        assert_eq!(desktop.action(owner.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Storage));
        assert_eq!(registry.retire().await, Err(if conflict { DesktopError::Rollback } else { DesktopError::Storage }));
        assert!(bridge.shutdown().await.is_err());
        assert_ne!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
        assert!(matches!(owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(false)).await, Err(DesktopError::Stale)));
        drop(desktop); drop(registry); drop(harness); drop(owner); drop(profile); drop(bridge); drop(persistent); root.close().unwrap();
    }
}

#[tokio::test]
async fn retirement_after_original_run_read_rejects_both_mutations_without_any_rollback() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let retired = Arc::downgrade(&bridge);
    *harness.startup.after_read.lock().unwrap() = Some(Box::new(move || {
        retired.upgrade().unwrap().retire(false, false).unwrap();
    }));
    assert_eq!(registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await, Err(DesktopError::Stale));
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 0);
    assert!(!owner.preferences().desktop().open_at_login);
    assert!(harness.startup.value.lock().unwrap().is_none());
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    assert_ne!(persistent.profile().read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn native_rollback_is_joined_before_replacement_desktop_publication_and_conflict_cannot_overwrite_newer_value() {
    for conflict in [false, true] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        let harness = Harness::new(); let registry = harness.registry(); let old = registry.bind(owner.clone()).await.unwrap();
        let entered = Arc::new(Notify::new()); let notify = entered.clone();
        let (release, waiting) = std::sync::mpsc::channel();
        let startup = Arc::downgrade(&harness.startup); let retired = Arc::downgrade(&bridge);
        *harness.startup.after_replace.lock().unwrap() = Some(Box::new(move || {
            *startup.upgrade().unwrap().before_replace.lock().unwrap() = Some(Box::new(move || {
                notify.notify_one(); waiting.recv().unwrap();
            }));
            retired.upgrade().unwrap().retire(false, false).unwrap();
        }));
        let pending_registry = registry.clone(); let generation = owner.generation();
        let pending = tokio::spawn(async move { pending_registry.action(generation, json!({"kind":"set-auto-launch","enabled":true})).await });
        timeout(Duration::from_secs(3), entered.notified()).await.unwrap();
        let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let next = bridge.desktop_owner().unwrap();
        assert!(timeout(Duration::from_millis(30), registry.bind(next.clone())).await.is_err());
        assert_eq!(harness.backends.lock().unwrap().len(), 1);
        if conflict { *harness.startup.value.lock().unwrap() = Some("foreign-newer-command".into()); }
        release.send(()).unwrap();
        assert_eq!(pending.await.unwrap(), Err(if conflict { DesktopError::Rollback } else { DesktopError::Stale }));
        let installed = registry.bind(next.clone()).await;
        if conflict {
            assert!(matches!(installed, Err(DesktopError::Rollback)));
            assert!(matches!(registry.bind(next.clone()).await, Err(DesktopError::Rollback)));
            assert_eq!(harness.backends.lock().unwrap().len(), 1);
            assert_eq!(harness.startup.value.lock().unwrap().as_deref(), Some("foreign-newer-command"));
            assert_eq!(registry.retire().await, Err(DesktopError::Rollback));
        } else {
            assert!(installed.is_ok());
            assert_eq!(harness.backends.lock().unwrap().len(), 2);
            assert!(harness.startup.value.lock().unwrap().is_none());
            registry.retire().await.unwrap();
        }
        assert!(next.current()); assert!(!replacement.application.stop_token().is_cancelled());
        assert!(!next.preferences().desktop().open_at_login);
        bridge.shutdown().await.unwrap();
        drop(installed); drop(next); drop(replacement); drop(old); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    }
}

#[tokio::test]
async fn autostart_saved_snapshot_precedes_retirement_and_fresh_owner_can_change_the_same_durable_profile() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let old = registry.bind(owner.clone()).await.unwrap();
    let saved = registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":true})).await.unwrap();
    assert_eq!(saved.generation, owner.generation());
    assert!(matches!(saved.result, crate::desktop_bridge::Outcome::Saved { settings } if settings.open_at_login));
    bridge.retire(false, false).unwrap().unwrap().wait().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let next = bridge.desktop_owner().unwrap();
    let installed = registry.bind(next.clone()).await.unwrap();
    assert!(next.preferences().desktop().open_at_login);
    assert_eq!(old.action(owner.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Stale));
    let saved = registry.action(next.generation(), json!({"kind":"set-auto-launch","enabled":false})).await.unwrap();
    assert_eq!(saved.generation, next.generation());
    assert!(matches!(saved.result, crate::desktop_bridge::Outcome::Saved { settings } if !settings.open_at_login));
    assert_eq!(persistent.profile().read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    assert!(harness.startup.value.lock().unwrap().is_none());
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(installed); drop(next); drop(replacement); drop(old); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn retired_session_writer_compensates_only_its_unaccepted_save_and_failure_blocks_replacement() {
    use std::os::windows::fs::OpenOptionsExt;
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap(); let profile = persistent.profile();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(profile.root().join("settings.json")).unwrap();
    let pending_registry = registry.clone(); let generation = owner.generation();
    let pending = tokio::spawn(async move { pending_registry.action(generation, json!({"kind":"set-auto-launch","enabled":true})).await });
    until(|| owner.preferences().desktop().open_at_login).await;
    let cleanup = bridge.retire(false, false).unwrap().unwrap();
    assert_eq!(pending.await.unwrap(), Err(DesktopError::Storage));
    assert!(!owner.preferences().desktop().open_at_login);
    assert!(harness.startup.value.lock().unwrap().is_none());
    drop(held);
    assert!(cleanup.wait().await.is_err());
    assert!(bridge.session(bridge.revision().unwrap()).await.is_err());
    assert_ne!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(registry.retire().await, Err(DesktopError::Storage));
    assert!(bridge.shutdown().await.is_err());
    drop(cleanup); drop(desktop); drop(registry); drop(harness); drop(owner); drop(profile); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn external_links_wait_for_native_effect_and_rejection_never_poisons_settings_or_cleanup() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    for url in ["file:///C:/private", "https://user:password@example.com", "https:example.com"] {
        assert_eq!(registry.action(owner.generation(), json!({"kind":"open-external","url":url})).await.unwrap().result,
            crate::desktop_bridge::Outcome::ExternalOpened { opened: false });
    }
    assert!(harness.ui.external.lock().unwrap().is_empty());
    assert_eq!(registry.action(owner.generation(), json!({"kind":"open-external","url":"https://example.com/","extra":true})).await, Err(DesktopError::Request));
    let scheduled = harness.ui.scheduled.load(Ordering::Acquire);
    harness.ui.held.store(true, Ordering::Release);
    let generation = owner.generation();
    let pending_registry = registry.clone();
    let pending = tokio::spawn(async move { pending_registry.action(generation, json!({"kind":"open-external","url":"HTTPS://example.com/a?x=1&y=2"})).await });
    until(|| harness.ui.scheduled.load(Ordering::Acquire) > scheduled).await;
    assert!(!pending.is_finished());
    assert!(harness.ui.external.lock().unwrap().is_empty());
    harness.ui.release();
    assert_eq!(pending.await.unwrap().unwrap().result, crate::desktop_bridge::Outcome::ExternalOpened { opened: true });
    assert_eq!(harness.ui.external.lock().unwrap().as_slice(), &["https://example.com/a?x=1&y=2"]);
    harness.ui.external_opened.store(false, Ordering::Release);
    assert_eq!(registry.action(generation, json!({"kind":"open-external","url":"https://example.com/"})).await.unwrap().result,
        crate::desktop_bridge::Outcome::ExternalOpened { opened: false });
    assert!(matches!(registry.action(generation, json!({"kind":"snapshot"})).await.unwrap().result, crate::desktop_bridge::Outcome::Snapshot { .. }));
    assert_eq!(harness.startup.writes.load(Ordering::Acquire), 0);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn retiring_queued_external_effect_retains_callback_but_never_opens_for_revoked_owner() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    let scheduled = harness.ui.scheduled.load(Ordering::Acquire);
    harness.ui.held.store(true, Ordering::Release);
    let generation = owner.generation();
    let pending_registry = registry.clone();
    let pending = tokio::spawn(async move { pending_registry.action(generation, json!({"kind":"open-external","url":"https://example.com/"})).await });
    until(|| harness.ui.scheduled.load(Ordering::Acquire) > scheduled).await;
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    assert!(!pending.is_finished());
    harness.ui.release();
    assert_eq!(pending.await.unwrap(), Err(DesktopError::Stale));
    assert!(harness.ui.external.lock().unwrap().is_empty());
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn dropping_external_waiter_keeps_one_dispatch_and_before_quit_joins_it() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry(); let desktop = registry.bind(owner.clone()).await.unwrap();
    registry.action(owner.generation(), json!({"kind":"renderer-ready"})).await.unwrap();
    let scheduled = harness.ui.scheduled.load(Ordering::Acquire);
    harness.ui.held.store(true, Ordering::Release);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"open-external","url":"https://example.com/"}))).await.is_err());
    until(|| harness.ui.scheduled.load(Ordering::Acquire) > scheduled).await;
    assert_eq!(registry.action(owner.generation(), json!({"kind":"open-external","url":"https://other.example/"})).await, Err(DesktopError::Busy));
    let generation = owner.generation();
    let closing_registry = registry.clone();
    let closing = tokio::spawn(async move { closing_registry.action(generation, json!({"kind":"quit"})).await });
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!closing.is_finished());
    assert!(harness.ui.external.lock().unwrap().is_empty());
    harness.ui.release();
    until(|| !harness.ui.quit.lock().unwrap().is_empty()).await;
    assert!(!closing.is_finished());
    assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 0);
    let request = harness.ui.quit.lock().unwrap()[0].1;
    registry.action(generation, json!({"kind":"before-quit-ready","request":request})).await.unwrap();
    assert_eq!(closing.await.unwrap().unwrap().result, crate::desktop_bridge::Outcome::Closed);
    assert_eq!(harness.ui.external.lock().unwrap().as_slice(), &["https://example.com/"]);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}
