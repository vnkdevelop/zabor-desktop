use super::*;
use crate::profile::Profile;

async fn holder(
    profile: Arc<Profile>,
) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let prepared = profile
        .prepare_session(
            "unused-holder",
            &Credentials {
                username: "fixture".into(),
                password: Zeroizing::new("fixture-only".into()),
            },
        )
        .unwrap();
    let entered = Arc::new(Notify::new());
    let notify = entered.clone();
    let (release, waiting) = std::sync::mpsc::channel();
    let job = tokio::task::spawn_blocking(move || {
        assert!(!profile
            .commit_session_if(
                prepared,
                || {
                    notify.notify_one();
                    waiting.recv().unwrap();
                    false
                },
                || false
            )
            .unwrap());
    });
    timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    (release, job)
}

#[tokio::test]
async fn logout_completion_waits_for_original_clear_and_join_and_services_leave_without_another_account_lane(
) {
    let fixture = fixture("unused", None).await;
    let (root, profile) = resume::profile(Some("owner"));
    profile.write_settings(&json!({"language":"ru"})).unwrap();
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(Some(_)))
    ));
    let (release, job) = holder(profile.clone()).await;
    let original = application.intents().ticket();
    let request = application.begin_logout_with_ticket(original).unwrap();
    let ticket = application.intents().ticket();
    assert!(!application
        .intents()
        .is_current(original, IntentScope::Session));
    resume::signed_out(&events).await;
    let receipt = request.wait(Duration::from_secs(10));
    tokio::pin!(receipt);
    assert!(timeout(Duration::from_millis(30), receipt.as_mut())
        .await
        .is_err());
    assert_eq!(application.submit(Command::Leave), Ok(()));
    assert!(timeout(Duration::from_millis(30), receipt.as_mut())
        .await
        .is_err());
    assert!(application
        .intents()
        .is_current(ticket, IntentScope::Session));
    release.send(()).unwrap();
    job.await.unwrap();
    let completed = receipt.await.unwrap();
    assert_eq!(completed.ticket, ticket);
    assert!(completed.session_cleared && completed.cleanup_complete);
    assert!(profile.load_session().unwrap().is_none());
    assert_eq!(profile.read_settings().unwrap()["language"], "ru");
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(None))
    ));
    assert!(!application.audio_runtime.demand.has_voice());
    assert_eq!(application.shutdown().await, Ok(()));
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn logout_priority_cancels_held_login_without_full_queue_admission_or_late_authentication() {
    let fixture = fixture("Login", None).await;
    let (application, events) = application(&fixture);
    let original = application.intents().ticket();
    let login = application.account(authenticate(None));
    tokio::pin!(login);
    tokio::select! {
        result = &mut login => { let _ = result; panic!("Login did not reach original held invocation"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    for _ in 0..16 {
        application
            .submit(Command::CheckUserExists("fixture".into()))
            .unwrap();
    }
    let request = application.begin_logout_with_ticket(original).unwrap();
    assert!(matches!(login.await, Err(Error::Cancelled)));
    let ticket = application.intents().ticket();
    assert!(request.wait(Duration::from_secs(3)).await.is_ok());
    assert_eq!(application.intents().ticket(), ticket);
    fixture.release.notify_one();
    assert!(!events.lock().unwrap().contains(&"signed-in"));
    assert!(events.lock().unwrap().contains(&"signed-out"));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn coalesced_logout_observers_share_one_original_clear_and_dropping_one_cannot_cancel_the_other(
) {
    let fixture = fixture("unused", None).await;
    let (root, profile) = resume::profile(Some("owner"));
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(Some(_)))
    ));
    let (release, job) = holder(profile.clone()).await;
    let first = application
        .begin_logout_with_ticket(application.intents().ticket())
        .unwrap();
    let ticket = application.intents().ticket();
    resume::signed_out(&events).await;
    let retained = application.begin_logout_with_ticket(ticket).unwrap();
    assert_eq!(application.intents().ticket(), ticket);
    drop(first);
    release.send(()).unwrap();
    job.await.unwrap();
    assert_eq!(
        retained.wait(Duration::from_secs(3)).await.unwrap().ticket,
        ticket
    );
    assert_eq!(
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| **event == "signed-out")
            .count(),
        1
    );
    assert!(profile.load_session().unwrap().is_none());
    assert_eq!(application.shutdown().await, Ok(()));
    drop(application);
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn tracked_logout_can_join_original_untracked_logout_pending_or_clearing_without_owner_replacement(
) {
    for active in [false, true] {
        let fixture = fixture("unused", None).await;
        let (root, profile) = resume::profile(Some("owner"));
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        assert!(matches!(
            application.account(Operation::ResumeSession).await,
            Ok(Outcome::SessionResumed(Some(_)))
        ));
        let (release, job) = holder(profile.clone()).await;
        application.submit(Command::Logout).unwrap();
        let ticket = application.intents().ticket();
        if active {
            resume::signed_out(&events).await;
        }
        let request = application.begin_logout_with_ticket(ticket).unwrap();
        assert_eq!(application.intents().ticket(), ticket);
        release.send(()).unwrap();
        job.await.unwrap();
        assert_eq!(
            request.wait(Duration::from_secs(3)).await.unwrap().ticket,
            ticket
        );
        assert_eq!(
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| **event == "signed-out")
                .count(),
            1
        );
        assert!(profile.load_session().unwrap().is_none());
        assert_eq!(application.shutdown().await, Ok(()));
        drop(application);
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn dropped_and_timed_out_logout_observers_leave_original_clear_running_without_renewing_owner(
) {
    for timed_out in [false, true] {
        let fixture = fixture("unused", None).await;
        let (root, profile) = resume::profile(Some("owner"));
        let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
        assert!(matches!(
            application.account(Operation::ResumeSession).await,
            Ok(Outcome::SessionResumed(Some(_)))
        ));
        let (release, job) = holder(profile.clone()).await;
        let request = application
            .begin_logout_with_ticket(application.intents().ticket())
            .unwrap();
        let ticket = application.intents().ticket();
        resume::signed_out(&events).await;
        if timed_out {
            assert!(matches!(
                request.wait(Duration::from_millis(30)).await,
                Err(Error::Timeout)
            ));
        } else {
            drop(request);
        }
        assert_eq!(application.intents().ticket(), ticket);
        assert!(application
            .intents()
            .is_current(ticket, IntentScope::Session));
        release.send(()).unwrap();
        job.await.unwrap();
        assert!(matches!(
            application.account(Operation::ResumeSession).await,
            Ok(Outcome::SessionResumed(None))
        ));
        assert!(profile.load_session().unwrap().is_none());
        assert_eq!(application.shutdown().await, Ok(()));
        drop(application);
        drop(profile);
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn window_close_cancels_logout_receipt_but_drains_original_previously_registered_clear() {
    let fixture = fixture("unused", None).await;
    let (root, profile) = resume::profile(Some("owner"));
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(Some(_)))
    ));
    let (release, job) = holder(profile.clone()).await;
    let request = application
        .begin_logout_with_ticket(application.intents().ticket())
        .unwrap();
    resume::signed_out(&events).await;
    let closing = application.shutdown();
    tokio::pin!(closing);
    assert!(timeout(Duration::from_millis(30), closing.as_mut())
        .await
        .is_err());
    assert!(matches!(
        request.wait(Duration::from_secs(3)).await,
        Err(Error::Application(ApplicationError::Closed))
    ));
    release.send(()).unwrap();
    job.await.unwrap();
    assert_eq!(closing.await, Ok(()));
    assert!(profile.load_session().unwrap().is_none());
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn original_clear_failure_never_returns_a_successful_logout_receipt_or_hides_failed_join() {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = fixture("unused", None).await;
    let (root, profile) = resume::profile(Some("owner"));
    let (application, _) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(
        application.account(Operation::ResumeSession).await,
        Ok(Outcome::SessionResumed(Some(_)))
    ));
    let path = root.path().join("session.enc");
    let original = std::fs::read(&path).unwrap();
    let exclusive = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert!(matches!(
        application
            .logout_with_ticket(application.intents().ticket(), Duration::from_secs(3))
            .await,
        Err(Error::SessionStorage)
    ));
    drop(exclusive);
    assert_eq!(std::fs::read(path).unwrap(), original);
    assert_eq!(application.shutdown().await, Err(ApplicationError::Session));
    drop(application);
    drop(profile);
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn logout_deadline_validation_and_replaced_owner_never_request_another_critical_action() {
    let fixture = fixture("unused", None).await;
    let (application, _) = application(&fixture);
    let original = application.intents().ticket();
    for budget in [Duration::ZERO, Duration::from_secs(181)] {
        assert!(matches!(
            application.logout_with_ticket(original, budget).await,
            Err(Error::InvalidTimeout)
        ));
        assert_eq!(application.intents().ticket(), original);
    }
    let request = application.begin_logout_with_ticket(original).unwrap();
    application.intents().request(CriticalAction::Logout);
    let replacement = application.intents().ticket();
    assert!(matches!(
        request.wait(Duration::from_secs(3)).await,
        Err(Error::Cancelled)
    ));
    assert!(matches!(
        application.begin_logout_with_ticket(original),
        Err(Error::Application(ApplicationError::Stale))
    ));
    assert_eq!(application.intents().ticket(), replacement);
    assert_eq!(application.shutdown().await, Ok(()));
    assert!(matches!(
        application.begin_logout_with_ticket(replacement),
        Err(Error::Application(ApplicationError::Closed))
    ));
    fixture.finish().await;
}
