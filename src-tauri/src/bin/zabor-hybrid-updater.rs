#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::Duration;
use zabor_native::hybrid_update::{self, Manifest};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Handoff {
    current_version: String,
    manifest: Manifest,
    source_path: PathBuf,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    if arguments.as_slice() == ["--reset-hybrid-data"] { return hybrid_update::reset_local_data().map_err(Into::into); }
    if arguments.as_slice() == ["--close-installed-hybrid"] { return zabor_desktop_platform::install_lease::close_installed_hybrid().map_err(Into::into); }
    if arguments.as_slice() == ["--close-legacy-splash"] { return zabor_desktop_platform::install_lease::close_legacy_updater_splash().map_err(Into::into); }
    if arguments.as_slice() == ["--launch-installed"] { return zabor_desktop_platform::install_handoff::launch_installed_unelevated().map_err(Into::into); }
    let [route, descriptor] = arguments.as_slice() else { return Err("hybrid-update-helper-arguments-rejected".into()); };
    if route != "--hybrid-update-handoff" { return Err("hybrid-update-helper-arguments-rejected".into()); }
    let directory = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("hybrid-update-storage-rejected")?).join("zabor-desktop-hybrid/updater");
    if std::env::current_exe()? != directory.join("zabor-hybrid-updater.exe") { return Err("hybrid-update-helper-path-rejected".into()); }
    let _namespace = hybrid_update::pin_directory(&directory)?;
    let mut receipt = zabor_desktop_platform::install_handoff::Receipt::receive(descriptor)?;
    let expected = zabor_desktop_platform::install_handoff::hybrid_install_root()?.join("ZABOR.exe");
    if receipt.original().identity().image != expected || receipt.files().len() != 2 { return Err("hybrid-update-original-rejected".into()); }
    let mut raw = Vec::new();
    receipt.files()[1].seek(SeekFrom::Start(0))?;
    Read::by_ref(&mut receipt.files()[1]).take(32769).read_to_end(&mut raw)?;
    if raw.len() > 32768 { return Err("hybrid-update-handoff-rejected".into()); }
    let handoff: Handoff = serde_json::from_slice(&raw)?;
    handoff.manifest.validate(&handoff.current_version)?;
    if handoff.source_path.parent() != Some(directory.as_path()) || !handoff.source_path.file_name().and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("hybrid-update-") && name.ends_with(".exe")) { return Err("hybrid-update-handoff-rejected".into()); }
    hybrid_update::verify_file(&mut receipt.files()[0], &handoff.manifest)?;
    let source_identity = zabor_desktop_platform::install_lease::file_identity(&receipt.files()[0])?;
    receipt.acknowledge(Duration::from_secs(60))?;
    receipt.wait_original(Duration::from_secs(60))?;
    let mut setup = tempfile::Builder::new().prefix("hybrid-install-").suffix(".exe").tempfile_in(&directory)?;
    receipt.files()[0].seek(SeekFrom::Start(0))?;
    std::io::copy(&mut receipt.files()[0], setup.as_file_mut())?;
    setup.as_file().sync_all()?;
    hybrid_update::verify_file(setup.as_file_mut(), &handoff.manifest)?;
    let setup = setup.into_temp_path();
    let mut options = OpenOptions::new();
    { use std::os::windows::fs::OpenOptionsExt; options.read(true).share_mode(1).custom_flags(0x00200000); }
    let pinned: File = options.open(&setup)?;
    let exit_code = zabor_desktop_platform::install_handoff::run_elevated_installer(setup.as_ref(), "/UPDATE");
    drop(pinned);
    setup.close()?;
    drop(receipt);
    zabor_desktop_platform::install_transaction::delete_verified_file(&handoff.source_path, Some(source_identity))?;
    if exit_code? != 0 { return Err("hybrid-update-installation-failed".into()); }
    Ok(())
}

fn main() {
    let result = run();
    if let Ok(image) = std::env::current_exe() {
        let detached = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
            .map(|root| root.join("zabor-desktop-hybrid/updater/zabor-hybrid-updater.exe"));
        if detached.as_ref() == Some(&image) {
            let command = format!("\"for /L %i in (1,1,20) do @if exist \"{}\" (del /q \"{}\" >nul 2>nul & if exist \"{}\" ping -n 2 127.0.0.1 >nul)\"", image.display(), image.display(), image.display());
            let mut cleanup = std::process::Command::new("cmd.exe");
            { use std::os::windows::process::CommandExt; cleanup.creation_flags(0x08000000); }
            {
                use std::os::windows::process::CommandExt;
                let _ = cleanup.args(["/d", "/s", "/c"]).raw_arg(command).spawn();
            }
        }
    }
    if result.is_err() { std::process::exit(1); }
}
