use super::*;
use crate::profile::Profile;

pub(super) fn profile(owner: Option<&str>) -> (tempfile::TempDir, Arc<Profile>) {
    let root = tempfile::Builder::new()
        .prefix("zabor-hybrid-resume-native-")
        .tempdir()
        .unwrap();
    let profile = Arc::new(Profile::open(root.path()).unwrap());
    if let Some(owner) = owner {
        profile
            .save_session(
                owner,
                &Credentials {
                    username: "fixture".into(),
                    password: Zeroizing::new("fixture-only".into()),
                },
            )
            .unwrap();
    }
    (root, profile)
}

pub(super) async fn signed_out(events: &Mutex<Vec<&'static str>>) {
    timeout(Duration::from_secs(3), async {
        while !events.lock().unwrap().contains(&"signed-out") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resume_empty_and_corrupt_original_profiles_do_not_connect_or_authenticate() {
    for corrupt in [false, true] {
        let fixture = fixture("handshake", None).await;
        let (root, profile) = profile(None);
        if corrupt {
            std::fs::write(root.path().join("session.enc"), b"fixture-invalid-session").unwrap();
        }
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        let result = application.account(Operation::ResumeSession).await;
        if corrupt {
            assert!(matches!(result, Err(Error::SessionStorage)));
            assert_eq!(
                std::fs::read(root.path().join("session.enc")).unwrap(),
                b"fixture-invalid-session"
            );
        } else {
            assert!(matches!(result, Ok(Outcome::SessionResumed(None))));
        }
        assert!(timeout(Duration::from_millis(30), fixture.held.notified())
            .await
            .is_err());
        assert!(fixture.methods.is_empty());
        assert!(events.lock().unwrap().is_empty());
        assert!(!application.audio_runtime.demand.has_voice());
        assert_eq!(application.shutdown().await, Ok(()));
        drop(application);
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn explicit_authentication_recovers_from_corrupt_saved_storage_and_resume_observes_new_owner()
{
    let mut fixture = fixture("unused", None).await;
    let (root, profile) = profile(None);
    std::fs::write(root.path().join("session.enc"), b"fixture-invalid-session").unwrap();
    let (application, _) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Err(Error::SessionStorage)
    ));
    assert!(
        matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(data)) if data.user.id == "owner")
    );
    assert_eq!(profile.load_session().unwrap().unwrap().user_id, "owner");
    while fixture.methods.try_recv().is_ok() {}
    assert!(
        matches!(application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(Some(owner))) if owner == "owner")
    );
    assert!(fixture.methods.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    drop(application);
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn failed_original_saved_session_clear_is_not_reported_as_successful_empty_resume() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = fixture("Login", Some(Ok(Value::Null))).await;
    let (root, profile) = profile(Some("owner"));
    let original = std::fs::read(root.path().join("session.enc")).unwrap();
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    let request = application.account(Operation::ResumeSession);
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("clear failure did not reach saved Login"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    let exclusive = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(root.path().join("session.enc"))
        .unwrap();
    fixture.release.notify_one();
    assert!(matches!(request.await, Err(Error::SessionStorage)));
    drop(exclusive);
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    assert_eq!(
        std::fs::read(root.path().join("session.enc")).unwrap(),
        original
    );
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Err(Error::SessionStorage)
    ));
    assert_eq!(application.shutdown().await, Err(ApplicationError::Session));
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn resume_waits_for_original_saved_login_and_bootstrap_without_duplicate_authentication() {
    for method in ["Login", "GetFriends", "GetIceServers"] {
        let mut fixture = fixture(method, None).await;
        let (root, profile) = profile(Some("owner"));
        let original = std::fs::read(root.path().join("session.enc")).unwrap();
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        let ticket = application.intents().ticket();
        let request = application.account(Operation::ResumeSession);
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("resume preceded original restoration"); },
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        assert!(!events.lock().unwrap().contains(&"signed-in"));
        fixture.release.notify_one();
        assert!(
            matches!(request.await, Ok(Outcome::SessionResumed(Some(owner))) if owner == "owner")
        );
        assert_eq!(
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| **event == "signed-in")
                .count(),
            1
        );
        assert!(application
            .intents()
            .is_current(ticket, IntentScope::Session));
        let mut methods = Vec::new();
        while let Ok(method) = fixture.methods.try_recv() {
            methods.push(method);
        }
        assert_eq!(
            methods.iter().filter(|method| *method == "Login").count(),
            1
        );
        assert_eq!(
            methods
                .iter()
                .filter(|method| *method == "CheckUserExists")
                .count(),
            1
        );
        assert!(
            matches!(application.account(Operation::ResumeSession).await,
            Ok(Outcome::SessionResumed(Some(owner))) if owner == "owner")
        );
        assert!(fixture.methods.is_empty());
        assert!(!application.audio_runtime.demand.has_voice());
        assert_eq!(application.shutdown().await, Ok(()));
        assert_eq!(
            std::fs::read(root.path().join("session.enc")).unwrap(),
            original
        );
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn resume_owner_mismatch_clears_original_saved_session_before_any_signed_in_projection() {
    let fixture = fixture("Login", None).await;
    let (root, profile) = profile(Some("different-saved-owner"));
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    let request = application.account(Operation::ResumeSession);
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("mismatch was not held"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    assert!(matches!(request.await, Err(Error::SessionOwner)));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    assert!(events.lock().unwrap().contains(&"signed-out"));
    assert!(profile.load_session().unwrap().is_none());
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Err(Error::SessionOwner)
    ));
    assert!(!application.audio_runtime.demand.has_voice());
    assert_eq!(application.shutdown().await, Ok(()));
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn resume_preserves_terminal_invalid_throttled_and_network_errors_and_original_retry_budget()
{
    for (reply, error, retained) in [
        (Ok(Value::Null), AuthError::InvalidPassword, false),
        (
            Err("ZABOR_CLIENT_REJECTED"),
            AuthError::ClientRejected,
            false,
        ),
        (
            Err("ZABOR_AUTH_THROTTLED:121"),
            AuthError::Throttled(3),
            true,
        ),
        (Ok(json!(false)), AuthError::Network, true),
    ] {
        let mut fixture = fixture("Login", Some(reply)).await;
        let (root, profile) = profile(Some("owner"));
        let original = std::fs::read(root.path().join("session.enc")).unwrap();
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        let ticket = application.intents().ticket();
        let request = application.account(Operation::ResumeSession);
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("failure did not wait for saved Login"); },
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
        fixture.release.notify_one();
        assert!(matches!(request.await, Err(Error::Auth(actual)) if actual == error));
        assert!(!events.lock().unwrap().contains(&"signed-in"));
        assert!(application
            .intents()
            .is_current(ticket, IntentScope::Session));
        assert_eq!(profile.load_session().unwrap().is_some(), retained);
        while fixture.methods.try_recv().is_ok() {}
        assert!(
            matches!(application.account(Operation::ResumeSession).await,
            Err(Error::Auth(actual)) if actual == error)
        );
        assert!(fixture.methods.is_empty());
        if retained {
            assert_eq!(
                std::fs::read(root.path().join("session.enc")).unwrap(),
                original
            );
        }
        assert_eq!(application.shutdown().await, Ok(()));
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn late_resume_observes_original_background_authentication_success_or_failure() {
    for reply in [Ok(response("Login")), Err("ZABOR_AUTH_THROTTLED:121")] {
        let mut fixture = fixture("Login", Some(reply.clone())).await;
        let (root, profile) = profile(Some("owner"));
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        timeout(Duration::from_secs(3), fixture.held.notified())
            .await
            .unwrap();
        let request = application.account(Operation::ResumeSession);
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("resume bypassed in-flight original background Login"); },
            _ = tokio::task::yield_now() => {},
        }
        fixture.release.notify_one();
        let result = request.await;
        if reply.is_ok() {
            assert!(matches!(result, Ok(Outcome::SessionResumed(Some(owner))) if owner == "owner"));
            assert!(events.lock().unwrap().contains(&"signed-in"));
        } else {
            assert!(matches!(result, Err(Error::Auth(AuthError::Throttled(3)))));
            assert!(!events.lock().unwrap().contains(&"signed-in"));
        }
        let mut logins = 0;
        while let Ok(method) = fixture.methods.try_recv() {
            logins += usize::from(method == "Login");
        }
        assert_eq!(logins, 1);
        assert_eq!(application.shutdown().await, Ok(()));
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn resume_drop_timeout_and_priority_logout_revoke_exact_ticket_and_drain_original_clear() {
    for action in ["drop", "timeout", "logout", "replacement"] {
        let fixture = fixture("Login", None).await;
        let (root, profile) = profile(Some("owner"));
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        let ticket = application.intents().ticket();
        {
            let budget = if action == "timeout" {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(10)
            };
            let request = application.account_with_ticket(Operation::ResumeSession, budget, ticket);
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => { let _ = result; panic!("cancellation did not reach saved Login"); },
                result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
            }
            if action == "timeout" {
                assert!(matches!(request.await, Err(Error::Timeout)));
            } else if action != "drop" {
                assert_eq!(application.submit(Command::Logout), Ok(()));
                assert!(matches!(request.await, Err(Error::Cancelled)));
            }
        }
        assert!(!application
            .intents()
            .is_current(ticket, IntentScope::Session));
        let replacement = application.intents().ticket();
        assert!(!application
            .intents()
            .request_if_current(ticket, CriticalAction::Logout));
        assert_eq!(application.intents().ticket(), replacement);
        fixture.release.notify_one();
        signed_out(&events).await;
        assert_eq!(application.shutdown().await, Ok(()));
        assert!(!events.lock().unwrap().contains(&"signed-in"));
        assert!(profile.load_session().unwrap().is_none());
        drop(application);
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn window_close_cancels_held_resume_but_preserves_saved_profile_for_owned_restart() {
    let fixture = fixture("Login", None).await;
    let (root, profile) = profile(Some("owner"));
    let original = std::fs::read(root.path().join("session.enc")).unwrap();
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    let request = application.account(Operation::ResumeSession);
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("close did not reach saved Login"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(matches!(
        request.await,
        Err(Error::Application(ApplicationError::Closed))
    ));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    assert_eq!(
        std::fs::read(root.path().join("session.enc")).unwrap(),
        original
    );
    fixture.finish().await;
    drop(profile);
    let fixture = super::fixture("unused", None).await;
    let reopened = Arc::new(Profile::open(root.path()).unwrap());
    let (application, _) = application_with_profile(&fixture, Some(reopened.clone()));
    assert!(
        matches!(application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(Some(owner))) if owner == "owner")
    );
    assert_eq!(application.shutdown().await, Ok(()));
    assert_eq!(
        std::fs::read(root.path().join("session.enc")).unwrap(),
        original
    );
    drop(application);
    drop(reopened);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn resume_fails_with_network_when_hub_closes_during_bootstrap_audio_settings() {
    let fixture = fixture("GetAudioSettings", None).await;
    let (root, profile) = profile(Some("owner"));
    let original = std::fs::read(root.path().join("session.enc")).unwrap();
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    let request = application.account(Operation::ResumeSession);
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("resume completed before GetAudioSettings close"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.finish().await;
    assert!(matches!(request.await, Err(Error::Auth(AuthError::Network))));
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    assert_eq!(
        std::fs::read(root.path().join("session.enc")).unwrap(),
        original
    );
    assert_eq!(application.shutdown().await, Ok(()));
    drop(profile);
    root.close().unwrap();
}
