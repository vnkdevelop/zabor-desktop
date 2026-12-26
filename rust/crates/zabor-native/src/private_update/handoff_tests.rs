use super::*;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};

fn statement(root: &Path) -> (Statement, TrustedManifestKey) {
    let key = loop {
        let mut scalar = [0; 32];
        getrandom::fill(&mut scalar).unwrap();
        if let Ok(key) = SigningKey::from_slice(&scalar) { break key; }
    };
    let public = key.verifying_key().to_encoded_point(false);
    let trust = TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &super::super::super::digest(public.as_bytes())).unwrap();
    let staged = super::super::tests::unit_staged_installer(root);
    let staged = staged.lock().unwrap();
    let manifest = serde_json::to_vec(staged.plan.target().manifest()).unwrap();
    let message = [super::super::super::MANIFEST_SIGNATURE_DOMAIN, manifest.as_slice()].concat();
    let signature: Signature = key.sign(&message);
    let signature = signature.normalize_s().unwrap_or(signature).to_bytes().to_vec();
    (Statement { schema_version: 1, installed_version: "3.7.2-private.1".into(), installer_path: staged.stage_path().into(),
        statement_path: root.join(".private-handoff-unit.json"),
        manifest, signature, evidence: staged.evidence.raw.clone(), acceptance: staged.evidence.acceptance.clone() }, trust)
}

#[test]
fn transported_statement_reverifies_exact_signature_evidence_previous_version_private_path_and_freshness() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-statement-").tempdir().unwrap();
    let (statement, trust) = statement(root.path());
    let (plan, evidence) = statement.verify(&trust, "3.7.2-private.1", root.path(), 150).unwrap();
    assert_eq!(plan.target().manifest().version, "3.7.2-private.2");
    assert_eq!(evidence.uninstaller_sha256(), "b".repeat(64));
    for now in [99, 200] { assert!(matches!(statement.verify(&trust, "3.7.2-private.1", root.path(), now), Err(Error::Freshness))); }
    assert!(matches!(statement.verify(&trust, "3.7.2-private.2", root.path(), 150), Err(Error::InstalledState)));
    assert!(statement.verify(&trust, "3.7.2-private.1", &root.path().join("foreign"), 150).is_err());
    let raw = serde_json::to_vec(&statement).unwrap();
    for field in ["manifest", "signature", "evidence", "acceptance"] {
        let mut changed: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        let first = changed[field][0].as_u64().unwrap();
        changed[field][0] = serde_json::json!(first ^ 1);
        let statement: Statement = serde_json::from_value(changed).unwrap();
        assert!(statement.verify(&trust, "3.7.2-private.1", root.path(), 150).is_err());
    }
    for path in [root.path().join("foreign.exe"), root.path().join(".private-installer-foreign.exe:stream"), root.path().join("../.private-installer-foreign.exe")] {
        let mut changed: Statement = serde_json::from_slice(&raw).unwrap();
        changed.installer_path = path;
        assert!(changed.verify(&trust, "3.7.2-private.1", root.path(), 150).is_err());
    }
    for path in [root.path().join("foreign.json"), root.path().join(".private-handoff-foreign.json:stream"),
        root.path().join("../.private-handoff-foreign.json"), root.path().join("nested/.private-handoff-foreign.json")] {
        let mut changed: Statement = serde_json::from_slice(&raw).unwrap();
        changed.statement_path = path;
        assert!(changed.verify(&trust, "3.7.2-private.1", root.path(), 150).is_err());
    }
    root.close().unwrap();
}

#[test]
fn transport_statement_rejects_duplicate_unknown_fields_and_reads_only_single_link_bounded_pinned_files() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-statement-read-").tempdir().unwrap();
    let (statement, _) = statement(root.path());
    let raw = serde_json::to_string(&statement).unwrap();
    for field in ["\"schemaVersion\":1", "\"foreign\":true"] {
        let changed = format!("{},{}{}", &raw[..raw.len() - 1], field, '}');
        assert!(serde_json::from_str::<Statement>(&changed).is_err());
    }
    let path = root.path().join("bounded.fixture");
    std::fs::write(&path, b"bounded").unwrap();
    let mut file = OpenOptions::new().read(true).open(&path).unwrap();
    assert!(matches!(read(&mut file, 6), Err(Error::Storage)));
    assert_eq!(read(&mut file, 7).unwrap(), b"bounded");
    std::fs::hard_link(&path, root.path().join("alias.fixture")).unwrap();
    assert!(matches!(read(&mut file, 7), Err(Error::Storage)));
    drop(file);
    root.close().unwrap();
}

#[test]
fn health_ack_digest_and_installed_tree_verification_bind_exact_sealed_identities() {
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};
    let nonce = [0x42_u8; 32];
    let seal = "a".repeat(64);
    let digest = health_ack_digest(&nonce, &seal, "3.7.2-private.2");
    assert_eq!(digest, health_ack_digest(&nonce, &seal, "3.7.2-private.2"));
    assert_ne!(digest, health_ack_digest(&[0x43_u8; 32], &seal, "3.7.2-private.2"));
    assert_ne!(digest, health_ack_digest(&nonce, &"b".repeat(64), "3.7.2-private.2"));
    assert_ne!(digest, health_ack_digest(&nonce, &seal, "3.7.2-private.3"));

    let root = tempfile::Builder::new().prefix("zabor-hybrid-installed-tree-").tempdir().unwrap();
    let key = loop {
        let mut scalar = [0; 32];
        getrandom::fill(&mut scalar).unwrap();
        if let Ok(key) = SigningKey::from_slice(&scalar) { break key; }
    };
    let public = key.verifying_key().to_encoded_point(false);
    let trust = TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &super::super::super::digest(public.as_bytes())).unwrap();
    let exe = b"installed-private-client-bytes";
    let raw = serde_json::to_vec(&serde_json::json!({
        "schemaVersion":1,"channel":crate::private_update::CHANNEL,"identifier":crate::private_update::IDENTIFIER,
        "version":"3.7.2-private.1","fixture":false,"source":{},"evidence":{},
        "build":{"profile":"release","target":"x86_64-pc-windows-msvc","configuration":"src-tauri/tauri.private.conf.json",
            "frontend":"dist/hybrid-private","features":["account-bridge","neural-dsp"],"locked":true,"offline":true,"defaultFeatures":false},
        "payload":[{"path":crate::private_update::EXECUTABLE,"size":exe.len(),"sha256":crate::private_update::digest(exe)}]
    })).unwrap();
    let sig: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
    let sig = sig.normalize_s().unwrap_or(sig).to_bytes();
    let seal = crate::private_update::digest(&raw);
    let uninstaller = b"uninstaller-bytes";
    let uninstaller_sha = crate::private_update::digest(uninstaller);
    let tree = root.path().join("installed");
    std::fs::create_dir(&tree).unwrap();
    std::fs::write(tree.join(crate::private_update::EXECUTABLE), exe).unwrap();
    std::fs::write(tree.join(".private-admission.json"), &raw).unwrap();
    std::fs::write(tree.join(".private-admission.sig"), sig.as_slice()).unwrap();
    std::fs::write(tree.join(".private-owner"), format!("com.zabor.hybrid-private\n{seal}\nUNSIGNED-LOCAL-NOT-PUBLIC\n")).unwrap();
    std::fs::write(tree.join("Uninstall.exe"), uninstaller).unwrap();
    std::fs::write(tree.join(".private-uninstaller.sha256"), &uninstaller_sha).unwrap();

    verify_installed_tree(&tree, &trust, "3.7.2-private.1", &seal, Some(&uninstaller_sha)).unwrap();
    assert!(verify_installed_tree(&tree, &trust, "3.7.2-private.1", &seal, Some(&"0".repeat(64))).is_err());
    std::fs::write(tree.join("unexpected.txt"), b"extra").unwrap();
    assert!(verify_installed_tree(&tree, &trust, "3.7.2-private.1", &seal, Some(&uninstaller_sha)).is_err());
    std::fs::remove_file(tree.join("unexpected.txt")).unwrap();
    std::fs::hard_link(tree.join("Uninstall.exe"), tree.join("alias.exe")).unwrap();
    assert!(verify_installed_tree(&tree, &trust, "3.7.2-private.1", &seal, Some(&uninstaller_sha)).is_err());
    root.close().unwrap();
}
