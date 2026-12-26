fn main() {
    for variable in ["ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SEC1", "ZABOR_PRIVATE_UPDATE_PUBLIC_KEY_SHA256", "ZABOR_PRIVATE_UPDATE_FEED"] {
        println!("cargo:rerun-if-env-changed={variable}");
    }
    println!("cargo:rerun-if-changed=../.env");
    println!("cargo:rerun-if-changed=../scripts/hybrid/private-provisioning.mjs");
    println!("cargo:rerun-if-env-changed=TAURI_CONFIG");
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("private-provisioning-manifest-required"));
    let repository = manifest.parent().expect("private-provisioning-repository-required");
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("private-provisioning-build-output-required"))
        .join("private-update-provisioning.json");
    let private = std::env::var("TAURI_CONFIG").is_ok_and(|configuration| configuration.contains("com.zabor.hybrid-private"));
    let result = std::process::Command::new("node")
        .arg(repository.join("scripts/hybrid/private-provisioning.mjs"))
        .arg(repository).arg(&output).arg(if private { "required" } else { "optional" })
        .output().expect("private-provisioning-node-required");
    if !result.status.success() {
        panic!("private-provisioning-failed: existing public key, independent pin and HTTPS feed must be configured");
    }
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "probe_info",
            "window_action",
            "probe_start",
            "probe_frame",
            "probe_stop",
            "account_action",
            "account_events",
            "account_logout",
            "audio_action",
            "stream_state",
            "stream_interest",
            "stream_frame",
            "stream_close_view",
            "stream_volume",
            "stream_picker_list",
            "stream_picker_frame",
            "stream_picker_pause",
            "stream_capture",
            "rc_state",
            "rc_select",
            "rc_action",
            "rc_surface_hints",
            "rc_close_view",
            "desktop_state",
            "desktop_action",
            "desktop_window_close",
            "private_update_action",
            "standard_update_action",
            "export_diagnostic_buffer",
            "record_frontend_diagnostic",
            "open_logs_folder",
            "send_bug_report",
            "compress_gif_avatar",
        ]),
    ))
    .expect("hybrid prototype configuration failed");
}
