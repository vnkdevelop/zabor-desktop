use super::*;

struct Fixture {
    root: tempfile::TempDir,
    source: PathBuf,
    scratch: PathBuf,
    profile: PathBuf,
    owner: ImportOwner,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-private-journal-").tempdir().unwrap();
        let source = root.path().join("synthetic-source");
        let scratch = root.path().join("scratch");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        std::fs::write(source.join("session.enc"), b"synthetic-session-ciphertext").unwrap();
        std::fs::create_dir(source.join("IndexedDB")).unwrap();
        std::fs::write(source.join("IndexedDB/history.bin"), b"synthetic-history").unwrap();
        let profile = root.path().join(PROFILE_NAMESPACE).join(PROFILE_DIRECTORY);
        let owner = ImportOwner::verified("fixture-owner", "fixture-login", None).unwrap();
        Self { root, source, scratch, profile, owner }
    }

    fn approvals() -> ApprovedDigests {
        ApprovedDigests::new(&"1".repeat(32), &"2".repeat(64), &"3".repeat(64), &"4".repeat(64)).unwrap()
    }

    fn prepare(&self) -> PendingIntent {
        let gate = Gate::acquire(&self.profile).unwrap();
        let snapshot = Snapshot::copy(&self.source, &self.scratch).unwrap();
        let backup = Backup::create(&snapshot, &gate, &self.owner).unwrap();
        PendingIntent::prepare(snapshot, gate, backup, &self.owner, Consent::CopyImport, Self::approvals()).unwrap()
    }
}

#[test]
fn prepared_private_journal_retains_exact_snapshot_backup_and_lease_without_profile_publication() {
    let fixture = Fixture::new();
    let before = inventory(&fixture.source).unwrap();
    let mut intent = fixture.prepare();
    intent.verify().unwrap();
    assert_eq!(intent.request(), "1".repeat(32));
    let journal = fixture.profile.parent().unwrap().join(PRIVATE_JOURNAL);
    let raw = std::fs::read(&journal).unwrap();
    assert!(raw.starts_with(HEADER));
    for needle in [b"fixture-owner".as_slice(), b"fixture-login", b"synthetic-history"] {
        assert!(!raw.windows(needle.len()).any(|window| window == needle));
    }
    let snapshot_root = intent.snapshot().root().to_path_buf();
    let backup_root = intent.backup.root().to_path_buf();
    assert!(!fixture.profile.exists());
    assert!(crate::profile::Profile::open(&fixture.profile).is_err());
    assert!(Gate::acquire(&fixture.profile).is_err());
    assert!(std::fs::write(&journal, b"changed").is_err());
    assert!(std::fs::rename(&journal, fixture.root.path().join("moved-journal")).is_err());
    assert!(std::fs::rename(fixture.profile.parent().unwrap(), fixture.root.path().join("moved-namespace")).is_err());
    assert_eq!(inventory(&fixture.source).unwrap(), before);
    drop(intent);
    assert!(!snapshot_root.exists());
    assert_eq!(std::fs::read(&journal).unwrap(), raw);
    assert!(backup_root.join("backup.enc").exists());
    assert!(matches!(Gate::acquire(&fixture.profile), Err(ImportError::Recovery)));
    assert!(crate::profile::Profile::open(&fixture.profile).is_err());
    assert_eq!(inventory(&fixture.source).unwrap(), before);
    fixture.root.close().unwrap();
}

#[test]
fn invalid_private_approvals_fail_before_creating_storage_or_accepting_zero_hashes() {
    for (request, runtime, exporter, bundle) in [
        ("A".repeat(32), "2".repeat(64), "3".repeat(64), "4".repeat(64)),
        ("1".repeat(31), "2".repeat(64), "3".repeat(64), "4".repeat(64)),
        ("1".repeat(32), "0".repeat(64), "3".repeat(64), "4".repeat(64)),
        ("1".repeat(32), "2".repeat(64), "g".repeat(64), "4".repeat(64)),
        ("1".repeat(32), "2".repeat(64), "3".repeat(64), "4".repeat(63)),
    ] {
        assert!(ApprovedDigests::new(&request, &runtime, &exporter, &bundle).is_err());
    }
}

#[test]
fn private_journal_refuses_nonempty_target_without_merging_or_modifying_source_or_backup() {
    let fixture = Fixture::new();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let snapshot = Snapshot::copy(&fixture.source, &fixture.scratch).unwrap();
    let backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
    let backup_root = backup.root().to_path_buf();
    std::fs::create_dir(&fixture.profile).unwrap();
    std::fs::write(fixture.profile.join("preserved.bin"), b"existing-private-bytes").unwrap();
    let before = inventory(&fixture.source).unwrap();
    assert!(matches!(PendingIntent::prepare(snapshot, gate, backup, &fixture.owner, Consent::CopyImport, Fixture::approvals()), Err(ImportError::Exists)));
    assert_eq!(std::fs::read(fixture.profile.join("preserved.bin")).unwrap(), b"existing-private-bytes");
    assert_eq!(inventory(&fixture.source).unwrap(), before);
    assert!(!fixture.profile.parent().unwrap().join(PRIVATE_JOURNAL).exists());
    assert!(backup_root.join("backup.enc").exists());
    assert_eq!(std::fs::read_dir(&fixture.scratch).unwrap().count(), 0);
    fixture.root.close().unwrap();
}

#[test]
fn private_journal_requires_backup_owner_login_and_independent_key_match() {
    for owner in [
        ImportOwner::verified("foreign-owner", "fixture-login", None).unwrap(),
        ImportOwner::verified("fixture-owner", "foreign-login", None).unwrap(),
        ImportOwner::verified("fixture-owner", "fixture-login", Some(ChatIdentity::generate().public_key().unwrap())).unwrap(),
    ] {
        let fixture = Fixture::new();
        let gate = Gate::acquire(&fixture.profile).unwrap();
        let snapshot = Snapshot::copy(&fixture.source, &fixture.scratch).unwrap();
        let backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
        assert!(matches!(PendingIntent::prepare(snapshot, gate, backup, &owner, Consent::CopyImport, Fixture::approvals()), Err(ImportError::Invalid)));
        assert!(!fixture.profile.parent().unwrap().join(PRIVATE_JOURNAL).exists());
        assert!(!fixture.profile.exists());
        fixture.root.close().unwrap();
    }
}

#[test]
fn private_journal_cannot_borrow_another_gate_or_a_backup_of_different_source_bytes() {
    for foreign_gate in [false, true] {
        let fixture = Fixture::new();
        let original = Gate::acquire(&fixture.profile).unwrap();
        let snapshot = Snapshot::copy(&fixture.source, &fixture.scratch).unwrap();
        let backup = Backup::create(&snapshot, &original, &fixture.owner).unwrap();
        if foreign_gate {
            let target = fixture.root.path().join("different-target").join(PROFILE_NAMESPACE).join(PROFILE_DIRECTORY);
            let gate = Gate::acquire(&target).unwrap();
            assert!(PendingIntent::prepare(snapshot, gate, backup, &fixture.owner, Consent::CopyImport, Fixture::approvals()).is_err());
            assert!(!target.parent().unwrap().join(PRIVATE_JOURNAL).exists());
        } else {
            snapshot.close().unwrap();
            std::fs::write(fixture.source.join("IndexedDB/history.bin"), b"changed-synthetic-history").unwrap();
            let snapshot = Snapshot::copy(&fixture.source, &fixture.scratch).unwrap();
            assert!(PendingIntent::prepare(snapshot, original.clone(), backup, &fixture.owner, Consent::CopyImport, Fixture::approvals()).is_err());
        }
        assert!(!fixture.profile.parent().unwrap().join(PRIVATE_JOURNAL).exists());
        drop(original);
        fixture.root.close().unwrap();
    }
}

#[test]
fn private_journal_detects_record_identity_phase_target_and_approval_drift() {
    for variant in 0..4 {
        let fixture = Fixture::new();
        let mut intent = fixture.prepare();
        let path = fixture.profile.parent().unwrap().join(PRIVATE_JOURNAL);
        let raw = std::fs::read(&path).unwrap();
        match variant {
            0 => intent.record.phase = "published".into(),
            1 => intent.record.target = fixture.root.path().join("foreign"),
            2 => intent.record.approvals.bundle = "9".repeat(64),
            _ => intent.identity.file_index ^= 1,
        }
        assert!(intent.verify().is_err());
        assert_eq!(std::fs::read(&path).unwrap(), raw);
        assert!(!fixture.profile.exists());
        drop(intent);
        fixture.root.close().unwrap();
    }
}

#[test]
fn interrupted_or_replaced_private_journal_never_admits_normal_profile_or_discards_bytes() {
    for variant in 0..4 {
        let fixture = Fixture::new();
        let intent = fixture.prepare();
        let journal = fixture.profile.parent().unwrap().join(PRIVATE_JOURNAL);
        let raw = std::fs::read(&journal).unwrap();
        drop(intent);
        match variant {
            0 => std::fs::write(&journal, &raw[..HEADER.len()]).unwrap(),
            1 => std::fs::write(&journal, b"unavailable-dpapi").unwrap(),
            2 => {
                std::fs::remove_file(&journal).unwrap();
                std::fs::write(&journal, &raw).unwrap();
            }
            _ => {
                let alias = fixture.root.path().join("linked-journal");
                std::fs::hard_link(&journal, &alias).unwrap();
            }
        }
        let before = std::fs::read(&journal).unwrap();
        assert!(decode(&read_handle(&journal, false).unwrap()).is_err());
        assert!(matches!(Gate::acquire(&fixture.profile), Err(ImportError::Recovery)));
        assert!(crate::profile::Profile::open(&fixture.profile).is_err());
        assert_eq!(std::fs::read(&journal).unwrap(), before);
        assert!(!fixture.profile.exists());
        fixture.root.close().unwrap();
    }
}

#[test]
fn unexpected_stage_or_target_blocks_original_prepared_intent_without_cleanup() {
    for name in [crate::profile::private_import::STAGE, PROFILE_DIRECTORY] {
        let fixture = Fixture::new();
        let mut intent = fixture.prepare();
        let path = fixture.profile.parent().unwrap().join(name);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("preserved.bin"), b"unexpected-retained-bytes").unwrap();
        assert!(matches!(intent.verify(), Err(ImportError::Recovery)));
        assert_eq!(std::fs::read(path.join("preserved.bin")).unwrap(), b"unexpected-retained-bytes");
        drop(intent);
        assert!(path.join("preserved.bin").exists());
        fixture.root.close().unwrap();
    }
}
