use super::*;
use crate::application::{Application, ApplicationError};
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use tokio::time::timeout;

fn temporary() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("zabor-hybrid-desktop-save-tests-").tempdir().unwrap()
}

fn profile(root: &std::path::Path) -> Arc<Profile> {
    let profile = Arc::new(Profile::open(root).unwrap());
    profile.write_settings(&json!({"nativeDesktop":{"openAtLogin":false,"minimizeToTray":true},"futureNative":{"unchanged":true},"language":"en"})).unwrap();
    profile
}

fn application(profile: Arc<Profile>) -> Application {
    Application::start("http://127.0.0.1:9/zabor_v3".into(), Some(profile), Arc::new(|_| {}), Arc::new(|_| {})).unwrap()
}

#[tokio::test]
async fn original_application_settings_receipt_waits_for_existing_local_writer_and_keeps_unknown_fields() {
    let temporary = temporary();
    let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone());
    let preferences = application.audio_preferences.clone();
    assert!(preferences.desktop_setting("openAtLogin", true));
    let receipt = preferences.local_save(&profile).unwrap();
    assert!(timeout(Duration::from_millis(20), preferences.wait_local(receipt.clone())).await.is_err());
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    timeout(Duration::from_secs(3), preferences.wait_local(receipt)).await.unwrap().unwrap();
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(profile.read_settings().unwrap()["futureNative"], json!({"unchanged":true}));
    assert_eq!(application.shutdown().await, Ok(()));
}

#[tokio::test]
async fn unstarted_and_profileless_writers_never_fabricate_local_settings_completion() {
    let temporary = temporary();
    let profile = profile(&temporary.path().join("native-profile"));
    let preferences = AudioPreferences::new(&profile.read_settings().unwrap());
    assert!(preferences.desktop_setting("openAtLogin", true));
    let receipt = preferences.local_save(&profile).unwrap();
    assert!(timeout(Duration::from_millis(20), preferences.wait_local(receipt.clone())).await.is_err());
    preferences.clone().run_local_checked(None, CancellationToken::new(), Arc::new(|| {})).await.unwrap();
    assert!(matches!(preferences.wait_local(receipt.clone()).await, Err(ProfileError::Storage)));
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert!(matches!(preferences.clone().run_local_checked(Some(profile.clone()), stopped, Arc::new(|| {})).await, Err(ProfileError::Storage)));
    assert!(matches!(preferences.wait_local(receipt).await, Err(ProfileError::Storage)));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
}

#[tokio::test]
async fn local_settings_receipt_is_bound_to_original_preferences_and_exact_profile_not_a_foreign_writer() {
    let temporary = temporary();
    let original = profile(&temporary.path().join("original"));
    let foreign = profile(&temporary.path().join("foreign"));
    let application = application(original.clone());
    let preferences = application.audio_preferences.clone();
    let first = preferences.local_save(&original).unwrap();
    timeout(Duration::from_secs(3), preferences.wait_local(first)).await.unwrap().unwrap();
    assert!(preferences.local_save(&foreign).is_none());
    assert!(preferences.desktop_setting("openAtLogin", true));
    let receipt = preferences.local_save(&original).unwrap();
    let other = AudioPreferences::new(&foreign.read_settings().unwrap());
    assert!(matches!(other.wait_local(receipt.clone()).await, Err(ProfileError::Storage)));
    timeout(Duration::from_secs(3), preferences.wait_local(receipt)).await.unwrap().unwrap();
    assert_eq!(foreign.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    assert_eq!(application.shutdown().await, Ok(()));
}

#[tokio::test]
async fn local_settings_write_failure_is_sticky_across_later_success_and_original_application_shutdown() {
    let temporary = temporary();
    let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone());
    let preferences = application.audio_preferences.clone();
    let held = OpenOptions::new().read(true).share_mode(1).open(profile.root().join("settings.json")).unwrap();
    assert!(preferences.desktop_setting("openAtLogin", true));
    let receipt = preferences.local_save(&profile).unwrap();
    assert!(matches!(timeout(Duration::from_secs(3), preferences.wait_local(receipt.clone())).await.unwrap(), Err(ProfileError::Storage)));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    drop(held);
    assert!(preferences.desktop_setting("minimizeToTray", false));
    timeout(Duration::from_secs(3), async {
        loop {
            if profile.read_settings().unwrap()["nativeDesktop"]["minimizeToTray"] == false { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    assert!(preferences.local_save(&profile).is_none());
    assert!(matches!(preferences.wait_local(receipt).await, Err(ProfileError::Storage)));
    assert_eq!(application.shutdown().await, Err(ApplicationError::Settings));
}

#[tokio::test]
async fn dropped_local_waiter_keeps_original_writer_and_coalesced_desktop_changes_durable() {
    let temporary = temporary();
    let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone());
    let preferences = application.audio_preferences.clone();
    assert!(preferences.desktop_setting("openAtLogin", true));
    let first = preferences.local_save(&profile).unwrap();
    assert!(timeout(Duration::from_millis(20), preferences.wait_local(first.clone())).await.is_err());
    assert!(preferences.desktop_setting("minimizeToTray", false));
    let second = preferences.local_save(&profile).unwrap();
    timeout(Duration::from_secs(3), preferences.wait_local(second)).await.unwrap().unwrap();
    preferences.wait_local(first).await.unwrap();
    let saved = profile.read_settings().unwrap();
    assert_eq!(saved["nativeDesktop"], json!({"openAtLogin":true,"minimizeToTray":false}));
    assert_eq!(saved["futureNative"], json!({"unchanged":true}));
    assert!(!application.stop_token().is_cancelled());
    assert_eq!(application.shutdown().await, Ok(()));
}

#[tokio::test]
async fn a_second_settings_writer_cannot_rebind_or_confirm_the_original_local_receipt() {
    let temporary = temporary();
    let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone());
    let preferences = application.audio_preferences.clone();
    let receipt = preferences.local_save(&profile).unwrap();
    timeout(Duration::from_secs(3), preferences.wait_local(receipt.clone())).await.unwrap().unwrap();
    let stopped = CancellationToken::new();
    stopped.cancel();
    assert!(matches!(preferences.clone().run_local_checked(Some(profile.clone()), stopped, Arc::new(|| {})).await, Err(ProfileError::Storage)));
    assert!(preferences.local_save(&profile).is_none());
    assert!(matches!(preferences.wait_local(receipt).await, Err(ProfileError::Storage)));
    assert_eq!(application.shutdown().await, Err(ApplicationError::Settings));
}

#[tokio::test]
async fn poisoned_settings_state_reports_failure_to_its_pending_local_receipt_without_waiting_for_shutdown() {
    let temporary = temporary();
    let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone());
    let preferences = application.audio_preferences.clone();
    assert!(preferences.desktop_setting("openAtLogin", true));
    let receipt = preferences.local_save(&profile).unwrap();
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _held = preferences.state.lock().unwrap();
        panic!("owned settings poison fixture");
    }));
    assert!(poisoned.is_err());
    let result = timeout(Duration::from_millis(300), preferences.wait_local(receipt)).await;
    assert_eq!(application.shutdown().await, Err(ApplicationError::Settings));
    assert!(matches!(result, Ok(Err(ProfileError::Storage))), "poisoned original settings must fail a pending receipt before shutdown");
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
}

#[tokio::test]
async fn failed_admitted_desktop_save_is_compensated_by_original_writer_before_any_shutdown_retry() {
    let temporary = temporary(); let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone()); let preferences = application.audio_preferences.clone();
    let held = OpenOptions::new().read(true).share_mode(1).open(profile.root().join("settings.json")).unwrap();
    let receipt = preferences.save_desktop(&profile, "openAtLogin", true).unwrap();
    assert!(matches!(timeout(Duration::from_secs(3), preferences.wait_local(receipt.clone())).await.unwrap(), Err(ProfileError::Storage)));
    assert!(!preferences.desktop().open_at_login);
    assert!(preferences.save_desktop(&profile, "openAtLogin", true).is_none());
    drop(held);
    assert_eq!(application.shutdown().await, Err(ApplicationError::Settings));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    assert_eq!(profile.read_settings().unwrap()["futureNative"], json!({"unchanged":true}));
    assert!(matches!(preferences.wait_local(receipt).await, Err(ProfileError::Storage)));
}

#[tokio::test]
async fn accepted_desktop_value_is_not_compensated_by_a_later_failed_save_of_a_different_field() {
    let temporary = temporary(); let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone()); let preferences = application.audio_preferences.clone();
    let accepted = preferences.save_desktop(&profile, "openAtLogin", true).unwrap();
    timeout(Duration::from_secs(3), preferences.wait_local(accepted)).await.unwrap().unwrap();
    let held = OpenOptions::new().read(true).share_mode(1).open(profile.root().join("settings.json")).unwrap();
    let failed = preferences.save_desktop(&profile, "minimizeToTray", false).unwrap();
    assert!(matches!(timeout(Duration::from_secs(3), preferences.wait_local(failed)).await.unwrap(), Err(ProfileError::Storage)));
    assert!(preferences.desktop().open_at_login);
    assert!(preferences.desktop().minimize_to_tray);
    drop(held);
    assert_eq!(application.shutdown().await, Err(ApplicationError::Settings));
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"], json!({"openAtLogin":true,"minimizeToTray":true}));
}

#[tokio::test]
async fn original_desktop_save_refuses_pending_overlap_foreign_profile_and_unknown_fields_before_mutation() {
    let temporary = temporary(); let original = profile(&temporary.path().join("original")); let foreign = profile(&temporary.path().join("foreign"));
    let application = application(original.clone()); let preferences = application.audio_preferences.clone();
    let initial = preferences.local_save(&original).unwrap(); preferences.wait_local(initial).await.unwrap();
    assert!(preferences.save_desktop(&foreign, "openAtLogin", true).is_none());
    assert!(preferences.save_desktop(&original, "relayOnly", false).is_none());
    assert!(!preferences.desktop().open_at_login);
    let receipt = preferences.save_desktop(&original, "openAtLogin", true).unwrap();
    assert!(preferences.save_desktop(&original, "minimizeToTray", false).is_none());
    assert!(preferences.desktop().minimize_to_tray);
    assert!(!preferences.desktop_setting("openAtLogin", false));
    assert!(preferences.desktop_setting("minimizeToTray", false));
    timeout(Duration::from_secs(3), preferences.wait_local(receipt)).await.unwrap().unwrap();
    let next = preferences.save_desktop(&original, "minimizeToTray", false).unwrap();
    timeout(Duration::from_secs(3), preferences.wait_local(next)).await.unwrap().unwrap();
    assert_eq!(original.read_settings().unwrap()["nativeDesktop"], json!({"openAtLogin":true,"minimizeToTray":false}));
    assert_eq!(foreign.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    assert_eq!(application.shutdown().await, Ok(()));
}

#[tokio::test]
async fn dropped_admitted_desktop_waiter_does_not_cancel_or_compensate_a_successful_original_write() {
    let temporary = temporary(); let profile = profile(&temporary.path().join("native-profile"));
    let application = application(profile.clone()); let preferences = application.audio_preferences.clone();
    let receipt = preferences.save_desktop(&profile, "openAtLogin", true).unwrap();
    assert!(timeout(Duration::from_millis(20), preferences.wait_local(receipt.clone())).await.is_err());
    timeout(Duration::from_secs(3), preferences.wait_local(receipt)).await.unwrap().unwrap();
    assert!(preferences.desktop().open_at_login);
    assert_eq!(profile.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], true);
    assert_eq!(application.shutdown().await, Ok(()));
}

#[tokio::test]
async fn durable_desktop_reads_only_the_original_profile_after_its_writer_receipt_and_rejects_closed_owner() {
    let temporary = temporary(); let original = profile(&temporary.path().join("original")); let foreign = profile(&temporary.path().join("foreign"));
    let application = application(original.clone()); let preferences = application.audio_preferences.clone();
    let initial = preferences.local_save(&original).unwrap(); preferences.wait_local(initial).await.unwrap();
    assert!(matches!(preferences.durable_desktop(foreign).await, Err(ProfileError::Storage)));
    let receipt = preferences.save_desktop(&original, "openAtLogin", true).unwrap();
    assert!(timeout(Duration::from_millis(20), preferences.durable_desktop(original.clone())).await.is_err());
    assert_eq!(original.read_settings().unwrap()["nativeDesktop"]["openAtLogin"], false);
    preferences.wait_local(receipt).await.unwrap();
    assert_eq!(preferences.durable_desktop(original.clone()).await.unwrap(), DesktopPreferences { open_at_login: true, minimize_to_tray: true });
    application.shutdown().await.unwrap();
    assert!(matches!(preferences.durable_desktop(original).await, Err(ProfileError::Storage)));
}

#[tokio::test]
async fn durable_desktop_refuses_corrupt_or_mismatched_storage_instead_of_using_memory_defaults() {
    for value in [json!(null), json!({"nativeDesktop":null}), json!({"nativeDesktop":{"openAtLogin":"true"}}), json!({"nativeDesktop":{"minimizeToTray":0}}), json!({"nativeDesktop":{"openAtLogin":true}})] {
        let temporary = temporary(); let profile = profile(&temporary.path().join("native-profile"));
        let application = application(profile.clone()); let preferences = application.audio_preferences.clone();
        let initial = preferences.local_save(&profile).unwrap(); preferences.wait_local(initial).await.unwrap();
        profile.write_settings(&value).unwrap();
        assert!(matches!(preferences.durable_desktop(profile.clone()).await, Err(ProfileError::Storage)));
        assert_eq!(profile.read_settings().unwrap(), value);
        application.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn invalid_initial_desktop_schema_cannot_become_recovery_authority_after_an_unrelated_writer_save() {
    let temporary = temporary(); let profile = profile(&temporary.path().join("native-profile"));
    profile.write_settings(&json!({"nativeDesktop":{"openAtLogin":"invalid"}})).unwrap();
    let application = application(profile.clone()); let preferences = application.audio_preferences.clone();
    assert!(preferences.language("en"));
    let saved = preferences.local_save(&profile).unwrap(); preferences.wait_local(saved).await.unwrap();
    assert!(matches!(preferences.durable_desktop(profile).await, Err(ProfileError::Storage)));
    application.shutdown().await.unwrap();
}
