use super::*;
use zabor_native::achievements::parse_result;
use zabor_native::critical_intents::{CriticalAction, IntentScope};

fn application() -> Application {
    Application::start(
        "http://127.0.0.1:1234/zabor_v3".into(),
        None,
        std::sync::Arc::new(|_| {}),
        std::sync::Arc::new(|_| panic!("achievement controller acquired media")),
    )
    .unwrap()
}

fn data() -> AchievementData {
    parse_result(&serde_json::json!("{\"unlockedIds\":[\"hidden-owned\"],\"unlockedHiddenDefs\":[{\"id\":\"hidden-owned\",\"icon\":\"x\",\"maxValue\":1,\"statKey\":\"hiddenStat\",\"titleRu\":\"r\",\"descriptionRu\":\"r\",\"titleEn\":\"e\",\"descriptionEn\":\"e\"}]}" )).unwrap()
}

fn proposal(
    query: &AchievementQuery,
) -> (Event, tokio::sync::oneshot::Receiver<Option<HiddenCatalog>>) {
    let data = data();
    let catalog = HiddenCatalog::empty(query.owner()).unwrap();
    let plan = catalog.prepare_response(query, &data).unwrap().unwrap();
    let (acknowledge, receiver) = tokio::sync::oneshot::channel();
    (
        Event::AchievementProposal {
            result: Box::new(AchievementResult {
                query: query.clone(),
                result: Ok(data),
                catalog: Some(catalog),
                storage_failed: false,
            }),
            plan,
            acknowledge,
        },
        receiver,
    )
}

#[tokio::test]
async fn controller_ack_is_exact_owner_revision_query_and_original_plan_not_queue_admission() {
    let application = application();
    let controller = Controller::default();
    let query = controller.begin(&application, "owner", 1, None).unwrap();
    let (event, mut receipt) = proposal(&query);
    let metadata = controller.stage("owner", event).unwrap().unwrap();
    assert_eq!(metadata.revision, 1);
    assert!(metadata.user_id.is_none());
    assert!(receipt.try_recv().is_err());
    assert!(!controller
        .acknowledge(&application, "foreign", 1, true)
        .unwrap());
    assert!(!controller
        .acknowledge(&application, "owner", 2, true)
        .unwrap());
    assert!(receipt.try_recv().is_err());
    assert!(
        !controller
            .presentation(&application, "owner", 1, &query, true)
            .unwrap()
            .available
    );
    assert!(controller
        .acknowledge(&application, "owner", 1, true)
        .unwrap());
    let catalog = receipt.await.unwrap().unwrap();
    assert!(catalog.definition("owner", "hidden-owned").is_some());
    assert!(catalog.definition("foreign", "hidden-owned").is_none());
    assert!(!controller
        .acknowledge(&application, "owner", 1, true)
        .unwrap());
    assert!(
        !controller
            .presentation(&application, "owner", 1, &query, false)
            .unwrap()
            .available
    );
    controller
        .stage(
            "owner",
            Event::AchievementsStored {
                query: query.clone(),
                result: Ok(Some(catalog)),
            },
        )
        .unwrap();
    let presentation = controller
        .presentation(&application, "owner", 1, &query, true)
        .unwrap();
    assert!(presentation.available);
    assert_eq!(presentation.data.unwrap().unlocked_hidden_defs.len(), 1);
    assert!(controller
        .commit(&application, "owner", 1, &query, || true)
        .unwrap());
    application.shutdown().await.unwrap();
}

#[tokio::test]
async fn controller_rejected_ack_close_replacement_logout_and_storage_failure_never_commit_data() {
    for mode in ["reject", "close", "replace", "logout", "storage"] {
        let application = application();
        let controller = Controller::default();
        let query = controller.begin(&application, "owner", 1, None).unwrap();
        let (event, receipt) = proposal(&query);
        controller.stage("owner", event).unwrap();
        match mode {
            "close" => {
                assert!(controller.close("owner", 1).unwrap());
            }
            "replace" => {
                controller
                    .begin(&application, "owner", 2, Some("peer".into()))
                    .unwrap();
            }
            "logout" => {
                application.intents().request(CriticalAction::Logout);
            }
            "storage" => {
                assert!(controller
                    .acknowledge(&application, "owner", 1, true)
                    .unwrap());
                assert!(receipt.await.unwrap().is_some());
                controller
                    .stage(
                        "owner",
                        Event::AchievementsStored {
                            query: query.clone(),
                            result: Err(ProfileError::Storage),
                        },
                    )
                    .unwrap();
                assert!(
                    !controller
                        .presentation(&application, "owner", 1, &query, true)
                        .unwrap()
                        .available
                );
                application.shutdown().await.unwrap();
                continue;
            }
            _ => {}
        }
        assert!(!controller
            .acknowledge(&application, "owner", 1, false)
            .unwrap());
        assert!(receipt.await.ok().flatten().is_none());
        assert!(!controller
            .presentation(&application, "owner", 1, &query, true)
            .is_ok_and(|presentation| presentation.available));
        if matches!(mode, "close" | "replace" | "logout") {
            assert!(controller
                .commit(&application, "owner", 1, &query, || true)
                .is_none());
        } else {
            assert!(application
                .intents()
                .is_current(query.ticket(), IntentScope::Session));
        }
        controller.close_all();
        application.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn controller_projects_durable_definitions_only_for_current_own_unlocked_ids() {
    let application = application();
    let controller = Controller::default();
    let query = controller.begin(&application, "owner", 1, None).unwrap();
    let (event, receipt) = proposal(&query);
    controller.stage("owner", event).unwrap();
    controller
        .acknowledge(&application, "owner", 1, true)
        .unwrap();
    let catalog = receipt.await.unwrap().unwrap();
    controller
        .stage(
            "owner",
            Event::AchievementsStored {
                query: query.clone(),
                result: Ok(Some(catalog)),
            },
        )
        .unwrap();
    assert!(
        controller
            .presentation(&application, "owner", 1, &query, true)
            .unwrap()
            .available
    );
    for (revision, user_id, expected) in [(2, None, 1), (3, Some("peer".into()), 0)] {
        let current = controller
            .begin(&application, "owner", revision, user_id)
            .unwrap();
        let mut current_data = data();
        current_data.unlocked_hidden_defs.clear();
        let catalog = controller.state.lock().unwrap().catalog.clone();
        controller
            .stage(
                "owner",
                Event::Achievements(Box::new(AchievementResult {
                    query: current.clone(),
                    result: Ok(current_data),
                    catalog,
                    storage_failed: false,
                })),
            )
            .unwrap();
        let presentation = controller
            .presentation(&application, "owner", revision, &current, true)
            .unwrap();
        assert_eq!(
            presentation.data.unwrap().unlocked_hidden_defs.len(),
            expected
        );
        assert!(controller
            .presentation(&application, "owner", 1, &query, true)
            .is_err());
    }
    let current = controller
        .begin(&application, "replacement", 4, None)
        .unwrap();
    let mut current_data = data();
    current_data.unlocked_hidden_defs.clear();
    controller
        .stage(
            "replacement",
            Event::Achievements(Box::new(AchievementResult {
                query: current.clone(),
                result: Ok(current_data),
                catalog: None,
                storage_failed: false,
            })),
        )
        .unwrap();
    assert!(controller
        .presentation(&application, "replacement", 4, &current, true)
        .unwrap()
        .data
        .unwrap()
        .unlocked_hidden_defs
        .is_empty());
    assert!(controller.state.lock().unwrap().catalog.is_none());
    application.shutdown().await.unwrap();
}

#[tokio::test]
async fn controller_bounds_staging_and_rejects_foreign_stale_and_duplicate_proposals() {
    let application = application();
    let controller = Controller::default();
    let query = controller.begin(&application, "owner", 1, None).unwrap();
    assert!(controller.begin(&application, "owner", 1, None).is_err());
    assert!(controller
        .begin(&application, "owner", 2, Some("owner".into()))
        .is_err());
    let (event, receipt) = proposal(&query);
    assert!(controller.stage("foreign", event).unwrap().is_none());
    assert!(receipt.await.is_err());
    let (event, receipt) = proposal(&query);
    controller.stage("owner", event).unwrap();
    let (event, duplicate) = proposal(&query);
    assert!(controller.stage("owner", event).is_err());
    assert!(duplicate.await.is_err());
    assert!(!controller.close("foreign", 1).unwrap());
    assert!(!controller.close("owner", 2).unwrap());
    let (stale_event, stale_receipt) = proposal(&query);
    assert!(controller.close("owner", 1).unwrap());
    assert!(receipt.await.is_err());
    assert!(!query.alive());
    assert!(application
        .intents()
        .is_current(query.ticket(), IntentScope::Session));
    assert!(controller.stage("owner", stale_event).unwrap().is_none());
    assert!(stale_receipt.await.is_err());
    application.shutdown().await.unwrap();
}
