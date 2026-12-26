use super::*;
use crate::desktop_bridge::{Backend, Bridge as DesktopBridge, Error as DesktopError, PreferenceChange, SettingsOwner, Work};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::timeout;

#[derive(Default)]
struct Platform {
    hidden: Arc<AtomicUsize>,
    notified: Arc<AtomicUsize>,
    finished: Arc<AtomicUsize>,
}

impl Backend for Platform {
    fn autostart_command(&self, _name: &'static str) -> Work<Option<String>> { Box::pin(async { Ok(None) }) }
    fn replace_autostart(&self, _name: &'static str, _expected: Option<String>, _replacement: Option<String>) -> Work<bool> {
        Box::pin(async { Err(DesktopError::Registry) })
    }
    fn tray_ready(&self) -> Work<bool> { Box::pin(async { Ok(false) }) }
    fn hide(&self) -> Work<()> {
        let count = self.hidden.clone();
        Box::pin(async move { count.fetch_add(1, Ordering::AcqRel); Ok(()) })
    }
    fn restore(&self) -> Work<()> { Box::pin(async { Ok(()) }) }
    fn before_quit(&self, _generation: u32) -> Work<()> {
        let count = self.notified.clone();
        Box::pin(async move { count.fetch_add(1, Ordering::AcqRel); Ok(()) })
    }
    fn before_quit_ready(&self, _generation: u32, _request: u32) -> Work<()> { Box::pin(async { Err(DesktopError::Stale) }) }
    fn finish(&self) -> Work<()> {
        let count = self.finished.clone();
        Box::pin(async move { count.fetch_add(1, Ordering::AcqRel); Ok(()) })
    }
    fn retire(&self) -> Work<()> { Box::pin(async { Ok(()) }) }
}

#[tokio::test]
async fn desktop_binding_uses_the_exact_original_session_preferences_profile_and_terminal_cleanup() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let credentials = std::fs::read(profile.root().join("session.enc")).unwrap();
    assert_eq!(owner.generation(), session.generation);
    assert!(Arc::ptr_eq(owner.preferences(), &session.application.audio_preferences));
    assert!(Arc::ptr_eq(owner.profile(), &profile));
    let platform = Arc::new(Platform::default());
    let desktop = DesktopBridge::new(owner.generation(), std::path::Path::new(r"C:\Owned Test\private.exe"), owner.clone(), platform.clone()).unwrap();
    let saved = desktop.action(owner.generation(), json!({"kind":"set-minimize-to-tray","enabled":false})).await.unwrap();
    assert!(matches!(saved.result, crate::desktop_bridge::Outcome::Saved { settings } if !settings.minimize_to_tray));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["minimizeToTray"], false);
    desktop.shutdown().await.unwrap();
    desktop.shutdown().await.unwrap();
    assert!(!owner.current());
    assert!(session.application.stop_token().is_cancelled());
    assert!(session.cleanup.get().unwrap().process_closed);
    session.cleanup.get().unwrap().wait().await.unwrap();
    assert!(bridge.session(bridge.revision().unwrap_or(0)).await.is_err());
    assert_eq!(platform.finished.load(Ordering::Acquire), 1);
    assert_eq!(std::fs::read(profile.root().join("session.enc")).unwrap(), credentials);
    drop(desktop); drop(platform); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn retired_desktop_owner_joins_only_its_held_logout_cleanup_and_cannot_close_the_replacement() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let platform = Arc::new(Platform::default());
    let desktop = DesktopBridge::new(owner.generation(), std::path::Path::new(r"C:\Owned Test\private.exe"), owner.clone(), platform.clone()).unwrap();
    let (release, held) = hold_logout_profile(profile.clone()).await;
    let original = bridge.retire(false, true).unwrap().unwrap();
    assert!(Arc::ptr_eq(&original, session.cleanup.get().unwrap()));
    assert!(!owner.current());
    assert!(matches!(owner.persist_durable(PreferenceChange::MinimizeToTray(false)).await, Err(DesktopError::Stale)));
    let next = {
        let shutdown = owner.shutdown();
        tokio::pin!(shutdown);
        assert!(timeout(Duration::from_millis(30), shutdown.as_mut()).await.is_err());
        assert!(!bridge.state.lock().unwrap().closed);
        let replacement = bridge.session(bridge.revision().unwrap());
        tokio::pin!(replacement);
        assert!(timeout(Duration::from_millis(30), replacement.as_mut()).await.is_err());
        release.send(()).unwrap();
        held.await.unwrap();
        assert!(matches!(shutdown.await, Err(DesktopError::Stale)));
        replacement.await.unwrap()
    };
    assert!(next.generation > owner.generation());
    assert!(Arc::ptr_eq(&next._persistent_owner.as_ref().unwrap().profile(), &profile));
    assert!(!next.application.stop_token().is_cancelled());
    for kind in ["close", "quit"] {
        assert_eq!(desktop.action(owner.generation(), json!({"kind":kind})).await, Err(DesktopError::Stale));
    }
    assert!(matches!(desktop.shutdown().await, Err(DesktopError::Stale)));
    assert!(!bridge.state.lock().unwrap().closed);
    assert!(!next.application.stop_token().is_cancelled());
    let current = bridge.desktop_owner().unwrap();
    assert!(current.current());
    assert!(!Arc::ptr_eq(current.preferences(), owner.preferences()));
    current.persist_durable(PreferenceChange::MinimizeToTray(false)).await.unwrap();
    assert!(matches!(owner.persist_durable(PreferenceChange::MinimizeToTray(true)).await, Err(DesktopError::Stale)));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["minimizeToTray"], false);
    bridge.shutdown().await.unwrap();
    assert!(matches!(owner.shutdown().await, Err(DesktopError::Stale)));
    assert_eq!((platform.hidden.load(Ordering::Acquire), platform.notified.load(Ordering::Acquire), platform.finished.load(Ordering::Acquire)), (0, 0, 0));
    drop(current); drop(next); drop(original); drop(desktop); drop(platform); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn desktop_persistence_revoked_during_original_flush_never_mutates_the_retired_preferences() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let (release, held) = hold_logout_profile(profile.clone()).await;
    assert!(session.application.audio_preferences.language("en"));
    let result = {
        let pending = owner.persist_durable(PreferenceChange::MinimizeToTray(false));
        tokio::pin!(pending);
        assert!(timeout(Duration::from_millis(30), pending.as_mut()).await.is_err());
        let cleanup = bridge.retire(false, true).unwrap().unwrap();
        assert!(Arc::ptr_eq(&cleanup, session.cleanup.get().unwrap()));
        let result = timeout(Duration::from_secs(3), pending).await.unwrap();
        assert!(session.application.audio_preferences.desktop().minimize_to_tray);
        release.send(()).unwrap();
        held.await.unwrap();
        cleanup.wait().await.unwrap();
        result
    };
    assert!(matches!(result, Err(DesktopError::Stale)));
    let next = bridge.session(bridge.revision().unwrap()).await.unwrap();
    assert!(next.application.audio_preferences.desktop().minimize_to_tray);
    assert_eq!(profile.read_settings().unwrap()["language"], "en");
    bridge.shutdown().await.unwrap();
    drop(next); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn dropped_account_bridge_keeps_desktop_profile_locks_until_exact_original_cleanup_is_observed() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let credentials = std::fs::read(profile.root().join("session.enc")).unwrap();
    let native = profile.root().to_path_buf();
    let webview = persistent.webview_root().to_path_buf();
    drop(bridge); drop(persistent);
    assert!(!owner.current());
    assert!(matches!(owner.persist_durable(PreferenceChange::MinimizeToTray(false)).await, Err(DesktopError::Stale)));
    assert!(matches!(crate::persistent_profile::Ownership::open(&native, &webview), Err(crate::private_startup::Error::ProfileLocked)));
    assert!(matches!(owner.shutdown().await, Err(DesktopError::Stale)));
    session.cleanup.get().unwrap().wait().await.unwrap();
    assert_eq!(std::fs::read(profile.root().join("session.enc")).unwrap(), credentials);
    drop(owner); drop(session); drop(profile);
    root.close().unwrap();
}

#[tokio::test]
async fn desktop_original_cleanup_failure_stays_failed_and_blocks_replacement_session_admission() {
    use std::os::windows::fs::OpenOptionsExt;
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(profile.root().join("settings.json")).unwrap();
    let result = owner.persist_durable(PreferenceChange::MinimizeToTray(false)).await;
    assert!(matches!(result, Err(DesktopError::Storage)));
    let cleanup = bridge.retire(false, false).unwrap().unwrap();
    assert!(cleanup.wait().await.is_err());
    drop(held);
    assert!(matches!(owner.shutdown().await, Err(DesktopError::Runtime)));
    assert!(matches!(owner.shutdown().await, Err(DesktopError::Runtime)));
    assert!(bridge.session(bridge.revision().unwrap()).await.is_err());
    assert_eq!(bridge.state.lock().unwrap().generation, session.generation);
    assert!(bridge.shutdown().await.is_err());
    drop(cleanup); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn desktop_binding_cannot_fabricate_a_session_or_attach_to_a_profileless_fixture() {
    let bridge = Arc::new(Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap());
    assert!(matches!(bridge.desktop_owner(), Err(DesktopError::Stale)));
    assert!(bridge.state.lock().unwrap().current.is_none());
    let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
    assert!(matches!(bridge.desktop_owner(), Err(DesktopError::Owner)));
    assert!(!session.application.stop_token().is_cancelled());
    assert!(!bridge.state.lock().unwrap().closed);
    bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn retirement_after_the_original_flush_is_atomic_with_desktop_mutation_admission() {
    struct RetireOnEdit {
        bridge: Arc<Bridge>,
        owner: Arc<DesktopOwner>,
        calls: AtomicUsize,
    }

    impl crate::desktop_bridge::Admission for RetireOnEdit {
        fn commit(&self, edit: &mut dyn FnMut() -> bool) -> Result<(), DesktopError> {
            if self.calls.fetch_add(1, Ordering::AcqRel) == 1 {
                self.bridge.retire(false, false).map_err(|_| DesktopError::Runtime)?;
            }
            crate::desktop_bridge::Admission::commit(self.owner.as_ref(), edit)
        }
    }

    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let original = owner.preferences().local_save(&profile).unwrap();
    owner.preferences().wait_local(original).await.unwrap();
    let admission = Arc::new(RetireOnEdit { bridge: bridge.clone(), owner: owner.clone(), calls: AtomicUsize::new(0) });
    let result = crate::desktop_bridge::persist_admitted_desktop(session.application.clone(), profile.clone(), PreferenceChange::MinimizeToTray(false), admission.clone()).await;
    assert!(matches!(result, Err(DesktopError::Stale)));
    assert_eq!(admission.calls.load(Ordering::Acquire), 2);
    assert!(owner.preferences().desktop().minimize_to_tray);
    session.cleanup.get().unwrap().wait().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
    assert!(replacement.application.audio_preferences.desktop().minimize_to_tray);
    assert!(!replacement.application.stop_token().is_cancelled());
    bridge.shutdown().await.unwrap();
    drop(admission); drop(replacement); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn dropped_and_parallel_old_desktop_shutdown_observers_keep_one_exact_logout_cleanup() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let session = bridge.current().unwrap();
    let owner = bridge.desktop_owner().unwrap();
    let profile = persistent.profile();
    let (release, held) = hold_logout_profile(profile.clone()).await;
    let cleanup = bridge.retire(false, true).unwrap().unwrap();
    assert!(timeout(Duration::from_millis(30), owner.shutdown()).await.is_err());
    assert!(Arc::ptr_eq(&cleanup, session.cleanup.get().unwrap()));
    assert!(!bridge.state.lock().unwrap().closed);
    let first = owner.clone();
    let first = tokio::spawn(async move { first.shutdown().await });
    let second = owner.clone();
    let second = tokio::spawn(async move { second.shutdown().await });
    release.send(()).unwrap();
    held.await.unwrap();
    assert!(matches!(first.await.unwrap(), Err(DesktopError::Stale)));
    assert!(matches!(second.await.unwrap(), Err(DesktopError::Stale)));
    assert!(Arc::ptr_eq(&cleanup, session.cleanup.get().unwrap()));
    cleanup.wait().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
    assert!(!replacement.application.stop_token().is_cancelled());
    assert!(!bridge.state.lock().unwrap().closed);
    bridge.shutdown().await.unwrap();
    drop(replacement); drop(cleanup); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn desktop_local_owner_never_substitutes_for_authenticated_relay_privacy_authority() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge);
    let owner = bridge.desktop_owner().unwrap();
    let before = owner.preferences().relay_only();
    assert!(matches!(owner.persist_durable(PreferenceChange::RelayOnly(!before)).await, Err(DesktopError::Owner)));
    assert_eq!(owner.preferences().relay_only(), before);
    assert!(owner.current());
    bridge.shutdown().await.unwrap();
    drop(owner); drop(bridge); drop(persistent);
    root.close().unwrap();
}

#[tokio::test]
async fn retirement_after_admitted_mutation_waits_for_original_writer_without_revoking_durable_completion() {
    struct RetireAfterMutation {
        bridge: Arc<Bridge>,
        owner: Arc<DesktopOwner>,
        calls: AtomicUsize,
    }

    impl crate::desktop_bridge::Admission for RetireAfterMutation {
        fn commit(&self, edit: &mut dyn FnMut() -> bool) -> Result<(), DesktopError> {
            crate::desktop_bridge::Admission::commit(self.owner.as_ref(), edit)?;
            if self.calls.fetch_add(1, Ordering::AcqRel) == 1 {
                self.bridge.retire(false, false).map_err(|_| DesktopError::Runtime)?;
            }
            Ok(())
        }
    }

    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap(); let session = bridge.current().unwrap();
    let profile = persistent.profile();
    let admission = Arc::new(RetireAfterMutation { bridge: bridge.clone(), owner: owner.clone(), calls: AtomicUsize::new(0) });
    let result = crate::desktop_bridge::persist_admitted_desktop(session.application.clone(), profile.clone(), PreferenceChange::OpenAtLogin(true), admission.clone()).await;
    assert!(result.is_ok());
    assert_eq!(admission.calls.load(Ordering::Acquire), 2);
    assert!(!owner.current());
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    session.cleanup.get().unwrap().wait().await.unwrap();
    let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
    assert!(replacement.application.audio_preferences.desktop().open_at_login);
    assert!(!Arc::ptr_eq(&replacement.application.audio_preferences, owner.preferences()));
    assert!(matches!(owner.persist_durable(PreferenceChange::OpenAtLogin(false)).await, Err(DesktopError::Stale)));
    bridge.shutdown().await.unwrap();
    drop(replacement); drop(admission); drop(owner); drop(session); drop(profile); drop(bridge); drop(persistent); root.close().unwrap();
}
