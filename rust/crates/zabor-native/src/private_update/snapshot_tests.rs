use super::*;
use p256::ecdsa::{Signature, SigningKey, signature::Signer};

fn fixture(root: &Path) -> (VerifiedInstallation, TrustedManifestKey, Vec<File>, SigningKey) {
    let key = loop {
        let mut scalar = [0; 32];
        getrandom::fill(&mut scalar).unwrap();
        if let Ok(key) = SigningKey::from_slice(&scalar) { break key; }
    };
    let public = key.verifying_key().to_encoded_point(false);
    let trust = TrustedManifestKey::from_pinned_sec1(public.as_bytes(), &super::super::digest(public.as_bytes())).unwrap();
    let payload = [(super::super::EXECUTABLE, b"non-executable-snapshot-fixture".as_slice()), ("nested/runtime.fixture", b"retained-runtime-fixture".as_slice())];
    let mut files = Vec::new();
    for (index, (_, bytes)) in payload.iter().enumerate() {
        let path = root.join(format!("source-{index}.fixture"));
        std::fs::write(&path, bytes).unwrap();
        files.push(OpenOptions::new().read(true).share_mode(1).open(path).unwrap());
    }
    let raw = serde_json::to_vec(&serde_json::json!({"schemaVersion":1,"channel":super::super::CHANNEL,
        "identifier":super::super::IDENTIFIER,"version":"3.7.2-private.1","fixture":false,"source":{},"evidence":{},
        "build":{"profile":"release","target":"x86_64-pc-windows-msvc","configuration":"src-tauri/tauri.private.conf.json",
            "frontend":"dist/hybrid-private","features":["account-bridge","neural-dsp"],"locked":true,"offline":true,"defaultFeatures":false},
        "payload":payload.iter().map(|(path, bytes)| serde_json::json!({"path":path,"size":bytes.len(),"sha256":super::super::digest(bytes)})).collect::<Vec<_>>()
    })).unwrap();
    let signature: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
    let signature = signature.normalize_s().unwrap_or(signature).to_bytes();
    (VerifiedInstallation::verify(&raw, &signature, &trust, "3.7.2-private.1").unwrap(), trust, files, key)
}

fn temporary(prefix: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(prefix).tempdir().unwrap()
}

#[test]
fn detached_snapshot_copies_signed_payload_to_distinct_file_ids_and_retains_it_without_original_files() {
    let root = temporary("zabor-hybrid-detached-copy-");
    let (installation, trust, sources, _) = fixture(root.path());
    let path = root.path().join("snapshot");
    let helper = DetachedHelper::copy_at(&path, &installation, &sources, &trust).unwrap();
    assert_eq!(helper.verified().installation().seal(), installation.seal());
    assert!(helper.verified().require_preentry().is_err());
    for (record, source) in installation.payload().iter().zip(&sources) {
        let copied = File::open(path.join(&record.path)).unwrap();
        assert!(!zabor_desktop_platform::install_handoff::same_file(source, &copied));
        assert!(std::fs::write(path.join(&record.path), b"changed").is_err());
    }
    drop(sources);
    std::fs::remove_file(root.path().join("source-0.fixture")).unwrap();
    std::fs::remove_file(root.path().join("source-1.fixture")).unwrap();
    assert!(std::fs::rename(&path, root.path().join("moved")).is_err());
    assert!(helper.verified().pin().require_private().is_err());
    drop(helper);
    assert!(!path.exists());
    root.close().unwrap();
}

#[test]
fn detached_snapshot_refuses_wrong_source_bytes_and_cleans_only_its_new_root() {
    let root = temporary("zabor-hybrid-detached-mismatch-");
    let (installation, trust, sources, _) = fixture(root.path());
    let foreign = root.path().join("foreign.fixture");
    std::fs::write(&foreign, b"same-size-foreign-image-bytes!!").unwrap();
    let wrong = vec![File::open(&foreign).unwrap(), sources[1].try_clone().unwrap()];
    let path = root.path().join("snapshot");
    assert!(DetachedHelper::copy_at(&path, &installation, &wrong, &trust).is_err());
    assert!(!path.exists());
    assert!(foreign.exists());
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("preserved.fixture"), b"untouched").unwrap();
    assert!(DetachedHelper::copy_at(&path, &installation, &sources, &trust).is_err());
    assert_eq!(std::fs::read(path.join("preserved.fixture")).unwrap(), b"untouched");
    drop(wrong);
    drop(sources);
    root.close().unwrap();
}

#[test]
fn detached_snapshot_reverifies_signed_manifest_and_all_files_after_parent_release() {
    let root = temporary("zabor-hybrid-detached-reverify-");
    let (installation, trust, sources, _) = fixture(root.path());
    let path = root.path().join("snapshot");
    let mut helper = DetachedHelper::copy_at(&path, &installation, &sources, &trust).unwrap();
    helper.retain_for_recovery();
    drop(helper);
    assert!(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.2").is_err());
    let verified = VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").unwrap();
    drop(verified);
    let image = path.join(super::super::EXECUTABLE);
    std::fs::write(&image, b"changed").unwrap();
    assert!(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").is_err());
    std::fs::copy(root.path().join("source-0.fixture"), &image).unwrap();
    let mut signature = std::fs::read(path.join(".private-admission.sig")).unwrap();
    signature[0] ^= 1;
    std::fs::write(path.join(".private-admission.sig"), signature).unwrap();
    assert!(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").is_err());
    drop(sources);
    root.close().unwrap();
}

#[test]
fn detached_snapshot_rejects_hardlinked_sources_and_redirected_namespace_without_executing_fixture_bytes() {
    let root = temporary("zabor-hybrid-detached-reparse-");
    let (installation, trust, sources, _) = fixture(root.path());
    std::fs::hard_link(root.path().join("source-0.fixture"), root.path().join("alias.fixture")).unwrap();
    let path = root.path().join("snapshot");
    assert!(DetachedHelper::copy_at(&path, &installation, &sources, &trust).is_err());
    assert!(!path.exists());
    std::fs::remove_file(root.path().join("alias.fixture")).unwrap();
    let target = root.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let redirected = root.path().join("redirected");
    let junction = std::process::Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"])
        .arg(redirected.to_str().unwrap().replace('/', "\\"))
        .arg(target.to_str().unwrap().replace('/', "\\")).output().unwrap();
    assert!(junction.status.success());
    assert!(DetachedHelper::copy_at(&redirected.join("snapshot"), &installation, &sources, &trust).is_err());
    assert!(!target.join("snapshot").exists());
    std::fs::remove_dir(redirected).unwrap();
    drop(sources);
    root.close().unwrap();
}

#[test]
fn detached_snapshot_cancellation_reclaims_owned_cleanup_but_never_claims_crash_recovery() {
    let root = temporary("zabor-hybrid-detached-cleanup-");
    let (installation, trust, sources, _) = fixture(root.path());
    let path = root.path().join("snapshot");
    let mut helper = DetachedHelper::copy_at(&path, &installation, &sources, &trust).unwrap();
    helper.retain_for_recovery();
    helper.reclaim_cleanup();
    drop(helper);
    assert!(!path.exists());
    drop(sources);
    root.close().unwrap();
}

#[test]
fn detached_installation_contract_rejects_signed_policy_collision_and_metadata_aliases() {
    let root = temporary("zabor-hybrid-detached-policy-");
    let (installation, trust, sources, key) = fixture(root.path());
    let original: serde_json::Value = serde_json::from_slice(installation.raw()).unwrap();
    for field in ["channel", "identifier", "version", "fixture", "source", "evidence", "build"] {
        let mut changed = original.clone();
        changed[field] = serde_json::Value::Null;
        let raw = serde_json::to_vec(&changed).unwrap();
        let signature: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
        assert!(VerifiedInstallation::verify(&raw, &signature.normalize_s().unwrap_or(signature).to_bytes(), &trust, "3.7.2-private.1").is_err());
    }
    for path in ["ZABOR-HYBRID-PRIVATE.EXE", ".private-admission.json", ".PRIVATE-ADMISSION.SIG", ".private-owner", ".private-admission.json/child", "nested", "nested/runtime.fixture/child", "../foreign", "C:/foreign"] {
        let mut changed = original.clone();
        changed["payload"][1]["path"] = serde_json::json!(path);
        let raw = serde_json::to_vec(&changed).unwrap();
        let signature: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
        if path == "nested" || path == "nested/runtime.fixture/child" {
            changed["payload"].as_array_mut().unwrap().push(original["payload"][1].clone());
            let raw = serde_json::to_vec(&changed).unwrap();
            let signature: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
            assert!(VerifiedInstallation::verify(&raw, &signature.normalize_s().unwrap_or(signature).to_bytes(), &trust, "3.7.2-private.1").is_err());
        } else {
            assert!(VerifiedInstallation::verify(&raw, &signature.normalize_s().unwrap_or(signature).to_bytes(), &trust, "3.7.2-private.1").is_err());
        }
    }
    drop(sources);
    root.close().unwrap();
}

#[test]
fn detached_snapshot_rejects_unlisted_files_empty_directories_and_metadata_aliases() {
    let root = temporary("zabor-hybrid-detached-inventory-");
    let (installation, trust, sources, _) = fixture(root.path());
    let path = root.path().join("snapshot");
    let mut helper = DetachedHelper::copy_at(&path, &installation, &sources, &trust).unwrap();
    helper.retain_for_recovery();
    drop(helper);
    for name in ["injected.dll", "zabor-hybrid-private.exe.local", "nested/extra.fixture"] {
        let foreign = path.join(name);
        std::fs::write(&foreign, b"unlisted").unwrap();
        assert!(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").is_err());
        std::fs::remove_file(foreign).unwrap();
    }
    let foreign = path.join("unlisted-empty");
    std::fs::create_dir(&foreign).unwrap();
    assert!(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").is_err());
    std::fs::remove_dir(foreign).unwrap();
    let signature = path.join(".private-admission.sig");
    std::fs::hard_link(&signature, root.path().join("signature-alias.fixture")).unwrap();
    assert!(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").is_err());
    std::fs::remove_file(root.path().join("signature-alias.fixture")).unwrap();
    drop(VerifiedSnapshot::verify(PinnedSnapshot::pin(&path).unwrap(), &trust, "3.7.2-private.1").unwrap());
    drop(sources);
    root.close().unwrap();
}

fn passive_pe(dll: bool, dependency: &str) -> Vec<u8> {
    let mut bytes = vec![0; 1024];
    let put = |bytes: &mut [u8], offset: usize, value: u32| bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    bytes[..2].copy_from_slice(&0x5a4d_u16.to_le_bytes());
    put(&mut bytes, 60, 128);
    put(&mut bytes, 128, 0x4550);
    bytes[132..134].copy_from_slice(&0x8664_u16.to_le_bytes());
    bytes[134..136].copy_from_slice(&1_u16.to_le_bytes());
    bytes[148..150].copy_from_slice(&240_u16.to_le_bytes());
    bytes[150..152].copy_from_slice(&(if dll { 0x2002_u16 } else { 2_u16 }).to_le_bytes());
    bytes[152..154].copy_from_slice(&0x20b_u16.to_le_bytes());
    put(&mut bytes, 260, 16);
    put(&mut bytes, 400, 512);
    put(&mut bytes, 404, 4096);
    put(&mut bytes, 408, 512);
    put(&mut bytes, 412, 512);
    put(&mut bytes, 272, 4096);
    put(&mut bytes, 276, 40);
    put(&mut bytes, 524, 4224);
    bytes[640..640 + dependency.len()].copy_from_slice(dependency.as_bytes());
    bytes
}

const COMMON_CONTROLS: &[u8] = b" <assembly xmlns=\"urn:schemas-microsoft-com:asm.v1\" manifestVersion=\"1.0\">  <dependency>  <dependentAssembly>  <assemblyIdentity  type=\"win32\"  name=\"Microsoft.Windows.Common-Controls\"  version=\"6.0.0.0\"  processorArchitecture=\"*\"  publicKeyToken=\"6595b64144ccf1df\"  language=\"*\"  />  </dependentAssembly>  </dependency>  </assembly> ";
const AS_INVOKER: &[u8] = b"<?xml version='1.0' encoding='UTF-8' standalone='yes'?>\r\n<assembly xmlns='urn:schemas-microsoft-com:asm.v1' manifestVersion='1.0'>\r\n  <trustInfo xmlns=\"urn:schemas-microsoft-com:asm.v3\">\r\n    <security>\r\n      <requestedPrivileges>\r\n        <requestedExecutionLevel level='asInvoker' uiAccess='false' />\r\n      </requestedPrivileges>\r\n    </security>\r\n  </trustInfo>\r\n</assembly>\r\n";

fn passive_manifest(bytes: &mut Vec<u8>, id: u32, language: u32, data: &[u8]) {
    let put = |bytes: &mut [u8], offset: usize, value: u32| bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    let size = 88 + data.len();
    bytes.resize(1024 + size, 0);
    put(bytes, 400, (512 + size) as u32);
    put(bytes, 408, (512 + size) as u32);
    put(bytes, 280, 4608);
    put(bytes, 284, size as u32);
    bytes[1038..1040].copy_from_slice(&1_u16.to_le_bytes());
    put(bytes, 1040, 24);
    put(bytes, 1044, 0x80000018);
    bytes[1062..1064].copy_from_slice(&1_u16.to_le_bytes());
    put(bytes, 1064, id);
    put(bytes, 1068, 0x80000030);
    bytes[1086..1088].copy_from_slice(&1_u16.to_le_bytes());
    put(bytes, 1088, language);
    put(bytes, 1092, 72);
    put(bytes, 1096, 4696);
    put(bytes, 1100, data.len() as u32);
    bytes[1112..].copy_from_slice(data);
}

#[test]
fn helper_preentry_requires_all_signed_native_dependencies_and_rejects_missing_dlls_system_shadows_and_late_redirection_files() {
    let root = temporary("zabor-hybrid-detached-preentry-");
    let (installation, trust, initial_sources, key) = fixture(root.path());
    let original: serde_json::Value = serde_json::from_slice(installation.raw()).unwrap();
    for mode in ["valid", "missing", "system-shadow", "wrong-kind", "late-redirection", "missing-main-manifest", "missing-dll-manifest",
        "alternative-id", "alternative-language", "unknown-main-manifest", "unknown-dll-manifest", "swapped-manifest", "additional-manifest", "malformed-manifest"] {
        let mut payload = vec![(super::super::EXECUTABLE.to_owned(), passive_pe(false, "onnxruntime.dll")),
            ("WebView2Loader.dll".into(), passive_pe(true, "kernel32.dll")),
            ("onnxruntime.dll".into(), passive_pe(true, if mode == "missing" { "foreign.dll" } else { "onnxruntime_providers_shared.dll" })),
            ("onnxruntime_providers_shared.dll".into(), passive_pe(mode != "wrong-kind", "ktmw32.dll"))];
        if mode == "system-shadow" { payload.push(("kernel32.dll".into(), passive_pe(true, "ntdll.dll"))); }
        if mode != "missing-main-manifest" {
            passive_manifest(&mut payload[0].1, if mode == "alternative-id" { 2 } else { 1 }, if mode == "alternative-language" { 0 } else { 1033 },
                if mode == "swapped-manifest" { AS_INVOKER } else if mode == "unknown-main-manifest" { b"<assembly><file name='foreign.dll'/></assembly>" } else { COMMON_CONTROLS });
        }
        for index in [2, 3] {
            if mode == "missing-dll-manifest" && index == 2 { continue; }
            passive_manifest(&mut payload[index].1, 2, 1033, if mode == "unknown-dll-manifest" { COMMON_CONTROLS } else { AS_INVOKER });
        }
        if mode == "additional-manifest" { passive_manifest(&mut payload[1].1, 2, 1033, AS_INVOKER); }
        if mode == "malformed-manifest" { payload[0].1[1044..1048].copy_from_slice(&0x80000000_u32.to_le_bytes()); }
        let source_root = root.path().join(mode);
        std::fs::create_dir(&source_root).unwrap();
        let mut sources = Vec::new();
        for (index, (_, bytes)) in payload.iter().enumerate() {
            let source = source_root.join(format!("source-{index}.fixture"));
            std::fs::write(&source, bytes).unwrap();
            sources.push(OpenOptions::new().read(true).share_mode(1).open(source).unwrap());
        }
        let mut manifest = original.clone();
        manifest["payload"] = serde_json::json!(payload.iter().map(|(path, bytes)| serde_json::json!({"path":path,"size":bytes.len(),"sha256":super::super::digest(bytes)})).collect::<Vec<_>>());
        let raw = serde_json::to_vec(&manifest).unwrap();
        let signature: Signature = key.sign(&[b"ZABOR-HYBRID-PRIVATE-INSTALL-V1\0".as_slice(), &raw].concat());
        let signed = VerifiedInstallation::verify(&raw, &signature.normalize_s().unwrap_or(signature).to_bytes(), &trust, "3.7.2-private.1").unwrap();
        let path = source_root.join("snapshot");
        let helper = DetachedHelper::copy_at(&path, &signed, &sources, &trust).unwrap();
        if mode == "late-redirection" { std::fs::write(path.join("zabor-hybrid-private.exe.local"), b"unlisted-redirection").unwrap(); }
        assert_eq!(helper.verified().require_preentry().is_ok(), mode == "valid", "mode={mode}");
        if mode == "valid" {
            let allowed = helper.verified().allowed_module_identities().unwrap();
            assert_eq!(allowed.len(), 4);
            for (name, identity) in &allowed {
                assert!(!name.starts_with("legal/"));
                let file = File::open(path.join(name)).unwrap();
                assert_eq!(*identity, zabor_desktop_platform::install_lease::file_identity(&file).unwrap());
            }
        }
        if mode == "late-redirection" { std::fs::remove_file(path.join("zabor-hybrid-private.exe.local")).unwrap(); }
        drop(helper);
        assert!(!path.exists());
        drop(sources);
    }
    drop(initial_sources);
    root.close().unwrap();
}

#[test]
fn snapshot_inherited_pins_require_complete_unique_exact_file_ids_including_metadata_and_all_directory_ancestors() {
    let root = temporary("zabor-hybrid-detached-inherited-");
    let (installation, trust, sources, _) = fixture(root.path());
    let helper = DetachedHelper::copy_at(&root.path().join("snapshot"), &installation, &sources, &trust).unwrap();
    let verified = helper.verified();
    let pins = verified.retained_pins().unwrap();
    assert_eq!(pins.iter().filter(|file| file.metadata().unwrap().is_file()).count(), installation.payload().len() + 2);
    let inherited = pins.iter().map(|file| file.try_clone().unwrap()).collect::<Vec<_>>();
    verified.require_inherited(&inherited).unwrap();
    assert!(verified.require_inherited(&inherited[..inherited.len() - 1]).is_err());
    let mut reversed = inherited.iter().map(|file| file.try_clone().unwrap()).collect::<Vec<_>>();
    reversed.reverse();
    verified.require_inherited(&reversed).unwrap();
    for index in 0..inherited.len() {
        let mut missing = inherited.iter().map(|file| file.try_clone().unwrap()).collect::<Vec<_>>();
        missing.remove(index);
        assert!(verified.require_inherited(&missing).is_err());
        let mut invalid = inherited.iter().map(|file| file.try_clone().unwrap()).collect::<Vec<_>>();
        invalid[index] = if index == 0 { sources[0].try_clone().unwrap() } else { inherited[0].try_clone().unwrap() };
        assert!(verified.require_inherited(&invalid).is_err());
    }
    let mut foreign = inherited.iter().map(|file| file.try_clone().unwrap()).collect::<Vec<_>>();
    foreign[2] = sources[0].try_clone().unwrap();
    assert!(verified.require_inherited(&foreign).is_err());
    drop(foreign);
    let mut extra = inherited.iter().map(|file| file.try_clone().unwrap()).collect::<Vec<_>>();
    extra.push(sources[0].try_clone().unwrap());
    assert!(verified.require_inherited(&extra).is_err());
    drop(extra);
    drop(reversed);
    drop(inherited);
    drop(pins);
    drop(helper);
    drop(sources);
    root.close().unwrap();
}
