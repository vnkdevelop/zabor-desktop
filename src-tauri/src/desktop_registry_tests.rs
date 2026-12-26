use super::*;
use crate::desktop_bridge::{Backend, Error as DesktopError, SettingsOwner, Work, AUTOSTART_VALUE_NAME};
use crate::desktop_registry::{BackendFactory, Lease, Registry};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tokio::sync::oneshot;
use tokio::time::timeout;

#[derive(Default)]
struct Controls {
    leases: Mutex<Vec<Arc<Lease>>>,
    factories: AtomicUsize,
    values: Mutex<BTreeMap<String, String>>,
    read_gate: Mutex<Option<oneshot::Receiver<()>>>,
    reads: AtomicUsize,
    hide_gate: Mutex<Option<oneshot::Receiver<()>>>,
    restore_gate: Mutex<Option<oneshot::Receiver<()>>>,
    replace_gate: Mutex<Option<oneshot::Receiver<()>>>,
    rollback_gate: Mutex<Option<oneshot::Receiver<()>>>,
    ack_gate: Mutex<Option<oneshot::Receiver<()>>>,
    hides: AtomicUsize,
    restores: AtomicUsize,
    replacements: AtomicUsize,
    rollbacks: AtomicUsize,
    acks: AtomicUsize,
    hidden: AtomicUsize,
    restored: AtomicUsize,
    notified: AtomicUsize,
    finished: AtomicUsize,
    retired: AtomicUsize,
    fail_rollback: AtomicBool,
    fail_retire: AtomicBool,
}

struct Platform {
    lease: Arc<Lease>,
    controls: Arc<Controls>,
}

impl Backend for Platform {
    fn autostart_command(&self, name: &'static str) -> Work<Option<String>> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        let gate = controls.read_gate.lock().unwrap().take();
        Box::pin(async move {
            controls.reads.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| DesktopError::Registry)?; }
            lease.current(|| Ok(controls.values.lock().unwrap().get(name).cloned()))
        })
    }
    fn replace_autostart(&self, name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        let gate = controls.replace_gate.lock().unwrap().take();
        Box::pin(async move {
            let changed = lease.current(|| Ok(compare_exchange(&controls, name, expected, replacement)))?;
            controls.replacements.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| DesktopError::Registry)?; }
            Ok(changed)
        })
    }
    fn rollback_autostart(&self, name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        let gate = controls.rollback_gate.lock().unwrap().take();
        Box::pin(async move {
            controls.rollbacks.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| DesktopError::Registry)?; }
            lease.cleanup(|| {
                if controls.fail_rollback.load(Ordering::Acquire) { return Err(DesktopError::Registry); }
                Ok(compare_exchange(&controls, name, expected, replacement))
            })
        })
    }
    fn tray_ready(&self) -> Work<bool> {
        let lease = self.lease.clone();
        Box::pin(async move { lease.current(|| Ok(true)) })
    }
    fn hide(&self) -> Work<()> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        let gate = controls.hide_gate.lock().unwrap().take();
        Box::pin(async move {
            controls.hides.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| DesktopError::Window)?; }
            lease.current(|| { controls.hidden.fetch_add(1, Ordering::AcqRel); Ok(()) })
        })
    }
    fn restore(&self) -> Work<()> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        let gate = controls.restore_gate.lock().unwrap().take();
        Box::pin(async move {
            controls.restores.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| DesktopError::Window)?; }
            lease.current(|| { controls.restored.fetch_add(1, Ordering::AcqRel); Ok(()) })
        })
    }
    fn before_quit(&self, _generation: u32) -> Work<()> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        Box::pin(async move {
            lease.current(|| { controls.notified.fetch_add(1, Ordering::AcqRel); Ok(()) })?;
            lease.retired().cancelled().await;
            Err(DesktopError::Stale)
        })
    }
    fn before_quit_ready(&self, _generation: u32, _request: u32) -> Work<()> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        let gate = controls.ack_gate.lock().unwrap().take();
        Box::pin(async move {
            controls.acks.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| DesktopError::Window)?; }
            lease.current(|| Ok(()))
        })
    }
    fn finish(&self) -> Work<()> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        Box::pin(async move { lease.terminal(|| { controls.finished.fetch_add(1, Ordering::AcqRel); Ok(()) }) })
    }
    fn retire(&self) -> Work<()> {
        let lease = self.lease.clone(); let controls = self.controls.clone();
        Box::pin(async move { lease.cleanup(|| {
            controls.retired.fetch_add(1, Ordering::AcqRel);
            if controls.fail_retire.load(Ordering::Acquire) { Err(DesktopError::Window) } else { Ok(()) }
        }) })
    }
}

fn compare_exchange(controls: &Controls, name: &'static str, expected: Option<String>, replacement: Option<String>) -> bool {
    assert_eq!(name, AUTOSTART_VALUE_NAME);
    let mut values = controls.values.lock().unwrap();
    if values.get(name) != expected.as_ref() { return false; }
    if let Some(value) = replacement { values.insert(name.into(), value); } else { values.remove(name); }
    true
}

fn registry(controls: Arc<Controls>) -> Arc<Registry> {
    let factory: Arc<BackendFactory> = Arc::new(move |lease| {
        controls.factories.fetch_add(1, Ordering::AcqRel);
        controls.leases.lock().unwrap().push(lease.clone());
        Ok(Arc::new(Platform { lease, controls: controls.clone() }))
    });
    Registry::new(std::path::Path::new(r"C:\Owned Test\private.exe"), factory).unwrap()
}

async fn started(counter: &AtomicUsize) {
    timeout(Duration::from_secs(3), async {
        while counter.load(Ordering::Acquire) == 0 { tokio::task::yield_now().await; }
    }).await.unwrap();
}

#[tokio::test]
async fn registry_reuses_exact_owner_and_retirement_never_closes_the_current_account() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let first = registry.bind(owner.clone()).await.unwrap();
    let identical = registry.bind(bridge.desktop_owner().unwrap()).await.unwrap();
    assert!(Arc::ptr_eq(&first, &identical));
    assert_eq!(controls.factories.load(Ordering::Acquire), 1);
    registry.retire().await.unwrap(); registry.retire().await.unwrap();
    assert!(owner.current());
    assert!(!bridge.state.lock().unwrap().closed);
    assert_eq!(controls.retired.load(Ordering::Acquire), 1);
    assert_eq!(controls.finished.load(Ordering::Acquire), 0);
    assert_eq!(controls.leases.lock().unwrap()[0].current(|| Ok(())), Err(DesktopError::Stale));
    assert_eq!(controls.leases.lock().unwrap()[0].cleanup(|| Ok(())), Err(DesktopError::Stale));
    bridge.shutdown().await.unwrap();
    drop(identical); drop(first); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn registry_unbind_after_same_session_rebind_drains_the_new_binding_not_the_old_receipt() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let first = registry.bind(owner.clone()).await.unwrap();
    registry.unbind(owner.clone()).await.unwrap();
    let second = registry.bind(owner.clone()).await.unwrap();
    registry.unbind(owner.clone()).await.unwrap();
    let detached = registry.owner().unwrap().is_none();
    let retired = controls.retired.load(Ordering::Acquire);
    let stale = second.action(owner.generation(), json!({"kind":"restore"})).await;
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(second); drop(first); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(detached); assert_eq!(retired, 2); assert_eq!(stale, Err(DesktopError::Stale));
}

#[tokio::test]
async fn registry_dropped_unbind_and_retirement_join_held_effect_without_account_shutdown() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    let (release, gate) = oneshot::channel(); *controls.restore_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"restore"}))).await.is_err());
    started(&controls.restores).await;
    assert!(timeout(Duration::from_millis(30), registry.unbind(owner.clone())).await.is_err());
    assert!(timeout(Duration::from_millis(30), registry.unbind(owner.clone())).await.is_err());
    assert!(matches!(registry.bind(owner.clone()).await, Err(DesktopError::Busy)));
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    assert!(owner.current()); assert!(registry.owner().is_err());
    release.send(()).unwrap(); registry.retire().await.unwrap();
    assert_eq!(controls.restored.load(Ordering::Acquire), 0);
    assert_eq!(controls.retired.load(Ordering::Acquire), 1);
    assert_eq!(controls.finished.load(Ordering::Acquire), 0); assert!(owner.current());
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn registry_unbind_revokes_unpublished_recovery_and_preserves_sticky_retirement_failure() {
    for failed in [false, true] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
        controls.fail_retire.store(failed, Ordering::Release);
        let (release, gate) = oneshot::channel(); *controls.read_gate.lock().unwrap() = Some(gate);
        assert!(timeout(Duration::from_millis(30), registry.bind(owner.clone())).await.is_err());
        started(&controls.reads).await;
        assert!(timeout(Duration::from_millis(30), registry.unbind(owner.clone())).await.is_err());
        release.send(()).unwrap();
        let result = registry.unbind(owner.clone()).await;
        if failed {
            assert_eq!(result, Err(DesktopError::Window));
            assert!(matches!(registry.bind(owner.clone()).await, Err(DesktopError::Window)));
            assert_eq!(registry.retire().await, Err(DesktopError::Window));
        } else { result.unwrap(); registry.retire().await.unwrap(); }
        assert_eq!(controls.replacements.load(Ordering::Acquire), 0);
        assert!(owner.current()); bridge.shutdown().await.unwrap();
        drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    }
}

#[tokio::test]
async fn registry_retirement_revokes_and_joins_unpublished_recovery_without_mutating_run_or_closing_account() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(true)).await.unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let (release, gate) = oneshot::channel(); *controls.read_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.bind(owner.clone())).await.is_err());
    started(&controls.reads).await;
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    release.send(()).unwrap();
    let retirement = registry.retire().await;
    let replacements = controls.replacements.load(Ordering::Acquire);
    let unchanged = controls.values.lock().unwrap().is_empty();
    let current = owner.current();
    bridge.shutdown().await.unwrap();
    drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(retirement.is_ok()); assert_eq!(replacements, 0); assert!(unchanged); assert!(current);
}

#[tokio::test]
async fn retiring_a_held_hide_revokes_its_effect_and_does_not_use_account_shutdown_as_a_drain() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    let (release, gate) = oneshot::channel(); *controls.hide_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"close"}))).await.is_err());
    started(&controls.hides).await;
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    assert!(owner.current());
    release.send(()).unwrap();
    registry.retire().await.unwrap();
    assert_eq!(controls.hidden.load(Ordering::Acquire), 0);
    assert_eq!(controls.finished.load(Ordering::Acquire), 0);
    assert!(owner.current());
    assert_eq!(desktop.action(owner.generation(), json!({"kind":"quit"})).await, Err(DesktopError::Stale));
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn dropped_rebind_waiter_retains_the_old_restore_and_coalesces_only_the_exact_next_owner() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let old = registry.bind(owner.clone()).await.unwrap();
    let (release, gate) = oneshot::channel(); *controls.restore_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"restore"}))).await.is_err());
    started(&controls.restores).await;
    bridge.logout().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let next = bridge.desktop_owner().unwrap();
    assert!(timeout(Duration::from_millis(30), registry.bind(next.clone())).await.is_err());
    assert!(timeout(Duration::from_millis(30), registry.bind(bridge.desktop_owner().unwrap())).await.is_err());
    assert_eq!(controls.factories.load(Ordering::Acquire), 1);
    assert_eq!(registry.action(next.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Stale));
    release.send(()).unwrap();
    let installed = registry.bind(next.clone()).await.unwrap();
    assert_eq!(controls.factories.load(Ordering::Acquire), 2);
    assert_eq!(controls.restored.load(Ordering::Acquire), 0);
    assert_eq!(old.action(owner.generation(), json!({"kind":"restore"})).await, Err(DesktopError::Stale));
    assert!(next.current()); assert!(!replacement.application.stop_token().is_cancelled());
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(installed); drop(next); drop(replacement); drop(old); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn registry_waits_for_exact_old_rollback_before_binding_and_keeps_rollback_failure_sticky() {
    for fail in [false, true] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
        controls.values.lock().unwrap().insert("ZABOR".into(), "stable-unchanged".into());
        owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(true)).await.unwrap();
        controls.values.lock().unwrap().insert(AUTOSTART_VALUE_NAME.into(), r#""C:\Owned Test\private.exe" --minimized"#.into());
        controls.fail_rollback.store(fail, Ordering::Release);
        let old = registry.bind(owner.clone()).await.unwrap();
        let (replace_release, gate) = oneshot::channel(); *controls.replace_gate.lock().unwrap() = Some(gate);
        let (rollback_release, gate) = oneshot::channel(); *controls.rollback_gate.lock().unwrap() = Some(gate);
        assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"set-auto-launch","enabled":false}))).await.is_err());
        started(&controls.replacements).await;
        bridge.logout().await.unwrap(); let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let next = bridge.desktop_owner().unwrap();
        assert!(timeout(Duration::from_millis(30), registry.bind(next.clone())).await.is_err());
        replace_release.send(()).unwrap(); started(&controls.rollbacks).await;
        assert!(timeout(Duration::from_millis(30), registry.bind(next.clone())).await.is_err());
        assert_eq!(controls.factories.load(Ordering::Acquire), 1);
        rollback_release.send(()).unwrap();
        let installed = registry.bind(next.clone()).await;
        if fail {
            assert!(matches!(installed, Err(DesktopError::Rollback)));
            assert!(matches!(registry.bind(next.clone()).await, Err(DesktopError::Rollback)));
            assert_eq!(registry.retire().await, Err(DesktopError::Rollback));
            assert_eq!(controls.factories.load(Ordering::Acquire), 1);
        } else {
            assert!(installed.is_ok());
            assert_eq!(controls.values.lock().unwrap()[AUTOSTART_VALUE_NAME], r#""C:\Owned Test\private.exe" --minimized"#);
            registry.retire().await.unwrap();
        }
        assert_eq!(controls.values.lock().unwrap()["ZABOR"], "stable-unchanged");
        assert!(next.current()); assert!(!replacement.application.stop_token().is_cancelled());
        bridge.shutdown().await.unwrap();
        drop(installed); drop(next); drop(replacement); drop(old); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    }
}

#[tokio::test]
async fn registry_retirement_releases_before_quit_but_joins_a_dropped_acknowledgement() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"quit"}))).await.is_err());
    started(&controls.notified).await;
    let (release, gate) = oneshot::channel(); *controls.ack_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"before-quit-ready","request":1}))).await.is_err());
    started(&controls.acks).await;
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    assert!(owner.current()); assert_eq!(controls.finished.load(Ordering::Acquire), 0);
    release.send(()).unwrap(); registry.retire().await.unwrap();
    assert!(owner.current()); assert_eq!(controls.finished.load(Ordering::Acquire), 0);
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn stale_target_and_distinct_pending_rebinds_never_publish_or_overwrite_a_newer_owner() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let old = registry.bind(owner.clone()).await.unwrap();
    let (release, gate) = oneshot::channel(); *controls.restore_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"restore"}))).await.is_err()); started(&controls.restores).await;
    bridge.logout().await.unwrap(); let second = bridge.session(bridge.revision().unwrap()).await.unwrap(); let stale = bridge.desktop_owner().unwrap();
    assert!(timeout(Duration::from_millis(30), registry.bind(stale.clone())).await.is_err());
    bridge.logout().await.unwrap(); let third = bridge.session(bridge.revision().unwrap()).await.unwrap(); let current = bridge.desktop_owner().unwrap();
    assert!(matches!(registry.bind(current.clone()).await, Err(DesktopError::Busy)));
    release.send(()).unwrap();
    assert!(matches!(registry.bind(stale.clone()).await, Err(DesktopError::Stale)));
    let installed = registry.bind(current.clone()).await.unwrap();
    assert_eq!(controls.factories.load(Ordering::Acquire), 2);
    assert!(current.current()); assert!(!third.application.stop_token().is_cancelled());
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(installed); drop(current); drop(third); drop(stale); drop(second); drop(old); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn backend_retirement_failure_prevents_rebinding_without_closing_the_replacement_account() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let old = registry.bind(owner.clone()).await.unwrap();
    controls.fail_retire.store(true, Ordering::Release);
    bridge.logout().await.unwrap(); let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let next = bridge.desktop_owner().unwrap();
    assert!(matches!(registry.bind(next.clone()).await, Err(DesktopError::Window)));
    assert!(matches!(registry.bind(next.clone()).await, Err(DesktopError::Window)));
    assert_eq!(registry.retire().await, Err(DesktopError::Window));
    assert_eq!(controls.factories.load(Ordering::Acquire), 1);
    assert!(next.current()); assert!(!replacement.application.stop_token().is_cancelled());
    bridge.shutdown().await.unwrap();
    drop(next); drop(replacement); drop(old); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn pending_acknowledgements_coalesce_exact_requests_and_refuse_distinct_concurrent_requests() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"quit"}))).await.is_err()); started(&controls.notified).await;
    let (release, gate) = oneshot::channel(); *controls.ack_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"before-quit-ready","request":1}))).await.is_err()); started(&controls.acks).await;
    let duplicate = timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"before-quit-ready","request":1}))).await;
    let distinct = registry.action(owner.generation(), json!({"kind":"before-quit-ready","request":2})).await;
    let calls = controls.acks.load(Ordering::Acquire);
    assert!(timeout(Duration::from_millis(30), registry.retire()).await.is_err());
    release.send(()).unwrap(); registry.retire().await.unwrap();
    bridge.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(duplicate.is_err());
    assert_eq!(distinct, Err(DesktopError::Busy));
    assert_eq!(calls, 1);
}

#[tokio::test]
async fn dropping_the_process_registry_revokes_and_retains_old_native_effect_cleanup() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    let lease = controls.leases.lock().unwrap()[0].clone();
    let (release, gate) = oneshot::channel(); *controls.restore_gate.lock().unwrap() = Some(gate);
    assert!(timeout(Duration::from_millis(30), registry.action(owner.generation(), json!({"kind":"restore"}))).await.is_err()); started(&controls.restores).await;
    drop(registry);
    let revoked = lease.retired().is_cancelled();
    release.send(()).unwrap();
    timeout(Duration::from_secs(3), lease.wait_for_retirement()).await.unwrap().unwrap();
    assert!(owner.current());
    assert_eq!(controls.restored.load(Ordering::Acquire), 0);
    assert_eq!(controls.finished.load(Ordering::Acquire), 0);
    assert_eq!(desktop.action(owner.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Stale));
    bridge.shutdown().await.unwrap();
    drop(lease); drop(desktop); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(revoked);
}

#[tokio::test]
async fn backend_finish_requires_exact_successful_process_cleanup_and_is_not_replayed_by_registry_retirement() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    let lease = controls.leases.lock().unwrap()[0].clone();
    assert_eq!(lease.terminal(|| Ok(())), Err(DesktopError::Stale));
    desktop.shutdown().await.unwrap(); desktop.shutdown().await.unwrap();
    assert!(!owner.current()); assert!(owner.terminal_authority());
    assert_eq!(controls.finished.load(Ordering::Acquire), 1);
    assert_eq!(lease.terminal(|| Ok(())), Err(DesktopError::Stale));
    assert!(matches!(registry.bind(owner.clone()).await, Err(DesktopError::Stale)));
    registry.retire().await.unwrap(); registry.retire().await.unwrap();
    assert_eq!(controls.finished.load(Ordering::Acquire), 1);
    assert_eq!(controls.retired.load(Ordering::Acquire), 1);
    bridge.shutdown().await.unwrap();
    drop(lease); drop(desktop); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn retirement_during_backend_preparation_discards_the_unpublished_scope_before_a_new_binding() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let controls = Arc::new(Controls::default());
    let account = bridge.clone(); let events = controls.clone();
    let factory: Arc<BackendFactory> = Arc::new(move |lease| {
        let count = events.factories.fetch_add(1, Ordering::AcqRel);
        events.leases.lock().unwrap().push(lease.clone());
        if count == 0 { account.retire(false, false).unwrap(); }
        Ok(Arc::new(Platform { lease, controls: events.clone() }))
    });
    let registry = Registry::new(std::path::Path::new(r"C:\Owned Test\private.exe"), factory).unwrap();
    assert!(matches!(registry.bind(owner.clone()).await, Err(DesktopError::Stale)));
    assert_eq!(controls.retired.load(Ordering::Acquire), 1);
    assert_eq!(registry.action(owner.generation(), json!({"kind":"snapshot"})).await, Err(DesktopError::Stale));
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let current = bridge.desktop_owner().unwrap();
    let installed = registry.bind(current.clone()).await.unwrap();
    assert_eq!(controls.factories.load(Ordering::Acquire), 2);
    assert!(current.current()); assert!(!replacement.application.stop_token().is_cancelled());
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap();
    drop(installed); drop(current); drop(replacement); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn a_foreign_original_account_with_the_same_generation_cannot_rebind_the_process_registry() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let (foreign, foreign_persistent, foreign_root) = persistent_profile_fixture().await;
    let foreign = Arc::new(foreign); let foreign_owner = foreign.desktop_owner().unwrap();
    assert_eq!(owner.generation(), foreign_owner.generation());
    let controls = Arc::new(Controls::default()); let registry = registry(controls.clone());
    let desktop = registry.bind(owner.clone()).await.unwrap();
    assert!(matches!(registry.bind(foreign_owner.clone()).await, Err(DesktopError::Owner)));
    assert_eq!(controls.factories.load(Ordering::Acquire), 1);
    assert!(owner.current()); assert!(foreign_owner.current());
    assert_eq!(controls.retired.load(Ordering::Acquire), 0);
    registry.retire().await.unwrap(); bridge.shutdown().await.unwrap(); foreign.shutdown().await.unwrap();
    drop(desktop); drop(registry); drop(controls); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    drop(foreign_owner); drop(foreign); drop(foreign_persistent); foreign_root.close().unwrap();
}
