use super::*;
use crate::desktop_bridge::Outcome;
use crate::desktop_runtime::Runtime;

#[tokio::test]
async fn desktop_runtime_logout_rebind_uses_original_account_and_refuses_old_actions() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let old = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry();
    let runtime = Runtime::new(bridge.clone(), registry.clone(), harness.ui.clone()).unwrap();
    assert_eq!(runtime.state().await.unwrap().generation, Some(old.generation()));
    assert_eq!(runtime.action(old.generation()+1, json!({"kind":"restore"})).await, Err(DesktopError::Stale));
    assert_eq!(runtime.action(old.generation(), json!({"kind":"restore","extra":true})).await, Err(DesktopError::Request));
    assert_eq!(runtime.logout().await.map_err(|error| error.value()).unwrap(), json!({"closed":true}));
    assert_eq!(runtime.state().await.unwrap().generation, None);
    assert!(registry.owner().unwrap().is_none());
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
    let next = bridge.desktop_owner().unwrap();
    assert_eq!(runtime.state().await.unwrap().generation, Some(next.generation()));
    assert_eq!(runtime.action(old.generation(), json!({"kind":"quit"})).await, Err(DesktopError::Stale));
    assert_eq!(runtime.close(false).await, Ok(Outcome::Hidden));
    assert!(next.current()); assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 0);
    runtime.shutdown().await.unwrap();
    drop(replacement); drop(next); drop(old); drop(runtime); drop(registry); drop(harness); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn desktop_runtime_dropped_logout_joins_held_scope_cleanup_and_blocks_new_desktop_publication() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry();
    let runtime = Runtime::new(bridge.clone(), registry.clone(), harness.ui.clone()).unwrap();
    runtime.state().await.unwrap();
    harness.ui.held.store(true, Ordering::Release);
    assert!(timeout(Duration::from_millis(30), runtime.action(owner.generation(), json!({"kind":"restore"}))).await.is_err());
    assert!(timeout(Duration::from_millis(30), runtime.logout()).await.is_err());
    assert!(timeout(Duration::from_millis(30), runtime.logout()).await.is_err());
    let replacement = {
        let joined = runtime.logout();
        tokio::pin!(joined);
        assert!(timeout(Duration::from_millis(30), &mut joined).await.is_err());
        until(|| bridge.state.lock().unwrap().current.is_none()).await;
        let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert_eq!(runtime.state().await, Err(DesktopError::Busy));
        assert_eq!(harness.backends.lock().unwrap().len(), 1);
        harness.ui.release();
        joined.await.map_err(|error| error.value()).unwrap();
        replacement
    };
    let next = bridge.desktop_owner().unwrap();
    assert_eq!(runtime.state().await.unwrap().generation, Some(next.generation()));
    assert!(next.current()); assert!(!replacement.application.stop_token().is_cancelled());
    assert_eq!(harness.ui.restores.load(Ordering::Acquire), 0);
    assert_eq!(harness.ui.retired.load(Ordering::Acquire), 1);
    runtime.shutdown().await.unwrap();
    drop(replacement); drop(next); drop(owner); drop(runtime); drop(registry); drop(harness); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn desktop_runtime_unbound_close_is_retained_single_shot_and_waits_for_observed_destruction() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let harness = Harness::new(); let registry = harness.registry();
    let runtime = Runtime::new(bridge.clone(), registry.clone(), harness.ui.clone()).unwrap();
    runtime.state().await.unwrap(); runtime.logout().await.map_err(|error| error.value()).unwrap();
    harness.ui.observe_destroy.store(false, Ordering::Release);
    assert!(timeout(Duration::from_millis(30), runtime.close(false)).await.is_err());
    assert!(timeout(Duration::from_millis(30), runtime.close(true)).await.is_err());
    assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 1);
    assert_eq!(harness.ui.quit.lock().unwrap().len(), 0);
    assert!(bridge.state.lock().unwrap().closed);
    harness.ui.destroyed.send_replace(true);
    assert_eq!(runtime.close(true).await, Ok(Outcome::Closed));
    assert_eq!(runtime.close(false).await, Ok(Outcome::Closed));
    assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 1);
    runtime.shutdown().await.unwrap();
    drop(runtime); drop(registry); drop(harness); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn desktop_runtime_unbound_authority_refuses_a_replacement_and_foreign_registry_owner() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let harness = Harness::new(); let registry = harness.registry();
    let runtime = Runtime::new(bridge.clone(), registry.clone(), harness.ui.clone()).unwrap();
    runtime.state().await.unwrap(); runtime.logout().await.map_err(|error| error.value()).unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap(); let owner = bridge.desktop_owner().unwrap();
    assert_eq!(bridge.shutdown_desktop_window(None).await, Err(DesktopError::Stale));
    assert!(owner.current()); assert_eq!(harness.ui.destroys.load(Ordering::Acquire), 0);
    runtime.state().await.unwrap();
    let (foreign, foreign_persistent, foreign_root) = persistent_profile_fixture().await;
    let foreign = Arc::new(foreign); let foreign_owner = foreign.desktop_owner().unwrap();
    assert_eq!(registry.unbind(foreign_owner.clone()).await, Err(DesktopError::Owner));
    assert!(registry.owner().unwrap().unwrap().same_session(&owner));
    foreign.shutdown().await.unwrap(); runtime.shutdown().await.unwrap();
    drop(foreign_owner); drop(foreign); drop(foreign_persistent); foreign_root.close().unwrap();
    drop(replacement); drop(owner); drop(runtime); drop(registry); drop(harness); drop(bridge); drop(persistent); root.close().unwrap();
}

#[tokio::test]
async fn desktop_runtime_logout_preserves_the_original_account_error_dto() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let harness = Harness::new(); let registry = harness.registry();
    let runtime = Runtime::new(bridge.clone(), registry.clone(), harness.ui.clone()).unwrap();
    runtime.state().await.unwrap(); runtime.shutdown().await.unwrap();
    let original = serde_json::to_value(bridge.logout().await.unwrap_err()).unwrap();
    let error = runtime.logout().await.err().unwrap().value();
    assert_eq!(error, original); assert_eq!(error["code"], "closed");
    drop(runtime); drop(registry); drop(harness); drop(bridge); drop(persistent); root.close().unwrap();
}
