use super::*;
use std::process::{Command, Stdio};
use std::time::Duration;

fn fixture() -> (tempfile::TempDir, PathBuf, Ownership) {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-durable-ownership-").tempdir().unwrap();
    let base = root.path().join("owned");
    create_owned_directory(&base).unwrap();
    let identity = Identity { volume_serial: 1, file_index: 2 };
    let ownership = Ownership {
        original: Process { process_id: u32::MAX, created_at: 1, image: root.path().join("original-never-executed.exe") },
        snapshot_root: root.path().join(".private-helper-0123456789abcdef0123456789abcdef"), snapshot_identity: identity.clone(), snapshot_image_identity: identity.clone(),
        installation_seal: "a".repeat(64), installation_signature_sha256: "b".repeat(64), installed_version: "3.7.2-private.1".into(),
        target_version: "3.7.2-private.2".into(), target_seal: "2".repeat(64), target_uninstaller_sha256: "3".repeat(64),
        rollback_root: root.path().join("ZABOR Hybrid Private.rollback"),
        statement: RetainedFile { path: root.path().join("statement.fixture"), identity: identity.clone(), sha256: "c".repeat(64) },
        installer: RetainedFile { path: root.path().join("never-executed.fixture"), identity: identity.clone(), sha256: "d".repeat(64) },
        profile_identity: identity, manifest_sha256: "e".repeat(64), evidence_sha256: "f".repeat(64), acceptance_sha256: "1".repeat(64),
    };
    (root, base, ownership)
}

#[test]
fn durable_journal_reopens_user_dpapi_chain_and_preserves_exact_ownership_after_all_handles_drop() {
    let (root, base, ownership) = fixture();
    let path = base.join(".private-helper-0123456789abcdef0123456789abcdef");
    let mut journal = Journal::create_at(&path, ownership.clone()).unwrap();
    assert!(matches!(require_idle_at(&base, root.path()), Err(Error::Busy)));
    assert_eq!(journal.disposition(), RecoveryDisposition::RetainUnknown);
    let prepared = std::fs::read(path.join(NAMES[0])).unwrap();
    assert!(!String::from_utf8_lossy(&prepared).contains("installationSeal"));
    let helper = ProcessIdentity { process_id: std::process::id(), created_at: ProcessExit::current().unwrap().identity().created_at,
        image: ownership.snapshot_root.join(crate::private_update::EXECUTABLE) };
    journal.record_helper(&helper).unwrap();
    journal.commit_intent().unwrap();
    assert!(journal.commit_intent().is_err());
    drop(journal);
    let mut reopened = Journal::open_at(&path).unwrap();
    assert_eq!(reopened.entry.ownership, ownership);
    assert_eq!(reopened.entry.helper, Some(Process::from(&helper)));
    assert_eq!(reopened.entry.phase, Phase::CommitIntent);
    reopened.require_commit().unwrap();
    assert_eq!(reopened.disposition(), RecoveryDisposition::RetainUnknown);
    assert!(matches!(require_idle_at(&base, root.path()), Err(Error::Busy)));
    drop(reopened);
    root.close().unwrap();
}

#[test]
fn durable_journal_rejects_tampering_truncation_aliases_extra_files_and_missing_chain_without_cleanup() {
    let (root, base, ownership) = fixture();
    let path = base.join(".private-helper-0123456789abcdef0123456789abcdef");
    let mut journal = Journal::create_at(&path, ownership.clone()).unwrap();
    let helper = ProcessIdentity { process_id: std::process::id(), created_at: 1, image: ownership.snapshot_root.join(crate::private_update::EXECUTABLE) };
    journal.record_helper(&helper).unwrap();
    drop(journal);
    let prepared_path = path.join(NAMES[0]);
    let raw = std::fs::read(&prepared_path).unwrap();
    for bytes in [b"ZHO1truncated".to_vec(), { let mut bytes = raw.clone(); let last = bytes.len() - 1; bytes[last] ^= 1; bytes }] {
        std::fs::write(&prepared_path, bytes).unwrap();
        assert!(Journal::open_at(&path).is_err());
        assert!(require_idle_at(&base, root.path()).is_err());
        assert!(path.join(NAMES[1]).exists());
    }
    std::fs::write(&prepared_path, &raw).unwrap();
    std::fs::write(path.join("extra.fixture"), b"untouched").unwrap();
    assert!(Journal::open_at(&path).is_err());
    assert_eq!(std::fs::read(path.join("extra.fixture")).unwrap(), b"untouched");
    std::fs::remove_file(path.join("extra.fixture")).unwrap();
    std::fs::hard_link(&prepared_path, base.join("alias.fixture")).unwrap();
    assert!(Journal::open_at(&path).is_err());
    std::fs::remove_file(base.join("alias.fixture")).unwrap();
    let helper_path = path.join(NAMES[1]);
    let helper_raw = std::fs::read(&helper_path).unwrap();
    std::fs::write(&helper_path, &raw).unwrap();
    assert!(Journal::open_at(&path).is_err());
    std::fs::write(&helper_path, helper_raw).unwrap();
    std::fs::remove_file(prepared_path).unwrap();
    assert!(Journal::open_at(&path).is_err());
    root.close().unwrap();
}

#[test]
fn durable_refusal_requires_exact_exited_helper_and_commit_intent_never_releases_retained_ownership() {
    let (root, base, mut ownership) = fixture();
    let snapshots = root.path().join("snapshots");
    create_owned_directory(&snapshots).unwrap();
    for committed in [false, true] {
        let name = if committed { ".private-helper-11111111111111111111111111111111" } else { ".private-helper-00000000000000000000000000000000" };
        let snapshot = snapshots.join(name);
        create_owned_directory(&snapshot).unwrap();
        let image = snapshot.join(crate::private_update::EXECUTABLE);
        std::fs::copy(std::env::var_os("COMSPEC").unwrap(), &image).unwrap();
        ownership.snapshot_root = snapshot;
        let mut child = Command::new(&image).args(["/d", "/c", "set /p held= >nul & exit /b 7"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let process = ProcessExit::capture(child.id()).unwrap();
        let path = base.join(name);
        let mut journal = Journal::create_at(&path, ownership.clone()).unwrap();
        journal.record_helper(process.identity()).unwrap();
        assert_eq!(journal.disposition(), RecoveryDisposition::RetainLive);
        assert!(matches!(journal.refuse(&process), Err(Error::Busy)));
        if committed { journal.commit_intent().unwrap(); }
        child.stdin.take().unwrap().write_all(b"released\r\n").unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(7));
        assert_eq!(process.wait_exited(Duration::ZERO), Ok(7));
        if committed {
            assert_eq!(journal.disposition_with_process(&process), RecoveryDisposition::InstalledHealthRecoveryRequired);
            assert!(matches!(journal.disposition(), RecoveryDisposition::RetainUnknown | RecoveryDisposition::InstalledHealthRecoveryRequired));
            assert!(journal.refuse(&process).is_err());
        } else {
            journal.refuse(&process).unwrap();
            assert_eq!(journal.disposition(), RecoveryDisposition::Refused);
        }
        drop(journal);
        let reopened = Journal::open_at(&path).unwrap();
        if committed {
            assert_eq!(reopened.disposition_with_process(&process), RecoveryDisposition::InstalledHealthRecoveryRequired);
            assert!(matches!(reopened.disposition(), RecoveryDisposition::RetainUnknown | RecoveryDisposition::InstalledHealthRecoveryRequired));
        } else {
            assert_eq!(reopened.disposition(), RecoveryDisposition::Refused);
        }
        drop(reopened);
        if committed {
            assert!(matches!(require_idle_at(&base, &snapshots), Err(Error::Busy)));
        } else {
            require_idle_at(&base, &snapshots).unwrap();
            require_no_orphans(&snapshots, &base, None).unwrap();
        }
    }
    root.close().unwrap();
}

#[test]
fn durable_journal_failed_append_keeps_prepared_ownership_and_recovery_refuses_an_incomplete_phase() {
    let (root, base, ownership) = fixture();
    let path = base.join(".private-helper-0123456789abcdef0123456789abcdef");
    let mut journal = Journal::create_at(&path, ownership.clone()).unwrap();
    let incomplete = create_owned_file(&path.join(NAMES[1])).unwrap();
    let helper = ProcessIdentity { process_id: std::process::id(), created_at: 1, image: ownership.snapshot_root.join(crate::private_update::EXECUTABLE) };
    assert!(journal.record_helper(&helper).is_err());
    assert_eq!(journal.disposition(), RecoveryDisposition::RetainUnknown);
    assert!(require_idle_at(&base, root.path()).is_err());
    assert!(path.join(NAMES[0]).exists());
    assert!(Journal::create_at(&path, ownership).is_err());
    drop(incomplete);
    drop(journal);
    root.close().unwrap();
}

#[test]
fn durable_journal_rejects_valid_dpapi_cross_transaction_splices_unknown_fields_and_unprotected_replacements() {
    let (root, base, ownership) = fixture();
    let first_path = base.join("first");
    let second_path = base.join("second");
    let helper = ProcessIdentity { process_id: std::process::id(), created_at: 1,
        image: ownership.snapshot_root.join(crate::private_update::EXECUTABLE) };
    let mut first = Journal::create_at(&first_path, ownership.clone()).unwrap();
    first.record_helper(&helper).unwrap();
    first.commit_intent().unwrap();
    let mut foreign = ownership;
    foreign.installer.sha256 = "9".repeat(64);
    let mut second = Journal::create_at(&second_path, foreign).unwrap();
    second.record_helper(&helper).unwrap();
    second.commit_intent().unwrap();
    drop(first);
    drop(second);
    let path = first_path.join(NAMES[2]);
    let original = std::fs::read(&path).unwrap();
    std::fs::write(&path, std::fs::read(second_path.join(NAMES[2])).unwrap()).unwrap();
    assert!(Journal::open_at(&first_path).is_err());
    std::fs::write(&path, &original).unwrap();
    let encrypted = original.strip_prefix(b"ZHO1").unwrap();
    let raw = windows_dpapi::decrypt_data(encrypted, windows_dpapi::Scope::User, Some(ENTROPY)).unwrap();
    let mut value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    value["foreign"] = serde_json::json!(true);
    let changed = serde_json::to_vec(&value).unwrap();
    let mut changed_bytes = b"ZHO1".to_vec();
    changed_bytes.extend(windows_dpapi::encrypt_data(&changed, windows_dpapi::Scope::User, Some(ENTROPY)).unwrap());
    std::fs::write(&path, changed_bytes).unwrap();
    assert!(Journal::open_at(&first_path).is_err());
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&path, original).unwrap();
    assert!(Journal::open_at(&first_path).is_err());
    root.close().unwrap();
}

#[test]
fn durable_journal_refuses_redirected_recovery_namespace_without_mutating_target() {
    let (root, base, ownership) = fixture();
    let path = base.join(".private-helper-0123456789abcdef0123456789abcdef");
    drop(Journal::create_at(&path, ownership).unwrap());
    let redirected = root.path().join("redirected");
    let junction = Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"])
        .arg(redirected.to_str().unwrap().replace('/', "\\"))
        .arg(base.to_str().unwrap().replace('/', "\\")).output().unwrap();
    assert!(junction.status.success());
    assert!(require_idle_at(&redirected, root.path()).is_err());
    assert!(Journal::open_at(&redirected.join(path.file_name().unwrap())).is_err());
    assert!(path.join(NAMES[0]).exists());
    std::fs::remove_dir(redirected).unwrap();
    root.close().unwrap();
}

#[test]
fn durable_recovery_blocks_orphan_snapshot_and_unknown_process_instead_of_deleting_or_accepting_pid_reuse() {
    let (root, base, mut ownership) = fixture();
    let name = ".private-helper-0123456789abcdef0123456789abcdef";
    let snapshots = root.path().join("snapshots");
    create_owned_directory(&snapshots).unwrap();
    let snapshot = snapshots.join(name);
    create_owned_directory(&snapshot).unwrap();
    assert!(require_no_orphans(&snapshots, &base, None).is_err());
    require_no_orphans(&snapshots, &base, Some(&snapshot)).unwrap();
    let current = ProcessExit::current().unwrap();
    let helper = ProcessIdentity { process_id: current.identity().process_id, created_at: current.identity().created_at + 1,
        image: snapshot.join(crate::private_update::EXECUTABLE) };
    ownership.snapshot_root = snapshot.clone();
    let mut journal = Journal::create_at(&base.join(name), ownership).unwrap();
    journal.record_helper(&helper).unwrap();
    assert_eq!(journal.disposition(), RecoveryDisposition::RetainUnknown);
    assert!(matches!(require_idle_at(&base, &snapshots), Err(Error::Busy)));
    assert!(snapshot.exists());
    drop(journal);
    root.close().unwrap();
}

#[test]
fn durable_helper_binding_rejects_original_pid_foreign_image_zero_creation_and_repeated_phase() {
    let (root, base, ownership) = fixture();
    let path = base.join(".private-helper-0123456789abcdef0123456789abcdef");
    let mut journal = Journal::create_at(&path, ownership.clone()).unwrap();
    let helper = ProcessIdentity { process_id: std::process::id(), created_at: 1,
        image: ownership.snapshot_root.join(crate::private_update::EXECUTABLE) };
    for identity in [ProcessIdentity { process_id: ownership.original.process_id, ..helper.clone() },
        ProcessIdentity { created_at: 0, ..helper.clone() }, ProcessIdentity { image: root.path().join("foreign.exe"), ..helper.clone() }] {
        assert!(journal.record_helper(&identity).is_err());
        assert_eq!(journal.entry.phase, Phase::Prepared);
    }
    journal.record_helper(&helper).unwrap();
    assert!(journal.record_helper(&helper).is_err());
    assert!(journal.require_commit().is_err());
    assert_eq!(std::fs::read_dir(&path).unwrap().count(), 2);
    drop(journal);
    root.close().unwrap();
}

#[test]
fn durable_journal_enforces_full_upgrade_phase_chain_and_rollback_branches() {
    let (root, base, ownership) = fixture();
    let helper = ProcessIdentity { process_id: std::process::id(), created_at: 1,
        image: ownership.snapshot_root.join(crate::private_update::EXECUTABLE) };
    let commit_path = base.join(".private-helper-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let mut journal = Journal::create_at(&commit_path, ownership.clone()).unwrap();
    assert!(journal.begin_installing().is_err());
    assert!(journal.begin_rollback().is_err());
    journal.record_helper(&helper).unwrap();
    journal.commit_intent().unwrap();
    assert!(journal.begin_verifying().is_err());
    journal.begin_installing().unwrap();
    assert!(journal.record_healthy().is_err());
    journal.begin_verifying().unwrap();
    assert!(journal.record_committed().is_err());
    journal.record_healthy().unwrap();
    journal.record_committed().unwrap();
    assert_eq!(journal.disposition(), RecoveryDisposition::Committed);
    drop(journal);
    let reopened = Journal::open_at(&commit_path).unwrap();
    assert_eq!(reopened.entry.phase, Phase::Committed);
    assert_eq!(reopened.disposition(), RecoveryDisposition::Committed);
    drop(reopened);

    for (index, stop_before) in [(0, Phase::Installing), (1, Phase::VerifyingHealth), (2, Phase::Healthy)] {
        let branch_path = base.join(format!(".private-helper-bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb{index}"));
        let mut branch = Journal::create_at(&branch_path, ownership.clone()).unwrap();
        branch.record_helper(&helper).unwrap();
        branch.commit_intent().unwrap();
        if stop_before != Phase::Installing {
            branch.begin_installing().unwrap();
            if stop_before != Phase::VerifyingHealth { branch.begin_verifying().unwrap(); }
        }
        branch.begin_rollback().unwrap();
        assert!(branch.record_committed().is_err());
        branch.record_rolled_back().unwrap();
        assert_eq!(branch.disposition(), RecoveryDisposition::RolledBack);
        drop(branch);
        assert_eq!(Journal::open_at(&branch_path).unwrap().entry.phase, Phase::RolledBack);
    }

    let diverge = base.join(".private-helper-cccccccccccccccccccccccccccccccc");
    let mut mixed = Journal::create_at(&diverge, ownership).unwrap();
    mixed.record_helper(&helper).unwrap();
    mixed.commit_intent().unwrap();
    mixed.begin_installing().unwrap();
    mixed.begin_verifying().unwrap();
    mixed.record_healthy().unwrap();
    drop(mixed);
    std::fs::copy(diverge.join(NAMES[6]), diverge.join(NAMES[7])).unwrap();
    assert!(Journal::open_at(&diverge).is_err());
    root.close().unwrap();
}
