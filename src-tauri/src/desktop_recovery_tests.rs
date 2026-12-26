use super::*;

const CRASH_WORKER: &str = "account_bridge::tests::desktop_native::recovery::desktop_crash_worker";

struct CrashStartup {
    path: std::path::PathBuf,
    lock: Mutex<()>,
}

impl Startup for CrashStartup {
    fn command(&self) -> Result<Option<String>, DesktopError> {
        let value = std::fs::read_to_string(&self.path).map_err(|_| DesktopError::Registry)?;
        Ok((!value.is_empty()).then_some(value))
    }
    fn compare_exchange(&self, expected: Option<&str>, replacement: Option<&str>) -> Result<bool, DesktopError> {
        use std::io::Write;
        let _guard = self.lock.lock().map_err(|_| DesktopError::Runtime)?;
        if self.command()?.as_deref() != expected { return Ok(false); }
        let mut file = std::fs::File::create(&self.path).map_err(|_| DesktopError::Registry)?;
        file.write_all(replacement.unwrap_or_default().as_bytes()).map_err(|_| DesktopError::Registry)?;
        file.sync_all().map_err(|_| DesktopError::Registry)?;
        Ok(true)
    }
}

#[tokio::test]
async fn desktop_crash_worker() {
    let Some(root) = std::env::var_os("ZABOR_HYBRID_DESKTOP_CRASH_ROOT") else { return; };
    let root = std::path::PathBuf::from(root);
    let approved = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Temp");
    assert_eq!(root.parent(), Some(approved.as_path()));
    assert!(root.file_name().unwrap().to_str().unwrap().starts_with("zabor-hybrid-desktop-crash-"));
    assert_eq!(std::fs::read(root.join("owned-crash-fixture")).unwrap(), b"desktop-crash-v1");
    let phase = std::env::var("ZABOR_HYBRID_DESKTOP_CRASH_PHASE").unwrap();
    let enabled = match phase.as_str() {
        "before-profile-enable" | "after-profile-enable" => true,
        "before-profile-disable" | "after-profile-disable" => false,
        _ => panic!("invalid owned crash phase"),
    };
    let namespace = crate::private_startup::PROFILE_NAMESPACE;
    let owner = crate::persistent_profile::Ownership::open(&root.join("roaming").join(namespace).join("native-profile"), &root.join("local").join(namespace).join("webview")).unwrap();
    let profile = owner.profile();
    let application = Arc::new(zabor_native::application::Application::start("http://127.0.0.1:9/zabor_v3".into(), Some(profile.clone()), Arc::new(|_| {}), Arc::new(|_| {})).unwrap());
    let startup = CrashStartup { path: root.join("owned-run-value"), lock: Mutex::new(()) };
    let command = r#""C:\Owned Test\private.exe" --minimized"#;
    assert!(startup.compare_exchange((!enabled).then_some(command), enabled.then_some(command)).unwrap());
    if phase.starts_with("after-profile") {
        crate::desktop_bridge::persist_original_desktop(application, profile, crate::desktop_bridge::PreferenceChange::OpenAtLogin(enabled)).await.unwrap();
    }
    std::process::exit(86);
}

#[tokio::test]
async fn actual_process_exit_reopens_original_profile_and_recovers_each_run_profile_crash_cut() {
    for enabled in [true, false] {
        for committed in [false, true] {
            let base = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("Temp");
            let root = tempfile::Builder::new().prefix("zabor-hybrid-desktop-crash-").tempdir_in(base).unwrap();
            std::fs::write(root.path().join("owned-crash-fixture"), b"desktop-crash-v1").unwrap();
            let namespace = crate::private_startup::PROFILE_NAMESPACE;
            let profile_root = root.path().join("roaming").join(namespace).join("native-profile");
            let webview_root = root.path().join("local").join(namespace).join("webview");
            let persistent = crate::persistent_profile::Ownership::open(&profile_root, &webview_root).unwrap();
            persistent.profile().write_settings(&json!({"nativeDesktop":{"openAtLogin":!enabled,"minimizeToTray":true},"futureNative":{"unchanged":true},"language":"en"})).unwrap();
            drop(persistent);
            let startup = Arc::new(CrashStartup { path: root.path().join("owned-run-value"), lock: Mutex::new(()) });
            std::fs::write(&startup.path, if enabled { "" } else { r#""C:\Owned Test\private.exe" --minimized"# }).unwrap();
            let phase = format!("{}-profile-{}", if committed { "after" } else { "before" }, if enabled { "enable" } else { "disable" });
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CRASH_WORKER, "--test-threads=1"])
                .env("ZABOR_HYBRID_DESKTOP_CRASH_ROOT", root.path())
                .env("ZABOR_HYBRID_DESKTOP_CRASH_PHASE", phase)
                .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().unwrap();
            assert_eq!(status.code(), Some(86));
            let expected = if committed { enabled } else { !enabled };
            let persistent = Arc::new(crate::persistent_profile::Ownership::open(&profile_root, &webview_root).unwrap());
            let mut bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
            bridge.set_persistent_owner(persistent.clone()).unwrap();
            let bridge = Arc::new(bridge);
            let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
            let owner = bridge.desktop_owner().unwrap();
            let ui = Window::new(); let window = ui.clone(); let store = startup.clone();
            let factory: Arc<BackendFactory> = Arc::new(move |lease| NativeBackend::new(lease, window.clone(), store.clone(), Arc::new(|_, _| {})).map(|backend| backend as Arc<dyn Backend>));
            let registry = Registry::new(std::path::Path::new(r"C:\Owned Test\private.exe"), factory).unwrap();
            let original = persistent.profile().read_settings().unwrap();
            let bound = registry.bind(owner.clone()).await;
            let recovered = startup.command().unwrap();
            let unchanged = persistent.profile().read_settings().unwrap() == original;
            let retirement = registry.retire().await;
            let shutdown = bridge.shutdown().await;
            drop(bound); drop(registry); drop(ui); drop(owner); drop(session); drop(bridge); drop(persistent); drop(startup); root.close().unwrap();
            assert_eq!(original["nativeDesktop"]["openAtLogin"], expected);
            assert_eq!(recovered.as_deref(), expected.then_some(r#""C:\Owned Test\private.exe" --minimized"#));
            assert!(unchanged); assert!(retirement.is_ok()); assert!(shutdown.is_ok());
        }
    }
}

#[tokio::test]
async fn recovery_uses_durable_profile_for_both_interrupted_run_directions_before_publication() {
    for enabled in [false, true] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(enabled)).await.unwrap();
        let profile = persistent.profile(); let original = profile.read_settings().unwrap();
        let harness = Harness::new();
        *harness.startup.value.lock().unwrap() = (!enabled).then(|| r#""C:\Owned Test\private.exe" --minimized"#.into());
        let registry = harness.registry();
        let bound = registry.bind(owner.clone()).await;
        let recovered = harness.startup.value.lock().unwrap().clone();
        let writes = harness.startup.writes.load(Ordering::Acquire);
        let unchanged = profile.read_settings().unwrap() == original;
        let retirement = registry.retire().await;
        let shutdown = bridge.shutdown().await;
        drop(bound); drop(registry); drop(harness); drop(owner); drop(profile); drop(bridge); drop(persistent); root.close().unwrap();
        assert_eq!(recovered.as_deref(), enabled.then_some(r#""C:\Owned Test\private.exe" --minimized"#));
        assert_eq!(writes, 1); assert!(unchanged); assert!(retirement.is_ok()); assert!(shutdown.is_ok());
    }
}

#[tokio::test]
async fn recovery_refuses_a_foreign_run_value_without_changing_either_store_or_publishing() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    let harness = Harness::new(); let registry = harness.registry();
    *harness.startup.value.lock().unwrap() = Some("foreign-newer-command".into());
    let original = persistent.profile().read_settings().unwrap();
    let bound = registry.bind(owner.clone()).await;
    let published = registry.action(owner.generation(), json!({"kind":"snapshot"})).await;
    let unchanged = persistent.profile().read_settings().unwrap() == original;
    let value = harness.startup.value.lock().unwrap().clone();
    let writes = harness.startup.writes.load(Ordering::Acquire);
    let retirement = registry.retire().await;
    bridge.shutdown().await.unwrap();
    let rejected = matches!(bound, Err(DesktopError::Registry));
    drop(bound); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(rejected);
    assert_eq!(published, Err(DesktopError::Registry)); assert!(unchanged);
    assert_eq!(value.as_deref(), Some("foreign-newer-command")); assert_eq!(writes, 0);
    assert_eq!(retirement, Err(DesktopError::Registry));
}

#[tokio::test]
async fn recovery_conditional_conflict_never_overwrites_a_newer_run_command() {
    for after_replace in [false, true] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(true)).await.unwrap();
        let harness = Harness::new(); let registry = harness.registry();
        let startup = Arc::downgrade(&harness.startup);
        let callback: Box<dyn FnOnce() + Send> = Box::new(move || { *startup.upgrade().unwrap().value.lock().unwrap() = Some("foreign-newer-command".into()); });
        if after_replace { *harness.startup.after_replace.lock().unwrap() = Some(callback); }
        else { *harness.startup.after_read.lock().unwrap() = Some(callback); }
        let bound = registry.bind(owner.clone()).await;
        let value = harness.startup.value.lock().unwrap().clone();
        let writes = harness.startup.writes.load(Ordering::Acquire);
        let retirement = registry.retire().await;
        bridge.shutdown().await.unwrap();
        let rejected = matches!(bound, Err(DesktopError::Registry));
        drop(bound); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
        assert!(rejected); assert_eq!(value.as_deref(), Some("foreign-newer-command"));
        assert_eq!(writes, usize::from(after_replace)); assert_eq!(retirement, Err(DesktopError::Registry));
    }
}

#[tokio::test]
async fn session_retirement_during_recovery_refuses_mutation_and_unpublished_desktop_owner() {
    let (bridge, persistent, root) = persistent_profile_fixture().await;
    let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
    owner.persist_durable(crate::desktop_bridge::PreferenceChange::OpenAtLogin(true)).await.unwrap();
    let harness = Harness::new(); let registry = harness.registry();
    let account = Arc::downgrade(&bridge);
    *harness.startup.after_read.lock().unwrap() = Some(Box::new(move || { account.upgrade().unwrap().retire(false, false).unwrap(); }));
    let bound = registry.bind(owner.clone()).await;
    let writes = harness.startup.writes.load(Ordering::Acquire);
    let unchanged = harness.startup.value.lock().unwrap().is_none();
    let retirement = registry.retire().await;
    bridge.shutdown().await.unwrap();
    let rejected = matches!(bound, Err(DesktopError::Stale));
    drop(bound); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
    assert!(rejected); assert_eq!(writes, 0); assert!(unchanged); assert!(retirement.is_ok());
}

#[tokio::test]
async fn foreign_run_replacement_after_binding_is_not_reported_as_a_valid_snapshot_or_overwritten_by_save() {
    for request in [json!({"kind":"snapshot"}), json!({"kind":"set-auto-launch","enabled":true})] {
        let (bridge, persistent, root) = persistent_profile_fixture().await;
        let bridge = Arc::new(bridge); let owner = bridge.desktop_owner().unwrap();
        let harness = Harness::new(); let registry = harness.registry();
        let bound = registry.bind(owner.clone()).await.unwrap();
        let original = persistent.profile().read_settings().unwrap();
        *harness.startup.value.lock().unwrap() = Some("foreign-newer-command".into());
        let result = registry.action(owner.generation(), request).await;
        let unchanged = persistent.profile().read_settings().unwrap() == original;
        let value = harness.startup.value.lock().unwrap().clone();
        let writes = harness.startup.writes.load(Ordering::Acquire);
        let retirement = registry.retire().await;
        bridge.shutdown().await.unwrap();
        drop(bound); drop(registry); drop(harness); drop(owner); drop(bridge); drop(persistent); root.close().unwrap();
        assert_eq!(result, Err(DesktopError::Registry)); assert!(unchanged);
        assert_eq!(value.as_deref(), Some("foreign-newer-command")); assert_eq!(writes, 0);
        assert_eq!(retirement, Err(DesktopError::Registry));
    }
}
