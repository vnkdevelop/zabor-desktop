use super::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicUsize;
use std::sync::Mutex as StdMutex;
use std::time::Duration;
use tokio::sync::oneshot;

struct Owner {
    preferences: Arc<AudioPreferences>,
    profile: Arc<Profile>,
    current: Arc<AtomicBool>,
    persist_gate: StdMutex<Option<oneshot::Receiver<()>>>,
    shutdown_gate: StdMutex<Option<oneshot::Receiver<()>>>,
    persist_calls: Arc<AtomicUsize>,
    shutdown_calls: Arc<AtomicUsize>,
    fail_save: bool,
    actual_writer: bool,
}

impl SettingsOwner for Owner {
    fn preferences(&self) -> &Arc<AudioPreferences> {
        &self.preferences
    }
    fn profile(&self) -> &Arc<Profile> {
        &self.profile
    }
    fn current(&self) -> bool {
        self.current.load(Ordering::Acquire)
    }

    fn persist_durable(&self, change: PreferenceChange) -> Work<()> {
        let preferences = self.preferences.clone();
        let profile = self.profile.clone();
        let current = self.current.clone();
        let calls = self.persist_calls.clone();
        let gate = self.persist_gate.lock().unwrap().take();
        let fail = self.fail_save;
        let writer = self.actual_writer;
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            if !current.load(Ordering::Acquire) {
                return Err(Error::Stale);
            }
            let changed = match change {
                PreferenceChange::OpenAtLogin(value) => {
                    preferences.desktop_setting("openAtLogin", value)
                }
                PreferenceChange::MinimizeToTray(value) => {
                    preferences.desktop_setting("minimizeToTray", value)
                }
                PreferenceChange::RelayOnly(value) => {
                    preferences.edit("not-authenticated", "relayOnly", json!(value))
                }
            };
            if !changed {
                return Err(Error::Storage);
            }
            if let Some(gate) = gate {
                gate.await.map_err(|_| Error::Storage)?;
            }
            if !current.load(Ordering::Acquire) {
                return Err(Error::Stale);
            }
            if fail {
                return Err(Error::Storage);
            }
            if writer {
                let stop = tokio_util::sync::CancellationToken::new();
                stop.cancel();
                preferences
                    .run_local_checked(Some(profile), stop, Arc::new(|| {}))
                    .await
                    .map_err(|_| Error::Storage)?;
            }
            Ok(())
        })
    }

    fn shutdown(&self) -> Work<()> {
        let gate = self.shutdown_gate.lock().unwrap().take();
        let calls = self.shutdown_calls.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate {
                gate.await.map_err(|_| Error::Runtime)?;
            }
            Ok(())
        })
    }
}

#[derive(Default)]
struct Platform {
    registry: Arc<StdMutex<BTreeMap<String, String>>>,
    registry_calls: Arc<StdMutex<Vec<String>>>,
    tray: bool,
    fail_registry: AtomicBool,
    fail_rollback: AtomicBool,
    replacements: Arc<AtomicUsize>,
    hidden: Arc<AtomicUsize>,
    restored: Arc<AtomicUsize>,
    finished: Arc<AtomicUsize>,
    notified: Arc<AtomicUsize>,
    tray_gate: StdMutex<Option<oneshot::Receiver<()>>>,
    tray_checks: Arc<AtomicUsize>,
}

impl Backend for Platform {
    fn autostart_command(&self, name: &'static str) -> Work<Option<String>> {
        let registry = self.registry.clone();
        self.registry_calls.lock().unwrap().push(name.into());
        Box::pin(async move { Ok(registry.lock().unwrap().get(name).cloned()) })
    }

    fn replace_autostart(
        &self,
        name: &'static str,
        expected: Option<String>,
        replacement: Option<String>,
    ) -> Work<bool> {
        self.registry_calls.lock().unwrap().push(name.into());
        let registry = self.registry.clone();
        let calls = self.replacements.clone();
        let failed = self.fail_registry.load(Ordering::Acquire)
            || self.fail_rollback.load(Ordering::Acquire) && calls.load(Ordering::Acquire) > 0;
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            if failed {
                return Err(Error::Registry);
            }
            let mut registry = registry.lock().unwrap();
            if registry.get(name) != expected.as_ref() {
                return Ok(false);
            }
            if let Some(replacement) = replacement {
                registry.insert(name.into(), replacement);
            } else {
                registry.remove(name);
            }
            Ok(true)
        })
    }

    fn tray_ready(&self) -> Work<bool> {
        let ready = self.tray;
        let gate = self.tray_gate.lock().unwrap().take();
        let calls = self.tray_checks.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            if let Some(gate) = gate { gate.await.map_err(|_| Error::Window)?; }
            Ok(ready)
        })
    }
    fn hide(&self) -> Work<()> {
        let calls = self.hidden.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        })
    }
    fn restore(&self) -> Work<()> {
        let calls = self.restored.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        })
    }
    fn before_quit(&self, _generation: u32) -> Work<()> {
        let calls = self.notified.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        })
    }
    fn before_quit_ready(&self, _generation: u32, _request: u32) -> Work<()> {
        Box::pin(async { Err(Error::Stale) })
    }
    fn finish(&self) -> Work<()> {
        let calls = self.finished.clone();
        Box::pin(async move {
            calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        })
    }
    fn retire(&self) -> Work<()> { Box::pin(async { Ok(()) }) }
}

fn owner(root: &Path, actual_writer: bool, fail_save: bool) -> Arc<Owner> {
    let profile =
        Arc::new(Profile::open(&root.join(if cfg!(feature = "hybrid-standard") { "zabor-desktop-hybrid/native-profile" } else { "zabor-desktop-hybrid-private/native-profile" })).unwrap());
    let local = json!({"nativeDesktop":{"openAtLogin":false,"minimizeToTray":true},"futureNative":{"unchanged":true},"relayOnly":true,"language":"en"});
    profile.write_settings(&local).unwrap();
    Arc::new(Owner {
        preferences: AudioPreferences::new(&local),
        profile,
        current: Arc::new(AtomicBool::new(true)),
        persist_gate: StdMutex::new(None),
        shutdown_gate: StdMutex::new(None),
        persist_calls: Arc::new(AtomicUsize::new(0)),
        shutdown_calls: Arc::new(AtomicUsize::new(0)),
        actual_writer,
        fail_save,
    })
}

fn temporary() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("zabor-hybrid-desktop-tests-")
        .tempdir()
        .unwrap()
}

fn bridge(owner: Arc<Owner>, platform: Arc<Platform>) -> Arc<Bridge> {
    Bridge::new(
        7,
        Path::new(r"C:\Owned Test\hybrid-private.exe"),
        owner,
        platform,
    )
    .unwrap()
}

async fn started(counter: &AtomicUsize) {
    tokio::time::timeout(Duration::from_secs(2), async {
        while counter.load(Ordering::Acquire) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

struct NativeOwner {
    application: Arc<zabor_native::application::Application>,
    profile: Arc<Profile>,
}

impl SettingsOwner for NativeOwner {
    fn preferences(&self) -> &Arc<AudioPreferences> { &self.application.audio_preferences }
    fn profile(&self) -> &Arc<Profile> { &self.profile }
    fn current(&self) -> bool { !self.application.stop_token().is_cancelled() }
    fn persist_durable(&self, change: PreferenceChange) -> Work<()> {
        persist_original_desktop(self.application.clone(), self.profile.clone(), change)
    }
    fn shutdown(&self) -> Work<()> {
        let application = self.application.clone();
        Box::pin(async move { application.shutdown().await.map_err(|_| Error::Runtime) })
    }
}

fn native_owner(root: &Path) -> Arc<NativeOwner> {
    let profile = Arc::new(Profile::open(&root.join(if cfg!(feature = "hybrid-standard") { "zabor-desktop-hybrid/native-profile" } else { "zabor-desktop-hybrid-private/native-profile" })).unwrap());
    profile.write_settings(&json!({"nativeDesktop":{"openAtLogin":false,"minimizeToTray":true},"futureNative":{"unchanged":true},"language":"en"})).unwrap();
    let application = Arc::new(zabor_native::application::Application::start("http://127.0.0.1:9/zabor_v3".into(), Some(profile.clone()), Arc::new(|_| {}), Arc::new(|_| {})).unwrap());
    Arc::new(NativeOwner { application, profile })
}

#[tokio::test]
async fn native_desktop_saved_receipt_waits_for_original_application_writer_without_another_profile_writer() {
    let temporary = temporary();
    let owner = native_owner(temporary.path());
    let platform = Arc::new(Platform::default());
    let bridge = Bridge::new(7, Path::new(r"C:\Owned Test\hybrid-private.exe"), owner.clone(), platform).unwrap();
    let pending = bridge.action(7, json!({"kind":"set-auto-launch","enabled":true}));
    tokio::pin!(pending);
    assert!(tokio::time::timeout(Duration::from_millis(20), pending.as_mut()).await.is_err());
    assert_eq!(owner.profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    let saved = tokio::time::timeout(Duration::from_secs(3), pending).await.unwrap().unwrap();
    assert!(matches!(saved.result, Outcome::Saved { settings } if settings.open_at_login));
    assert_eq!(owner.profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(owner.profile.read_settings().unwrap()["futureNative"], json!({"unchanged":true}));
    bridge.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_desktop_wrong_profile_or_retired_application_is_rejected_before_mutating_preferences() {
    let temporary = temporary();
    let owner = native_owner(temporary.path());
    let foreign = Arc::new(Profile::open(&temporary.path().join("foreign")).unwrap());
    let result = persist_original_desktop(owner.application.clone(), foreign, PreferenceChange::OpenAtLogin(true)).await;
    assert!(matches!(result, Err(Error::Storage)));
    assert!(!owner.application.audio_preferences.desktop().open_at_login);
    owner.application.shutdown().await.unwrap();
    let result = persist_original_desktop(owner.application.clone(), owner.profile.clone(), PreferenceChange::OpenAtLogin(true)).await;
    assert!(matches!(result, Err(Error::Stale)));
    assert_eq!(owner.profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
}

#[test]
fn private_autostart_is_quoted_local_executable_with_the_supported_minimized_route() {
    assert_eq!(
        autostart_command(Path::new(r"C:\Program Files\Hybrid\private.exe")).unwrap(),
        r#""C:\Program Files\Hybrid\private.exe" --minimized"#
    );
    for path in [
        "relative.exe",
        "",
        r"C:\app.bat",
        r#"C:\app.exe" --app"#,
        r"C:\..\app.exe",
        r"C:\.\app.exe",
        r"\\server\share\app.exe",
        r"\\.\C:\app.exe",
        r"C:\app.exe:other.exe",
        "C:\\app.exe\n",
        r"C:\bad.\app.exe",
        r"C:\bad \app.exe",
    ] {
        assert_eq!(
            autostart_command(Path::new(path)),
            Err(Error::Request),
            "{path:?}"
        );
    }
}

#[tokio::test]
async fn schema_generation_and_owner_paths_fail_before_any_registry_or_settings_action() {
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let platform = Arc::new(Platform::default());
    let bridge = bridge(owner.clone(), platform.clone());
    for request in [
        json!({"kind":"snapshot","path":"stable"}),
        json!({"kind":"close","path":"stable"}),
        json!({"kind":"quit","path":"stable"}),
        json!({"kind":"restore","path":"stable"}),
        json!({"kind":"set-auto-launch","enabled":1}),
        json!({"kind":"snapshot","valueName":"ZABOR"}),
        json!({"kind":"execute","command":"anything"}),
        json!({"kind":"snapshot","extra":"x".repeat(1100)}),
    ] {
        assert_eq!(bridge.action(7, request).await, Err(Error::Request));
    }
    assert_eq!(
        bridge.action(8, json!({"kind":"snapshot"})).await,
        Err(Error::Stale)
    );
    assert_eq!(
        bridge
            .action(7, json!({"kind":"before-quit-ready","request":1}))
            .await,
        Err(Error::Stale)
    );
    assert!(platform.registry_calls.lock().unwrap().is_empty());
    assert_eq!(owner.persist_calls.load(Ordering::Acquire), 0);
    assert!(Bridge::new(0, Path::new(r"C:\app.exe"), owner.clone(), platform.clone()).is_err());
    owner.current.store(false, Ordering::Release);
    assert!(Bridge::new(7, Path::new(r"C:\app.exe"), owner.clone(), platform.clone()).is_err());
    assert_eq!(
        bridge.action(7, json!({"kind":"snapshot"})).await,
        Err(Error::Stale)
    );
    assert_eq!(bridge.shutdown().await, Err(Error::Stale));
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 1);
    assert_eq!(platform.finished.load(Ordering::Acquire), 0);
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}

#[tokio::test]
async fn retired_desktop_close_and_quit_cannot_notify_or_finish_a_replacement_window() {
    for kind in ["close", "quit"] {
        let root = temporary();
        let owner = owner(root.path(), false, false);
        let platform = Arc::new(Platform::default());
        let bridge = bridge(owner.clone(), platform.clone());
        owner.current.store(false, Ordering::Release);
        let result = bridge.action(7, json!({"kind":kind})).await;
        let notified = platform.notified.load(Ordering::Acquire);
        let finished = platform.finished.load(Ordering::Acquire);
        let shutdowns = owner.shutdown_calls.load(Ordering::Acquire);
        let _ = bridge.shutdown().await;
        drop(bridge);
        drop(owner);
        drop(platform);
        root.close().unwrap();
        assert_eq!(result, Err(Error::Stale));
        assert_eq!((notified, finished, shutdowns), (0, 0, 0));
    }
}

#[tokio::test]
async fn retirement_during_tray_readiness_cannot_hide_the_replacement_window() {
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let platform = Arc::new(Platform { tray: true, ..Default::default() });
    let (release, gate) = oneshot::channel();
    *platform.tray_gate.lock().unwrap() = Some(gate);
    let bridge = bridge(owner.clone(), platform.clone());
    let result = {
        let pending = bridge.action(7, json!({"kind":"close"}));
        tokio::pin!(pending);
        assert!(tokio::time::timeout(Duration::from_millis(30), pending.as_mut()).await.is_err());
        started(&platform.tray_checks).await;
        owner.current.store(false, Ordering::Release);
        release.send(()).unwrap();
        pending.await
    };
    let hidden = platform.hidden.load(Ordering::Acquire);
    let finished = platform.finished.load(Ordering::Acquire);
    let _ = bridge.shutdown().await;
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
    assert_eq!(result, Err(Error::Stale));
    assert_eq!((hidden, finished), (0, 0));
}

#[tokio::test]
async fn retired_public_quit_cannot_escalate_or_join_an_inflight_close() {
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let platform = Arc::new(Platform { tray: true, ..Default::default() });
    let (release, gate) = oneshot::channel();
    *platform.tray_gate.lock().unwrap() = Some(gate);
    let bridge = bridge(owner.clone(), platform.clone());
    assert!(tokio::time::timeout(Duration::from_millis(30), bridge.action(7, json!({"kind":"close"}))).await.is_err());
    started(&platform.tray_checks).await;
    owner.current.store(false, Ordering::Release);
    let late = tokio::time::timeout(Duration::from_millis(30), bridge.action(7, json!({"kind":"quit"}))).await;
    let escalated = bridge.explicit_quit.load(Ordering::Acquire);
    release.send(()).unwrap();
    assert_eq!(bridge.shutdown().await, Err(Error::Stale));
    assert_eq!((platform.hidden.load(Ordering::Acquire), platform.notified.load(Ordering::Acquire), platform.finished.load(Ordering::Acquire)), (0, 0, 0));
    drop(bridge); drop(owner); drop(platform);
    root.close().unwrap();
    assert!(matches!(late, Ok(Err(Error::Stale))));
    assert!(!escalated);
}

#[tokio::test]
async fn native_writer_preserves_unknown_fields_and_session_while_only_private_run_value_changes() {
    let root = temporary();
    let owner = owner(root.path(), true, false);
    let session = owner.profile.root().join("session.enc");
    std::fs::write(&session, b"synthetic-unchanged-session").unwrap();
    let platform = Arc::new(Platform::default());
    platform.registry.lock().unwrap().extend([
        ("ZABOR".into(), "stable-unchanged".into()),
        ("zabor-native-beta".into(), "beta-unchanged".into()),
        ("zabor-native-dev".into(), "dev-unchanged".into()),
    ]);
    let bridge = bridge(owner.clone(), platform.clone());
    let result = bridge
        .action(7, json!({"kind":"set-auto-launch","enabled":true}))
        .await
        .unwrap();
    assert!(
        matches!(result.result, Outcome::Saved { settings } if settings.open_at_login && settings.relay_only)
    );
    let settings = owner.profile.read_settings().unwrap();
    assert_eq!(settings["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(settings["futureNative"]["unchanged"], true);
    assert_eq!(settings["language"], "en");
    assert_eq!(
        std::fs::read(session).unwrap(),
        b"synthetic-unchanged-session"
    );
    let registry = platform.registry.lock().unwrap().clone();
    assert_eq!(registry["ZABOR"], "stable-unchanged");
    assert_eq!(registry["zabor-native-beta"], "beta-unchanged");
    assert_eq!(registry["zabor-native-dev"], "dev-unchanged");
    assert_eq!(
        registry[AUTOSTART_VALUE_NAME],
        r#""C:\Owned Test\hybrid-private.exe" --minimized"#
    );
    assert!(platform
        .registry_calls
        .lock()
        .unwrap()
        .iter()
        .all(|name| name == AUTOSTART_VALUE_NAME));
    bridge.shutdown().await.unwrap();
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}

#[tokio::test]
async fn dropped_save_observation_does_not_free_lane_or_let_shutdown_finish_before_original_flush()
{
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let (release, gate) = oneshot::channel();
    *owner.persist_gate.lock().unwrap() = Some(gate);
    let platform = Arc::new(Platform::default());
    let bridge = bridge(owner.clone(), platform.clone());
    assert!(tokio::time::timeout(
        Duration::from_millis(30),
        bridge.action(7, json!({"kind":"set-minimize-to-tray","enabled":false}))
    )
    .await
    .is_err());
    started(&owner.persist_calls).await;
    assert_eq!(
        bridge.action(7, json!({"kind":"snapshot"})).await,
        Err(Error::Busy)
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(30), bridge.shutdown())
            .await
            .is_err()
    );
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 0);
    assert_eq!(platform.finished.load(Ordering::Acquire), 0);
    release.send(()).unwrap();
    bridge.shutdown().await.unwrap();
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 1);
    assert_eq!(platform.finished.load(Ordering::Acquire), 1);
    assert_eq!(
        bridge.action(7, json!({"kind":"snapshot"})).await,
        Err(Error::Closed)
    );
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}

#[tokio::test]
async fn real_tray_readiness_distinguishes_hide_from_quit_and_shutdown_is_retained_repeatable() {
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let platform = Arc::new(Platform {
        tray: true,
        ..Default::default()
    });
    let bridge = bridge(owner.clone(), platform.clone());
    assert_eq!(
        bridge
            .action(7, json!({"kind":"close"}))
            .await
            .unwrap()
            .result,
        Outcome::Hidden
    );
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 0);
    assert_eq!(platform.hidden.load(Ordering::Acquire), 1);
    assert_eq!(
        bridge
            .action(7, json!({"kind":"restore"}))
            .await
            .unwrap()
            .result,
        Outcome::Restored
    );
    let (release, gate) = oneshot::channel();
    *owner.shutdown_gate.lock().unwrap() = Some(gate);
    assert!(tokio::time::timeout(
        Duration::from_millis(30),
        bridge.action(7, json!({"kind":"quit"}))
    )
    .await
    .is_err());
    started(&owner.shutdown_calls).await;
    assert_eq!(platform.finished.load(Ordering::Acquire), 0);
    release.send(()).unwrap();
    bridge.shutdown().await.unwrap();
    bridge.shutdown().await.unwrap();
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 1);
    assert_eq!(platform.notified.load(Ordering::Acquire), 1);
    assert_eq!(platform.finished.load(Ordering::Acquire), 1);
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}

#[tokio::test]
async fn missing_tray_never_hides_the_only_window() {
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let platform = Arc::new(Platform::default());
    let bridge = bridge(owner.clone(), platform.clone());
    assert_eq!(
        bridge
            .action(7, json!({"kind":"close"}))
            .await
            .unwrap()
            .result,
        Outcome::Closed
    );
    assert_eq!(platform.hidden.load(Ordering::Acquire), 0);
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 1);
    bridge.shutdown().await.unwrap();
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}

#[tokio::test]
async fn storage_failure_rolls_back_only_the_original_private_command_and_stays_failed() {
    let root = temporary();
    let owner = owner(root.path(), false, true);
    let platform = Arc::new(Platform::default());
    platform.registry.lock().unwrap().insert(
        AUTOSTART_VALUE_NAME.into(),
        r#""C:\Owned Test\hybrid-private.exe" --minimized"#.into(),
    );
    let bridge = bridge(owner.clone(), platform.clone());
    assert_eq!(
        bridge
            .action(7, json!({"kind":"set-auto-launch","enabled":true}))
            .await,
        Err(Error::Storage)
    );
    assert_eq!(
        platform.registry.lock().unwrap()[AUTOSTART_VALUE_NAME],
        r#""C:\Owned Test\hybrid-private.exe" --minimized"#
    );
    assert_eq!(
        bridge.action(7, json!({"kind":"snapshot"})).await,
        Err(Error::Storage)
    );
    assert_eq!(bridge.shutdown().await, Err(Error::Storage));
    assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 1);
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}

#[tokio::test]
async fn registry_failure_never_mutates_original_preferences_and_rollback_failure_is_not_saved() {
    for rollback in [false, true] {
        let root = temporary();
        let owner = owner(root.path(), false, rollback);
        let platform = Arc::new(Platform::default());
        platform.fail_registry.store(!rollback, Ordering::Release);
        platform.fail_rollback.store(rollback, Ordering::Release);
        let bridge = bridge(owner.clone(), platform.clone());
        assert_eq!(
            bridge
                .action(7, json!({"kind":"set-auto-launch","enabled":true}))
                .await,
            Err(if rollback {
                Error::Rollback
            } else {
                Error::Registry
            })
        );
        if !rollback {
            assert_eq!(owner.persist_calls.load(Ordering::Acquire), 0);
            assert!(!owner.preferences.desktop().open_at_login);
        }
        assert!(bridge.shutdown().await.is_err());
        assert_eq!(owner.shutdown_calls.load(Ordering::Acquire), 1);
        drop(bridge);
        drop(owner);
        drop(platform);
        root.close().unwrap();
    }
}

#[tokio::test]
async fn retired_owner_cannot_ack_a_held_save_and_unowned_relay_edit_is_rejected() {
    let root = temporary();
    let owner = owner(root.path(), false, false);
    let platform = Arc::new(Platform::default());
    let bridge = bridge(owner.clone(), platform.clone());
    let (release, gate) = oneshot::channel();
    *owner.persist_gate.lock().unwrap() = Some(gate);
    let running = bridge.clone();
    let save = tokio::spawn(async move {
        running
            .action(7, json!({"kind":"set-auto-launch","enabled":true}))
            .await
    });
    started(&owner.persist_calls).await;
    owner.current.store(false, Ordering::Release);
    release.send(()).unwrap();
    assert_eq!(save.await.unwrap(), Err(Error::Stale));
    assert!(!platform
        .registry
        .lock()
        .unwrap()
        .contains_key(AUTOSTART_VALUE_NAME));
    assert!(bridge.shutdown().await.is_err());
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();

    let root = temporary();
    let owner = self::owner(root.path(), false, false);
    let platform = Arc::new(Platform::default());
    let bridge = self::bridge(owner.clone(), platform.clone());
    assert_eq!(
        bridge
            .action(7, json!({"kind":"set-relay-only","enabled":false}))
            .await,
        Err(Error::Storage)
    );
    assert!(owner.preferences.relay_only());
    assert!(bridge.shutdown().await.is_err());
    drop(bridge);
    drop(owner);
    drop(platform);
    root.close().unwrap();
}
