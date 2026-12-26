use super::super::account::{ChatAction, ChatResult};
use super::*;
use crate::chat_store::ChatStore;

#[tokio::test]
async fn account_file_stage_and_verified_save_use_original_worker_and_exact_native_grants() {
    use super::super::account::files::{Binding, FileAction, SourceSelection, TargetSelection};
    let (fixture, application, _, root, profile) = connected().await;
    let binding = Binding {
        intents: application.queue.intents.clone(),
        ticket: application.intents().ticket(),
        owner: "owner".into(),
        peer: "peer".into(),
    };
    let source = root.path().join("owned-source.bin");
    std::fs::write(&source, b"original granted file").unwrap();
    let selection =
        SourceSelection::from_native_paths(binding.clone(), vec![source.clone()]).unwrap();
    let result = application
        .account(Operation::Files(FileAction::StageGranted { selection }))
        .await
        .unwrap();
    let Outcome::Chat(ChatResult::View(view)) = result else {
        panic!("missing original staged file completion");
    };
    assert_eq!(view.messages.len(), 1);
    assert_eq!(view.messages[0].delivery, "pending");
    let id = view.messages[0].id.clone();
    let target = root.path().join("owned-save.bin");
    let selection = TargetSelection::from_native_path(binding, id.clone(), target.clone()).unwrap();
    let result = application
        .account(Operation::Files(FileAction::SaveGranted { selection }))
        .await
        .unwrap();
    let Outcome::Chat(ChatResult::View(view)) = result else {
        panic!("missing original verified save completion");
    };
    assert_eq!(
        view.messages[0].file.as_ref().unwrap().saved_path,
        Some(format!("native-saved:{id}"))
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"original granted file");
    assert!(
        matches!(application.account(Operation::Files(FileAction::Clear { peer: "peer".into(), id })).await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages[0].file.as_ref().unwrap().transfer_state == "deleted")
    );
    assert_eq!(std::fs::read(source).unwrap(), b"original granted file");
    assert_eq!(std::fs::read(target).unwrap(), b"original granted file");
    assert_eq!(application.shutdown().await, Ok(()));
    drop((application, profile));
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn account_file_save_waits_for_original_sqlite_metadata_and_leave_or_timeout_does_not_logout()
{
    use super::super::account::files::{Binding, FileAction, SourceSelection, TargetSelection};
    for timeout_observer in [false, true] {
        let (fixture, application, events, root, profile) = connected().await;
        let binding = Binding {
            intents: application.queue.intents.clone(),
            ticket: application.intents().ticket(),
            owner: "owner".into(),
            peer: "peer".into(),
        };
        let source = root.path().join("owned-source.bin");
        std::fs::write(&source, b"original saved file").unwrap();
        let selection = SourceSelection::from_native_paths(binding.clone(), vec![source]).unwrap();
        let result = application
            .account(Operation::Files(FileAction::StageGranted { selection }))
            .await
            .unwrap();
        let Outcome::Chat(ChatResult::View(view)) = result else {
            panic!("missing stage");
        };
        let id = view.messages[0].id.clone();
        let destination = root.path().join("owned-destination");
        std::fs::create_dir(&destination).unwrap();
        let target = destination.join("owned-save.bin");
        let selection =
            TargetSelection::from_native_path(binding.clone(), id, target.clone()).unwrap();
        let holder = rusqlite::Connection::open(root.path().join("chat.sqlite3")).unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        {
            let request = application.account_with_timeout(
                Operation::Files(FileAction::SaveGranted { selection }),
                if timeout_observer {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(3)
                },
            );
            tokio::pin!(request);
            assert!(timeout(Duration::from_millis(50), &mut request)
                .await
                .is_err());
            assert_eq!(std::fs::read(&target).unwrap(), b"original saved file");
            assert!(
                std::fs::rename(&destination, root.path().join("replaced-destination")).is_err()
            );
            let leave = application.leave_voice();
            tokio::pin!(leave);
            tokio::select! { result = &mut request => { let _ = result; panic!("file metadata wait did not remain held"); }, result = timeout(Duration::from_secs(1), &mut leave) => { result.unwrap().unwrap(); } }
            assert!(application
                .intents()
                .is_current(binding.ticket, IntentScope::Session));
            if timeout_observer {
                assert!(matches!(request.await, Err(Error::Timeout)));
                holder.execute_batch("COMMIT").unwrap();
            } else {
                holder.execute_batch("COMMIT").unwrap();
                assert!(
                    matches!(request.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages[0].file.as_ref().unwrap().saved_path.is_some())
                );
            }
        }
        assert!(
            matches!(application.account(Operation::Chat(ChatAction::Read { peer: "peer".into() })).await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages[0].file.as_ref().unwrap().saved_path.is_some())
        );
        assert!(!events.lock().unwrap().contains(&"signed-out"));
        assert_eq!(application.shutdown().await, Ok(()));
        drop((holder, application, profile));
        fixture.finish().await;
        root.close().unwrap();
    }
}

async fn connected() -> (
    Fixture,
    Application,
    Arc<Mutex<Vec<&'static str>>>,
    tempfile::TempDir,
    Arc<crate::profile::Profile>,
) {
    let fixture = fixture("unused", None).await;
    let (root, profile) = resume::profile(None);
    let (application, events) = application_with_profile(&fixture, Some(profile.clone()));
    assert!(matches!(
        application.account(authenticate(None)).await,
        Ok(Outcome::SignedIn(_))
    ));
    fixture
        .emit(
            "FriendAdded",
            json!([{"id":"peer","username":"peer","displayName":"Peer"}]),
        )
        .await;
    assert!(
        matches!(application.account(Operation::Roster(RosterAction::Refresh {})).await, Ok(Outcome::Roster(data)) if data.friends.iter().any(|user| user.id == "peer"))
    );
    assert!(
        matches!(application.account(Operation::Chat(ChatAction::Ready {})).await, Ok(Outcome::Chat(ChatResult::Ready { owner })) if owner == "owner")
    );
    (fixture, application, events, root, profile)
}

#[tokio::test]
async fn account_chat_uses_original_profile_and_terminal_text_history_delete_without_delivery_ack()
{
    let (fixture, application, _, root, profile) = connected().await;
    let result = application
        .account(Operation::Chat(ChatAction::SendText {
            peer: "peer".into(),
            text: "fixture text".into(),
        }))
        .await
        .unwrap();
    let Outcome::Chat(ChatResult::View(view)) = result else {
        panic!("missing native terminal history");
    };
    assert_eq!(view.messages.len(), 1);
    assert_eq!(view.messages[0].delivery, "pending");
    assert!(!view.connected);
    let id = view.messages[0].id.clone();
    let store = ChatStore::open(&root.path().join("chat.sqlite3")).unwrap();
    assert_eq!(
        store
            .conversation("owner", "peer", super::super::now_ms())
            .unwrap()
            .len(),
        1
    );
    assert!(
        matches!(application.account(Operation::Chat(ChatAction::Delete { peer: "peer".into(), id })).await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.is_empty())
    );
    assert!(store
        .conversation("owner", "peer", super::super::now_ms())
        .unwrap()
        .is_empty());
    assert!(matches!(
        application
            .account(Operation::Chat(ChatAction::Read {
                peer: "stranger".into()
            }))
            .await,
        Err(Error::ChatUnavailable)
    ));
    assert_eq!(application.shutdown().await, Ok(()));
    drop((store, application, profile));
    fixture.finish().await;
    root.close().unwrap();
}

#[tokio::test]
async fn cancelled_account_chat_observer_keeps_original_admitted_sqlite_write_and_session_owner() {
    for timeout_observer in [false, true] {
        let (fixture, application, events, root, profile) = connected().await;
        let original = application.intents().ticket();
        let holder = rusqlite::Connection::open(root.path().join("chat.sqlite3")).unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        {
            let request = application.account_with_timeout(
                Operation::Chat(ChatAction::SendText {
                    peer: "peer".into(),
                    text: "admitted fixture".into(),
                }),
                if timeout_observer {
                    Duration::from_millis(100)
                } else {
                    Duration::from_secs(3)
                },
            );
            tokio::pin!(request);
            if timeout_observer {
                assert!(matches!(request.await, Err(Error::Timeout)));
            } else {
                assert!(timeout(Duration::from_millis(100), &mut request)
                    .await
                    .is_err());
            }
        }
        assert!(application
            .intents()
            .is_current(original, IntentScope::Session));
        holder.execute_batch("COMMIT").unwrap();
        assert!(
            matches!(application.account(Operation::Chat(ChatAction::Read { peer: "peer".into() })).await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.len() == 1)
        );
        assert!(!events.lock().unwrap().contains(&"signed-out"));
        assert_eq!(application.shutdown().await, Ok(()));
        drop((holder, application, profile));
        fixture.finish().await;
        root.close().unwrap();
    }
}

#[tokio::test]
async fn priority_leave_completes_during_original_blocking_chat_write_without_revoking_session() {
    let (fixture, application, events, root, profile) = connected().await;
    let ticket = application.intents().ticket();
    let holder = rusqlite::Connection::open(root.path().join("chat.sqlite3")).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    {
        let request = application.account(Operation::Chat(ChatAction::SendText {
            peer: "peer".into(),
            text: "held fixture".into(),
        }));
        tokio::pin!(request);
        assert!(timeout(Duration::from_millis(100), &mut request)
            .await
            .is_err());
        let leave = application.leave_voice();
        tokio::pin!(leave);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("write did not remain held while Leave was pending"); },
            result = timeout(Duration::from_secs(1), &mut leave) => { let completion = result.unwrap().unwrap(); assert!(application.intents().is_current(completion.ticket, IntentScope::Session)); }
        }
        assert!(application
            .intents()
            .is_current(ticket, IntentScope::Session));
        holder.execute_batch("COMMIT").unwrap();
        assert!(
            matches!(request.await, Ok(Outcome::Chat(ChatResult::View(view))) if view.messages.len() == 1)
        );
    }
    assert!(!events.lock().unwrap().contains(&"signed-out"));
    assert_eq!(application.shutdown().await, Ok(()));
    drop((holder, application, profile));
    fixture.finish().await;
    root.close().unwrap();
}
