use super::*;
use std::io::{Read, Write};
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;

fn environment(mode: &str, sentinel: &File) -> Vec<u16> {
    let mut output = Vec::new();
    for (name, value) in std::env::vars_os().filter(|(name, _)| !name.to_string_lossy().starts_with("ZABOR_UNIT_HANDOFF")) {
        output.extend(name.encode_wide());
        output.push(b'=' as u16);
        output.extend(value.encode_wide());
        output.push(0);
    }
    output.extend(format!("ZABOR_UNIT_HANDOFF_MODE={mode}").encode_utf16());
    output.push(0);
    if mode == "recorded-before-resume" {
        use windows::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED};
        let mut path = vec![0_u16; 32768];
        let length = unsafe { GetFinalPathNameByHandleW(HANDLE(sentinel.as_raw_handle()), &mut path, FILE_NAME_NORMALIZED) };
        assert!(length > 0 && (length as usize) < path.len());
        output.extend("ZABOR_UNIT_HANDOFF_RECORD=".encode_utf16());
        output.extend_from_slice(&path[..length as usize]);
        output.push(0);
    }
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(sentinel.as_raw_handle()), &mut information) }.unwrap();
    output.extend(format!("ZABOR_UNIT_HANDOFF_SENTINEL={},{},{},{}", sentinel.as_raw_handle() as usize,
        information.dwVolumeSerialNumber, information.nFileIndexHigh, information.nFileIndexLow).encode_utf16());
    output.extend([0, 0]);
    output
}

fn spawn(original: &ProcessExit, files: &[&File], mode: &str, sentinel: &File) -> Transfer {
    Transfer::spawn(&std::env::current_exe().unwrap(), &[
        "--exact".into(), "install_handoff::tests::transport_fixture".into(), "--nocapture".into(), "--test-threads=1".into(),
    ], original, files, Some(&environment(mode, sentinel))).unwrap()
}

#[test]
fn transport_fixture() {
    let Ok(descriptor) = std::env::var("ZABOR_UNIT_HANDOFF") else { return; };
    use windows::Win32::System::Threading::{GetProcessMitigationPolicy, ProcessImageLoadPolicy, ProcessExtensionPointDisablePolicy};
    for (policy, expected) in [(ProcessImageLoadPolicy, 7_u32), (ProcessExtensionPointDisablePolicy, 1_u32)] {
        let mut flags = 0_u32;
        unsafe { GetProcessMitigationPolicy(GetCurrentProcess(), policy, (&mut flags as *mut u32).cast(), std::mem::size_of_val(&flags)) }.unwrap();
        assert_eq!(flags & expected, expected);
    }
    if std::env::var("ZABOR_UNIT_HANDOFF_MODE").unwrap() == "recorded-before-resume" {
        assert_eq!(std::fs::read(std::env::var_os("ZABOR_UNIT_HANDOFF_RECORD").unwrap()).unwrap(), b"durable-unit-record-before-child-entry");
    }
    let sentinel = std::env::var("ZABOR_UNIT_HANDOFF_SENTINEL").unwrap().split(',').map(|value| value.parse::<usize>().unwrap()).collect::<Vec<_>>();
    use windows::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    let available = unsafe { GetFileInformationByHandle(HANDLE(sentinel[0] as *mut std::ffi::c_void), &mut information) }.is_ok();
    assert!(!available || [information.dwVolumeSerialNumber as usize, information.nFileIndexHigh as usize, information.nFileIndexLow as usize] != sentinel[1..]);
    let mut receipt = Receipt::receive(&descriptor).unwrap();
    assert_eq!(receipt.files().len(), 2);
    assert_eq!(receipt.wait_original(Duration::ZERO), Err(FAILURE));
    let mut bytes = Vec::new();
    receipt.files()[0].read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"retained-non-executable-test-payload");
    assert!(receipt.files()[0].write_all(b"changed").is_err());
    assert!(Receipt::receive(&descriptor).is_err());
    match std::env::var("ZABOR_UNIT_HANDOFF_MODE").unwrap().as_str() {
        "cancel-before-commit" | "recorded-before-resume" => assert!(receipt.acknowledge(Duration::from_secs(15)).is_err()),
        "cancel-after-commit" => {
            if receipt.acknowledge(Duration::from_secs(15)).is_ok() {
                assert!(receipt.wait_original(Duration::from_secs(15)).is_err());
            }
        }
        "original-exit" => {
            receipt.acknowledge(Duration::from_secs(15)).unwrap();
            receipt.wait_original(Duration::from_secs(15)).unwrap();
        }
        "failed-exit" => {
            receipt.acknowledge(Duration::from_secs(15)).unwrap();
            assert_eq!(receipt.wait_original(Duration::from_secs(15)), Err("private-update-original-process-drain-failed"));
        }
        "helper-refusal" => {
            drop(receipt);
            std::process::exit(7);
        }
        "helper-crash-after-commit" => {
            receipt.acknowledge(Duration::from_secs(15)).unwrap();
            drop(receipt);
            std::process::exit(9);
        }
        "loader-hardening" => {
            crate::install_loader::harden_helper_loader().unwrap();
            let image = std::env::current_exe().unwrap();
            let file = File::open(&image).unwrap();
            let allowed = vec![(image.file_name().unwrap().to_string_lossy().into_owned(), crate::install_lease::file_identity(&file).unwrap())];
            crate::install_loader::audit_loaded_modules(image.parent().unwrap(), &allowed).unwrap();
            assert!(crate::install_loader::audit_loaded_modules(image.parent().unwrap(), &[]).is_err());
            assert!(receipt.acknowledge(Duration::from_secs(15)).is_err());
        }
        _ => panic!("unknown unit transport mode"),
    }
}

#[test]
fn explicit_handle_list_retains_read_only_files_and_rejects_unacknowledged_commit_without_profile_access() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-transport-").tempdir().unwrap();
    let path = root.path().join("not-executable.fixture");
    std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    for mode in ["cancel-before-commit", "cancel-after-commit"] {
        let file = OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.path()).unwrap();
        let sentinel_file = tempfile::tempfile_in(root.path()).unwrap();
        let sentinel = File::from(duplicate(HANDLE(sentinel_file.as_raw_handle()), FILE_GENERIC_READ.0, true).unwrap());
        let original = ProcessExit::current().unwrap();
        let mut transfer = spawn(&original, &[&file, &directory], mode, &sentinel);
        assert_eq!(transfer.commit(), Err(FAILURE));
        transfer.await_receipt(Duration::from_secs(15)).unwrap();
        if mode == "cancel-after-commit" { transfer.commit().unwrap(); }
        drop(file);
        drop(directory);
        assert!(std::fs::write(&path, b"changed").is_err());
        assert!(std::fs::rename(root.path(), root.path().with_extension("moved")).is_err());
        transfer.cancel_and_wait(Duration::from_secs(15)).unwrap();
        drop(transfer);
        std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    }
    root.close().unwrap();
}

#[test]
fn transferred_original_handle_requires_successful_exit_after_sender_file_handles_are_released() {
    use std::process::{Command, Stdio};
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-original-").tempdir().unwrap();
    let path = root.path().join("not-executable.fixture");
    std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    for failed in [false, true] {
        let mut owner = Command::new("cmd.exe").args(["/d", "/c", if failed { "set /p held= >nul & exit /b 7" } else { "set /p held= >nul" }])
            .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let original = ProcessExit::capture(owner.id()).unwrap();
        let file = OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.path()).unwrap();
        let sentinel_file = tempfile::tempfile_in(root.path()).unwrap();
        let sentinel = File::from(duplicate(HANDLE(sentinel_file.as_raw_handle()), FILE_GENERIC_READ.0, true).unwrap());
        let mut transfer = spawn(&original, &[&file, &directory], if failed { "failed-exit" } else { "original-exit" }, &sentinel);
        transfer.await_receipt(Duration::from_secs(15)).unwrap();
        drop(file);
        drop(directory);
        drop(original);
        assert!(std::fs::write(&path, b"changed").is_err());
        transfer.commit().unwrap();
        owner.stdin.take().unwrap().write_all(b"released\r\n").unwrap();
        assert_eq!(owner.wait().unwrap().success(), !failed);
        transfer.child.wait_success(Duration::from_secs(15)).unwrap();
        drop(transfer);
        std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    }
    root.close().unwrap();
}

#[test]
fn inherited_receipt_requires_canonical_distinct_owned_handles_and_private_sender_requires_installed_image() {
    for descriptor in ["", "0,1,2,3,4", "5,5,6,7,8", "005,6,7,8,9", "5,6,7,8,9 ", "5,6,7,8,9", "18446744073709551615,6,7,8,9",
        "1:0", "1:4", "1:005", "1:5 ", "1:+5", "2:8", "1:18446744073709551615"] {
        assert!(Receipt::receive(descriptor).is_err());
    }
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-refusal-").tempdir().unwrap();
    let file = tempfile::tempfile_in(root.path()).unwrap();
    let snapshot_root = root.path().join("foreign-snapshot");
    crate::install_snapshot::create_owned_directory(&snapshot_root).unwrap();
    std::fs::write(snapshot_root.join("zabor-hybrid-private.exe"), b"not-executable").unwrap();
    let snapshot = crate::install_snapshot::PinnedSnapshot::pin(&snapshot_root).unwrap();
    assert!(Transfer::spawn_private(&snapshot, &ProcessExit::current().unwrap(), &[&file]).is_err());
    drop(snapshot);
    drop(file);
    root.close().unwrap();
}

#[test]
fn inherited_file_identity_requires_original_file_id_not_matching_bytes_or_an_alias_path() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-file-id-").tempdir().unwrap();
    let first = root.path().join("first.fixture");
    let second = root.path().join("second.fixture");
    std::fs::write(&first, b"identical-non-executable-test-bytes").unwrap();
    std::fs::write(&second, b"identical-non-executable-test-bytes").unwrap();
    let original = File::open(&first).unwrap();
    let reopened = File::open(&first).unwrap();
    let foreign = File::open(&second).unwrap();
    assert!(same_file(&original, &reopened));
    assert!(!same_file(&original, &foreign));
    drop(original);
    drop(reopened);
    drop(foreign);
    root.close().unwrap();
}

#[test]
fn detached_real_test_image_runs_from_snapshot_without_mapping_or_pinning_the_source_copy() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-detached-process-").tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let source_image = source.join("zabor-hybrid-private.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &source_image).unwrap();
    let detached = root.path().join("snapshot");
    crate::install_snapshot::create_owned_directory(&detached).unwrap();
    std::fs::copy(&source_image, detached.join("zabor-hybrid-private.exe")).unwrap();
    let snapshot = crate::install_snapshot::PinnedSnapshot::pin(&detached).unwrap();
    let payload_path = root.path().join("not-executable.fixture");
    std::fs::write(&payload_path, b"retained-non-executable-test-payload").unwrap();
    let file = OpenOptions::new().read(true).share_mode(1).open(&payload_path).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(&detached).unwrap();
    let sentinel_file = tempfile::tempfile_in(root.path()).unwrap();
    let sentinel = File::from(duplicate(HANDLE(sentinel_file.as_raw_handle()), FILE_GENERIC_READ.0, true).unwrap());
    let original = ProcessExit::current().unwrap();
    let mut transfer = Transfer::spawn(snapshot.image(), &[
        "--exact".into(), "install_handoff::tests::transport_fixture".into(), "--nocapture".into(), "--test-threads=1".into(),
    ], &original, &[&file, &directory], Some(&environment("cancel-after-commit", &sentinel))).unwrap();
    assert_eq!(transfer.child.identity().image, snapshot.image());
    transfer.await_receipt(Duration::from_secs(15)).unwrap();
    std::fs::remove_file(source_image).unwrap();
    std::fs::remove_dir(source).unwrap();
    transfer.commit().unwrap();
    drop(snapshot);
    drop(directory);
    drop(file);
    assert!(std::fs::write(&payload_path, b"changed").is_err());
    transfer.cancel_and_wait(Duration::from_secs(15)).unwrap();
    drop(transfer);
    drop(original);
    drop(sentinel);
    drop(sentinel_file);
    root.close().unwrap();
}

#[test]
fn refused_child_exit_allows_cleanup_without_accepting_nonzero_original_drain() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-child-refusal-").tempdir().unwrap();
    let path = root.path().join("not-executable.fixture");
    std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    let file = OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.path()).unwrap();
    let sentinel = tempfile::tempfile_in(root.path()).unwrap();
    let original = ProcessExit::current().unwrap();
    let mut transfer = spawn(&original, &[&file, &directory], "helper-refusal", &sentinel);
    assert!(transfer.await_receipt(Duration::from_secs(15)).is_err());
    assert_eq!(transfer.child.wait_exited(Duration::ZERO), Ok(7));
    assert_eq!(transfer.child.wait_success(Duration::ZERO), Err("private-update-original-process-drain-failed"));
    transfer.cancel_and_wait(Duration::from_secs(15)).unwrap();
    drop(transfer);
    drop(file);
    drop(directory);
    std::fs::write(path, b"cleanup-unblocked").unwrap();
    drop(sentinel);
    drop(original);
    root.close().unwrap();
}

#[test]
fn suspended_helper_records_exact_identity_before_any_child_receipt_and_failed_record_never_commits() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-suspended-").tempdir().unwrap();
    let path = root.path().join("not-executable.fixture");
    std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    let mut file = OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.path()).unwrap();
    let mut sentinel = tempfile::NamedTempFile::new_in(root.path()).unwrap();
    let original = ProcessExit::current().unwrap();
    let arguments = ["--exact".into(), "install_handoff::tests::transport_fixture".into(), "--nocapture".into(), "--test-threads=1".into()];
    let mut recorded = None;
    let mut transfer = Transfer::spawn_recorded(&std::env::current_exe().unwrap(), &arguments, &original, &[&file, &directory],
        Vec::new(), Some(&environment("recorded-before-resume", sentinel.as_file())), |identity| {
            let process = ProcessExit::open(identity).unwrap();
            assert_eq!(process.wait_exited(Duration::ZERO), Err("private-update-original-process-still-running"));
            sentinel.write_all(b"durable-unit-record-before-child-entry").unwrap();
            sentinel.as_file().sync_all().unwrap();
            recorded = Some(identity.clone());
            Ok(())
        }).unwrap();
    assert_eq!(recorded.as_ref(), Some(transfer.child.identity()));
    transfer.await_receipt(Duration::from_secs(15)).unwrap();
    transfer.cancel_and_wait(Duration::from_secs(15)).unwrap();
    drop(transfer);
    use std::io::Seek;
    file.rewind().unwrap();
    let mut refused = None;
    assert!(Transfer::spawn_recorded(&std::env::current_exe().unwrap(), &arguments, &original, &[&file, &directory],
        Vec::new(), Some(&environment("cancel-before-commit", sentinel.as_file())), |identity| {
            refused = Some(ProcessExit::open(identity).unwrap());
            Err("unit-only-ownership-record-refused")
        }).is_err());
    assert_eq!(refused.unwrap().wait_exited(Duration::ZERO), Ok(0));
    drop(file);
    drop(directory);
    drop(sentinel);
    drop(original);
    root.close().unwrap();
}

#[test]
fn committed_helper_crash_preserves_exact_owned_exit_and_does_not_become_original_success() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-committed-crash-").tempdir().unwrap();
    let path = root.path().join("not-executable.fixture");
    std::fs::write(&path, b"retained-non-executable-test-payload").unwrap();
    let file = OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.path()).unwrap();
    let sentinel = tempfile::tempfile_in(root.path()).unwrap();
    let original = ProcessExit::current().unwrap();
    let mut transfer = spawn(&original, &[&file, &directory], "helper-crash-after-commit", &sentinel);
    let child = ProcessExit::open(transfer.child.identity()).unwrap();
    transfer.await_receipt(Duration::from_secs(15)).unwrap();
    transfer.commit().unwrap();
    drop(transfer);
    assert_eq!(child.wait_exited(Duration::from_secs(15)), Ok(9));
    assert_eq!(child.wait_success(Duration::ZERO), Err("private-update-original-process-drain-failed"));
    assert_eq!(original.wait_success(Duration::ZERO), Err("private-update-original-process-still-running"));
    drop(child);
    drop(file);
    drop(directory);
    drop(sentinel);
    drop(original);
    root.close().unwrap();
}

#[test]
fn helper_environment_is_bounded_explicit_and_does_not_inherit_parent_search_or_injection_variables() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-environment-").tempdir().unwrap();
    let block = helper_environment(root.path()).unwrap();
    assert!(block.ends_with(&[0, 0]));
    let entries = String::from_utf16(&block).unwrap().split('\0').filter(|value| !value.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let names = entries.iter().map(|entry| entry.split_once('=').unwrap().0).collect::<Vec<_>>();
    assert_eq!(names, ["APPDATA", "LOCALAPPDATA", "PATH", "SystemRoot", "TEMP", "TMP", "windir"]);
    assert!(entries.iter().find(|entry| entry.starts_with("PATH=")).unwrap().to_ascii_lowercase().ends_with("\\system32"));
    assert!(helper_environment(Path::new("relative")).is_err());
    root.close().unwrap();
}

fn snapshot_fixture_root() -> Option<PathBuf> { std::env::var_os("ZABOR_UNIT_SNAPSHOT_ROOT").map(PathBuf::from) }

fn snapshot_fixture_environment(root: &Path, descriptor: Option<&str>, mode: &str) -> Vec<u16> {
    let mut output = Vec::new();
    for (name, value) in std::env::vars_os().filter(|(name, _)| !name.to_string_lossy().starts_with("ZABOR_UNIT_")) {
        output.extend(name.encode_wide());
        output.push(b'=' as u16);
        output.extend(value.encode_wide());
        output.push(0);
    }
    for (name, value) in [("ZABOR_UNIT_SNAPSHOT_ROOT", root.as_os_str().to_owned()), ("ZABOR_UNIT_SNAPSHOT_MODE", mode.into())] {
        output.extend(name.encode_utf16());
        output.push(b'=' as u16);
        output.extend(value.encode_wide());
        output.push(0);
    }
    if let Some(descriptor) = descriptor {
        output.extend(format!("ZABOR_UNIT_HANDOFF={descriptor}").encode_utf16());
        output.push(0);
    }
    output.push(0);
    output
}

fn snapshot_fixture_pins(root: &Path) -> Vec<File> {
    let mut files = Vec::new();
    for name in ["zabor-hybrid-private.exe", ".private-admission.json", ".private-admission.sig", "legal/runtime.fixture"] {
        files.push(OpenOptions::new().read(true).share_mode(1).custom_flags(0x00200000).open(root.join(name)).unwrap());
    }
    let mut identities = std::collections::BTreeSet::new();
    for file in crate::install_snapshot::pin_namespace(&root.join("legal")).unwrap() {
        let identity = crate::install_lease::file_identity(&file).unwrap();
        if identities.insert((identity.volume_serial, identity.file_index)) { files.push(file); }
    }
    files
}

fn create_snapshot_fixture(root: &Path) -> PathBuf {
    let snapshot = root.join("snapshot");
    crate::install_snapshot::create_owned_directory(&snapshot).unwrap();
    crate::install_snapshot::create_owned_directory(&snapshot.join("legal")).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), snapshot.join("zabor-hybrid-private.exe")).unwrap();
    for name in [".private-admission.json", ".private-admission.sig", "legal/runtime.fixture"] {
        std::fs::write(snapshot.join(name), b"passive-not-production-admission").unwrap();
    }
    snapshot
}

#[test]
fn snapshot_child_fixture() {
    let Some(root) = snapshot_fixture_root() else { return; };
    let descriptor = std::env::var("ZABOR_UNIT_HANDOFF").unwrap();
    let mode = std::env::var("ZABOR_UNIT_SNAPSHOT_MODE").unwrap();
    let mut original = None;
    if mode == "parent-exit-before-entry" {
        let (handles, _) = table::receive(&descriptor).unwrap();
        assert_eq!(unsafe { windows::Win32::System::Threading::WaitForSingleObject(native(&handles[0]), 15000) }, WAIT_OBJECT_0);
        let mut exit = 1;
        unsafe { windows::Win32::System::Threading::GetExitCodeProcess(native(&handles[0]), &mut exit) }.unwrap();
        assert_eq!(exit, 0);
        original = Some(handles);
    }
    assert!(std::fs::write(root.join(".private-admission.json"), b"changed-before-receipt").is_err());
    assert!(std::fs::write(root.join("legal/runtime.fixture"), b"changed-before-receipt").is_err());
    assert!(std::fs::remove_file(root.join(".private-admission.sig")).is_err());
    assert!(std::fs::rename(&root, root.with_extension("moved")).is_err());
    assert!(std::fs::rename(root.join("legal"), root.join("moved-legal")).is_err());
    if let Some(handles) = original {
        let expected = snapshot_fixture_pins(&root);
        assert_eq!(handles.len(), 6 + expected.len());
        for (handle, expected) in handles[6..].iter().zip(&expected) {
            let mut file = File::from(duplicate(native(handle), FILE_GENERIC_READ.0, false).unwrap());
            assert!(same_file(&file, expected));
            if file.metadata().unwrap().is_file() { assert!(file.write_all(b"write-denied").is_err()); }
        }
        drop(expected);
        std::fs::write(root.parent().unwrap().join("child-complete.fixture"), b"owned-parent-exit-and-retained-snapshot-not-admission").unwrap();
        assert_eq!(unsafe { windows::Win32::System::Threading::WaitForSingleObject(native(&handles[2]), 15000) }, WAIT_OBJECT_0);
        drop(handles);
        return;
    }
    let mapping = descriptor.strip_prefix("1:").unwrap().parse::<usize>().unwrap();
    assert!(table::View::open(HANDLE(mapping as *mut std::ffi::c_void), windows::Win32::System::Memory::FILE_MAP_WRITE).is_err());
    let mut receipt = Receipt::receive(&descriptor).unwrap();
    let expected = snapshot_fixture_pins(&root);
    assert_eq!(receipt.files().len(), 2);
    assert_eq!(receipt.snapshot_pins().len(), expected.len());
    for (received, expected) in receipt.snapshot_pins().iter().zip(&expected) {
        assert!(same_file(received, expected));
        let mut copy = received.try_clone().unwrap();
        assert!(copy.write_all(b"write-denied").is_err());
        let mut flags = 0;
        unsafe { GetHandleInformation(HANDLE(received.as_raw_handle()), &mut flags) }.unwrap();
        assert_eq!(flags & HANDLE_FLAG_INHERIT.0, 0);
    }
    drop(expected);
    assert!(receipt.acknowledge(Duration::from_secs(15)).is_err());
}

#[test]
fn snapshot_pins_survive_all_sender_pin_release_while_child_is_suspended_before_entry() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-snapshot-entry-").tempdir().unwrap();
    let snapshot = create_snapshot_fixture(root.path());
    let mut pinned = Some(crate::install_snapshot::PinnedSnapshot::pin(&snapshot).unwrap());
    let mut parent_pins = Some(snapshot_fixture_pins(&snapshot));
    let transport = tempfile::tempfile_in(root.path()).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.path()).unwrap();
    let original = ProcessExit::current().unwrap();
    let arguments = ["--exact".into(), "install_handoff::tests::snapshot_child_fixture".into(), "--nocapture".into(), "--test-threads=1".into()];
    let child_pins = parent_pins.as_ref().unwrap().iter().map(|file| file.try_clone().unwrap()).collect();
    let mut transfer = Transfer::spawn_recorded(&snapshot.join("zabor-hybrid-private.exe"), &arguments, &original,
        &[&transport, &directory], child_pins, Some(&snapshot_fixture_environment(&snapshot, None, "parent-release-before-entry")), |_| {
            drop(pinned.take());
            drop(parent_pins.take());
            assert!(std::fs::write(snapshot.join("legal/runtime.fixture"), b"changed-while-suspended").is_err());
            assert!(std::fs::remove_file(snapshot.join(".private-admission.sig")).is_err());
            assert!(std::fs::rename(&snapshot, snapshot.with_extension("moved")).is_err());
            Ok(())
        }).unwrap();
    transfer.await_receipt(Duration::from_secs(15)).unwrap();
    transfer.cancel_and_wait(Duration::from_secs(15)).unwrap();
    assert_eq!(transfer.child.wait_success(Duration::ZERO), Ok(()));
    drop(transfer);
    std::fs::write(snapshot.join("legal/runtime.fixture"), b"released-after-exact-child-exit").unwrap();
    drop(transport);
    drop(directory);
    drop(original);
    root.close().unwrap();
}

#[test]
fn snapshot_parent_fixture() {
    let Some(root) = snapshot_fixture_root() else { return; };
    if std::env::var("ZABOR_UNIT_SNAPSHOT_MODE").unwrap() != "parent-fixture" { return; }
    let pins = snapshot_fixture_pins(&root);
    let transport = tempfile::tempfile_in(root.parent().unwrap()).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(root.parent().unwrap()).unwrap();
    let original = ProcessExit::current().unwrap();
    let ready = event().unwrap();
    let commit = event().unwrap();
    let cancel = event().unwrap();
    let mut handles = vec![duplicate(native(original.handle()), (PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE).0, true).unwrap(),
        duplicate(native(&ready), EVENT_MODIFY_STATE.0, true).unwrap(), duplicate(native(&commit), PROCESS_SYNCHRONIZE.0, true).unwrap(),
        duplicate(native(&cancel), PROCESS_SYNCHRONIZE.0, true).unwrap()];
    for file in [&transport, &directory].into_iter().chain(&pins) {
        handles.push(duplicate(HANDLE(file.as_raw_handle()), FILE_GENERIC_READ.0, true).unwrap());
    }
    let mapping = table::publish(&handles, 2, pins.len()).unwrap();
    let descriptor = format!("1:{}", mapping.as_raw_handle() as usize);
    handles.push(mapping);
    let mut size = 0;
    let _ = unsafe { InitializeProcThreadAttributeList(None, 1, None, &mut size) };
    let mut storage = vec![0_usize; size.div_ceil(std::mem::size_of::<usize>())];
    let list = LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast());
    unsafe { InitializeProcThreadAttributeList(Some(list), 1, None, &mut size) }.unwrap();
    let native_handles = handles.iter().map(native).collect::<Vec<_>>();
    let attributes = Attributes { storage };
    unsafe { UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, Some(native_handles.as_ptr().cast()),
        std::mem::size_of_val(native_handles.as_slice()), None, None) }.unwrap();
    let startup = STARTUPINFOEXW { StartupInfo: windows::Win32::System::Threading::STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOEXW>() as u32, ..Default::default() }, lpAttributeList: list };
    let image = root.join("zabor-hybrid-private.exe");
    let mut command = quote(image.as_os_str()).unwrap();
    for argument in ["--exact", "install_handoff::tests::snapshot_child_fixture", "--nocapture", "--test-threads=1"] {
        command.push(b' ' as u16);
        command.extend(quote(std::ffi::OsStr::new(argument)).unwrap());
    }
    command.push(0);
    let application = image.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let environment = snapshot_fixture_environment(&root, Some(&descriptor), "parent-exit-before-entry");
    let mut information = PROCESS_INFORMATION::default();
    unsafe { CreateProcessW(PCWSTR(application.as_ptr()), Some(PWSTR(command.as_mut_ptr())), None, None, true,
        EXTENDED_STARTUPINFO_PRESENT | windows::Win32::System::Threading::CREATE_SUSPENDED | windows::Win32::System::Threading::CREATE_UNICODE_ENVIRONMENT,
        Some(environment.as_ptr().cast()), PCWSTR::null(), &startup.StartupInfo, &mut information) }.unwrap();
    drop(attributes);
    let process = unsafe { OwnedHandle::from_raw_handle(information.hProcess.0) };
    let thread = unsafe { OwnedHandle::from_raw_handle(information.hThread.0) };
    let child = ProcessExit::from_handle(process).unwrap();
    let controller_id = std::env::var("ZABOR_UNIT_SNAPSHOT_CONTROLLER").unwrap().parse::<u32>().unwrap();
    let controller = unsafe { windows::Win32::System::Threading::OpenProcess(windows::Win32::System::Threading::PROCESS_DUP_HANDLE, false, controller_id) }.unwrap();
    let controller = unsafe { OwnedHandle::from_raw_handle(controller.0) };
    let mut release = HANDLE::default();
    let mut resume = HANDLE::default();
    unsafe { DuplicateHandle(GetCurrentProcess(), native(&commit), native(&controller), &mut release, EVENT_MODIFY_STATE.0, false, Default::default()) }.unwrap();
    unsafe { DuplicateHandle(GetCurrentProcess(), native(&thread), native(&controller), &mut resume, windows::Win32::System::Threading::THREAD_SUSPEND_RESUME.0, false, Default::default()) }.unwrap();
    std::fs::write(root.parent().unwrap().join("child-identity.fixture"), format!("{},{},{},{}", child.identity().process_id, child.identity().created_at, release.0 as usize, resume.0 as usize)).unwrap();
    std::mem::forget(transport);
    std::mem::forget(directory);
    std::mem::forget(pins);
    std::mem::forget(handles);
    std::process::exit(0);
}

#[test]
fn genuine_parent_process_exit_releases_its_handles_without_releasing_child_snapshot_pins() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-snapshot-parent-").tempdir().unwrap();
    let snapshot = create_snapshot_fixture(root.path());
    let child_environment = snapshot_fixture_environment(&snapshot, None, "parent-fixture");
    let mut command = std::process::Command::new("cmd.exe");
    command.args(["/d", "/c"]).arg(std::env::current_exe().unwrap())
        .args(["--exact", "install_handoff::tests::snapshot_parent_fixture", "--nocapture", "--test-threads=1"])
        .stdin(std::process::Stdio::null()).env("ZABOR_UNIT_SNAPSHOT_CONTROLLER", std::process::id().to_string());
    for entry in String::from_utf16(&child_environment).unwrap().split('\0').filter(|entry| !entry.is_empty()) {
        let (name, value) = entry.split_once('=').unwrap();
        if !name.is_empty() { command.env(name, value); }
    }
    let mut parent = command.spawn().unwrap();
    let parent_process = ProcessExit::capture(parent.id()).unwrap();
    parent_process.wait_success(Duration::from_secs(15)).unwrap();
    assert!(parent.wait().unwrap().success());
    let record = std::fs::read_to_string(root.path().join("child-identity.fixture")).unwrap();
    let values = record.split(',').map(|value| value.parse::<usize>().unwrap()).collect::<Vec<_>>();
    let release = unsafe { OwnedHandle::from_raw_handle(values[2] as *mut std::ffi::c_void) };
    let resume = unsafe { OwnedHandle::from_raw_handle(values[3] as *mut std::ffi::c_void) };
    let identity = crate::install_lease::ProcessIdentity { process_id: values[0] as u32, created_at: values[1] as u64, image: snapshot.join("zabor-hybrid-private.exe") };
    let child = ProcessExit::open(&identity).unwrap();
    assert_eq!(child.wait_exited(Duration::ZERO), Err("private-update-original-process-still-running"));
    assert!(std::fs::write(snapshot.join("legal/runtime.fixture"), b"changed-after-parent-exit-before-child-entry").is_err());
    assert!(std::fs::remove_file(snapshot.join(".private-admission.sig")).is_err());
    assert!(std::fs::rename(&snapshot, snapshot.with_extension("moved")).is_err());
    assert_eq!(unsafe { windows::Win32::System::Threading::ResumeThread(native(&resume)) }, 1);
    unsafe { SetEvent(native(&release)) }.unwrap();
    child.wait_success(Duration::from_secs(15)).unwrap();
    assert_eq!(std::fs::read(root.path().join("child-complete.fixture")).unwrap(), b"owned-parent-exit-and-retained-snapshot-not-admission");
    drop(child);
    drop(resume);
    drop(release);
    drop(parent_process);
    std::fs::write(snapshot.join("legal/runtime.fixture"), b"released-after-parent-and-child-exit").unwrap();
    root.close().unwrap();
}

#[test]
fn spawned_helper_enforces_dynamic_loading_mitigations_and_module_origin_audit() {
    let root = tempfile::Builder::new().prefix("zabor-hybrid-handoff-loader-").tempdir().unwrap();
    let snapshot = root.path().join("snapshot");
    crate::install_snapshot::create_owned_directory(&snapshot).unwrap();
    let image = snapshot.join("zabor-hybrid-private.exe");
    std::fs::copy(std::env::current_exe().unwrap(), &image).unwrap();
    let payload_path = root.path().join("not-executable.fixture");
    std::fs::write(&payload_path, b"retained-non-executable-test-payload").unwrap();
    let file = OpenOptions::new().read(true).share_mode(1).open(&payload_path).unwrap();
    let directory = OpenOptions::new().read(true).share_mode(3).custom_flags(0x02200000).open(&snapshot).unwrap();
    let sentinel = tempfile::tempfile_in(root.path()).unwrap();
    let original = ProcessExit::current().unwrap();
    let mut transfer = Transfer::spawn(&image, &[
        "--exact".into(), "install_handoff::tests::transport_fixture".into(), "--nocapture".into(), "--test-threads=1".into(),
    ], &original, &[&file, &directory], Some(&environment("loader-hardening", &sentinel))).unwrap();
    transfer.await_receipt(Duration::from_secs(15)).unwrap();
    transfer.cancel_and_wait(Duration::from_secs(15)).unwrap();
    transfer.child.wait_success(Duration::ZERO).unwrap();
    drop(transfer);
    drop(file);
    drop(directory);
    drop(sentinel);
    drop(original);
    root.close().unwrap();
}
