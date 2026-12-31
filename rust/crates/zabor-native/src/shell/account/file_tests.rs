use super::*;
use crate::chat::ChatEngine;
use crate::chat_crypto::ChatIdentity;
use crate::chat_store::ChatStore;
use crate::file_jobs::FileJobs;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn fixture() -> (
    tempfile::TempDir,
    Arc<super::super::super::chat_io::ChatIo>,
    Binding,
    super::super::super::file_io::OwnedFiles,
) {
    let root = tempfile::Builder::new()
        .prefix("zabor-hybrid-file-grants-")
        .tempdir()
        .unwrap();
    let io = Arc::new(super::super::super::chat_io::ChatIo::default());
    let intents = Arc::new(CriticalIntents::default());
    let binding = Binding {
        ticket: intents.ticket(),
        intents,
        owner: "owner".into(),
        peer: "peer".into(),
    };
    let mut engine = ChatEngine::new(
        "owner".into(),
        ChatIdentity::generate(),
        ChatStore::open(&root.path().join("chat.sqlite")).unwrap(),
    );
    engine.set_friends(["peer".into()]);
    engine.set_file_root(&root.path().join("cache")).unwrap();
    let owner = binding.clone();
    let mut resources = io.file_io.own();
    resources.engine = Some(engine);
    resources.jobs = Some(FileJobs::with_stop_and_authority(
        &root.path().join("cache"),
        binding.intents.session_token(binding.ticket),
        Arc::new(move || owner.current()),
    ));
    (root, io, binding, resources)
}

async fn stage(
    root: &std::path::Path,
    io: Arc<super::super::super::chat_io::ChatIo>,
    binding: Binding,
    resources: super::super::super::file_io::OwnedFiles,
) -> super::super::super::chat_io::ChatCompletion {
    let source = root.join("owned.txt");
    std::fs::write(&source, b"original owned file").unwrap();
    let selection = SourceSelection::from_native_paths(binding.clone(), vec![source]).unwrap();
    run(
        io,
        resources,
        FileAction::StageGranted { selection },
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap()
}

#[test]
fn file_wire_actions_never_admit_paths_bytes_or_forged_native_selections() {
    for action in [
        json!({"kind":"pick-and-send","peer":"peer","path":"C:\\forbidden"}),
        json!({"kind":"save","peer":"peer","id":"message","target":"C:\\forbidden"}),
        json!({"kind":"stage-granted","selection":{}}),
        json!({"kind":"save-granted","selection":{}}),
        json!({"kind":"request-granted","selection":{}}),
        json!({"kind":"request","peer":"peer","id":"message","target":"C:\\forbidden"}),
        json!({"kind":"request","peer":"peer","id":"message","bytes":[1,2,3]}),
        json!({"kind":"clear","peer":"peer","id":"message","storedName":"native-cache:message"}),
    ] {
        assert!(serde_json::from_value::<FileAction>(action).is_err());
    }
    assert!(serde_json::from_value::<FileAction>(
        json!({"kind":"save","peer":"peer","id":"message"})
    )
    .unwrap()
    .valid());
    assert!(serde_json::from_value::<FileAction>(
        json!({"kind":"request","peer":"peer","id":"message"})
    )
    .unwrap()
    .valid());
    assert!(!FileAction::Clear {
        peer: "peer".into(),
        id: "message\0".into()
    }
    .valid());
}

#[tokio::test]
async fn source_grants_pin_original_handles_and_reject_relative_traversing_and_network_paths() {
    let (root, io, binding, resources) = fixture();
    let source = root.path().join("source.bin");
    std::fs::write(&source, b"original").unwrap();
    for path in [
        PathBuf::from("source.bin"),
        root.path().join("..\\source.bin"),
        root.path().join(".\\source.bin"),
        PathBuf::from("\\\\server\\share\\source.bin"),
        root.path().join("source.bin:stream"),
        root.path().to_path_buf(),
    ] {
        assert!(SourceSelection::from_native_paths(binding.clone(), vec![path]).is_err());
    }
    let selection = SourceSelection::from_native_paths(binding, vec![source.clone()]).unwrap();
    assert!(std::fs::write(&source, b"changed").is_err());
    assert!(std::fs::rename(&source, root.path().join("renamed.bin")).is_err());
    assert_eq!(std::fs::read(&source).unwrap(), b"original");
    drop((selection, resources));
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn original_incoming_sqlite_metadata_keeps_destination_pins_and_join_after_waiter_drop() {
    use crate::file_jobs::incoming_tests::{Fixture, NOW};
    let mut fixture = Fixture::new();
    fixture.request();
    let received = fixture.complete(&"c".repeat(32));
    let job = fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, received, NOW + 3)
        .unwrap()
        .unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert!(job.matches(&completion));
    drop(job);
    let holder = rusqlite::Connection::open(fixture.root.path().join("bob.sqlite")).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let io = Arc::new(super::super::super::chat_io::ChatIo::default());
    let (entered, started) = tokio::sync::oneshot::channel();
    let committed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = committed.clone();
    let engine = fixture.bob;
    let waiter = io.dispatch(move || {
        entered.send(()).unwrap();
        let result = completion.finish_granted_incoming(&engine, NOW + 4);
        observed.store(result.is_ok(), Ordering::Release);
        result
    });
    started.await.unwrap();
    drop(waiter);
    assert!(tokio::time::timeout(Duration::from_millis(40), io.finish())
        .await
        .is_err());
    assert!(!committed.load(Ordering::Acquire));
    assert!(std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err());
    holder.execute_batch("ROLLBACK").unwrap();
    drop(holder);
    io.finish().await.unwrap();
    assert!(committed.load(Ordering::Acquire));
    let database = rusqlite::Connection::open(fixture.root.path().join("bob.sqlite")).unwrap();
    let saved: String = database.query_row("SELECT json_extract(body,'$.file.savedPath') FROM messages WHERE owner='bob' AND id=?1", [&fixture.id], |row| row.get(0)).unwrap();
    assert_eq!(PathBuf::from(saved), fixture.target);
    drop(database);
    fixture.jobs.finish().await.unwrap();
    std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).unwrap();
}

#[tokio::test]
async fn native_incoming_work_registers_original_request_and_keeps_whole_completion_to_saved_view()
{
    use crate::file_jobs::incoming_tests::{Fixture, BYTES};
    let now = super::super::super::now_ms();
    let mut fixture = Fixture::new_at(now);
    let io = Arc::new(super::super::super::chat_io::ChatIo::default());
    let intents = Arc::new(CriticalIntents::default());
    let binding = Binding {
        ticket: intents.ticket(),
        intents,
        owner: "bob".into(),
        peer: "alice".into(),
    };
    let selection = TargetSelection::from_native_path(
        binding.clone(),
        fixture.id.clone(),
        fixture.target.clone(),
    )
    .unwrap();
    let mut resources = io.file_io.own();
    resources.engine = Some(fixture.bob);
    resources.jobs = Some(fixture.jobs);
    let mut requested = run(
        io.clone(),
        resources,
        FileAction::RequestGranted { selection },
        binding.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let Ok((ChatResult::View(view), packets)) = requested.result else {
        panic!("missing original request registration");
    };
    assert_eq!(
        view.messages[0].file.as_ref().unwrap().transfer_state,
        "transferring"
    );
    assert!(view.messages[0].file.as_ref().unwrap().saved_path.is_none());
    assert!(!fixture.target.exists());
    assert!(std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err());
    assert_eq!(packets.len(), 1);
    fixture
        .alice
        .receive("bob", &packets[0].payload, now)
        .unwrap();
    assert_eq!(
        fixture.alice.take_file_requests(),
        vec![("bob".into(), fixture.id.clone())]
    );
    fixture.bob = requested.resources.engine.take().unwrap();
    fixture.jobs = requested.resources.jobs.take().unwrap();
    let received = fixture.complete(&"e".repeat(32));
    fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, received, now)
        .unwrap()
        .unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert_eq!(completion.incoming_peer(), Some("alice"));
    let work = Work::incoming(binding, completion);
    requested.resources.engine = Some(fixture.bob);
    requested.resources.jobs = Some(fixture.jobs);
    let saved = work.complete(&io, requested.resources).await.unwrap();
    let Ok((ChatResult::View(view), packets)) = saved.result else {
        panic!("whole incoming completion lost original grant");
    };
    assert!(packets.is_empty());
    assert_eq!(
        view.messages[0].file.as_ref().unwrap().saved_path,
        Some(format!("native-saved:{}", fixture.id))
    );
    assert_eq!(std::fs::read(&fixture.target).unwrap(), BYTES);
    assert!(!serde_json::to_string(&view)
        .unwrap()
        .contains(fixture.root.path().to_str().unwrap()));
    drop(saved.resources);
    io.finish().await.unwrap();
}

#[tokio::test]
async fn native_incoming_work_rejects_foreign_binding_and_revoked_completed_publication() {
    use crate::file_jobs::incoming_tests::Fixture;
    for revoke in [false, true] {
        let now = super::super::super::now_ms();
        let mut fixture = Fixture::new_at(now);
        let io = Arc::new(super::super::super::chat_io::ChatIo::default());
        let intents = Arc::new(CriticalIntents::default());
        let binding = Binding {
            ticket: intents.ticket(),
            intents: intents.clone(),
            owner: "bob".into(),
            peer: "alice".into(),
        };
        fixture.request();
        let receipt = fixture.complete(&"f".repeat(32));
        fixture
            .jobs
            .finish_incoming_granted(&fixture.bob, receipt, now)
            .unwrap()
            .unwrap();
        let completion = fixture.jobs.next_completion().await.unwrap();
        let binding = if revoke {
            intents.request(crate::critical_intents::CriticalAction::Logout);
            binding
        } else {
            Binding {
                peer: "other".into(),
                ..binding
            }
        };
        let work = Work::incoming(binding, completion);
        let mut resources = io.file_io.own();
        resources.jobs = Some(fixture.jobs);
        resources.engine = Some(fixture.bob);
        let completed = work.complete(&io, resources).await.unwrap();
        assert!(matches!(
            completed.result,
            Err(Error::Cancelled | Error::FileUnavailable)
        ));
        assert!(completed
            .resources
            .engine
            .as_ref()
            .unwrap()
            .saved_path("alice", &fixture.id, now)
            .unwrap()
            .is_none());
        drop(completed.resources);
        io.finish().await.unwrap();
    }
}

#[tokio::test]
async fn native_incoming_request_rejects_missing_chooser_foreign_selection_and_pre_admission_cancellation(
) {
    use crate::file_jobs::incoming_tests::Fixture;
    for mode in 0..4 {
        let mut fixture = Fixture::new_at(super::super::super::now_ms());
        let io = Arc::new(super::super::super::chat_io::ChatIo::default());
        let intents = Arc::new(CriticalIntents::default());
        let binding = Binding {
            ticket: intents.ticket(),
            intents,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selected = if mode == 1 {
            Binding {
                intents: Arc::new(CriticalIntents::default()),
                ..binding.clone()
            }
        } else {
            binding.clone()
        };
        let id = if mode == 3 {
            "unknown".into()
        } else {
            fixture.id.clone()
        };
        let selection =
            TargetSelection::from_native_path(selected, id, fixture.target.clone()).unwrap();
        let observer = CancellationToken::new();
        if mode == 2 {
            observer.cancel();
        }
        let action = if mode == 0 {
            drop(selection);
            FileAction::Request {
                peer: "alice".into(),
                id: fixture.id.clone(),
            }
        } else {
            FileAction::RequestGranted { selection }
        };
        let mut resources = io.file_io.own();
        resources.engine = Some(fixture.bob);
        resources.jobs = Some(fixture.jobs);
        let mut rejected = run(io.clone(), resources, action, binding, observer)
            .await
            .unwrap();
        assert!(matches!(
            rejected.result,
            Err(Error::FileUnavailable | Error::Cancelled)
        ));
        let engine = rejected.resources.engine.as_mut().unwrap();
        assert!(!engine.has_downloads());
        assert_eq!(
            engine
                .messages("alice", super::super::super::now_ms())
                .unwrap()[0]
                .file
                .as_ref()
                .unwrap()["transferState"],
            "missing"
        );
        assert!(fixture.alice.take_file_requests().is_empty());
        assert!(!fixture.target.exists());
        drop(rejected.resources);
        io.finish().await.unwrap();
    }
}

#[tokio::test]
async fn priority_native_cancel_at_post_sync_waits_for_exact_save_join_and_original_continuation_before_releasing_destination(
) {
    use crate::file_jobs::incoming_tests::Fixture;
    let now = super::super::super::now_ms();
    let mut fixture = Fixture::new_at(now);
    std::fs::write(&fixture.target, b"preserved destination").unwrap();
    let (entered, started) = tokio::sync::oneshot::channel();
    let entered = std::sync::Mutex::new(Some(entered));
    let (release, blocked) = std::sync::mpsc::channel();
    let blocked = std::sync::Mutex::new(blocked);
    let calls = Arc::new(AtomicUsize::new(0));
    let checks = calls.clone();
    fixture.jobs = FileJobs::with_stop_and_authority(
        &fixture.root.path().join("bob-cache"),
        CancellationToken::new(),
        Arc::new(move || {
            if checks.fetch_add(1, Ordering::Relaxed) == 2 {
                entered.lock().unwrap().take().unwrap().send(()).unwrap();
                blocked
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }
            true
        }),
    );
    let original = fixture.request();
    let io = Arc::new(super::super::super::chat_io::ChatIo::default());
    let intents = Arc::new(CriticalIntents::default());
    let binding = Binding {
        ticket: intents.ticket(),
        intents,
        owner: "bob".into(),
        peer: "alice".into(),
    };
    io.controls
        .reserve(binding.clone(), fixture.id.clone())
        .unwrap()
        .commit(original.clone());
    let receipt = fixture.complete(&"e".repeat(32));
    calls.store(0, Ordering::Relaxed);
    let job = fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, receipt, now)
        .unwrap()
        .unwrap();
    io.controls.attach(job);
    tokio::time::timeout(Duration::from_secs(3), started)
        .await
        .unwrap()
        .unwrap();
    let request = io.controls.request(&binding, &fixture.id).unwrap();
    assert!(request.result.borrow().is_none());
    assert!(io.controls.ready().is_none());
    assert!(std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err());
    release.send(()).unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert!(completion.event.is_none());
    let entry = io.controls.entry(&binding, &original).unwrap();
    let work = Work::incoming(binding, completion);
    let mut resources = io.file_io.own();
    resources.engine = Some(fixture.bob);
    resources.jobs = Some(fixture.jobs);
    let finished = work.complete(&io, resources).await.unwrap();
    let Ok((ChatResult::View(view), _)) = finished.result else {
        panic!("missing original cancellation continuation");
    };
    assert!(view.messages[0].file.as_ref().unwrap().saved_path.is_none());
    assert!(request.result.borrow().is_none());
    assert_eq!(
        std::fs::read(&fixture.target).unwrap(),
        b"preserved destination"
    );
    assert!(std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err());
    io.controls.retire(
        &entry,
        Ok(super::super::super::account::FileCancellation { saved: false, view }),
    );
    assert!(matches!(request.result.borrow().as_ref(), Some(Ok(result)) if !result.saved));
    std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).unwrap();
    drop(finished.resources);
    io.finish().await.unwrap();
}

#[tokio::test]
async fn same_numeric_ticket_cannot_retag_a_grant_for_another_original_intent_owner() {
    let (root, io, binding, resources) = fixture();
    let path = root.path().join("source.bin");
    std::fs::write(&path, b"owned").unwrap();
    let replacement = Binding {
        intents: Arc::new(CriticalIntents::default()),
        ..binding.clone()
    };
    assert_eq!(replacement.ticket, binding.ticket);
    let selection = SourceSelection::from_native_paths(replacement, vec![path]).unwrap();
    let completed = run(
        io.clone(),
        resources,
        FileAction::StageGranted { selection },
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(completed.result, Err(Error::FileUnavailable)));
    assert!(completed
        .resources
        .engine
        .as_ref()
        .unwrap()
        .messages("peer", super::super::super::now_ms())
        .unwrap()
        .is_empty());
    assert_eq!(
        std::fs::read_dir(root.path().join("cache"))
            .unwrap()
            .count(),
        0
    );
    drop(completed);
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn original_stage_save_and_clear_complete_before_projection_without_exporting_native_paths() {
    let (root, io, binding, resources) = fixture();
    let completed = stage(root.path(), io.clone(), binding.clone(), resources).await;
    let Ok((ChatResult::View(view), _)) = completed.result else {
        panic!("missing staged native completion");
    };
    assert!(view.valid());
    assert_eq!(view.messages.len(), 1);
    assert_eq!(view.messages[0].delivery, "pending");
    assert!(view.messages[0]
        .file
        .as_ref()
        .unwrap()
        .stored_name
        .as_ref()
        .unwrap()
        .starts_with("native-cache:"));
    let id = view.messages[0].id.clone();
    let target = root.path().join("saved.txt");
    std::fs::write(&target, b"previous saved contents").unwrap();
    let selection =
        TargetSelection::from_native_path(binding.clone(), id.clone(), target.clone()).unwrap();
    let saved = run(
        io.clone(),
        completed.resources,
        FileAction::SaveGranted { selection },
        binding.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let Ok((ChatResult::View(view), _)) = saved.result else {
        panic!("missing original verified save");
    };
    assert_eq!(std::fs::read(&target).unwrap(), b"original owned file");
    assert_eq!(
        view.messages[0].file.as_ref().unwrap().saved_path,
        Some(format!("native-saved:{id}"))
    );
    assert!(!serde_json::to_string(&view)
        .unwrap()
        .contains(root.path().to_str().unwrap()));
    let cleared = run(
        io.clone(),
        saved.resources,
        FileAction::Clear {
            peer: "peer".into(),
            id,
        },
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let Ok((ChatResult::View(view), _)) = cleared.result else {
        panic!("missing actual cache clear");
    };
    let file = view.messages[0].file.as_ref().unwrap();
    assert_eq!(file.transfer_state, "deleted");
    assert!(file.stored_name.is_none() && file.saved_path.is_none());
    assert_eq!(
        std::fs::read_dir(root.path().join("cache"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"original owned file");
    assert_eq!(
        std::fs::read(root.path().join("owned.txt")).unwrap(),
        b"original owned file"
    );
    drop(cleared.resources);
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn original_hash_failure_preserves_destination_and_does_not_confirm_saved_metadata() {
    let (root, io, binding, resources) = fixture();
    let completed = stage(root.path(), io.clone(), binding.clone(), resources).await;
    let Ok((ChatResult::View(view), _)) = completed.result else {
        panic!("missing staged view");
    };
    let id = view.messages[0].id.clone();
    let cache = std::fs::read_dir(root.path().join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(cache, b"tampered cache bytes").unwrap();
    let target = root.path().join("saved.txt");
    std::fs::write(&target, b"preserve destination").unwrap();
    let selection = TargetSelection::from_native_path(binding.clone(), id, target.clone()).unwrap();
    let saved = run(
        io.clone(),
        completed.resources,
        FileAction::SaveGranted { selection },
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(saved.result, Err(Error::FileUnavailable)));
    assert_eq!(std::fs::read(target).unwrap(), b"preserve destination");
    assert!(saved
        .resources
        .engine
        .as_ref()
        .unwrap()
        .messages("peer", super::super::super::now_ms())
        .unwrap()[0]
        .file
        .as_ref()
        .unwrap()["savedPath"]
        .is_null());
    drop(saved);
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn original_active_file_jobs_are_never_mistaken_for_this_grant_completion() {
    let (root, io, binding, mut resources) = fixture();
    let source = root.path().join("source.txt");
    std::fs::write(&source, b"owned sibling").unwrap();
    resources
        .jobs
        .as_mut()
        .unwrap()
        .stage("peer".into(), source.clone())
        .unwrap();
    let selection =
        SourceSelection::from_native_paths(binding.clone(), vec![source.clone()]).unwrap();
    let completed = run(
        io.clone(),
        resources,
        FileAction::StageGranted { selection },
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(
        matches!(completed.result, Ok((ChatResult::View(ref view), _)) if view.messages.len() == 1)
    );
    assert_eq!(
        completed
            .resources
            .engine
            .as_ref()
            .unwrap()
            .messages("peer", super::super::super::now_ms())
            .unwrap()
            .len(),
        1
    );
    drop(completed);
    io.finish().await.unwrap();
    assert_eq!(std::fs::read(source).unwrap(), b"owned sibling");
    assert_eq!(
        std::fs::read_dir(root.path().join("cache"))
            .unwrap()
            .count(),
        1
    );
    root.close().unwrap();
}

#[tokio::test]
async fn cancelled_before_admission_never_stages_and_dropped_io_waiter_retains_original_write_join()
{
    let (root, io, binding, resources) = fixture();
    let source = root.path().join("source.txt");
    std::fs::write(&source, b"owned original").unwrap();
    let observer = CancellationToken::new();
    observer.cancel();
    let selection =
        SourceSelection::from_native_paths(binding.clone(), vec![source.clone()]).unwrap();
    let completed = run(
        io.clone(),
        resources,
        FileAction::StageGranted { selection },
        binding.clone(),
        observer,
    )
    .await
    .unwrap();
    assert!(matches!(completed.result, Err(Error::Cancelled)));
    let holder = rusqlite::Connection::open(root.path().join("chat.sqlite")).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let selection = SourceSelection::from_native_paths(binding.clone(), vec![source]).unwrap();
    {
        let request = run(
            io.clone(),
            completed.resources,
            FileAction::StageGranted { selection },
            binding,
            CancellationToken::new(),
        );
        tokio::pin!(request);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut request)
                .await
                .is_err()
        );
    }
    holder.execute_batch("COMMIT").unwrap();
    drop(holder);
    io.finish().await.unwrap();
    let store = ChatStore::open(&root.path().join("chat.sqlite")).unwrap();
    assert_eq!(
        store
            .conversation("owner", "peer", super::super::super::now_ms())
            .unwrap()
            .len(),
        1
    );
    drop(store);
    root.close().unwrap();
}

#[tokio::test]
async fn original_post_sync_save_gate_rejects_retired_owner_and_preserves_previous_destination() {
    let (root, io, binding, resources) = fixture();
    let mut completed = stage(root.path(), io.clone(), binding.clone(), resources).await;
    let Ok((ChatResult::View(view), _)) = completed.result else {
        panic!("missing stage");
    };
    let id = view.messages[0].id.clone();
    completed
        .resources
        .jobs
        .as_mut()
        .unwrap()
        .finish()
        .await
        .unwrap();
    let checks = Arc::new(AtomicUsize::new(0));
    let count = checks.clone();
    let owner = binding.clone();
    let (entered, started) = tokio::sync::oneshot::channel();
    let entered = std::sync::Mutex::new(Some(entered));
    let (release, blocked) = std::sync::mpsc::channel();
    let blocked = std::sync::Mutex::new(blocked);
    completed.resources.jobs = Some(FileJobs::with_stop_and_authority(
        &root.path().join("cache"),
        CancellationToken::new(),
        Arc::new(move || {
            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                entered.lock().unwrap().take().unwrap().send(()).unwrap();
                blocked
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            }
            owner.current()
        }),
    ));
    let target = root.path().join("saved.txt");
    std::fs::write(&target, b"preserve previous").unwrap();
    let selection = TargetSelection::from_native_path(binding.clone(), id, target.clone()).unwrap();
    let result;
    {
        let request = run(
            io.clone(),
            completed.resources,
            FileAction::SaveGranted { selection },
            binding.clone(),
            CancellationToken::new(),
        );
        tokio::pin!(request);
        tokio::select! { result = &mut request => { let _ = result; panic!("save admission was presented as completion"); }, result = started => result.unwrap() }
        binding
            .intents
            .request(crate::critical_intents::CriticalAction::Logout);
        release.send(()).unwrap();
        result = request.await.unwrap();
    }
    assert!(result.result.is_err());
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    assert_eq!(std::fs::read(target).unwrap(), b"preserve previous");
    drop(result);
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn correlated_save_keeps_original_chat_and_sibling_jobs_live_even_after_observer_timeout() {
    for abandon_observer in [false, true] {
        let (root, io, binding, resources) = fixture();
        let mut completed = stage(root.path(), io.clone(), binding.clone(), resources).await;
        let Ok((ChatResult::View(view), _)) = completed.result else {
            panic!("missing original file");
        };
        let id = view.messages[0].id.clone();
        completed
            .resources
            .jobs
            .as_mut()
            .unwrap()
            .finish()
            .await
            .unwrap();
        let checks = Arc::new(AtomicUsize::new(0));
        let count = checks.clone();
        let owner = binding.clone();
        let (entered, started) = tokio::sync::oneshot::channel();
        let entered = std::sync::Mutex::new(Some(entered));
        let (release, blocked) = std::sync::mpsc::channel();
        let blocked = std::sync::Mutex::new(blocked);
        completed.resources.jobs = Some(FileJobs::with_stop_and_authority(
            &root.path().join("cache"),
            CancellationToken::new(),
            Arc::new(move || {
                if count.fetch_add(1, Ordering::SeqCst) == 1 {
                    entered.lock().unwrap().take().unwrap().send(()).unwrap();
                    blocked
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
                owner.current()
            }),
        ));
        let destination = root.path().join("destination");
        std::fs::create_dir(&destination).unwrap();
        let target = destination.join("saved.txt");
        std::fs::write(&target, b"previous destination").unwrap();
        let selection =
            TargetSelection::from_native_path(binding.clone(), id, target.clone()).unwrap();
        let observer = CancellationToken::new();
        let mut file = Work::start(
            &io,
            completed.resources.engine.as_mut().unwrap(),
            completed.resources.jobs.as_mut().unwrap(),
            FileAction::SaveGranted { selection },
            binding.clone(),
            observer.clone(),
        )
        .unwrap();
        tokio::time::timeout(Duration::from_secs(2), started)
            .await
            .unwrap()
            .unwrap();
        if abandon_observer {
            observer.cancel();
        }
        assert!(file.current() && !file.ready());
        assert!(std::fs::rename(&destination, root.path().join("replaced-destination")).is_err());
        let engine = completed.resources.engine.as_mut().unwrap();
        engine
            .send_text(
                "peer",
                "original chat remains responsive",
                super::super::super::now_ms(),
            )
            .unwrap();
        assert_eq!(
            engine
                .messages("peer", super::super::super::now_ms())
                .unwrap()
                .len(),
            2
        );
        let sibling = root.path().join("sibling.txt");
        std::fs::write(&sibling, b"unrelated original stage").unwrap();
        completed
            .resources
            .jobs
            .as_mut()
            .unwrap()
            .stage("peer".into(), sibling.clone())
            .unwrap();
        let mut sibling_completion = tokio::time::timeout(
            Duration::from_secs(2),
            completed.resources.jobs.as_mut().unwrap().next_completion(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!file.accept(&mut sibling_completion));
        assert!(
            matches!(sibling_completion.event.take(), Some(FileEvent::Staged { file: Ok(staged), .. }) if staged.info().name == "sibling.txt")
        );
        assert!(!file.ready());
        assert_eq!(std::fs::read(&target).unwrap(), b"previous destination");
        release.send(()).unwrap();
        let mut own = completed
            .resources
            .jobs
            .as_mut()
            .unwrap()
            .next_completion()
            .await
            .unwrap();
        assert!(file.accept(&mut own));
        assert!(own.event.is_none() && file.ready());
        let finished = file.complete(&io, completed.resources).await.unwrap();
        let Ok((ChatResult::View(view), _)) = finished.result else {
            panic!("missing correlated save completion");
        };
        assert_eq!(view.messages.len(), 2);
        assert!(view.messages.iter().any(|message| message
            .file
            .as_ref()
            .is_some_and(|file| file.saved_path.is_some())));
        assert_eq!(std::fs::read(&target).unwrap(), b"original owned file");
        assert_eq!(std::fs::read(sibling).unwrap(), b"unrelated original stage");
        assert!(binding.current());
        drop(finished.resources);
        io.finish().await.unwrap();
        root.close().unwrap();
    }
}

#[tokio::test]
async fn retired_work_cancels_only_its_exact_job_and_pinned_destination_survives_dropped_waiter() {
    let (root, io, binding, resources) = fixture();
    let mut completed = stage(root.path(), io.clone(), binding.clone(), resources).await;
    let Ok((ChatResult::View(view), _)) = completed.result else {
        panic!("missing original file");
    };
    completed
        .resources
        .jobs
        .as_mut()
        .unwrap()
        .finish()
        .await
        .unwrap();
    let checks = Arc::new(AtomicUsize::new(0));
    let count = checks.clone();
    let owner = binding.clone();
    let (entered, started) = tokio::sync::oneshot::channel();
    let entered = std::sync::Mutex::new(Some(entered));
    let (release, blocked) = std::sync::mpsc::channel();
    let blocked = std::sync::Mutex::new(blocked);
    completed.resources.jobs = Some(FileJobs::with_stop_and_authority(
        &root.path().join("cache"),
        CancellationToken::new(),
        Arc::new(move || {
            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                entered.lock().unwrap().take().unwrap().send(()).unwrap();
                blocked
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap();
            }
            owner.current()
        }),
    ));
    let destination = root.path().join("destination");
    std::fs::create_dir(&destination).unwrap();
    let target = destination.join("saved.txt");
    std::fs::write(&target, b"preserve destination").unwrap();
    let selection = TargetSelection::from_native_path(
        binding.clone(),
        view.messages[0].id.clone(),
        target.clone(),
    )
    .unwrap();
    let file = Work::start(
        &io,
        completed.resources.engine.as_mut().unwrap(),
        completed.resources.jobs.as_mut().unwrap(),
        FileAction::SaveGranted { selection },
        binding,
        CancellationToken::new(),
    )
    .unwrap();
    started.await.unwrap();
    drop(file);
    assert!(std::fs::rename(&destination, root.path().join("replaced-destination")).is_err());
    let sibling = root.path().join("sibling.txt");
    std::fs::write(&sibling, b"preserved sibling").unwrap();
    completed
        .resources
        .jobs
        .as_mut()
        .unwrap()
        .stage("peer".into(), sibling.clone())
        .unwrap();
    let mut sibling_event = completed
        .resources
        .jobs
        .as_mut()
        .unwrap()
        .next_completion()
        .await
        .unwrap();
    assert!(matches!(
        sibling_event.event.take(),
        Some(FileEvent::Staged { file: Ok(_), .. })
    ));
    release.send(()).unwrap();
    let cancelled = completed
        .resources
        .jobs
        .as_mut()
        .unwrap()
        .next_completion()
        .await
        .unwrap();
    assert!(cancelled.event.is_none());
    assert_eq!(std::fs::read(target).unwrap(), b"preserve destination");
    assert_eq!(std::fs::read(sibling).unwrap(), b"preserved sibling");
    drop(completed.resources);
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn synthetic_picker_wait_retains_join_without_owning_chat_and_never_stages_after_cancellation(
) {
    let (root, io, binding, mut resources) = fixture();
    let source = root.path().join("selected.txt");
    std::fs::write(&source, b"native selection fixture").unwrap();
    let observer = CancellationToken::new();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let selected = binding.clone();
    let picker = io.reserve_picker().unwrap();
    let state = selecting(&io, move || {
        let _picker = picker;
        entered.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        SourceSelection::from_native_paths(selected, vec![source])
            .map(|selection| Some(FileAction::StageGranted { selection }))
    });
    let mut file = Work {
        binding: binding.clone(),
        observer: observer.clone(),
        reservation: None,
        state,
        peer_online: true,
    };
    started.await.unwrap();
    resources
        .engine
        .as_mut()
        .unwrap()
        .send_text("peer", "chat during picker", super::super::super::now_ms())
        .unwrap();
    observer.cancel();
    assert!(file.current());
    assert!(
        tokio::time::timeout(Duration::from_millis(30), file.next_choice())
            .await
            .is_err()
    );
    assert!(io.reserve_picker().is_none());
    assert!(tokio::time::timeout(Duration::from_millis(30), io.finish())
        .await
        .is_err());
    release.send(()).unwrap();
    let choice = file.next_choice().await;
    file.choose(
        resources.engine.as_mut().unwrap(),
        resources.jobs.as_mut().unwrap(),
        choice,
        false,
    );
    assert!(file.ready());
    assert!(!resources.jobs.as_ref().unwrap().has_jobs());
    drop(file);
    drop(resources);
    io.finish().await.unwrap();
    assert!(binding.current());
    assert!(io.reserve_picker().is_some());
    assert_eq!(
        std::fs::read(root.path().join("selected.txt")).unwrap(),
        b"native selection fixture"
    );
    root.close().unwrap();
}

#[tokio::test]
async fn selection_cancel_retains_received_choice_and_exact_join_across_repeated_polls_and_closed_account_observer(
) {
    use crate::file_jobs::incoming_tests::Fixture;
    let mut fixture = Fixture::new_at(super::super::super::now_ms());
    let io = Arc::new(super::super::super::chat_io::ChatIo::default());
    let intents = Arc::new(CriticalIntents::default());
    let binding = Binding {
        ticket: intents.ticket(),
        intents,
        owner: "bob".into(),
        peer: "alice".into(),
    };
    let reservation = io
        .controls
        .reserve(binding.clone(), fixture.id.clone())
        .unwrap();
    let selection_stop = reservation.selecting();
    let entry = reservation.entry();
    let selection = TargetSelection::from_native_path(
        binding.clone(),
        fixture.id.clone(),
        fixture.target.clone(),
    )
    .unwrap();
    let picker = io.reserve_picker().unwrap();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let (_, join) = io.dispatch_tracked(move || {
        let _picker = picker;
        assert!(sender
            .send(Ok(Some(FileAction::RequestGranted { selection })))
            .is_ok());
        entered.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    let observer = CancellationToken::new();
    let mut work = Work {
        binding: binding.clone(),
        observer: observer.clone(),
        reservation: Some(reservation),
        state: selection_result(receiver, join),
        peer_online: true,
    };
    started.await.unwrap();
    let request = io.controls.request(&binding, &fixture.id).unwrap();
    assert!(selection_stop.is_cancelled());
    observer.cancel();
    for _ in 0..5 {
        assert!(
            tokio::time::timeout(Duration::from_millis(10), work.next_choice())
                .await
                .is_err()
        );
        assert!(work.current() && !work.ready());
        assert!(request.result.borrow().is_none());
        assert!(io.reserve_picker().is_none());
    }
    assert!(std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err());
    release.send(()).unwrap();
    let choice = work.next_choice().await;
    work.choose(&mut fixture.bob, &mut fixture.jobs, choice, false);
    assert!(work.ready() && !work.registering());
    assert!(io.reserve_picker().is_some());
    let mut resources = io.file_io.own();
    resources.engine = Some(fixture.bob);
    resources.jobs = Some(fixture.jobs);
    let completed = work.complete(&io, resources).await.unwrap();
    let Ok((ChatResult::View(view), packets)) = completed.result else {
        panic!("missing original selection cancellation view");
    };
    assert!(packets.is_empty());
    assert_eq!(
        view.messages[0].file.as_ref().unwrap().transfer_state,
        "missing"
    );
    assert!(request.result.borrow().is_none());
    io.controls.retire(
        &entry,
        Ok(super::super::super::account::FileCancellation { saved: false, view }),
    );
    assert!(request
        .result
        .borrow()
        .as_ref()
        .is_some_and(|result| matches!(result, Ok(result) if !result.saved)));
    assert!(entry.original().is_none());
    assert!(!completed.resources.engine.as_ref().unwrap().has_downloads());
    assert!(!fixture.target.exists());
    std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).unwrap();
    drop(completed.resources);
    io.finish().await.unwrap();
    drop(fixture.alice);
    fixture.root.close().unwrap();
}

#[tokio::test]
async fn selection_cancel_before_registration_admission_skips_sqlite_and_during_held_registration_keeps_original_abort_join(
) {
    use crate::file_jobs::incoming_tests::Fixture;
    for admitted in [false, true] {
        let mut fixture = Fixture::new_at(super::super::super::now_ms());
        let io = Arc::new(super::super::super::chat_io::ChatIo::default());
        let intents = Arc::new(CriticalIntents::default());
        let binding = Binding {
            ticket: intents.ticket(),
            intents,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let selection = TargetSelection::from_native_path(
            binding.clone(),
            fixture.id.clone(),
            fixture.target.clone(),
        )
        .unwrap();
        let work = Work::start(
            &io,
            &mut fixture.bob,
            &mut fixture.jobs,
            FileAction::RequestGranted { selection },
            binding.clone(),
            CancellationToken::new(),
        )
        .unwrap();
        let entry = work.control(&io).unwrap();
        let mut resources = io.file_io.own();
        resources.engine = Some(fixture.bob);
        resources.jobs = Some(fixture.jobs);
        let holder = admitted.then(|| {
            let connection =
                rusqlite::Connection::open(fixture.root.path().join("bob.sqlite")).unwrap();
            connection.execute_batch("BEGIN IMMEDIATE").unwrap();
            connection
        });
        let request = if admitted {
            None
        } else {
            Some(io.controls.request(&binding, &fixture.id).unwrap())
        };
        let completed = work.complete(&io, resources);
        tokio::pin!(completed);
        let request = if admitted {
            tokio::time::timeout(Duration::from_secs(3), async {
                while !entry.registering() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(
                tokio::time::timeout(Duration::from_millis(40), &mut completed)
                    .await
                    .is_err()
            );
            let request = io.controls.request(&binding, &fixture.id).unwrap();
            assert!(entry.original().is_none());
            assert!(request.result.borrow().is_none());
            assert!(
                std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err()
            );
            let holder = holder.unwrap();
            holder.execute_batch("ROLLBACK").unwrap();
            drop(holder);
            request
        } else {
            request.unwrap()
        };
        let mut completed = completed.await.unwrap();
        let Ok((ChatResult::View(view), packets)) = completed.result else {
            panic!("missing original registration view");
        };
        assert_eq!(packets.len(), usize::from(admitted));
        assert!(request.result.borrow().is_none());
        if admitted {
            assert_eq!(
                view.messages[0].file.as_ref().unwrap().transfer_state,
                "transferring"
            );
            let original = entry.original().unwrap();
            assert!(!original.alive());
            assert!(Arc::ptr_eq(&entry, &io.controls.ready().unwrap()));
            let cancel = Work::cancel(&entry).unwrap();
            completed = cancel.complete(&io, completed.resources).await.unwrap();
            let Ok((ChatResult::View(view), packets)) = completed.result else {
                panic!("missing original abort view");
            };
            assert_eq!(
                view.messages[0].file.as_ref().unwrap().transfer_state,
                "missing"
            );
            assert_eq!(packets.len(), 1);
            assert!(request.result.borrow().is_none());
            io.controls.retire(
                &entry,
                Ok(super::super::super::account::FileCancellation { saved: false, view }),
            );
        } else {
            assert_eq!(
                view.messages[0].file.as_ref().unwrap().transfer_state,
                "missing"
            );
            assert!(entry.original().is_none());
            io.controls.retire(
                &entry,
                Ok(super::super::super::account::FileCancellation { saved: false, view }),
            );
        }
        assert!(matches!(request.result.borrow().as_ref(), Some(Ok(result)) if !result.saved));
        assert!(!completed.resources.engine.as_ref().unwrap().has_downloads());
        assert!(!fixture.target.exists());
        drop(completed.resources);
        io.finish().await.unwrap();
        drop(fixture.alice);
        fixture.root.close().unwrap();
    }
}

#[tokio::test]
async fn selection_priority_cancel_never_masks_original_blocking_join_failure() {
    let (root, io, binding, mut resources) = fixture();
    let reservation = io
        .controls
        .reserve(binding.clone(), "owned-message".into())
        .unwrap();
    reservation.selecting();
    let entry = reservation.entry();
    let observer = CancellationToken::new();
    let mut work = Work {
        binding: binding.clone(),
        observer,
        reservation: Some(reservation),
        state: selecting(&io, || panic!("owned selection join failure")),
        peer_online: true,
    };
    let request = io.controls.request(&binding, "owned-message").unwrap();
    let choice = work.next_choice().await;
    assert!(matches!(choice, Err(Error::ChatStorage)));
    work.choose(
        resources.engine.as_mut().unwrap(),
        resources.jobs.as_mut().unwrap(),
        choice,
        false,
    );
    let completed = work.complete(&io, resources).await.unwrap();
    assert!(matches!(completed.result, Err(Error::ChatStorage)));
    assert!(request.result.borrow().is_none());
    io.controls.retire(&entry, Err(Error::ChatStorage));
    assert!(matches!(
        request.result.borrow().as_ref(),
        Some(Err(Error::ChatStorage))
    ));
    drop(completed.resources);
    assert!(io.finish().await.is_err());
    root.close().unwrap();
}

#[tokio::test]
async fn send_pasted_image_validates_signature_and_stages_png_into_cache() {
    let (root, io, binding, resources) = fixture();
    let png_bytes: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
    ];
    let encoded = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let action = FileAction::SendPastedImage {
        peer: "peer".into(),
        name: "clip.png".into(),
        data_base64: encoded,
    };
    assert!(action.valid());
    let completed = run(
        io.clone(),
        resources,
        action,
        binding.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let Ok((ChatResult::View(view), _)) = &completed.result else {
        panic!("expected chat view after pasting valid png");
    };
    assert_eq!(view.messages.len(), 1);
    let file = view.messages[0].file.as_ref().unwrap();
    assert_eq!(file.name, "clip.png");
    assert_eq!(file.size, png_bytes.len() as u64);
    assert!(file.stored_name.is_some());

    let bad_signature = FileAction::SendPastedImage {
        peer: "peer".into(),
        name: "fake.png".into(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(b"not-an-image"),
    };
    let rejected = run(
        io.clone(),
        completed.resources,
        bad_signature,
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(rejected.result, Err(Error::FileUnavailable)));
    assert!(!FileAction::SendPastedImage {
        peer: "peer".into(),
        name: "doc.txt".into(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(png_bytes),
    }
    .valid());
    drop(rejected.resources);
    io.finish().await.unwrap();
    root.close().unwrap();
}

#[tokio::test]
async fn cache_action_requests_eligible_incoming_image_without_external_save_target() {
    let (root, io, binding, mut resources) = fixture();
    let mut peer_engine = ChatEngine::new(
        "peer".into(),
        ChatIdentity::generate(),
        ChatStore::open(&root.path().join("peer.sqlite")).unwrap(),
    );
    peer_engine.set_friends(["owner".into()]);
    let key_packet = peer_engine.open("owner").unwrap();
    drop(peer_engine);
    resources
        .engine
        .as_mut()
        .unwrap()
        .receive("peer", &key_packet.payload, super::super::super::now_ms())
        .unwrap();
    let sha = "a".repeat(64);
    let now = super::super::super::now_ms();
    for (seq, id, name, size) in [
        (1_u64, "txt-1", "note.txt", 16_u64),
        (2_u64, "img-big", "huge.png", PREVIEW_LIMIT + 1),
        (3_u64, "img-1", "incoming.png", 16_u64),
    ] {
        let packet = json!({
            "type": "message",
            "version": 1,
            "senderId": "peer",
            "targetId": "owner",
            "message": {
                "id": id,
                "senderId": "peer",
                "targetId": "owner",
                "kind": "file",
                "text": "",
                "sequence": seq,
                "createdAt": now + seq as i64,
                "file": {
                    "name": name,
                    "size": size,
                    "sha256": sha,
                }
            }
        });
        resources
            .engine
            .as_mut()
            .unwrap()
            .receive_direct("peer", &packet.to_string(), now + seq as i64)
            .unwrap();
    }

    let non_image = run(
        io.clone(),
        resources,
        FileAction::Cache {
            peer: "peer".into(),
            id: "txt-1".into(),
        },
        binding.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(non_image.result, Err(Error::FileUnavailable)));

    let too_large = run(
        io.clone(),
        non_image.resources,
        FileAction::Cache {
            peer: "peer".into(),
            id: "img-big".into(),
        },
        binding.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(matches!(too_large.result, Err(Error::FileUnavailable)));

    let cached = run(
        io.clone(),
        too_large.resources,
        FileAction::Cache {
            peer: "peer".into(),
            id: "img-1".into(),
        },
        binding,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    let Ok((ChatResult::View(view), packets)) = &cached.result else {
        panic!("expected chat view after cache request");
    };
    assert_eq!(packets.len(), 1);
    let item = view.messages.iter().find(|m| m.id == "img-1").unwrap();
    assert_eq!(item.file.as_ref().unwrap().transfer_state, "transferring");
    assert!(item.file.as_ref().unwrap().saved_path.is_none());

    drop(cached.resources);
    io.finish().await.unwrap();
    root.close().unwrap();
}
