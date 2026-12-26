use super::*;
use crate::chat::FileReceiveResult;
use crate::chat_crypto::ChatIdentity;
use crate::chat_store::ChatStore;
use crate::file_grants::Destination;
use crate::files::{encode_frame, ChunkHeader};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::oneshot;

pub(crate) const NOW: i64 = 90_000_000;
pub(crate) const BYTES: &[u8] = b"original incoming granted file";

pub(crate) struct Fixture {
    pub(crate) alice: ChatEngine,
    pub(crate) bob: ChatEngine,
    pub(crate) jobs: FileJobs,
    pub(crate) id: String,
    pub(crate) directory: PathBuf,
    pub(crate) target: PathBuf,
    now: i64,
    pub(crate) root: tempfile::TempDir,
}

impl Fixture {
    pub(crate) fn new() -> Self {
        Self::new_at(NOW)
    }

    pub(crate) fn new_at(now: i64) -> Self {
        let root = tempfile::Builder::new()
            .prefix("zabor-hybrid-incoming-grants-")
            .tempdir()
            .unwrap();
        let mut alice = ChatEngine::new(
            "alice".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("alice.sqlite")).unwrap(),
        );
        let mut bob = ChatEngine::new(
            "bob".into(),
            ChatIdentity::generate(),
            ChatStore::open(&root.path().join("bob.sqlite")).unwrap(),
        );
        alice.set_friends(["bob".into()]);
        bob.set_friends(["alice".into()]);
        alice
            .set_file_root(&root.path().join("alice-cache"))
            .unwrap();
        bob.set_file_root(&root.path().join("bob-cache")).unwrap();
        let source = root.path().join("owned-source.bin");
        std::fs::write(&source, BYTES).unwrap();
        let staged = alice
            .file_broker()
            .unwrap()
            .stage_cancellable(&source, &CancellationToken::new())
            .unwrap();
        let packets = alice.send_file("bob", staged.info().clone(), now).unwrap();
        staged.commit();
        let mut queue: VecDeque<_> = packets.into_iter().map(|packet| (true, packet)).collect();
        let mut count = 0;
        while let Some((from_alice, packet)) = queue.pop_front() {
            let replies = if from_alice {
                bob.receive("alice", &packet.payload, now).unwrap()
            } else {
                alice.receive("bob", &packet.payload, now).unwrap()
            };
            queue.extend(replies.into_iter().map(|packet| (!from_alice, packet)));
            count += 1;
            assert!(count < 32);
        }
        let id = bob.messages("alice", now).unwrap()[0].id.clone();
        assert_eq!(alice.messages("bob", now).unwrap()[0].delivery, "delivered");
        let jobs = FileJobs::new(&root.path().join("bob-cache"));
        let directory = root.path().join("owned-destination");
        std::fs::create_dir(&directory).unwrap();
        let target = directory.join("owned-saved.bin");
        Self {
            root,
            alice,
            bob,
            jobs,
            id,
            directory,
            target,
            now,
        }
    }

    pub(crate) fn request(&mut self) -> DownloadTicket {
        let target = Destination::from_native_selection(&self.target).unwrap();
        let (packet, original) = self
            .jobs
            .request_granted(&mut self.bob, "alice", &self.id, target, self.now + 1)
            .unwrap();
        self.alice
            .receive("bob", &packet.payload, self.now + 1)
            .unwrap();
        assert_eq!(
            self.alice.take_file_requests(),
            vec![("bob".into(), self.id.clone())]
        );
        assert!(original.active_in(&self.bob));
        assert!(!original.belongs_to(&self.alice));
        original
    }

    pub(crate) fn receive(
        &mut self,
        kind: &str,
        transfer: &str,
        offset: Option<u64>,
        bytes: &[u8],
    ) -> Result<FileReceiveResult, ChatError> {
        let frame = encode_frame(
            &ChunkHeader {
                version: 1,
                sender_id: "alice".into(),
                target_id: "bob".into(),
                message_id: self.id.clone(),
                transfer_id: transfer.into(),
                kind: kind.into(),
                offset,
            },
            bytes,
        )
        .unwrap();
        self.bob.receive_file_tracked("alice", &frame, self.now + 2)
    }

    pub(crate) fn complete(&mut self, transfer: &str) -> FileDownloadCompletion {
        assert!(self
            .receive("file-begin", transfer, None, &[])
            .unwrap()
            .1
            .is_none());
        let first = self
            .receive("file-chunk", transfer, Some(0), &BYTES[..10])
            .unwrap();
        assert!(first.0 .1 > 0.0 && first.0 .1 < 1.0 && first.1.is_none());
        self.receive("file-chunk", transfer, Some(10), &BYTES[10..])
            .unwrap();
        let (result, completed) = self.receive("file-complete", transfer, None, &[]).unwrap();
        assert_eq!(result, (self.id.clone(), 1.0, true));
        assert!(!self.bob.is_downloading("alice", &self.id));
        completed.unwrap()
    }
}

#[tokio::test]
async fn progress_receipt_is_exact_original_in_memory_progress_and_completion_revokes_only_progress(
) {
    let mut fixture = Fixture::new();
    assert!(fixture.bob.file_progress("alice", &fixture.id).is_none());
    let original = fixture.request();
    let initial = fixture.bob.file_progress("alice", &fixture.id).unwrap();
    let transfer = "f".repeat(32);
    fixture.receive("file-begin", &transfer, None, &[]).unwrap();
    fixture
        .receive("file-chunk", &transfer, Some(0), &BYTES[..10])
        .unwrap();
    let partial = fixture.bob.file_progress("alice", &fixture.id).unwrap();
    assert!(initial.current() && partial.current() && initial.same_download(&partial));
    assert_eq!(
        (partial.owner(), partial.peer(), partial.id()),
        ("bob", "alice", fixture.id.as_str())
    );
    assert!(partial.progress() > 0.0 && partial.progress() < 1.0);
    assert!(fixture.alice.file_progress("bob", &fixture.id).is_none());
    fixture
        .receive("file-chunk", &transfer, Some(10), &BYTES[10..])
        .unwrap();
    let completed = fixture
        .receive("file-complete", &transfer, None, &[])
        .unwrap()
        .1
        .unwrap();
    assert!(!initial.current() && !partial.current());
    assert!(original.alive() && completed.original.same(&original));
    assert!(fixture.bob.file_progress("alice", &fixture.id).is_none());
    fixture.jobs.cancel_granted(&original);
    fixture.jobs.finish().await.unwrap();
    assert_eq!(
        std::fs::read(fixture.root.path().join("owned-source.bin")).unwrap(),
        BYTES
    );
}

#[tokio::test]
async fn progress_receipt_rejects_cancel_retry_friend_retirement_and_engine_drop_without_retagging()
{
    let mut fixture = Fixture::new();
    let original = fixture.request();
    let old = fixture.bob.file_progress("alice", &fixture.id).unwrap();
    fixture.bob.cancel_file_tracked(&original, NOW + 2).unwrap();
    fixture.jobs.cancel_granted(&original);
    assert!(!old.current());
    let replacement = fixture.request();
    let current = fixture.bob.file_progress("alice", &fixture.id).unwrap();
    assert!(current.current() && !old.same_download(&current));
    assert!(replacement.alive());
    fixture.bob.set_friends(Vec::new());
    assert!(!current.current());
    fixture.jobs.finish().await.unwrap();
    let mut separate = Fixture::new();
    separate.request();
    let dropped = separate.bob.file_progress("alice", &separate.id).unwrap();
    drop(separate.bob);
    assert!(!dropped.current());
    separate.jobs.finish().await.unwrap();
}

#[tokio::test]
#[cfg(windows)]
async fn chat_view_progress_authority_is_not_serialized_or_forged_from_identical_message_metadata()
{
    use crate::application::account::ChatView;
    let mut fixture = Fixture::new();
    let original = fixture.request();
    let receipt = fixture.bob.file_progress("alice", &fixture.id).unwrap();
    let view = ChatView::from_engine(&fixture.bob, "alice", NOW + 2).unwrap();
    assert!(view.accepts_progress(&receipt));
    let unbound = ChatView::from_messages(
        "bob",
        "alice",
        fixture.bob.messages("alice", NOW + 2).unwrap(),
    )
    .unwrap();
    assert!(!unbound.accepts_progress(&receipt));
    assert_eq!(
        serde_json::to_value(&view).unwrap(),
        serde_json::to_value(&unbound).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&view)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        5
    );
    fixture.bob.cancel_file_tracked(&original, NOW + 3).unwrap();
    fixture.jobs.cancel_granted(&original);
    fixture.request();
    let replacement = fixture.bob.file_progress("alice", &fixture.id).unwrap();
    assert!(!view.accepts_progress(&receipt) && !view.accepts_progress(&replacement));
    assert!(ChatView::from_engine(&fixture.bob, "alice", NOW + 4)
        .unwrap()
        .accepts_progress(&replacement));
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn exact_original_cancel_receipt_never_retags_foreign_or_replacement_download_and_preserves_already_durable_abort(
) {
    let mut fixture = Fixture::new();
    let original = fixture.request();
    assert!(fixture
        .alice
        .cancel_file_tracked(&original, NOW + 2)
        .is_err());
    assert!(original.alive());
    original.cancel();
    assert!(fixture
        .receive("file-begin", &"f".repeat(32), None, &[])
        .is_err());
    assert!(!fixture.bob.is_downloading("alice", &fixture.id));
    assert!(fixture
        .bob
        .cancel_file_tracked(&original, NOW + 3)
        .unwrap()
        .is_none());
    fixture.jobs.cancel_granted(&original);
    let replacement = fixture.request();
    assert!(!original.same(&replacement));
    assert!(fixture.bob.cancel_file_tracked(&original, NOW + 4).is_err());
    assert!(replacement.alive());
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn original_incoming_receipt_runs_verified_granted_save_and_retains_parents_through_sqlite_metadata(
) {
    let mut fixture = Fixture::new();
    let original = fixture.request();
    assert_eq!(
        fixture.bob.messages("alice", NOW + 1).unwrap()[0]
            .file
            .as_ref()
            .unwrap()["transferState"],
        "transferring"
    );
    let completed = fixture.complete(&"a".repeat(32));
    assert!(original.same(&completed.original));
    let job = fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, completed.clone(), NOW + 3)
        .unwrap()
        .unwrap();
    assert!(fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, completed, NOW + 3)
        .unwrap()
        .is_none());
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert!(job.matches(&completion));
    assert!(completion.is_granted_incoming());
    assert_eq!(std::fs::read(&fixture.target).unwrap(), BYTES);
    assert!(fixture
        .bob
        .saved_path("alice", &fixture.id, NOW + 3)
        .unwrap()
        .is_none());
    assert!(std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).is_err());
    drop(job);
    assert_eq!(
        completion
            .finish_granted_incoming(&fixture.bob, NOW + 4)
            .unwrap(),
        "alice"
    );
    assert_eq!(
        fixture
            .bob
            .saved_path("alice", &fixture.id, NOW + 4)
            .unwrap(),
        Some(fixture.target.clone())
    );
    fixture.jobs.pump(&mut fixture.bob, None, NOW + 4);
    std::fs::rename(&fixture.directory, fixture.root.path().join("renamed")).unwrap();
    assert_eq!(
        std::fs::read(fixture.root.path().join("owned-source.bin")).unwrap(),
        BYTES
    );
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn equal_message_owner_strings_and_retired_receipts_cannot_consume_replacement_destination() {
    let mut fixture = Fixture::new();
    let original = fixture.request();
    let completed = fixture.complete(&"a".repeat(32));
    let mut foreign = ChatEngine::new(
        "bob".into(),
        ChatIdentity::generate(),
        ChatStore::open(&fixture.root.path().join("foreign.sqlite")).unwrap(),
    );
    foreign.set_friends(["alice".into()]);
    assert!(fixture
        .jobs
        .finish_incoming_granted(&foreign, completed.clone(), NOW + 3)
        .is_err());
    assert_eq!(fixture.jobs.granted_targets.len(), 1);
    assert!(fixture.jobs.cancel_granted(&original));
    fixture
        .bob
        .file_broker()
        .unwrap()
        .delete(&completed.stored_name)
        .unwrap();
    let replacement = fixture.request();
    assert!(!original.same(&replacement));
    assert!(!fixture.jobs.cancel_granted(&original));
    assert!(replacement.active_in(&fixture.bob));
    assert!(fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, completed, NOW + 3)
        .is_err());
    assert_eq!(fixture.jobs.granted_targets.len(), 1);
    fixture
        .receive("file-begin", &"b".repeat(32), None, &[])
        .unwrap();
    assert!(fixture
        .receive("file-chunk", &"a".repeat(32), Some(0), BYTES)
        .is_err());
    assert!(replacement.active_in(&fixture.bob));
    fixture
        .bob
        .cancel_file("alice", &fixture.id, NOW + 4)
        .unwrap();
    fixture.jobs.pump(&mut fixture.bob, None, NOW + 4);
    assert!(fixture.jobs.granted_targets.is_empty());
    assert!(!fixture.target.exists());
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn hash_failure_and_exact_cancellation_never_publish_destination_or_saved_metadata() {
    let mut fixture = Fixture::new();
    std::fs::write(&fixture.target, b"previous destination").unwrap();
    let original = fixture.request();
    fixture
        .receive("file-begin", &"a".repeat(32), None, &[])
        .unwrap();
    fixture
        .receive(
            "file-chunk",
            &"a".repeat(32),
            Some(0),
            &vec![b'x'; BYTES.len()],
        )
        .unwrap();
    assert!(fixture
        .receive("file-complete", &"a".repeat(32), None, &[])
        .is_err());
    assert!(!original.alive());
    fixture.jobs.pump(&mut fixture.bob, None, NOW + 4);
    assert!(fixture.jobs.granted_targets.is_empty());
    assert_eq!(
        std::fs::read(&fixture.target).unwrap(),
        b"previous destination"
    );
    let next = fixture.request();
    let completed = fixture.complete(&"b".repeat(32));
    std::fs::write(
        fixture
            .root
            .path()
            .join("bob-cache")
            .join(&completed.stored_name),
        vec![b'x'; BYTES.len()],
    )
    .unwrap();
    let job = fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, completed, NOW + 3)
        .unwrap()
        .unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert!(job.matches(&completion));
    assert!(completion
        .finish_granted_incoming(&fixture.bob, NOW + 4)
        .is_err());
    assert!(fixture
        .bob
        .saved_path("alice", &fixture.id, NOW + 4)
        .unwrap()
        .is_none());
    assert_eq!(
        std::fs::read(&fixture.target).unwrap(),
        b"previous destination"
    );
    assert!(fixture.jobs.cancel_granted(&next));
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn post_sync_download_cancel_and_friend_retirement_never_revalidate_original_publication() {
    for revoke_friend in [false, true] {
        let mut fixture = Fixture::new();
        std::fs::write(&fixture.target, b"previous destination").unwrap();
        let (entered, waiting) = oneshot::channel();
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
                    blocked.lock().unwrap().recv().unwrap();
                }
                true
            }),
        );
        let original = fixture.request();
        let completed = fixture.complete(&"a".repeat(32));
        calls.store(0, Ordering::Relaxed);
        let job = fixture
            .jobs
            .finish_incoming_granted(&fixture.bob, completed, NOW + 3)
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap()
            .unwrap();
        if revoke_friend {
            fixture.bob.set_friends([]);
            fixture.bob.set_friends(["alice".into()]);
        } else {
            assert!(fixture.jobs.cancel_granted(&original));
        }
        assert!(!original.alive());
        release.send(()).unwrap();
        let completion = fixture.jobs.next_completion().await.unwrap();
        assert!(job.matches(&completion));
        assert!(completion
            .finish_granted_incoming(&fixture.bob, NOW + 4)
            .is_err());
        assert_eq!(
            std::fs::read(&fixture.target).unwrap(),
            b"previous destination"
        );
        assert!(fixture
            .bob
            .saved_path("alice", &fixture.id, NOW + 4)
            .unwrap()
            .is_none());
        fixture.jobs.finish().await.unwrap();
    }
}

#[tokio::test]
async fn engine_drop_and_closed_job_owner_cancel_original_download_capability_without_touching_siblings(
) {
    let mut fixture = Fixture::new();
    let original = fixture.request();
    let completed = fixture.complete(&"a".repeat(32));
    let mut sibling = FileJobs::new(&fixture.root.path().join("other-cache"));
    assert!(!sibling.cancel_granted(&original));
    assert!(original.alive());
    let job = fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, completed, NOW + 3)
        .unwrap()
        .unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    drop(fixture.bob);
    assert!(!original.alive());
    let mut replacement = ChatEngine::new(
        "bob".into(),
        ChatIdentity::generate(),
        ChatStore::open(&fixture.root.path().join("replacement.sqlite")).unwrap(),
    );
    replacement.set_friends(["alice".into()]);
    assert!(completion
        .finish_granted_incoming(&replacement, NOW + 4)
        .is_err());
    drop(job);
    fixture.jobs.finish().await.unwrap();
    sibling.finish().await.unwrap();
    let mut pending = Fixture::new();
    let pending_original = pending.request();
    drop(pending.jobs);
    assert!(!pending_original.alive());
    assert!(!pending.target.exists());
}

#[tokio::test]
async fn legacy_request_receive_and_raw_destination_keep_their_original_completion_path() {
    let mut fixture = Fixture::new();
    let packet = fixture
        .bob
        .request_file("alice", &fixture.id, NOW + 1)
        .unwrap();
    fixture
        .alice
        .receive("bob", &packet.payload, NOW + 1)
        .unwrap();
    fixture
        .jobs
        .set_target("alice", &fixture.id, fixture.target.clone());
    for (kind, offset, bytes) in [
        ("file-begin", None, &[][..]),
        ("file-chunk", Some(0), BYTES),
        ("file-complete", None, &[][..]),
    ] {
        let frame = encode_frame(
            &ChunkHeader {
                version: 1,
                sender_id: "alice".into(),
                target_id: "bob".into(),
                message_id: fixture.id.clone(),
                transfer_id: "a".repeat(32),
                kind: kind.into(),
                offset,
            },
            bytes,
        )
        .unwrap();
        fixture.bob.receive_file("alice", &frame, NOW + 2).unwrap();
    }
    fixture
        .jobs
        .finish_incoming(&fixture.bob, "alice", &fixture.id, NOW + 3)
        .unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert!(!completion.is_granted_incoming());
    assert!(matches!(
        completion.event,
        Some(FileEvent::Saved { path: Ok(_), .. })
    ));
    assert_eq!(std::fs::read(&fixture.target).unwrap(), BYTES);
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn original_owner_revocation_after_verified_bytes_still_rejects_unadmitted_saved_metadata() {
    let mut fixture = Fixture::new();
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let owner = alive.clone();
    fixture.jobs = FileJobs::with_stop_and_authority(
        &fixture.root.path().join("bob-cache"),
        CancellationToken::new(),
        Arc::new(move || owner.load(Ordering::Acquire)),
    );
    fixture.request();
    let received = fixture.complete(&"d".repeat(32));
    let job = fixture
        .jobs
        .finish_incoming_granted(&fixture.bob, received, NOW + 3)
        .unwrap()
        .unwrap();
    let completion = fixture.jobs.next_completion().await.unwrap();
    assert!(job.matches(&completion));
    assert_eq!(std::fs::read(&fixture.target).unwrap(), BYTES);
    alive.store(false, Ordering::Release);
    assert!(completion
        .finish_granted_incoming(&fixture.bob, NOW + 4)
        .is_err());
    assert!(fixture
        .bob
        .saved_path("alice", &fixture.id, NOW + 4)
        .unwrap()
        .is_none());
    drop(job);
    fixture.jobs.finish().await.unwrap();
}

#[tokio::test]
async fn retained_original_download_receipts_are_bounded_and_rejection_does_not_register_another_write(
) {
    let mut fixture = Fixture::new();
    let (_, info) = fixture.alice.cached_file("bob", &fixture.id, NOW).unwrap();
    let mut receipts = Vec::new();
    for index in 0..=32 {
        if index > 0 {
            for packet in fixture
                .alice
                .send_file("bob", info.clone(), NOW + 1)
                .unwrap()
            {
                for reply in fixture
                    .bob
                    .receive("alice", &packet.payload, NOW + 1)
                    .unwrap()
                {
                    fixture
                        .alice
                        .receive("bob", &reply.payload, NOW + 1)
                        .unwrap();
                }
            }
            fixture.id = fixture
                .bob
                .messages("alice", NOW + 1)
                .unwrap()
                .last()
                .unwrap()
                .id
                .clone();
        }
        if index == 32 {
            assert!(fixture
                .bob
                .request_file_tracked("alice", &fixture.id, NOW + 1)
                .is_err());
            assert!(!fixture.bob.is_downloading("alice", &fixture.id));
            assert_eq!(
                fixture
                    .bob
                    .messages("alice", NOW + 1)
                    .unwrap()
                    .last()
                    .unwrap()
                    .file
                    .as_ref()
                    .unwrap()["transferState"],
                "missing"
            );
            break;
        }
        fixture
            .bob
            .request_file_tracked("alice", &fixture.id, NOW + 1)
            .unwrap();
        receipts.push(fixture.complete(&format!("{index:032x}")));
    }
    drop(receipts);
    fixture
        .bob
        .request_file_tracked("alice", &fixture.id, NOW + 1)
        .unwrap();
    fixture
        .bob
        .cancel_file("alice", &fixture.id, NOW + 4)
        .unwrap();
    fixture.jobs.finish().await.unwrap();
}
