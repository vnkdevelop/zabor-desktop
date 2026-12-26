use super::*;
use crate::achievements::{AchievementTarget, AchievementsView};

#[tokio::test]
async fn achievement_terminal_receipt_waits_for_original_response_and_keeps_parser_failures_typed()
{
    for (method, target) in [
        ("GetMyAchievements", AchievementTarget::Own),
        (
            "GetUserAchievements",
            AchievementTarget::Peer("peer".into()),
        ),
    ] {
        for payload in [
            json!("{}"),
            Value::Null,
            json!(""),
            json!({}),
            json!("[]"),
            json!("not-json"),
        ] {
            let fixture = fixture(method, Some(Ok(payload))).await;
            let (application, _) = application(&fixture);
            assert!(matches!(
                application.account(authenticate(None)).await,
                Ok(Outcome::SignedIn(_))
            ));
            let mut view = AchievementsView::default();
            let query = view
                .begin(
                    application.intents(),
                    application.intents().ticket(),
                    "owner",
                    target.clone(),
                )
                .unwrap();
            let request = application.account(Operation::Achievements(query.clone()));
            tokio::pin!(request);
            tokio::select! {
                result = &mut request => panic!("achievement receipt preceded original response: {}", result.is_ok()),
                _ = fixture.held.notified() => {},
            }
            fixture.release.notify_one();
            assert!(
                matches!(timeout(Duration::from_secs(3), request).await.unwrap(), Ok(Outcome::Achievements { query: completed, settled: true }) if completed == query)
            );
            assert!(query.alive());
            assert!(application
                .intents()
                .is_current(query.ticket(), IntentScope::Session));
            application.shutdown().await.unwrap();
            fixture.finish().await;
        }
    }
}

#[tokio::test]
async fn achievement_query_close_preserves_session_but_observer_drop_deadline_and_logout_retain_cancellation(
) {
    for mode in ["close", "drop", "timeout", "logout"] {
        let fixture = fixture("GetMyAchievements", None).await;
        let (application, _) = application(&fixture);
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        let ticket = application.intents().ticket();
        let mut view = AchievementsView::default();
        let query = view
            .begin(
                application.intents(),
                ticket,
                "owner",
                AchievementTarget::Own,
            )
            .unwrap();
        let mut request = Box::pin(application.account_with_timeout(
            Operation::Achievements(query.clone()),
            Duration::from_millis(500),
        ));
        tokio::select! {
            result = &mut request => panic!("achievement receipt was not held: {}", result.is_ok()),
            _ = fixture.held.notified() => {},
        }
        match mode {
            "close" => {
                view.close();
                assert!(
                    matches!(timeout(Duration::from_secs(2), &mut request).await.unwrap(), Ok(Outcome::Achievements { query: completed, .. }) if completed == query)
                );
                assert!(application
                    .intents()
                    .is_current(ticket, IntentScope::Session));
                assert!(application.intents().is_current(ticket, IntentScope::Voice));
            }
            "drop" => {
                drop(request);
            }
            "timeout" => {
                assert!(matches!(request.await, Err(Error::Timeout)));
            }
            "logout" => {
                application.submit(Command::Logout).unwrap();
                assert!(matches!(request.await, Err(Error::Cancelled)));
            }
            _ => unreachable!(),
        }
        if mode != "close" {
            assert!(!application
                .intents()
                .is_current(ticket, IntentScope::Session));
        }
        application.shutdown().await.unwrap();
        fixture.finish().await;
    }
}

#[tokio::test]
async fn achievement_queries_require_authenticated_owner_and_exact_original_ticket() {
    let fixture = fixture("none", None).await;
    let (application, _) = application(&fixture);
    let mut view = AchievementsView::default();
    let query = view
        .begin(
            application.intents(),
            application.intents().ticket(),
            "owner",
            AchievementTarget::Own,
        )
        .unwrap();
    assert!(matches!(
        application.account(Operation::Achievements(query)).await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    let query = view
        .begin(
            application.intents(),
            application.intents().ticket(),
            "foreign",
            AchievementTarget::Own,
        )
        .unwrap();
    assert!(matches!(
        application.account(Operation::Achievements(query)).await,
        Err(Error::Auth(AuthError::Network))
    ));
    let query = view
        .begin(
            application.intents(),
            application.intents().ticket(),
            "owner",
            AchievementTarget::Own,
        )
        .unwrap();
    application.intents().request(CriticalAction::Leave);
    assert!(matches!(
        application.account(Operation::Achievements(query)).await,
        Err(Error::Auth(AuthError::Validation(_)))
    ));
    application.shutdown().await.unwrap();
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn achievement_profile_receipt_waits_for_original_io_ack_and_retained_join() {
    use crate::application::app_ui::Event;
    for accept in [false, true] {
        let fixture = fixture("GetMyAchievements", Some(Ok(json!("{\"unlockedIds\":[\"hidden-owned\"],\"unlockedHiddenDefs\":[{\"id\":\"hidden-owned\",\"icon\":\"x\",\"maxValue\":1,\"statKey\":\"hiddenStat\",\"titleRu\":\"r\",\"descriptionRu\":\"r\",\"titleEn\":\"e\",\"descriptionEn\":\"e\"}]}")))).await;
        let root = tempfile::tempdir().unwrap();
        let profile = Arc::new(crate::profile::Profile::open(root.path()).unwrap());
        let (updates, mut events) = mpsc::unbounded_channel();
        let application = Application::start(
            fixture.endpoint.clone(),
            Some(profile.clone()),
            Arc::new(move |event| {
                let _ = updates.send(event);
            }),
            Arc::new(|_| panic!("achievement fixture captured media")),
        )
        .unwrap();
        assert!(matches!(
            application.account(authenticate(None)).await,
            Ok(Outcome::SignedIn(_))
        ));
        let mut view = AchievementsView::default();
        let query = view
            .begin(
                application.intents(),
                application.intents().ticket(),
                "owner",
                AchievementTarget::Own,
            )
            .unwrap();
        let request = application.account(Operation::Achievements(query.clone()));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => panic!("achievement bypassed held protocol: {}", result.is_ok()),
            _ = fixture.held.notified() => {},
        }
        fixture.release.notify_one();
        let (result, plan, acknowledge) = timeout(Duration::from_secs(3), async {
            loop {
                tokio::select! {
                    result = &mut request => panic!("achievement bypassed original IO acknowledgement: {}", result.is_ok()),
                    event = events.recv() => {
                        if let Some(UiEvent::App(Event::AchievementProposal { result, plan, acknowledge })) = event.unwrap().for_current(application.intents()) { break (result, plan, acknowledge); }
                    }
                }
            }
        }).await.unwrap();
        assert_eq!(result.query, query);
        assert!(view.accept(application.intents(), &query, result.result));
        let committed = if accept {
            plan.commit_if_current(application.intents(), &view)
        } else {
            None
        };
        acknowledge.send(committed).unwrap();
        assert!(
            matches!(timeout(Duration::from_secs(3), request).await.unwrap(), Ok(Outcome::Achievements { query: completed, settled }) if completed == query && settled == accept)
        );
        assert!(application
            .intents()
            .is_current(query.ticket(), IntentScope::Session));
        let stored = crate::achievement_store::load(&profile, "owner").unwrap();
        assert_eq!(stored.definition("owner", "hidden-owned").is_some(), accept);
        assert!(stored.definition("foreign", "hidden-owned").is_none());
        application.shutdown().await.unwrap();
        fixture.finish().await;
    }
}
