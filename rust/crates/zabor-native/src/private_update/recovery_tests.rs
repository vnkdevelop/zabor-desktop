use super::*;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use std::process::{Child, Command, Stdio};

struct HeldChild(Child);

impl HeldChild {
    fn spawn(image: &Path) -> Self {
        Self(Command::new(image).args(["/d", "/c", "set /p held= >nul & exit /b 7"])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap())
    }

    fn release(&mut self) {
        if let Some(mut input) = self.0.stdin.take() { input.write_all(b"released\r\n").unwrap(); }
        assert_eq!(self.0.wait().unwrap().code(), Some(7));
    }
}

impl Drop for HeldChild {
    fn drop(&mut self) {
        if let Some(mut input) = self.0.stdin.take() { let _ = input.write_all(b"released\r\n"); }
        let _ = self.0.wait();
    }
}

struct Fixture {
    journal: PathBuf,
    snapshot: PathBuf,
    profile: PathBuf,
    installed: PathBuf,
    trust: TrustedManifestKey,
    original: HeldChild,
    helper: HeldChild,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-ownership-recovery-")
            .tempdir().unwrap();
        let nonce = ".private-helper-0123456789abcdef0123456789abcdef";
        let base = root.path().join("update-ownership");
        let snapshots = root.path().join("update-helper");
        let profile = root.path().join("native-profile");
        let installed = root.path().join("installed");
        for path in [&base, &snapshots, &profile, &installed] { create_owned_directory(path).unwrap(); }
        let snapshot = snapshots.join(nonce);
        create_owned_directory(&snapshot).unwrap();
        let image = snapshot.join(crate::private_update::EXECUTABLE);
        let bytes = std::fs::read(std::env::var_os("COMSPEC").unwrap()).unwrap();
        let mut file = create_owned_file(&image).unwrap();
        file.write_all(&bytes).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let key = loop {
            let mut scalar = [0; 32];
            getrandom::fill(&mut scalar).unwrap();
            if let Ok(key) = SigningKey::from_slice(&scalar) { break key; }
        };
        let public = key.verifying_key().to_encoded_point(false);
        let trust = TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &crate::private_update::digest(public.as_bytes())).unwrap();
        let raw = serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"channel":crate::private_update::CHANNEL,
            "identifier":crate::private_update::IDENTIFIER,"version":"3.7.2-private.1","fixture":false,"source":{},"evidence":{},
            "build":{"profile":"release","target":"x86_64-pc-windows-msvc","configuration":"src-tauri/tauri.private.conf.json",
                "frontend":"dist/hybrid-private","features":["account-bridge","neural-dsp"],"locked":true,"offline":true,"defaultFeatures":false},
            "payload":[{"path":crate::private_update::EXECUTABLE,"size":bytes.len(),"sha256":crate::private_update::digest(&bytes)}]
        })).unwrap();
        let signature: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
        let signature = signature.normalize_s().unwrap_or(signature).to_bytes();
        for (name, bytes) in [(".private-admission.json", raw.as_slice()), (".private-admission.sig", signature.as_slice())] {
            let mut file = create_owned_file(&snapshot.join(name)).unwrap();
            file.write_all(bytes).unwrap();
            file.sync_all().unwrap();
        }
        let verified = VerifiedSnapshot::verify(PinnedSnapshot::pin(&snapshot).unwrap(), &trust, "3.7.2-private.1").unwrap();
        let staged = crate::private_update::runtime::tests::unit_staged_installer(&profile);
        let mut staged = staged.lock().unwrap();
        staged.file.path.disable_cleanup(true);
        let manifest = serde_json::to_vec(staged.plan.target().manifest()).unwrap();
        let signature: Signature = key.sign(&[crate::private_update::MANIFEST_SIGNATURE_DOMAIN, manifest.as_slice()].concat());
        let value = Statement { schema_version: 1, installed_version: "3.7.2-private.1".into(), installer_path: staged.stage_path().into(),
            statement_path: profile.join(".private-handoff-recovery.json"), manifest,
            signature: signature.normalize_s().unwrap_or(signature).to_bytes().to_vec(), evidence: staged.evidence.raw.clone(),
            acceptance: staged.evidence.acceptance.clone() };
        let statement = serde_json::to_vec(&value).unwrap();
        std::fs::write(&value.statement_path, &statement).unwrap();
        std::fs::copy(&image, installed.join(crate::private_update::EXECUTABLE)).unwrap();
        let original = HeldChild::spawn(&installed.join(crate::private_update::EXECUTABLE));
        let original_identity = ProcessExit::capture(original.0.id()).unwrap();
        let helper = HeldChild::spawn(&image);
        let helper_identity = ProcessExit::capture(helper.0.id()).unwrap();
        let ownership = Ownership {
            original: original_identity.identity().into(), snapshot_root: snapshot.clone(),
            snapshot_identity: verified.pin().root_identity().unwrap().into(), snapshot_image_identity: verified.pin().image_identity().unwrap().into(),
            installation_seal: verified.installation().seal().into(),
            installation_signature_sha256: crate::private_update::digest(verified.installation().signature()), installed_version: value.installed_version.clone(),
            target_version: staged.plan.target().manifest().version.clone(),
            target_seal: staged.plan.target().manifest().release_manifest_sha256.clone(),
            target_uninstaller_sha256: staged.evidence.uninstaller_sha256().into(),
            rollback_root: installed.with_extension("rollback"),
            statement: retained(&value.statement_path, &File::open(&value.statement_path).unwrap(), crate::private_update::digest(&statement)).unwrap(),
            installer: retained(staged.stage_path(), &staged.file.image, staged.plan.target().manifest().installer.sha256.clone()).unwrap(),
            profile_identity: file_identity(staged.file._namespace.last().unwrap()).unwrap().into(),
            manifest_sha256: crate::private_update::digest(&value.manifest), evidence_sha256: crate::private_update::digest(&value.evidence),
            acceptance_sha256: crate::private_update::digest(&value.acceptance),
        };
        let journal = base.join(nonce);
        let mut writer = Journal::create_at(&journal, ownership).unwrap();
        writer.record_helper(helper_identity.identity()).unwrap();
        drop(writer);
        Self { root, journal, snapshot, profile, installed, trust, original, helper }
    }

    fn open(&self) -> Result<Recovery<'_>, Error> {
        Recovery::open_at(&self.journal, &self.snapshot, &self.profile, &self.installed, &self.trust, 150)
    }
}

#[test]
fn protected_recovery_reopens_exact_evidence_retains_process_handles_and_records_only_precommit_refusal_without_cleanup() {
    let mut fixture = Fixture::new();
    let mut recovery = fixture.open().unwrap();
    assert_eq!(recovery.disposition().unwrap(), RecoveryDisposition::RetainLive);
    assert!(matches!(recovery.wait_precommit_refusal(Duration::ZERO), Err(Error::Busy)));
    drop(recovery);
    let mut recovery = Recovery::open_at(&fixture.journal, &fixture.snapshot, &fixture.profile, &fixture.installed, &fixture.trust, 150).unwrap();
    fixture.original.release();
    assert!(matches!(recovery.wait_precommit_refusal(Duration::ZERO), Err(Error::Busy)));
    fixture.helper.release();
    recovery.wait_precommit_refusal(Duration::from_secs(10)).unwrap();
    assert_eq!(recovery.disposition().unwrap(), RecoveryDisposition::Refused);
    assert!(recovery.wait_precommit_refusal(Duration::ZERO).is_err());
    drop(recovery);
    let mut reopened = fixture.open().unwrap();
    assert_eq!(reopened.disposition().unwrap(), RecoveryDisposition::Refused);
    assert!(fixture.snapshot.join(crate::private_update::EXECUTABLE).exists());
    assert!(fixture.profile.join(".private-handoff-recovery.json").exists());
    assert!(fixture.journal.join(NAMES[3]).exists());
    drop(reopened);
    fixture.root.close().unwrap();
}

#[test]
fn protected_recovery_observes_new_commit_intent_and_never_converts_it_to_refusal_after_exact_exit() {
    let mut fixture = Fixture::new();
    let mut recovery = Recovery::open_at(&fixture.journal, &fixture.snapshot, &fixture.profile, &fixture.installed, &fixture.trust, 150).unwrap();
    let mut writer = Journal::open_at(&fixture.journal).unwrap();
    writer.commit_intent().unwrap();
    drop(writer);
    assert!(matches!(recovery.wait_precommit_refusal(Duration::ZERO), Err(Error::Policy)));
    fixture.original.release();
    fixture.helper.release();
    assert_eq!(recovery.disposition().unwrap(), RecoveryDisposition::InstalledHealthRecoveryRequired);
    assert!(matches!(recovery.wait_precommit_refusal(Duration::ZERO), Err(Error::Policy)));
    assert!(!fixture.journal.join(NAMES[3]).exists());
    assert!(fixture.snapshot.exists());
    drop(recovery);
    fixture.root.close().unwrap();
}

#[test]
fn protected_recovery_rejects_expired_signed_statement_changed_bytes_and_same_byte_identity_replacements_without_cleanup() {
    let fixture = Fixture::new();
    assert!(Recovery::open_at(&fixture.journal, &fixture.snapshot, &fixture.profile, &fixture.installed, &fixture.trust, 200).is_err());
    let statement = fixture.profile.join(".private-handoff-recovery.json");
    let raw = std::fs::read(&statement).unwrap();
    std::fs::write(&statement, b"changed").unwrap();
    assert!(fixture.open().is_err());
    std::fs::write(&statement, &raw).unwrap();
    let moved = fixture.profile.join("original-retained.fixture");
    std::fs::rename(&statement, &moved).unwrap();
    std::fs::write(&statement, &raw).unwrap();
    assert!(fixture.open().is_err());
    std::fs::remove_file(&statement).unwrap();
    std::fs::rename(&moved, &statement).unwrap();
    assert!(fixture.open().is_ok());
    assert!(fixture.snapshot.exists());
    assert!(fixture.journal.join(NAMES[1]).exists());
    drop(fixture);
}

#[test]
fn protected_recovery_keeps_unknown_original_or_helper_identity_and_orphans_retained() {
    let fixture = Fixture::new();
    let mut journal = Journal::open_at(&fixture.journal).unwrap();
    journal.entry.helper.as_mut().unwrap().created_at += 1;
    let raw = serde_json::to_vec(&journal.entry).unwrap();
    let mut bytes = b"ZHO1".to_vec();
    bytes.extend(windows_dpapi::encrypt_data(&raw, windows_dpapi::Scope::User, Some(ENTROPY)).unwrap());
    drop(journal);
    std::fs::write(fixture.journal.join(NAMES[1]), bytes).unwrap();
    let mut recovery = fixture.open().unwrap();
    assert_eq!(recovery.disposition().unwrap(), RecoveryDisposition::RetainUnknown);
    assert!(matches!(recovery.wait_precommit_refusal(Duration::ZERO), Err(Error::Busy)));
    drop(recovery);
    assert!(Recovery::open_at(&fixture.journal, &fixture.snapshot, &fixture.profile, &fixture.root.path().join("foreign"), &fixture.trust, 150).is_err());
    assert!(fixture.snapshot.exists());
    assert!(!fixture.journal.join(NAMES[3]).exists());
    drop(fixture);
}

#[test]
fn startup_recovery_retains_live_helper_with_mismatched_identity_instead_of_refusing_and_cleaning() {
    for phase in [Phase::Helper, Phase::CommitIntent, Phase::Installing, Phase::Healthy, Phase::Committed, Phase::RolledBack, Phase::Refused] {
        let mut fixture = Fixture::new();
        let mut journal = Journal::open_at(&fixture.journal).unwrap();
        journal.entry.helper.as_mut().unwrap().created_at += 1;
        let raw = serde_json::to_vec(&journal.entry).unwrap();
        let mut bytes = b"ZHO1".to_vec();
        bytes.extend(windows_dpapi::encrypt_data(&raw, windows_dpapi::Scope::User, Some(ENTROPY)).unwrap());
        drop(journal);
        std::fs::write(fixture.journal.join(NAMES[1]), bytes).unwrap();
        let mut journal = Journal::open_at(&fixture.journal).unwrap();
        if phase == Phase::Refused {
            journal.advance(Phase::Refused, NAMES[3]).unwrap();
        } else if phase != Phase::Helper {
            journal.commit_intent().unwrap();
            if phase == Phase::RolledBack {
                journal.begin_rollback().unwrap();
                journal.record_rolled_back().unwrap();
            } else if phase != Phase::CommitIntent {
                journal.begin_installing().unwrap();
                if phase != Phase::Installing {
                    journal.begin_verifying().unwrap();
                    journal.record_healthy().unwrap();
                    if phase == Phase::Committed { journal.record_committed().unwrap(); }
                }
            }
        }
        let before: Vec<_> = journal.files.iter().map(|(path, _)| (path.clone(), std::fs::read(path).unwrap())).collect();
        drop(journal);
        fixture.original.release();
        let runner = fixture.root.path().join("other/runner.exe");
        assert!(matches!(reconcile_at(fixture.journal.parent().unwrap(), fixture.snapshot.parent().unwrap(),
            &fixture.installed, &fixture.trust, false, &runner), Err(Error::Busy)));
        for (path, bytes) in before { assert_eq!(std::fs::read(path).unwrap(), bytes); }
        assert_eq!(Journal::open_at(&fixture.journal).unwrap().entry.phase, phase);
        assert!(fixture.snapshot.exists());
        assert!(fixture.profile.join(".private-handoff-recovery.json").exists());
    }
}

fn write_signed_installed_tree(dir: &Path, key: &SigningKey, version: &str, exe_bytes: &[u8]) -> (String, String) {
    let raw = serde_json::to_vec(&serde_json::json!({
        "schemaVersion":1,"channel":crate::private_update::CHANNEL,"identifier":crate::private_update::IDENTIFIER,
        "version":version,"fixture":false,"source":{},"evidence":{},
        "build":{"profile":"release","target":"x86_64-pc-windows-msvc","configuration":"src-tauri/tauri.private.conf.json",
            "frontend":"dist/hybrid-private","features":["account-bridge","neural-dsp"],"locked":true,"offline":true,"defaultFeatures":false},
        "payload":[{"path":crate::private_update::EXECUTABLE,"size":exe_bytes.len(),"sha256":crate::private_update::digest(exe_bytes)}]
    })).unwrap();
    let sig: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
    let sig = sig.normalize_s().unwrap_or(sig).to_bytes();
    let seal = crate::private_update::digest(&raw);
    let uninstaller = format!("uninstaller-{version}").into_bytes();
    let uninstaller_sha = crate::private_update::digest(&uninstaller);
    if !dir.exists() { create_owned_directory(dir).unwrap(); }
    for (name, bytes) in [
        (crate::private_update::EXECUTABLE, exe_bytes),
        (".private-admission.json", raw.as_slice()),
        (".private-admission.sig", sig.as_slice()),
        (".private-owner", format!("com.zabor.hybrid-private\n{seal}\nUNSIGNED-LOCAL-NOT-PUBLIC\n").as_bytes()),
        ("Uninstall.exe", uninstaller.as_slice()),
        (".private-uninstaller.sha256", uninstaller_sha.as_bytes()),
    ] {
        let mut f = create_owned_file(&dir.join(name)).unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
    }
    (seal, uninstaller_sha)
}

#[test]
fn reconcile_recovers_or_blocks_crashed_upgrades_and_cleans_healthy_or_precommit_transactions() {
    let key = loop {
        let mut scalar = [0; 32];
        getrandom::fill(&mut scalar).unwrap();
        if let Ok(key) = SigningKey::from_slice(&scalar) { break key; }
    };
    let public = key.verifying_key().to_encoded_point(false);
    let trust = TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &crate::private_update::digest(public.as_bytes())).unwrap();

    for scenario in ["live-busy", "dead-helper", "crashed-installing-rollback", "tampered-rollback-fails-closed", "running-inside-instdir-fails-closed", "crashed-healthy-commits"] {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-reconcile-").tempdir().unwrap();
        let nonce_name = ".private-helper-0123456789abcdef0123456789abcdef";
        let ownership_base = root.path().join("update-ownership");
        let snapshots_base = root.path().join("update-helper");
        let profile = root.path().join("native-profile");
        let installed = root.path().join("installed");
        let rollback = root.path().join("rollback");
        for dir in [&ownership_base, &snapshots_base, &profile, &installed] { create_owned_directory(dir).unwrap(); }
        let snapshot = snapshots_base.join(nonce_name);
        create_owned_directory(&snapshot).unwrap();
        let exe_v1 = std::fs::read(std::env::var_os("COMSPEC").unwrap()).unwrap();
        let (seal_v1, _) = write_signed_installed_tree(&snapshot, &key, "3.7.2-private.1", &exe_v1);
        std::fs::remove_file(snapshot.join(".private-owner")).unwrap();
        std::fs::remove_file(snapshot.join("Uninstall.exe")).unwrap();
        std::fs::remove_file(snapshot.join(".private-uninstaller.sha256")).unwrap();

        let statement_path = profile.join(".private-handoff-tx.json");
        let installer_path = profile.join(".private-installer-tx.exe");
        std::fs::write(&statement_path, b"stmt").unwrap();
        std::fs::write(&installer_path, b"inst").unwrap();
        let stmt_id = file_identity(&File::open(&statement_path).unwrap()).unwrap();
        let inst_id = file_identity(&File::open(&installer_path).unwrap()).unwrap();
        let prof_id = file_identity(&OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(&profile).unwrap()).unwrap();

        let (seal_v2, uninst_v2) = write_signed_installed_tree(&installed, &key, "3.7.2-private.2", b"v2-bytes");
        let mut live_helper = if scenario == "live-busy" {
            Some(HeldChild::spawn(&snapshot.join(crate::private_update::EXECUTABLE)))
        } else { None };
        let helper_pid = if let Some(child) = &live_helper {
            ProcessExit::capture(child.0.id()).unwrap().identity().clone()
        } else {
            let mut dead = HeldChild::spawn(&snapshot.join(crate::private_update::EXECUTABLE));
            let id = ProcessExit::capture(dead.0.id()).unwrap().identity().clone();
            dead.release();
            id
        };
        let mut dead_orig = HeldChild::spawn(&snapshot.join(crate::private_update::EXECUTABLE));
        let orig_id = ProcessExit::capture(dead_orig.0.id()).unwrap().identity().clone();
        dead_orig.release();

        let ownership = Ownership {
            original: Process { process_id: orig_id.process_id, created_at: orig_id.created_at, image: installed.join(crate::private_update::EXECUTABLE) },
            snapshot_root: snapshot.clone(),
            snapshot_identity: Identity { volume_serial: 1, file_index: 2 },
            snapshot_image_identity: Identity { volume_serial: 1, file_index: 3 },
            installation_seal: seal_v1.clone(),
            installation_signature_sha256: "b".repeat(64),
            installed_version: "3.7.2-private.1".into(),
            target_version: "3.7.2-private.2".into(),
            target_seal: seal_v2.clone(),
            target_uninstaller_sha256: uninst_v2.clone(),
            rollback_root: rollback.clone(),
            statement: RetainedFile { path: statement_path.clone(), identity: stmt_id.into(), sha256: "c".repeat(64) },
            installer: RetainedFile { path: installer_path.clone(), identity: inst_id.into(), sha256: "d".repeat(64) },
            profile_identity: prof_id.into(),
            manifest_sha256: "e".repeat(64),
            evidence_sha256: "f".repeat(64),
            acceptance_sha256: "1".repeat(64),
        };
        let journal_dir = ownership_base.join(nonce_name);
        let mut journal = Journal::create_at(&journal_dir, ownership).unwrap();
        journal.record_helper(&helper_pid).unwrap();
        if !matches!(scenario, "live-busy" | "dead-helper") {
            journal.commit_intent().unwrap();
            journal.begin_installing().unwrap();
            if matches!(scenario, "running-inside-instdir-fails-closed" | "crashed-healthy-commits") {
                journal.begin_verifying().unwrap();
                if scenario == "crashed-healthy-commits" { journal.record_healthy().unwrap(); }
            }
            write_signed_installed_tree(&rollback, &key, "3.7.2-private.1", &exe_v1);
            if scenario == "tampered-rollback-fails-closed" {
                std::fs::write(rollback.join(".private-owner"), b"tampered").unwrap();
            }
        }
        drop(journal);

        let foreign_exe = root.path().join("other/runner.exe");
        let self_exe = installed.join(crate::private_update::EXECUTABLE);
        match scenario {
            "live-busy" => {
                assert!(matches!(reconcile_at(&ownership_base, &snapshots_base, &installed, &trust, false, &foreign_exe), Err(Error::Busy)));
                assert!(journal_dir.exists() && snapshot.exists());
                live_helper.take().unwrap().release();
            }
            "dead-helper" => {
                reconcile_at(&ownership_base, &snapshots_base, &installed, &trust, false, &foreign_exe).unwrap();
                assert!(!journal_dir.exists() && !snapshot.exists() && !statement_path.exists() && !installer_path.exists());
                assert!(installed.exists());
            }
            "crashed-installing-rollback" => {
                reconcile_at(&ownership_base, &snapshots_base, &installed, &trust, false, &foreign_exe).unwrap();
                assert!(!journal_dir.exists() && !snapshot.exists() && !rollback.exists() && !statement_path.exists() && !installer_path.exists());
                verify_installed_tree(&installed, &trust, "3.7.2-private.1", &seal_v1, None).unwrap();
            }
            "tampered-rollback-fails-closed" => {
                assert!(reconcile_at(&ownership_base, &snapshots_base, &installed, &trust, false, &foreign_exe).is_err());
                assert!(installed.join(".private-owner").exists() && rollback.exists() && journal_dir.exists());
            }
            "running-inside-instdir-fails-closed" => {
                assert!(matches!(reconcile_at(&ownership_base, &snapshots_base, &installed, &trust, false, &self_exe), Err(Error::InstalledState)));
                assert!(rollback.exists() && journal_dir.exists());
            }
            "crashed-healthy-commits" => {
                reconcile_at(&ownership_base, &snapshots_base, &installed, &trust, false, &foreign_exe).unwrap();
                assert!(!journal_dir.exists() && !snapshot.exists() && !rollback.exists() && !statement_path.exists() && !installer_path.exists());
                verify_installed_tree(&installed, &trust, "3.7.2-private.2", &seal_v2, Some(&uninst_v2)).unwrap();
            }
            _ => unreachable!(),
        }
        root.close().unwrap();
    }
}
