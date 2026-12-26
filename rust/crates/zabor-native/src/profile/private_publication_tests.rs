use super::*;

struct Fixture {
    root: tempfile::TempDir,
    source: PathBuf,
    scratch: PathBuf,
    target: PathBuf,
    owner: ImportOwner,
    credentials: Credentials,
    exported: Zeroizing<Vec<u8>>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::Builder::new().prefix("zabor-private-publication-").tempdir().unwrap();
        let source = root.path().join("source");
        let scratch = root.path().join("scratch");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        std::fs::create_dir(source.join("chat-files")).unwrap();
        std::fs::write(source.join("chat-files/attachment.bin"), b"retained-synthetic-attachment").unwrap();
        let identity = ChatIdentity::generate();
        let owner = ImportOwner::verified("fixture-owner", "fixture-login", Some(identity.public_key().unwrap())).unwrap();
        let now = Self::now();
        let sha = hex(&Sha256::digest(b"retained-synthetic-attachment"));
        let exported = Zeroizing::new(serde_json::to_vec(&json!({
            "version": 1,
            "session": {"userId": "fixture-owner", "login": "fixture-login", "password": "old-fixture-password", "settings": {"language": "ru"}},
            "identity": identity.export().unwrap().as_str(),
            "appSettings": {"minimizeToTray": true}, "localStorage": {},
            "messages": [{"id": "file-message", "ownerId": "fixture-owner", "conversationId": "fixture-peer", "senderId": "fixture-owner", "targetId": "fixture-peer", "kind": "file", "text": "", "createdAt": now - 1000, "sequence": 1, "delivery": "sent",
                "file": {"name": "attachment.txt", "size": 29, "sha256": sha, "storedName": "attachment.bin", "transferState": "available"}}]
        })).unwrap());
        std::fs::write(source.join("session.json"), &exported).unwrap();
        let target = root.path().join(PROFILE_NAMESPACE).join(PROFILE_DIRECTORY);
        let credentials = Credentials { username: "fixture-login".into(), password: Zeroizing::new("fresh-fixture-password".into()) };
        Self { root, source, scratch, target, owner, credentials, exported }
    }

    fn now() -> i64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
    }

    fn approvals() -> ApprovedDigests {
        ApprovedDigests::new(&"a".repeat(32), &"b".repeat(64), &"c".repeat(64), &"d".repeat(64)).unwrap()
    }

    fn staged(&self) -> StagedPrivate {
        let gate = Gate::acquire(&self.target).unwrap();
        let snapshot = Snapshot::copy(&self.source, &self.scratch).unwrap();
        let backup = Backup::create(&snapshot, &gate, &self.owner).unwrap();
        let intent = PendingIntent::prepare(snapshot, gate, backup, &self.owner, Consent::CopyImport, Self::approvals()).unwrap();
        intent.stage(&self.exported, &self.owner, &self.credentials, Self::now()).unwrap()
    }
}

#[test]
fn private_stage_publishes_original_profile_lease_fresh_session_and_exact_attachment_bytes() {
    let fixture = Fixture::new();
    let before = inventory(&fixture.source).unwrap();
    let staged = fixture.staged();
    assert!(!fixture.target.exists());
    assert!(Profile::open(&fixture.target).is_err());
    let mut published = staged.publish(|| true).unwrap();
    let profile = published.open_profile().unwrap();
    assert_eq!(profile.load_session().unwrap().unwrap().password.as_str(), fixture.credentials.password.as_str());
    assert_eq!(profile.read_settings().unwrap()["language"], "ru");
    assert_eq!(profile.read_settings().unwrap()["minimizeToTray"], true);
    let bytes = profile.load_identity().unwrap().unwrap();
    let key = ChatIdentity::import(std::str::from_utf8(&bytes).unwrap()).unwrap().public_key().unwrap();
    assert_eq!(fingerprint(&key).unwrap(), fingerprint(fixture.owner.public_key.as_ref().unwrap()).unwrap());
    let sha = hex(&Sha256::digest(b"retained-synthetic-attachment"));
    let epoch = crate::chat_store::epoch_for_timestamp_ms(Fixture::now());
    let attachment = fixture.target.join("owners").join("fixture-owner").join("chat-files").join(epoch).join(format!("{sha}.bin"));
    assert_eq!(std::fs::read(attachment).unwrap(), b"retained-synthetic-attachment");
    assert!(Gate::acquire(&fixture.target).is_err());
    published.commit().unwrap();
    assert!(!fixture.target.parent().unwrap().join(PRIVATE_JOURNAL).exists());
    assert!(!fixture.target.parent().unwrap().join(STATE).exists());
    assert!(Gate::acquire(&fixture.target).is_err());
    assert_eq!(inventory(&fixture.source).unwrap(), before);
    drop(profile);
    drop(Profile::open(&fixture.target).unwrap());
    fixture.root.close().unwrap();
}

#[test]
fn interrupted_private_stage_and_publish_resume_only_exact_original_owner_key_approvals_and_backup() {
    for published in [false, true] {
        let fixture = Fixture::new();
        let staged = fixture.staged();
        if published { drop(staged.publish(|| true).unwrap()); } else { drop(staged); }
        assert!(Profile::open(&fixture.target).is_err());
        let foreign = ImportOwner::verified("foreign-owner", "fixture-login", fixture.owner.public_key.clone()).unwrap();
        assert!(recover_staged(&fixture.target, &foreign, Fixture::approvals().request(), Consent::CopyImport).is_err());
        assert!(recover_published(&fixture.target, &foreign, Fixture::approvals().request(), Consent::CopyImport).is_err());
        assert!(recover_published(&fixture.target, &fixture.owner, &"e".repeat(32), Consent::CopyImport).is_err());
        let mut recovered = if published {
            recover_published(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap()
        } else {
            recover_staged(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap().publish(|| true).unwrap()
        };
        let profile = recovered.open_profile().unwrap();
        recovered.commit().unwrap();
        assert!(Gate::acquire(&fixture.target).is_err());
        drop(profile);
        fixture.root.close().unwrap();
    }
}

#[test]
fn revoked_private_publish_retains_blocked_stage_until_explicit_abort_without_backup_deletion() {
    let fixture = Fixture::new();
    let staged = fixture.staged();
    let backup = staged.transaction.backup.root().to_path_buf();
    assert!(staged.publish(|| false).is_err());
    assert!(!fixture.target.exists());
    assert!(Profile::open(&fixture.target).is_err());
    recover_staged(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap().abort().unwrap();
    assert!(backup.join("backup.enc").exists());
    assert!(!fixture.target.exists());
    assert!(!fixture.target.parent().unwrap().join(STAGE).exists());
    drop(Gate::acquire(&fixture.target).unwrap());
    fixture.root.close().unwrap();
}

#[test]
fn published_private_rollback_preserves_quarantine_and_backup_and_requires_profile_handles_released() {
    let fixture = Fixture::new();
    let mut published = fixture.staged().publish(|| true).unwrap();
    let profile = published.open_profile().unwrap();
    let backup = published.transaction.backup.root().to_path_buf();
    assert!(published.rollback().is_err());
    assert!(fixture.target.exists());
    assert!(Profile::open(&fixture.target).is_err());
    drop(profile);
    recover_published(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap().rollback().unwrap();
    assert!(!fixture.target.exists());
    assert!(backup.join("backup.enc").exists());
    assert!(fixture.target.parent().unwrap().join(format!(".native-profile.import-quarantine-{}", "a".repeat(32))).exists());
    drop(Gate::acquire(&fixture.target).unwrap());
    fixture.root.close().unwrap();
}

#[test]
fn private_recovery_rejects_changed_stage_source_missing_backup_and_profile_replacement_without_cleaning_journal() {
    for variant in 0..4 {
        let fixture = Fixture::new();
        let staged = fixture.staged();
        let backup = staged.transaction.backup.root().to_path_buf();
        let parent = fixture.target.parent().unwrap();
        let raw = std::fs::read(parent.join(PRIVATE_JOURNAL)).unwrap();
        drop(staged);
        match variant {
            0 => std::fs::write(parent.join(STAGE).join("settings.json"), b"changed").unwrap(),
            1 => std::fs::write(fixture.source.join("session.json"), b"changed").unwrap(),
            2 => std::fs::remove_file(backup.join("backup.enc")).unwrap(),
            _ => {
                std::fs::rename(parent.join(STAGE), fixture.root.path().join("retained-original-stage")).unwrap();
                std::fs::create_dir(parent.join(STAGE)).unwrap();
            }
        }
        assert!(recover_staged(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).is_err());
        assert_eq!(std::fs::read(parent.join(PRIVATE_JOURNAL)).unwrap(), raw);
        assert!(Profile::open(&fixture.target).is_err());
        fixture.root.close().unwrap();
    }
}

#[test]
fn commit_interruption_after_journal_removal_recovers_from_retained_intent_and_finishes() {
    let fixture = Fixture::new();
    let mut published = fixture.staged().publish(|| true).unwrap();
    let parent = fixture.target.parent().unwrap().to_path_buf();
    let journal = parent.join(PRIVATE_JOURNAL);
    let backup = published.transaction.backup.root().to_path_buf();
    published.open_profile().unwrap();
    drop(published);
    std::fs::remove_file(&journal).unwrap();
    assert!(Profile::open(&fixture.target).is_err());
    assert!(Gate::acquire(&fixture.target).is_err());
    assert!(recover_staged(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).is_err());
    let mut recovered = recover_published(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap();
    let profile = recovered.open_profile().unwrap();
    recovered.commit().unwrap();
    assert!(!journal.exists());
    assert!(!parent.join(STATE).exists());
    assert!(backup.join("backup.enc").exists());
    drop(profile);
    drop(Gate::acquire(&fixture.target).unwrap());
    fixture.root.close().unwrap();
}

#[test]
fn stage_interruption_before_progress_marker_aborts_into_quarantine_without_discarding_bytes() {
    let fixture = Fixture::new();
    let staged = fixture.staged();
    let parent = fixture.target.parent().unwrap().to_path_buf();
    let stage = parent.join(STAGE);
    let before = inventory(&stage).unwrap();
    let backup = staged.transaction.backup.root().to_path_buf();
    drop(staged);
    std::fs::remove_file(parent.join(STATE).join("staged.enc")).unwrap();
    assert!(recover_staged(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).is_err());
    recover_abort(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap();
    let quarantine = parent.join(format!(".native-profile.import-quarantine-{}", Fixture::approvals().request()));
    assert_eq!(inventory(&quarantine).unwrap(), before);
    assert!(!stage.exists());
    assert!(!parent.join(PRIVATE_JOURNAL).exists());
    assert!(!parent.join(STATE).exists());
    assert!(backup.join("backup.enc").exists());
    drop(Gate::acquire(&fixture.target).unwrap());
    fixture.root.close().unwrap();
}

#[test]
fn rollback_interruption_after_quarantine_rename_finishes_without_deleting_profile_bytes() {
    let fixture = Fixture::new();
    let parent = fixture.target.parent().unwrap().to_path_buf();
    let quarantine = parent.join(format!(".native-profile.import-quarantine-{}", Fixture::approvals().request()));
    let backup = fixture.staged().publish(|| true).unwrap().transaction.backup.root().to_path_buf();
    let before = inventory(&fixture.target).unwrap();
    std::fs::rename(&fixture.target, &quarantine).unwrap();
    assert!(Profile::open(&fixture.target).is_err());
    assert!(recover_published(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).is_err());
    recover_rollback(&fixture.target, &fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap();
    assert_eq!(inventory(&quarantine).unwrap(), before);
    assert!(!fixture.target.exists());
    assert!(!parent.join(PRIVATE_JOURNAL).exists());
    assert!(!parent.join(STATE).exists());
    assert!(backup.join("backup.enc").exists());
    drop(Gate::acquire(&fixture.target).unwrap());
    fixture.root.close().unwrap();
}

#[test]
fn private_abort_refuses_published_profile_and_rollback_refuses_unpublished_stage() {
    let published_fixture = Fixture::new();
    let parent = published_fixture.target.parent().unwrap().to_path_buf();
    drop(published_fixture.staged().publish(|| true).unwrap());
    let raw = std::fs::read(parent.join(PRIVATE_JOURNAL)).unwrap();
    assert!(recover_abort(&published_fixture.target, &published_fixture.owner, Fixture::approvals().request(), Consent::CopyImport).is_err());
    assert_eq!(std::fs::read(parent.join(PRIVATE_JOURNAL)).unwrap(), raw);
    drop(recover_published(&published_fixture.target, &published_fixture.owner, Fixture::approvals().request(), Consent::CopyImport).unwrap());
    published_fixture.root.close().unwrap();

    let staged_fixture = Fixture::new();
    let parent = staged_fixture.target.parent().unwrap().to_path_buf();
    drop(staged_fixture.staged());
    let raw = std::fs::read(parent.join(PRIVATE_JOURNAL)).unwrap();
    assert!(recover_published(&staged_fixture.target, &staged_fixture.owner, Fixture::approvals().request(), Consent::CopyImport).is_err());
    assert_eq!(std::fs::read(parent.join(PRIVATE_JOURNAL)).unwrap(), raw);
    staged_fixture.root.close().unwrap();
}
