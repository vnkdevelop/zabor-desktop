use super::*;

fn installer(bytes: &[u8]) -> Installer {
    Installer { name: "unit-only-not-an-installer.exe".into(), size: bytes.len() as u64,
        sha256: super::super::digest(bytes), unsigned: true }
}

#[cfg(windows)]
#[test]
fn retained_installer_pins_exact_bytes_and_namespace_until_the_original_owner_releases() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-update-retained-").tempdir().unwrap();
    let mut file = tempfile::Builder::new().prefix(".private-installer-").suffix(".exe").tempfile_in(root.path()).unwrap();
    file.write_all(b"original-unit-only-bytes").unwrap();
    file.as_file().sync_all().unwrap();
    let path = file.path().to_path_buf();
    let expected = installer(b"original-unit-only-bytes");
    let mut retained = RetainedInstaller::retain(file, &expected).unwrap();
    assert!(std::fs::write(&path, b"different").is_err());
    assert!(std::fs::remove_file(&path).is_err());
    assert!(std::fs::rename(&path, root.path().join("replaced.exe")).is_err());
    assert!(std::fs::rename(root.path(), root.path().with_extension("moved")).is_err());
    retained.revalidate(&expected).unwrap();
    retained.revalidate(&expected).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"original-unit-only-bytes");
    drop(retained);
    assert!(!path.exists());
    let moved = root.path().with_extension("moved");
    std::fs::rename(root.path(), &moved).unwrap();
    std::fs::rename(&moved, root.path()).unwrap();
    root.close().unwrap();
}

#[cfg(windows)]
#[test]
fn retained_installer_rejects_hardlinked_corrupt_or_wrong_size_bytes_without_leaving_the_owned_tempfile() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-update-retained-reject-").tempdir().unwrap();
    let expected = installer(b"original-unit-only-bytes");
    for bytes in [b"different-unit-only-data".as_slice(), b"short".as_slice(), b"".as_slice()] {
        let mut file = tempfile::NamedTempFile::new_in(root.path()).unwrap();
        file.write_all(bytes).unwrap();
        let path = file.path().to_path_buf();
        assert!(RetainedInstaller::retain(file, &expected).is_err());
        assert!(!path.exists());
    }
    let mut file = tempfile::NamedTempFile::new_in(root.path()).unwrap();
    file.write_all(b"original-unit-only-bytes").unwrap();
    let path = file.path().to_path_buf();
    let alias = root.path().join("alias.fixture");
    std::fs::hard_link(&path, &alias).unwrap();
    assert!(matches!(RetainedInstaller::retain(file, &expected), Err(Error::Storage)));
    assert!(!path.exists());
    assert_eq!(std::fs::read(&alias).unwrap(), b"original-unit-only-bytes");
    std::fs::remove_file(alias).unwrap();
    root.close().unwrap();
}

#[cfg(windows)]
#[test]
fn download_namespace_rejects_redirected_paths_and_survives_download_owner_drop_while_original_task_holds_it() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-update-namespace-").tempdir().unwrap();
    let target = root.path().join("original");
    std::fs::create_dir(&target).unwrap();
    let redirected = root.path().join("redirected");
    let junction = std::process::Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"])
        .arg(redirected.to_str().unwrap().replace('/', "\\"))
        .arg(target.to_str().unwrap().replace('/', "\\")).output().unwrap();
    assert!(junction.status.success());
    assert!(Downloads::new(&redirected).is_err());
    std::fs::remove_dir(redirected).unwrap();
    assert!(Downloads::new(&target.join("..")).is_err());
    assert!(Downloads::new(Path::new("relative")).is_err());
    let downloads = Downloads::new(&target).unwrap();
    let original_task_namespace = downloads.namespace.clone();
    drop(downloads);
    assert!(std::fs::rename(&target, root.path().join("replacement")).is_err());
    drop(original_task_namespace);
    let replacement = root.path().join("replacement");
    std::fs::rename(&target, &replacement).unwrap();
    std::fs::rename(&replacement, &target).unwrap();
    root.close().unwrap();
}

#[cfg(windows)]
pub(super) fn unit_staged_installer(directory: &Path) -> Arc<Mutex<StagedInstaller>> {
    use serde_json::json;
    let payload = b"unit-only-never-executed-installer";
    let mut file = tempfile::Builder::new().prefix(".private-installer-").suffix(".exe").tempfile_in(directory).unwrap();
    file.write_all(payload).unwrap();
    file.as_file().sync_all().unwrap();
    let installer = Installer { name: "ZABOR-Hybrid-Private-3.7.2-private.2-x64-unsigned.exe".into(),
        size: payload.len() as u64, sha256: super::super::digest(payload), unsigned: true };
    let raw = serde_json::to_vec(&json!({"schemaVersion":1,"channel":super::super::CHANNEL,
        "identifier":super::super::IDENTIFIER,"version":"3.7.2-private.2","fixture":false,
        "source":{"commit":"a".repeat(40)},"build":{"profile":"release","target":"x86_64-pc-windows-msvc",
        "configuration":"src-tauri/tauri.private.conf.json","locked":true,"offline":true,"defaultFeatures":false,
        "frontend":"dist/hybrid-private","features":["account-bridge","neural-dsp"]},
        "payload":[{"path":super::super::EXECUTABLE,"size":payload.len(),"sha256":installer.sha256}],"evidence":{}})).unwrap();
    let acceptance = serde_json::to_vec(&json!({"schemaVersion":1,"kind":"hybrid-private-installation-acceptance",
        "fixture":false,"releaseManifestSha256":super::super::digest(&raw),"installerSha256":installer.sha256,
        "uninstallerSha256":"b".repeat(64),"checks":["install","reinstall","uninstall","stable-preservation","private-data-preservation"]})).unwrap();
    let manifest = super::super::PrivateUpdateManifest { manifest_version: 1, channel: super::super::CHANNEL.into(),
        identifier: super::super::IDENTIFIER.into(), profile_namespace: super::super::PROFILE_NAMESPACE.into(),
        version: "3.7.2-private.2".into(), platform: "win32".into(), architecture: "x64".into(), fixture: false,
        commit: "a".repeat(40), sequence: 2, issued_at: 100, expires_at: 200, data_schema: 1,
        minimum_data_schema: 1, maximum_data_schema: 1, release_manifest_sha256: super::super::digest(&raw),
        installation_acceptance_sha256: super::super::digest(&acceptance), installer };
    let release = VerifiedPrivateRelease { manifest, manifest_sha256: "c".repeat(64), raw: Vec::new(), signature: Vec::new() };
    let evidence = super::super::evidence::VerifiedEvidence::verify(&release, &raw, &acceptance).unwrap();
    let plan = release.prepare(InstalledState::new("3.7.2-private.1", 1, 0).unwrap(), 150).unwrap();
    Arc::new(Mutex::new(StagedInstaller { file: RetainedInstaller::retain(file, &plan.target().manifest().installer).unwrap(), plan, evidence }))
}

#[cfg(windows)]
#[tokio::test]
async fn retained_handoff_outlives_download_close_and_requires_original_successful_process_exit() {
    use std::process::{Command, Stdio};
    use zabor_desktop_platform::install_lease::ProcessExit;
    for failed_drain in [false, true] {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-update-handoff-").tempdir().unwrap();
        let downloads = Downloads::new(root.path()).unwrap();
        let staged = unit_staged_installer(root.path());
        let path = staged.lock().unwrap().stage_path().to_path_buf();
        let command = if failed_drain { "set /p held= >nul & exit /b 7" } else { "set /p held= >nul" };
        let mut child = Command::new("cmd.exe").args(["/d", "/c", command])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let original = ProcessExit::capture(child.id()).unwrap();
        let reopened = ProcessExit::open(original.identity()).unwrap();
        drop(original);
        let (completed, result) = watch::channel(Some(Ok(staged.clone())));
        *downloads.active.lock().unwrap() = Some(Arc::new(Operation { cancellation: CancellationToken::new(), result }));
        let handoff = InstallerHandoff { installer: staged.clone(), original: reopened };
        assert_eq!(handoff.original_identity().process_id, child.id());
        assert!(matches!(handoff.after_original_exit(Duration::ZERO, 150), Err(Error::Busy)));
        assert!(matches!(InstallerHandoff::retain(staged.clone(), ProcessExit::current().unwrap(), 150), Err(Error::InstalledState)));
        downloads.close().await.unwrap();
        drop(downloads);
        drop(completed);
        drop(staged);
        assert!(std::fs::write(&path, b"replacement").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        assert!(std::fs::rename(root.path(), root.path().with_extension("moved")).is_err());
        child.stdin.take().unwrap().write_all(b"owned\r\n").unwrap();
        let exit = child.wait().unwrap();
        assert_eq!(exit.success(), !failed_drain);
        if failed_drain {
            assert!(matches!(handoff.after_original_exit(Duration::ZERO, 150), Err(Error::InstalledState)));
        } else {
            handoff.after_original_exit(Duration::ZERO, 150).unwrap();
            assert!(matches!(handoff.after_original_exit(Duration::ZERO, 200), Err(Error::Freshness)));
            let mut retained = handoff.installer.lock().unwrap();
            retained.plan.release.manifest.installer.sha256 = "d".repeat(64);
            drop(retained);
            assert!(matches!(handoff.after_original_exit(Duration::ZERO, 150), Err(Error::Payload)));
        }
        drop(handoff);
        assert!(!path.exists());
        root.close().unwrap();
    }
}

#[test]
fn feed_is_native_provisioned_https_and_rejects_renderer_paths_and_credentials() {
    for value in ["http://example.invalid/private/", "https://localhost/private/", "https://127.0.0.1/private/",
        "https://user:password@example.invalid/private/", "https://example.invalid/private/?key=x",
        "https://example.invalid/private/#x", " https://example.invalid/private/", "https://example.invalid/private",
        "https://localhost./private/", "https://[::1]/private/", "https://[::ffff:127.0.0.1]/private/"] {
        assert!(Feed::from_provisioned_https(value).is_err());
    }
    let feed = Feed::from_provisioned_https("https://example.invalid/private/").unwrap();
    assert_eq!(feed.resource("manifest.json").unwrap().as_str(), "https://example.invalid/private/manifest.json");
    for name in [".", "..", "../installer.exe", "https://foreign.invalid/x", "x\\y", "x?query", "x#fragment"] {
        assert!(feed.resource(name).is_err());
    }
}

#[tokio::test]
async fn cancelled_observers_and_cleanup_retries_join_the_original_download_without_resetting_failure() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-update-download-").tempdir().unwrap();
    let downloads = Downloads::new(root.path()).unwrap();
    let (completed, result) = watch::channel(None);
    let original = Arc::new(Operation { cancellation: CancellationToken::new(), result });
    *downloads.active.lock().unwrap() = Some(original.clone());
    assert!(tokio::time::timeout(Duration::from_millis(20), downloads.cancel_and_join()).await.is_err());
    assert!(original.cancellation.is_cancelled());
    assert!(Arc::ptr_eq(downloads.active.lock().unwrap().as_ref().unwrap(), &original));
    completed.send_replace(Some(Err(Error::Payload)));
    assert!(matches!(downloads.close().await, Err(Error::Payload)));
    assert!(matches!(downloads.close().await, Err(Error::Payload)));
    assert!(downloads.closed.load(std::sync::atomic::Ordering::Acquire));
}

#[test]
fn explicit_download_retry_requires_original_terminal_transport_result_not_an_observer_timeout_or_storage_failure() {
    let (completed, result) = watch::channel(None);
    let original = Operation { cancellation: CancellationToken::new(), result };
    assert!(!retryable(&original));
    completed.send_replace(Some(Err(Error::Storage)));
    assert!(!retryable(&original));
    for error in [Error::Transport, Error::Length, Error::Payload, Error::Freshness, Error::Cancelled] {
        completed.send_replace(Some(Err(error)));
        assert!(retryable(&original));
    }
}

async fn response(raw: Vec<u8>) -> (url::Url, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let _ = stream.read(&mut request).await;
        let _ = stream.write_all(&raw).await;
        let _ = stream.shutdown().await;
    });
    (url::Url::parse(&format!("http://{address}/unit-only")).unwrap(), task)
}

#[tokio::test]
async fn bounded_native_manifest_transport_rejects_redirect_encoding_oversize_and_truncation() {
    let client = client().unwrap();
    for raw in [
        b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/never-follow\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nx".to_vec(),
        b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nx".to_vec(),
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\na\r\n0123456789\r\n0\r\n\r\n".to_vec(),
    ] {
        let (url, owner) = response(raw).await;
        assert!(bytes(&client, url, 8, &CancellationToken::new()).await.is_err());
        owner.await.unwrap();
    }
    let (url, owner) = response(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n12345678".to_vec()).await;
    assert_eq!(bytes(&client, url, 8, &CancellationToken::new()).await.unwrap(), b"12345678");
    owner.await.unwrap();
}

#[tokio::test]
async fn cancellation_interrupts_original_held_transport_before_any_response_bytes() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (release, finished) = tokio::sync::oneshot::channel();
    let owner = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        assert!(stream.read(&mut request).await.unwrap() > 0);
        let _ = ready.send(());
        let _ = finished.await;
        let _ = stream.shutdown().await;
    });
    let cancellation = CancellationToken::new();
    let stop = cancellation.clone();
    let client = client().unwrap();
    let request = tokio::spawn(async move { bytes(&client, url::Url::parse(&format!("http://{address}/unit-only")).unwrap(), 64, &stop).await });
    started.await.unwrap();
    cancellation.cancel();
    assert!(matches!(tokio::time::timeout(Duration::from_secs(2), request).await.unwrap().unwrap(), Err(Error::Cancelled)));
    let _ = release.send(());
    owner.await.unwrap();
}
