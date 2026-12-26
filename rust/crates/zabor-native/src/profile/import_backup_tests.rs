use super::*;

fn temporary() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("zabor-hybrid-private-backup-")
        .tempdir()
        .unwrap()
}

struct Fixture {
    root: tempfile::TempDir,
    source: PathBuf,
    scratch: PathBuf,
    profile: PathBuf,
    owner: ImportOwner,
}

impl Fixture {
    fn new() -> Self {
        let root = temporary();
        let source = root.path().join("synthetic-source");
        let scratch = root.path().join("scratch");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        std::fs::write(source.join("session.enc"), b"synthetic ciphertext only").unwrap();
        std::fs::write(source.join("unselected-preserved.bin"), b"full-source-backup").unwrap();
        std::fs::create_dir_all(source.join("IndexedDB/empty")).unwrap();
        std::fs::write(source.join("IndexedDB/history.bin"), vec![37_u8; CHUNK + 79]).unwrap();
        std::fs::write(source.join("IndexedDB/zero.bin"), []).unwrap();
        let profile = root.path().join(crate::profile::private_import::PROFILE_NAMESPACE)
            .join(crate::profile::private_import::PROFILE_DIRECTORY);
        let owner = ImportOwner::verified("fixture-owner", "fixture", None).unwrap();
        Self { root, source, scratch, profile, owner }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot::copy(&self.source, &self.scratch).unwrap()
    }
}

#[test]
fn durable_backup_survives_snapshot_and_owner_drop_and_restores_every_original_byte() {
    let fixture = Fixture::new();
    let before = inventory(&fixture.source).unwrap();
    let snapshot = fixture.snapshot();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
    let token = backup.token().to_owned();
    let backup_root = backup.root().to_path_buf();
    assert!(!fixture.profile.exists());
    for path in tree_entries(&backup_root).unwrap() {
        let bytes = std::fs::read(path).unwrap();
        assert!(!bytes.windows(b"synthetic ciphertext only".len())
            .any(|window| window == b"synthetic ciphertext only"));
        assert!(!bytes.windows(b"full-source-backup".len())
            .any(|window| window == b"full-source-backup"));
    }
    snapshot.close().unwrap();
    assert_eq!(std::fs::read_dir(&fixture.scratch).unwrap().count(), 0);
    drop(backup);
    drop(gate);
    assert!(backup_root.join(MANIFEST).exists());
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let mut backup = Backup::open(&gate, &token, &fixture.owner).unwrap();
    let restored = backup.restore_copy(&fixture.owner).unwrap();
    assert_ne!(restored.root(), fixture.source);
    assert_eq!(inventory(restored.root()).unwrap(), before);
    assert_eq!(inventory(&fixture.source).unwrap(), before);
    let restored_root = restored.root().to_path_buf();
    drop(restored);
    drop(backup);
    drop(gate);
    assert!(restored_root.join("unselected-preserved.bin").exists());
    assert!(backup_root.join(MANIFEST).exists());
    fixture.root.close().unwrap();
}

#[test]
fn retained_backup_and_restored_copy_keep_original_gate_and_pinned_namespaces() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let mut backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
    let restored = backup.restore_copy(&fixture.owner).unwrap();
    assert!(std::fs::write(backup.root().join(MANIFEST), b"changed").is_err());
    assert!(std::fs::rename(backup.root(), fixture.root.path().join("moved-backup")).is_err());
    drop(gate);
    drop(backup);
    assert!(matches!(Gate::acquire(&fixture.profile), Err(ImportError::Locked)));
    assert!(std::fs::rename(restored.root(), fixture.root.path().join("moved-restore")).is_err());
    drop(restored);
    let gate = Gate::acquire(&fixture.profile).unwrap();
    drop(gate);
    snapshot.close().unwrap();
    fixture.root.close().unwrap();
}

#[test]
fn foreign_owner_login_or_key_cannot_open_or_restore_a_durable_backup() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let mut backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
    let token = backup.token().to_owned();
    for owner in [
        ImportOwner::verified("other-owner", "fixture", None).unwrap(),
        ImportOwner::verified("fixture-owner", "other-login", None).unwrap(),
        ImportOwner::verified("fixture-owner", "fixture", Some(ChatIdentity::generate().public_key().unwrap())).unwrap(),
    ] {
        assert!(Backup::open(&gate, &token, &owner).is_err());
        assert!(backup.restore_copy(&owner).is_err());
    }
    assert!(!fixture.profile.parent().unwrap().join(RESTORES).exists());
    drop(backup);
    drop(gate);
    snapshot.close().unwrap();
    fixture.root.close().unwrap();
}

#[test]
fn damaged_missing_or_extra_encrypted_backup_files_never_restore_partial_success() {
    for variant in 0..4 {
        let fixture = Fixture::new();
        let snapshot = fixture.snapshot();
        let gate = Gate::acquire(&fixture.profile).unwrap();
        let backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
        let token = backup.token().to_owned();
        let root = backup.root().to_path_buf();
        let files = tree_entries(&root).unwrap();
        let file = files.iter().find(|path| path.file_name().unwrap() != MANIFEST).unwrap().clone();
        drop(backup);
        match variant {
            0 => std::fs::write(&file, b"damaged").unwrap(),
            1 => std::fs::remove_file(&file).unwrap(),
            2 => std::fs::write(root.join("untracked.enc"), b"extra").unwrap(),
            _ => std::fs::write(root.join(MANIFEST), b"unavailable-dpapi").unwrap(),
        }
        assert!(Backup::open(&gate, &token, &fixture.owner).is_err());
        assert!(!fixture.profile.exists());
        assert!(!fixture.profile.parent().unwrap().join(RESTORES).exists());
        drop(gate);
        snapshot.close().unwrap();
        fixture.root.close().unwrap();
    }
}

#[test]
fn interrupted_backup_without_manifest_is_retained_but_never_admitted() {
    let fixture = Fixture::new();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let store = fixture.profile.parent().unwrap().join(STORE);
    drop(owned_directory(&store).unwrap());
    let token = "0".repeat(32);
    let root = store.join(format!(".backup-{token}"));
    drop(new_directory(&root).unwrap());
    let path = root.join("00000000.enc");
    let mut file = create_owned_file(&path).unwrap();
    file.write_all(b"interrupted ciphertext fixture").unwrap();
    file.sync_all().unwrap();
    drop(file);
    assert!(Backup::open(&gate, &token, &fixture.owner).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"interrupted ciphertext fixture");
    assert!(!fixture.profile.exists());
    drop(gate);
    fixture.root.close().unwrap();
}

#[test]
fn backup_rejects_inherited_storage_and_linked_source_without_redirecting_or_changing_source() {
    for variant in 0..2 {
        let fixture = Fixture::new();
        let gate = Gate::acquire(&fixture.profile).unwrap();
        if variant == 0 {
            std::fs::create_dir(fixture.profile.parent().unwrap().join(STORE)).unwrap();
        } else {
            std::fs::hard_link(fixture.source.join("session.enc"), fixture.source.join("linked.enc")).unwrap();
        }
        let before = inventory(&fixture.source).unwrap();
        let snapshot = fixture.snapshot();
        assert!(Backup::create(&snapshot, &gate, &fixture.owner).is_err());
        assert_eq!(inventory(&fixture.source).unwrap(), before);
        assert!(!fixture.profile.exists());
        snapshot.close().unwrap();
        drop(gate);
        fixture.root.close().unwrap();
    }
}

#[test]
fn pending_private_import_blocks_backup_and_restore_without_deleting_retained_data() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let mut backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
    let token = backup.token().to_owned();
    let journal = fixture.profile.parent().unwrap().join(crate::profile::private_import::JOURNAL);
    std::fs::write(&journal, b"pending import").unwrap();
    assert!(matches!(Backup::create(&snapshot, &gate, &fixture.owner), Err(ImportError::Recovery)));
    assert!(matches!(Backup::open(&gate, &token, &fixture.owner), Err(ImportError::Recovery)));
    assert!(matches!(backup.restore_copy(&fixture.owner), Err(ImportError::Recovery)));
    assert!(backup.root().join(MANIFEST).exists());
    assert_eq!(std::fs::read(journal).unwrap(), b"pending import");
    assert!(!fixture.profile.exists());
    drop(backup);
    drop(gate);
    snapshot.close().unwrap();
    fixture.root.close().unwrap();
}

#[test]
fn protected_backup_namespace_and_source_pins_admit_only_verified_regular_entries() {
    let fixture = Fixture::new();
    let snapshot = fixture.snapshot();
    let gate = Gate::acquire(&fixture.profile).unwrap();
    let parent = gate.profile_root().parent().unwrap();
    let store = parent.join(STORE);
    check_path(&store, true).expect("backup store safe path");
    create_owned_directory(&store).expect("backup store creation");
    zabor_desktop_platform::install_snapshot::pin_namespace(&store).expect("backup namespace pins");
    let directories = pin_owned_directory(&store).expect("backup store protected ACL");
    let token = "1".repeat(32);
    let root = store.join(format!(".backup-{token}"));
    let root_pins = new_directory(&root).expect("backup root admission");
    for (relative, expected) in &snapshot.source_inventory {
        let name = path_string(relative).expect("relative source encoding");
        assert!(safe_relative(&name), "safe source relative name");
        let input = read_handle(&snapshot.source.join(relative), expected.is_none()).expect("source pin");
        if expected.is_some() {
            assert!(zabor_desktop_platform::install_lease::single_link_file(&input), "source single-link pin");
        }
    }
    let file = create_owned_file(&root.join("00000000.enc")).expect("encrypted file create");
    require_owned_file(&file).expect("encrypted file ACL");
    drop(file);
    let read = read_handle(&root.join("00000000.enc"), false).expect("encrypted file read pin");
    require_owned_file(&read).expect("encrypted read ACL");
    drop(read);
    assert_eq!(tree_entries(&root).expect("encrypted inventory"), vec![root.join("00000000.enc")]);
    drop(root_pins);
    drop(directories);
    drop(gate);
    snapshot.close().unwrap();
    fixture.root.close().unwrap();
}

#[test]
fn forged_ciphertext_length_tail_or_chunk_identity_is_rejected_before_any_restore_directory() {
    for variant in 0..3 {
        let fixture = Fixture::new();
        let snapshot = fixture.snapshot();
        let gate = Gate::acquire(&fixture.profile).unwrap();
        let backup = Backup::create(&snapshot, &gate, &fixture.owner).unwrap();
        let token = backup.token().to_owned();
        let root = backup.root().to_path_buf();
        let index = backup.manifest.entries.iter().position(|entry| entry.path == "session.enc").unwrap();
        drop(backup);
        let path = root.join(format!("{index:08}.enc"));
        let mut bytes = std::fs::read(&path).unwrap();
        match variant {
            0 => bytes[..4].copy_from_slice(&u32::MAX.to_le_bytes()),
            1 => bytes.push(1),
            _ => {
                let mut plain = frame(&token, index + 1, 0);
                plain.extend_from_slice(b"synthetic ciphertext only");
                let cipher = encrypted(&plain).unwrap();
                bytes = (cipher.len() as u32).to_le_bytes().to_vec();
                bytes.extend_from_slice(&cipher);
            }
        }
        std::fs::write(&path, &bytes).unwrap();
        let plaintext = decrypted(&std::fs::read(root.join(MANIFEST)).unwrap()).unwrap();
        let mut manifest: Manifest = serde_json::from_slice(&plaintext).unwrap();
        manifest.entries[index].ciphertext_sha256 = Some(hex(&Sha256::digest(&bytes)));
        std::fs::write(root.join(MANIFEST), encrypted(&serde_json::to_vec(&manifest).unwrap()).unwrap()).unwrap();
        assert!(Backup::open(&gate, &token, &fixture.owner).is_err());
        assert!(!fixture.profile.parent().unwrap().join(RESTORES).exists());
        assert_eq!(std::fs::read(fixture.source.join("session.enc")).unwrap(), b"synthetic ciphertext only");
        snapshot.close().unwrap();
        drop(gate);
        fixture.root.close().unwrap();
    }
}
