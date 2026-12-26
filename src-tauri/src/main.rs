#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::{ipc::Response, Emitter, Manager, State, WebviewUrl, WebviewWindow};
use video_mode::VideoMode;
use video_probe::{VideoContext, VideoProbe, VideoRequest};

#[cfg(feature = "account-bridge")]
mod account_bridge;
#[cfg(feature = "account-bridge")]
mod achievement_bridge;
#[cfg(feature = "account-bridge")]
mod achievement_profile_fixture;
#[cfg(feature = "account-bridge")]
mod audio_bridge;
#[cfg(feature = "account-bridge")]
mod desktop_bridge;
#[cfg(feature = "account-bridge")]
mod desktop_registry;
#[cfg(all(feature = "account-bridge", windows))]
mod desktop_native;
#[cfg(all(feature = "account-bridge", windows))]
mod desktop_runtime;
mod frame_packet;
#[cfg(feature = "receiver-probe")]
pub mod media_receiver_probe;
#[cfg(feature = "account-bridge")]
pub mod persistent_profile;
#[cfg(feature = "account-bridge")]
pub mod private_startup;
#[cfg(all(feature = "account-bridge", windows))]
mod private_admission;
#[cfg(all(feature = "account-bridge", windows))]
mod private_activation;
#[cfg(all(feature = "account-bridge", windows))]
mod private_migration;
#[cfg(all(feature = "account-bridge", windows))]
mod private_updater;
#[cfg(all(feature = "hybrid-standard", windows))]
mod standard_updater;
#[cfg(all(feature = "account-bridge", windows))]
mod private_helper;
#[cfg(feature = "receiver-probe")]
mod receiver_session;
mod video_mode;
mod video_probe;
#[cfg(feature = "account-bridge")]
mod voice_presentation;
#[cfg(feature = "account-bridge")]
mod stream_bridge;
#[cfg(feature = "account-bridge")]
mod stream_contract;
#[cfg(feature = "account-bridge")]
mod stream_dispatch;
#[cfg(feature = "account-bridge")]
mod stream_packet;
#[cfg(feature = "account-bridge")]
mod stream_picker;
#[cfg(feature = "account-bridge")]
mod stream_registry;
#[cfg(feature = "account-bridge")]
mod rc_bridge;
#[cfg(feature = "account-bridge")]
mod rc_contract;
#[cfg(feature = "account-bridge")]
mod rc_guard;
#[cfg(feature = "account-bridge")]
mod rc_host;
#[cfg(feature = "account-bridge")]
mod rc_native;
#[cfg(feature = "account-bridge")]
mod rc_registry;
#[cfg(feature = "account-bridge")]
mod rc_window;

#[cfg(all(feature = "account-bridge", windows))]
type PrivateAdmission = std::sync::Arc<private_admission::Admission>;
#[cfg(all(feature = "account-bridge", not(windows)))]
type PrivateAdmission = ();

#[derive(Clone, Default)]
struct AccountMode {
    audio: bool,
    persistent: bool,
    #[cfg(feature = "account-bridge")]
    private_native: bool,
    #[cfg(all(feature = "account-bridge", windows))]
    admission: Option<PrivateAdmission>,
    #[cfg(feature = "account-bridge")]
    bridge: Option<std::sync::Arc<account_bridge::Bridge>>,
}

#[derive(Clone, Default)]
struct UpdaterMode {
    #[cfg(all(feature = "account-bridge", windows))]
    runtime: Option<std::sync::Arc<private_updater::Runtime>>,
    #[cfg(all(feature = "hybrid-standard", windows))]
    standard: Option<std::sync::Arc<standard_updater::Runtime>>,
}

impl UpdaterMode {
    fn from_account(account: &AccountMode) -> Result<Self, String> {
        #[cfg(all(feature = "hybrid-standard", windows))]
        if account.private_native {
            let version = account.bridge.as_ref().ok_or("hybrid-update-account-required")?.admission_version().to_owned();
            return standard_updater::Runtime::installed(version).map(|standard| Self { standard: Some(standard), ..Default::default() }).map_err(String::from);
        }
        #[cfg(all(feature = "account-bridge", windows))]
        if account.private_native && !cfg!(feature = "hybrid-standard") {
            let bridge = account.bridge.as_ref().ok_or("private-update-original-profile-required")?;
            let profile = bridge.private_update_profile().ok_or("private-update-original-profile-required")?;
            let admission = account.admission.as_ref().ok_or("private-update-original-profile-required")?;
            let version = bridge.admission_version().to_owned();
            return private_updater::Runtime::installed(profile, version, admission.clone()).map(|runtime| Self { runtime: Some(runtime), ..Default::default() }).map_err(|error| error.to_string());
        }
        let _ = account;
        Ok(Self::default())
    }

    async fn shutdown(&self) -> Result<(), String> {
        #[cfg(all(feature = "hybrid-standard", windows))]
        if let Some(runtime) = &self.standard { runtime.close().await.map_err(String::from)?; }
        #[cfg(all(feature = "account-bridge", windows))]
        if let Some(runtime) = &self.runtime { runtime.close().await.map_err(|error| error.to_string())?; }
        Ok(())
    }
}

#[tauri::command]
async fn standard_update_action(window: WebviewWindow, mode: State<'_, UpdaterMode>, request: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(all(feature = "hybrid-standard", windows))]
    if let Some(runtime) = &mode.standard {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
        enum Request { Snapshot {}, Check {}, Download { version: String }, Cancel {}, Install {} }
        account_bridge::size(&request, 1024).map_err(|_| "hybrid-update-request-invalid")?;
        let request: Request = serde_json::from_value(request).map_err(|_| "hybrid-update-request-invalid")?;
        return match request {
            Request::Snapshot {} => serde_json::to_value(runtime.snapshot()).map_err(|_| "hybrid-update-state-unavailable".into()),
            Request::Check {} => runtime.check().await.map_err(|error| {
                zabor_native::flight_recorder::global().record(zabor_native::flight_recorder::DiagnosticEventKind::Updater, "standard_update_err", error);
                String::from(error)
            }),
            Request::Download { version } => runtime.download(&version).await.map_err(|error| {
                zabor_native::flight_recorder::global().record(zabor_native::flight_recorder::DiagnosticEventKind::Updater, "standard_update_err", error);
                String::from(error)
            }),
            Request::Cancel {} => runtime.cancel().await.map(|_| serde_json::json!(true)).map_err(|error| {
                zabor_native::flight_recorder::global().record(zabor_native::flight_recorder::DiagnosticEventKind::Updater, "standard_update_err", error);
                String::from(error)
            }),
            Request::Install {} => {
                let runtime = runtime.clone();
                let result = tokio::task::spawn_blocking(move || runtime.prepare_install()).await.map_err(|_| "hybrid-update-worker-failed")?.map_err(|error| {
                    zabor_native::flight_recorder::global().record(zabor_native::flight_recorder::DiagnosticEventKind::Updater, "standard_update_err", error);
                    String::from(error)
                })?;
                window.app_handle().state::<DesktopMode>().request_close(true);
                Ok(result)
            }
        };
    }
    let _ = (mode, request);
    Err("hybrid-update-installed-owner-required".into())
}

#[tauri::command]
async fn private_update_action(window: WebviewWindow, mode: State<'_, UpdaterMode>, request: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(all(feature = "account-bridge", windows))]
    if let Some(runtime) = &mode.runtime {
        #[derive(Deserialize)]
        #[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
        enum Request { Snapshot {}, Check {}, Download { version: String }, Cancel {}, Install {} }
        account_bridge::size(&request, 1024).map_err(|_| "private-update-request-invalid")?;
        let request: Request = serde_json::from_value(request).map_err(|_| "private-update-request-invalid")?;
        return match request {
            Request::Snapshot {} => serde_json::to_value(runtime.snapshot()).map_err(|_| "private-update-state-unavailable".into()),
            Request::Check {} => runtime.check().await.map_err(|error| error.to_string()),
            Request::Download { version } => runtime.download(&version).await.map_err(|error| error.to_string()),
            Request::Cancel {} => runtime.cancel().await.map(|_| serde_json::json!(true)).map_err(|error| error.to_string()),
            Request::Install {} => {
                let committed = runtime.prepare_install().map_err(|error| error.to_string())?;
                window.app_handle().state::<DesktopMode>().request_close(true);
                Ok(committed)
            }
        };
    }
    let _ = (mode, request);
    Err("private-update-original-installed-owner-required".into())
}

impl AccountMode {
    fn admit(enabled: bool, audio: bool) -> Result<Self, String> {
        if audio && !enabled {
            return Err("audio-fixture-requires-account-fixture".into());
        }
        if audio && !cfg!(feature = "neural-dsp") {
            return Err("audio-fixture-neural-dsp-feature-required".into());
        }
        if !enabled {
            return Ok(Self::default());
        }
        #[cfg(feature = "account-bridge")]
        {
            let endpoint = std::env::var("ZABOR_HYBRID_TEST_SERVER_URL")
                .map_err(|_| "account-fixture-endpoint-required")?;
            let bridge = account_bridge::Bridge::fixture(endpoint)
                .map_err(|_| "account-fixture-endpoint-required")?
                .with_audio(audio);
            Ok(Self {
                audio,
                persistent: false,
                private_native: false,
                #[cfg(windows)]
                admission: None,
                bridge: Some(std::sync::Arc::new(bridge)),
            })
        }
        #[cfg(not(feature = "account-bridge"))]
        Err("account-bridge-feature-required".into())
    }

    fn enabled(&self) -> bool {
        #[cfg(feature = "account-bridge")]
        {
            self.bridge.is_some()
        }
        #[cfg(not(feature = "account-bridge"))]
        {
            false
        }
    }

    #[cfg(feature = "account-bridge")]
    fn production(
        configuration: &private_startup::Configuration,
        owner: std::sync::Arc<persistent_profile::Ownership>,
        admission: Option<PrivateAdmission>,
    ) -> Result<Self, account_bridge::Error> {
        Ok(Self {
            audio: true,
            persistent: true,
            private_native: true,
            #[cfg(windows)]
            admission,
            bridge: Some(std::sync::Arc::new(account_bridge::Bridge::production(
                configuration,
                owner,
            )?)),
        })
    }

    fn initialize_startup(&self) -> Result<(), String> {
        #[cfg(feature = "account-bridge")]
        if self.private_native {
            let bridge = self
                .bridge
                .as_ref()
                .ok_or("native-session-startup-required")?;
            tauri::async_runtime::block_on(bridge.initialize_startup())
                .map_err(|_| "native-session-startup-unavailable")?;
        }
        Ok(())
    }

    fn bind_file_dialog_owner(&self, window: &WebviewWindow) -> Result<(), String> {
        #[cfg(feature = "account-bridge")]
        if let Some(bridge) = &self.bridge {
            let handle = window.hwnd().map_err(|_| "file-dialog-owner-unavailable")?;
            return bridge
                .bind_file_dialog_owner(handle.0 as usize)
                .map_err(|_| "file-dialog-owner-unavailable".into());
        }
        let _ = window;
        Ok(())
    }

    fn set_achievement_profile(&mut self, root: std::path::PathBuf) -> Result<(), String> {
        #[cfg(feature = "account-bridge")]
        if let Some(bridge) = self.bridge.as_mut().and_then(std::sync::Arc::get_mut) {
            return bridge
                .set_achievement_profile(root)
                .map_err(|_| "achievement-fixture-profile-unavailable".into());
        }
        let _ = root;
        Err("achievement-fixture-requires-account-fixture".into())
    }

    fn cancel(&self) {
        #[cfg(feature = "account-bridge")]
        if let Some(bridge) = &self.bridge {
            bridge.cancel();
        }
    }

    #[cfg(all(feature = "account-bridge", debug_assertions))]
    fn set_persistent_owner(
        &mut self,
        owner: std::sync::Arc<persistent_profile::Ownership>,
    ) -> Result<(), String> {
        let bridge = self
            .bridge
            .as_mut()
            .and_then(std::sync::Arc::get_mut)
            .ok_or("persistent-fixture-requires-account-fixture")?;
        bridge
            .set_persistent_owner(owner)
            .map_err(|_| "persistent-fixture-profile-unavailable")?;
        self.persistent = true;
        Ok(())
    }

    fn set_visible(&self, visible: bool) {
        #[cfg(feature = "account-bridge")]
        if let Some(bridge) = &self.bridge {
            bridge.set_visible(visible);
        }
        let _ = visible;
    }

    fn stream_fixture(&self) -> bool {
        #[cfg(feature = "account-bridge")]
        if let Some(bridge) = &self.bridge { return bridge.is_stream_fixture(); }
        false
    }

    #[cfg(all(feature = "account-bridge", feature = "receiver-probe", debug_assertions))]
    fn set_stream_fixture(&mut self, source: zabor_native::screen::ScreenSource) -> Result<(), String> {
        self.bridge.as_mut().and_then(std::sync::Arc::get_mut).ok_or("stream-fixture-owner-required")?
            .set_stream_fixture_source(source).map_err(|_| "stream-fixture-owner-required".into())
    }

    async fn shutdown(&self) -> Result<(), String> {
        #[cfg(feature = "account-bridge")]
        if let Some(bridge) = &self.bridge {
            bridge
                .shutdown()
                .await
                .map_err(|_| "account-cleanup-incomplete")?;
        }
        Ok(())
    }
}

fn account_denied() -> serde_json::Value {
    serde_json::json!({"code":"account-mode-disabled","key":"validation.connectionError","minutes":null})
}

#[derive(Clone, Default)]
struct DesktopMode {
    #[cfg(all(feature = "account-bridge", windows))]
    runtime: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<desktop_runtime::Runtime>>>,
}

impl DesktopMode {
    fn initialize(&self, account: &AccountMode, window: &WebviewWindow) -> Result<(), String> {
        #[cfg(all(feature = "account-bridge", windows))]
        if account.private_native {
            let bridge = account.bridge.as_ref().ok_or("desktop-original-owner-required")?;
            let runtime = desktop_runtime::Runtime::tauri(bridge.clone(), window.clone()).map_err(|error| error.to_string())?;
            self.runtime.set(runtime).map_err(|_| "desktop-already-initialized")?;
        }
        let _ = (account, window);
        Ok(())
    }

    fn request_close(&self, explicit: bool) -> bool {
        #[cfg(all(feature = "account-bridge", windows))]
        if let Some(runtime) = self.runtime.get() { runtime.request_close(explicit); return true; }
        let _ = explicit;
        false
    }

    async fn shutdown(&self) -> Result<(), String> {
        #[cfg(all(feature = "account-bridge", windows))]
        if let Some(runtime) = self.runtime.get() { runtime.shutdown().await.map_err(|error| error.to_string())?; }
        Ok(())
    }
}

#[tauri::command]
async fn desktop_state(window: WebviewWindow, mode: State<'_, DesktopMode>) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(all(feature = "account-bridge", windows))]
    if let Some(runtime) = mode.runtime.get() {
        return serde_json::to_value(runtime.state().await.map_err(|error| error.to_string())?).map_err(|_| "desktop-state-unavailable".into());
    }
    let _ = mode;
    Err("desktop-mode-disabled".into())
}

#[tauri::command]
async fn desktop_action(window: WebviewWindow, mode: State<'_, DesktopMode>, generation: u32, request: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(all(feature = "account-bridge", windows))]
    if let Some(runtime) = mode.runtime.get() {
        if request.get("kind").and_then(serde_json::Value::as_str) == Some("open-external")
            && !window.app_handle().state::<AccountMode>().private_native { return Err("desktop-mode-disabled".into()); }
        return serde_json::to_value(runtime.action(generation, request).await.map_err(|error| error.to_string())?).map_err(|_| "desktop-receipt-unavailable".into());
    }
    let _ = (mode, generation, request);
    Err("desktop-mode-disabled".into())
}

#[tauri::command]
async fn desktop_window_close(window: WebviewWindow, mode: State<'_, DesktopMode>, explicit: bool) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(all(feature = "account-bridge", windows))]
    if let Some(runtime) = mode.runtime.get() {
        return serde_json::to_value(runtime.close(explicit).await.map_err(|error| error.to_string())?).map_err(|_| "desktop-receipt-unavailable".into());
    }
    let _ = (mode, explicit);
    Err("desktop-mode-disabled".into())
}

#[tauri::command]
async fn account_action(
    window: WebviewWindow,
    mode: State<'_, AccountMode>,
    request: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    authorize(&window).map_err(|_| account_denied())?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        let action_kind = request.get("kind").and_then(serde_json::Value::as_str).unwrap_or("unknown").to_owned();
        return bridge
            .action(request)
            .await
            .map_err(|error| {
                let value = serde_json::to_value(error).unwrap_or_else(|_| account_denied());
                let code = value.get("code").and_then(serde_json::Value::as_str).unwrap_or("unknown");
                zabor_native::flight_recorder::global().record(
                    zabor_native::flight_recorder::DiagnosticEventKind::Hub,
                    "account_action_err",
                    &format!("kind={action_kind} code={code}"),
                );
                value
            });
    }
    let _ = (mode, request);
    Err(account_denied())
}

#[tauri::command]
async fn account_events(
    window: WebviewWindow,
    mode: State<'_, AccountMode>,
    generation: u32,
) -> Result<serde_json::Value, serde_json::Value> {
    authorize(&window).map_err(|_| account_denied())?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        return bridge
            .events(generation)
            .await
            .map_err(|error| serde_json::to_value(error).unwrap_or_else(|_| account_denied()));
    }
    let _ = (mode, generation);
    Err(account_denied())
}

#[tauri::command]
async fn account_logout(
    window: WebviewWindow,
    mode: State<'_, AccountMode>,
    desktop: State<'_, DesktopMode>,
) -> Result<serde_json::Value, serde_json::Value> {
    authorize(&window).map_err(|_| account_denied())?;
    #[cfg(all(feature = "account-bridge", windows))]
    if let Some(runtime) = desktop.runtime.get() { return runtime.logout().await.map_err(desktop_runtime::LogoutError::value); }
    let _ = desktop;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        return bridge
            .logout()
            .await
            .map_err(|error| serde_json::to_value(error).unwrap_or_else(|_| account_denied()));
    }
    let _ = mode;
    Err(account_denied())
}

#[tauri::command]
async fn audio_action(
    window: WebviewWindow,
    mode: State<'_, AccountMode>,
    generation: u32,
    request: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    authorize(&window).map_err(|_| account_denied())?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        return bridge
            .audio_action(generation, request)
            .await
            .map_err(|error| {
                let value = serde_json::to_value(error).unwrap_or_else(|_| account_denied());
                let code = value.get("code").and_then(serde_json::Value::as_str).unwrap_or("unknown");
                zabor_native::flight_recorder::global().record(
                    zabor_native::flight_recorder::DiagnosticEventKind::Audio,
                    "audio_action_err",
                    &format!("code={code}"),
                );
                value
            });
    }
    let _ = (mode, generation, request);
    Err(account_denied())
}

#[tauri::command]
async fn stream_state(window: WebviewWindow, mode: State<'_, AccountMode>, generation: Option<u32>, owner: Option<String>, context: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        let snapshot = match (generation, owner, context) {
            (Some(generation), Some(owner), None) => bridge.stream_state(generation, &owner).await,
            (None, None, Some(context)) => {
                account_bridge::size(&context, 16_384).map_err(|_| "invalid-native-stream-request")?;
                let context = serde_json::from_value(context).map_err(|_| "invalid-native-stream-request")?;
                bridge.stream_view_state(&context).await.map(Some)
            }
            _ => return Err("invalid-native-stream-request".into()),
        }.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_state_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(snapshot).map_err(|_| "native-stream-unavailable".into());
    }
    let _ = (mode, generation, owner, context);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_interest(window: WebviewWindow, mode: State<'_, AccountMode>, interest: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&interest, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let interest = serde_json::from_value(interest).map_err(|_| "invalid-native-stream-request")?;
        let receipt = bridge.stream_interest(interest).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_interest_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(receipt).map_err(|_| "native-stream-unavailable".into());
    }
    let _ = (mode, interest);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_frame(window: WebviewWindow, mode: State<'_, AccountMode>, request: serde_json::Value) -> Result<Response, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&request, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let request = serde_json::from_value(request).map_err(|_| "invalid-native-stream-request")?;
        return bridge.stream_frame(&request).map(Response::new).map_err(|error| error.code().to_owned());
    }
    let _ = (mode, request);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_close_view(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let context = serde_json::from_value(context).map_err(|_| "invalid-native-stream-request")?;
        bridge.stream_close(&context).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_close_view_err",
                code,
            );
            code.to_owned()
        })?;
        return Ok(serde_json::json!({"context": context, "cleanupComplete": true}));
    }
    let _ = (mode, context);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_volume(window: WebviewWindow, mode: State<'_, AccountMode>, request: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&request, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let request = serde_json::from_value(request).map_err(|_| "invalid-native-stream-request")?;
        let receipt = bridge.stream_volume(request).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_volume_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(receipt).map_err(|_| "native-stream-unavailable".into());
    }
    let _ = (mode, request);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_picker_list(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value, kind: String) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let context = serde_json::from_value(context).map_err(|_| "invalid-native-stream-request")?;
        let kind = serde_json::from_value(serde_json::json!(kind)).map_err(|_| "invalid-native-stream-request")?;
        let snapshot = bridge.stream_picker_list(&context, kind).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_picker_list_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(snapshot).map_err(|_| "native-stream-unavailable".into());
    }
    let _ = (mode, context, kind);
    Err("account-mode-disabled".into())
}

#[tauri::command]
fn stream_picker_frame(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value, source: String, after: u32) -> Result<Response, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "invalid-native-stream-request")?;
        if !stream_contract::valid_id(&source) { return Err("invalid-native-stream-request".into()); }
        let context = serde_json::from_value(context).map_err(|_| "invalid-native-stream-request")?;
        return bridge.stream_picker_frame(&context, &source, after).map(Response::new).map_err(|error| error.code().to_owned());
    }
    let _ = (mode, context, source, after);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_picker_pause(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let context = serde_json::from_value(context).map_err(|_| "invalid-native-stream-request")?;
        bridge.stream_picker_pause(&context).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_picker_pause_err",
                code,
            );
            code.to_owned()
        })?;
        return Ok(serde_json::json!({"context": context, "previewsStopped": true}));
    }
    let _ = (mode, context);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn stream_capture(window: WebviewWindow, mode: State<'_, AccountMode>, action: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&action, 16_384).map_err(|_| "invalid-native-stream-request")?;
        let action_summary = match action.get("kind").and_then(serde_json::Value::as_str) {
            Some("start") => format!(
                "kind=start quality={} audio={} rc={}",
                action.get("quality").and_then(serde_json::Value::as_str).unwrap_or("unknown"),
                action.get("includeAudio").and_then(serde_json::Value::as_bool).unwrap_or(false),
                action.get("allowRemoteControl").and_then(serde_json::Value::as_bool).unwrap_or(false),
            ),
            Some("stop") => "kind=stop".to_owned(),
            _ => "kind=other".to_owned(),
        };
        zabor_native::flight_recorder::global().record(
            zabor_native::flight_recorder::DiagnosticEventKind::Stream,
            "stream_capture_cmd",
            &action_summary,
        );
        let action = serde_json::from_value(action).map_err(|_| "invalid-native-stream-request")?;
        let receipt = bridge.stream_capture(action).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::Stream,
                "stream_capture_err",
                &format!("{action_summary} code={code}"),
            );
            code.to_owned()
        })?;
        return serde_json::to_value(receipt).map_err(|_| "native-stream-unavailable".into());
    }
    let _ = (mode, action);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn rc_state(window: WebviewWindow, mode: State<'_, AccountMode>, generation: Option<u32>, owner: Option<String>, context: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        let projection = match (generation, owner, context) {
            (Some(generation), Some(owner), None) if stream_contract::valid_id(&owner) => bridge.rc_state(generation, &owner).await,
            (None, None, Some(context)) => {
                account_bridge::size(&context, 16_384).map_err(|_| "rc-invalid")?;
                let context = serde_json::from_value(context).map_err(|_| "rc-invalid")?;
                bridge.rc_projection(&context).await.map(Some)
            }
            _ => return Err("rc-invalid".into()),
        }.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::RemoteControl,
                "rc_state_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(projection).map_err(|_| "rc-unavailable".into());
    }
    let _ = (mode, generation, owner, context);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn rc_select(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value, request: serde_json::Value, bounds: [f64; 4]) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "rc-invalid")?;
        account_bridge::size(&request, 16_384).map_err(|_| "rc-invalid")?;
        let context = serde_json::from_value(context).map_err(|_| "rc-invalid")?;
        let request = serde_json::from_value(request).map_err(|_| "rc-invalid")?;
        let reference = bridge.rc_select(&context, &request, bounds).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::RemoteControl,
                "rc_select_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(reference).map_err(|_| "rc-unavailable".into());
    }
    let _ = (mode, context, request, bounds);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn rc_action(window: WebviewWindow, mode: State<'_, AccountMode>, action: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&action, 16_384).map_err(|_| "rc-invalid")?;
        let action = serde_json::from_value(action).map_err(|_| "rc-invalid")?;
        let receipt = bridge.rc_action(action).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::RemoteControl,
                "rc_action_err",
                code,
            );
            code.to_owned()
        })?;
        return serde_json::to_value(receipt).map_err(|_| "rc-unavailable".into());
    }
    let _ = (mode, action);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn rc_surface_hints(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value, source_handle: String, bounds: [f64; 4], blocked: bool) -> Result<(), String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "rc-invalid")?;
        if !rc_guard::opaque(&source_handle) { return Err("rc-invalid".into()); }
        let context = serde_json::from_value(context).map_err(|_| "rc-invalid")?;
        return bridge.rc_surface_hints(&context, source_handle, bounds, blocked).await.map_err(|error| error.code().to_owned());
    }
    let _ = (mode, context, source_handle, bounds, blocked);
    Err("account-mode-disabled".into())
}

#[tauri::command]
async fn rc_close_view(window: WebviewWindow, mode: State<'_, AccountMode>, context: serde_json::Value) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if let Some(bridge) = &mode.bridge {
        account_bridge::size(&context, 16_384).map_err(|_| "rc-invalid")?;
        let context = serde_json::from_value(context).map_err(|_| "rc-invalid")?;
        bridge.rc_close(&context).await.map_err(|error| {
            let code = error.code();
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::RemoteControl,
                "rc_close_view_err",
                code,
            );
            code.to_owned()
        })?;
        return Ok(serde_json::json!({"context": context, "cleanupComplete": true}));
    }
    let _ = (mode, context);
    Err("account-mode-disabled".into())
}

fn local_url(url: &tauri::Url) -> bool {
    if cfg!(debug_assertions) {
        if let Ok(developer) = std::env::var("ZABOR_HYBRID_DEV_URL") {
            if let Ok(developer) = tauri::Url::parse(&developer) {
                if url.scheme() == developer.scheme()
                    && url.host_str() == developer.host_str()
                    && url.port() == developer.port()
                    && url.username().is_empty()
                    && url.password().is_none()
                {
                    return true;
                }
            }
        }
    }
    url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            (url.scheme(), url.host_str()),
            ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
        )
}

fn authorize(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" || !local_url(&window.url().map_err(|_| "window-url-unavailable")?)
    {
        return Err("forbidden-window".into());
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeInfo {
    protocol: u32,
    mode: &'static str,
    version: String,
    maximized: bool,
    minimized: bool,
    video_frames: u64,
    video_source: &'static str,
    account_fixture: bool,
    persistent_fixture: bool,
    audio_fixture: bool,
    stream_fixture: bool,
    neural_dsp: bool,
    #[cfg(feature = "receiver-probe")]
    receiver_stats: Option<receiver_session::ReceiverStats>,
}

#[cfg(feature = "account-bridge")]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PrivateInfo {
    protocol: u32,
    mode: &'static str,
    version: String,
    maximized: bool,
    minimized: bool,
    runtime_info: private_startup::RuntimeInfo,
    #[cfg(windows)]
    desktop: desktop_runtime::Metadata,
}

#[derive(Serialize)]
#[serde(untagged)]
enum ShellInfo {
    Prototype(ProbeInfo),
    #[cfg(feature = "account-bridge")]
    Private(PrivateInfo),
}

fn resolve_logs_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    if let Some(dir) = zabor_native::flight_recorder::global().log_dir() {
        return Ok(dir);
    }
    app.path()
        .app_local_data_dir()
        .map(|root| root.join("logs"))
        .map_err(|_| "diagnostics-path-unavailable".to_owned())
}

#[tauri::command]
fn export_diagnostic_buffer(window: WebviewWindow, app: tauri::AppHandle) -> Result<String, String> {
    authorize(&window)?;
    let dir = resolve_logs_dir(&app)?;
    let path = zabor_native::flight_recorder::global()
        .export_to_file(&dir)
        .map_err(|_| "diagnostics-write-failed".to_owned())?;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
fn record_frontend_diagnostic(
    window: WebviewWindow,
    kind: String,
    code: String,
    detail: String,
) -> Result<(), String> {
    authorize(&window)?;
    if kind.len() > 32 || code.len() > 64 || detail.len() > 512 {
        return Err("diagnostics-payload-too-large".into());
    }
    let mapped = match kind.as_str() {
        "stream" => zabor_native::flight_recorder::DiagnosticEventKind::Stream,
        "rc" => zabor_native::flight_recorder::DiagnosticEventKind::RemoteControl,
        "signalr" => zabor_native::flight_recorder::DiagnosticEventKind::Hub,
        "hub" => zabor_native::flight_recorder::DiagnosticEventKind::Hub,
        "audio" => zabor_native::flight_recorder::DiagnosticEventKind::Audio,
        "voice" => zabor_native::flight_recorder::DiagnosticEventKind::Voice,
        "updater" => zabor_native::flight_recorder::DiagnosticEventKind::Updater,
        "auth" => zabor_native::flight_recorder::DiagnosticEventKind::Auth,
        "chat" => zabor_native::flight_recorder::DiagnosticEventKind::Chat,
        _ => zabor_native::flight_recorder::DiagnosticEventKind::Frontend,
    };
    zabor_native::flight_recorder::global().record(mapped, &code, &detail);
    Ok(())
}

#[tauri::command]
fn open_logs_folder(window: WebviewWindow, app: tauri::AppHandle) -> Result<String, String> {
    authorize(&window)?;
    let dir = resolve_logs_dir(&app)?;
    std::fs::create_dir_all(&dir).map_err(|_| "diagnostics-path-unavailable".to_owned())?;
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
    }
    Ok(dir.to_string_lossy().into_owned())
}

#[tauri::command]
async fn compress_gif_avatar(
    window: WebviewWindow,
    data_url: String,
) -> Result<String, String> {
    authorize(&window)?;
    tokio::task::spawn_blocking(move || {
        zabor_native::avatar_compress::compress_gif_data_url(&data_url).map_err(String::from)
    })
    .await
    .map_err(|_| "avatar-compress-failed".to_owned())?
}

#[tauri::command]
async fn send_bug_report(
    window: WebviewWindow,
    account: State<'_, AccountMode>,
    note: Option<String>,
) -> Result<serde_json::Value, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    let (endpoint, version) = {
        let Some(bridge) = account.bridge.as_ref() else {
            return Err("bug-report-unavailable".into());
        };
        (bridge.endpoint().to_owned(), bridge.admission_version().to_owned())
    };
    #[cfg(not(feature = "account-bridge"))]
    {
        let _ = (account, note);
        return Err("bug-report-unavailable".into());
    }
    #[cfg(feature = "account-bridge")]
    {
        let issue_number = zabor_native::flight_recorder::submit_bug_report(
            &endpoint,
            &version,
            note.as_deref(),
        )
        .await
        .map_err(String::from)?;
        Ok(serde_json::json!({
            "ok": true,
            "issueNumber": issue_number,
        }))
    }
}

#[tauri::command]
fn probe_info(
    window: WebviewWindow,
    state: State<'_, Mutex<VideoProbe>>,
    mode: State<'_, VideoMode>,
    account: State<'_, AccountMode>,
    desktop: State<'_, DesktopMode>,
) -> Result<ShellInfo, String> {
    authorize(&window)?;
    #[cfg(feature = "account-bridge")]
    if account.private_native {
        return Ok(ShellInfo::Private(PrivateInfo {
            protocol: 1,
            mode: private_startup::RUNTIME_KIND,
            version: account.bridge.as_ref().ok_or("private-admission-original-owner-required")?.admission_version().to_owned(),
            maximized: window
                .is_maximized()
                .map_err(|_| "window-state-unavailable")?,
            minimized: window
                .is_minimized()
                .map_err(|_| "window-state-unavailable")?,
            runtime_info: private_startup::RuntimeInfo::production(),
            #[cfg(windows)]
            desktop: desktop.runtime.get().ok_or("desktop-original-owner-required")?.metadata().map_err(|error| error.to_string())?,
        }));
    }
    let mut video_frames = state
        .lock()
        .map_err(|_| "video-state-unavailable")?
        .frames_delivered();
    let _ = desktop;
    #[cfg(feature = "receiver-probe")]
    if let Some(receiver) = &mode.receiver {
        video_frames = receiver.frames();
    }
    let _ = &mut video_frames;
    Ok(ShellInfo::Prototype(ProbeInfo {
        protocol: 1,
        mode: "ui-prototype",
        version: window.app_handle().package_info().version.to_string(),
        maximized: window
            .is_maximized()
            .map_err(|_| "window-state-unavailable")?,
        minimized: window
            .is_minimized()
            .map_err(|_| "window-state-unavailable")?,
        video_frames,
        video_source: mode.source(),
        account_fixture: account.enabled(),
        persistent_fixture: account.persistent,
        audio_fixture: account.audio,
        stream_fixture: account.stream_fixture(),
        neural_dsp: cfg!(feature = "neural-dsp"),
        #[cfg(feature = "receiver-probe")]
        receiver_stats: mode
            .receiver
            .as_ref()
            .map(|receiver| receiver.stats())
            .transpose()
            .map_err(String::from)?,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum WindowAction {
    Minimize,
    ToggleMaximize,
    Close,
    Drag,
    Resize,
    FixtureFocus,
}

fn probe_window_size(
    width: Option<u32>,
    height: Option<u32>,
) -> Result<tauri::LogicalSize<u32>, String> {
    match (width, height) {
        (Some(width @ 800..=2048), Some(height @ 600..=1440)) => {
            Ok(tauri::LogicalSize::new(width, height))
        }
        _ => Err("invalid-window-size".into()),
    }
}

#[derive(Default)]
struct WindowLifecycle {
    destroyed: std::sync::atomic::AtomicBool,
    closing: std::sync::atomic::AtomicBool,
    completion: Mutex<Option<Result<(), String>>>,
    #[cfg(windows)]
    temporary_browser: std::sync::OnceLock<Result<zabor_desktop_platform::install_lease::ProcessExit, &'static str>>,
}

fn remove_temporary_profile_before(
    root: &std::path::Path,
    deadline: std::time::Instant,
) -> Result<(), String> {
    loop {
        match std::fs::remove_dir_all(root) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error)
                if matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145))
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => return Err(error.to_string()),
        }
    }
}

async fn finish_window_close(
    video: VideoMode,
    account: AccountMode,
    destroyed: bool,
) -> Result<(), String> {
    let media = video.shutdown().await;
    let account = account.shutdown().await;
    media?;
    account?;
    if !destroyed {
        return Err("webview-window-destruction-not-observed".into());
    }
    Ok(())
}

#[tauri::command]
fn window_action(
    window: WebviewWindow,
    action: WindowAction,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<bool, String> {
    authorize(&window)?;
    match action {
        WindowAction::Minimize => window.minimize(),
        WindowAction::ToggleMaximize => {
            if window
                .is_maximized()
                .map_err(|_| "window-state-unavailable")?
            {
                window.unmaximize()
            } else {
                window.maximize()
            }
        }
        WindowAction::Close => window.close(),
        WindowAction::Drag => window.start_dragging(),
        WindowAction::Resize => window.set_size(probe_window_size(width, height)?),
        WindowAction::FixtureFocus => {
            if !cfg!(debug_assertions) || !window.app_handle().state::<AccountMode>().stream_fixture() { return Err("exact-owned-stream-fixture-required".into()); }
            window.unminimize().map_err(|_| "owned-fixture-focus-failed")?;
            window.show().map_err(|_| "owned-fixture-focus-failed")?;
            window.set_focus()
        }
    }
    .map_err(|_| "window-action-failed")?;
    window
        .is_maximized()
        .map_err(|_| "window-state-unavailable".into())
}

#[tauri::command]
async fn probe_start(
    window: WebviewWindow,
    state: State<'_, Mutex<VideoProbe>>,
    mode: State<'_, VideoMode>,
    account: State<'_, AccountMode>,
    width: u32,
    height: u32,
) -> Result<VideoContext, String> {
    authorize(&window)?;
    if account.enabled() {
        return Err("account-mode-media-unavailable".into());
    }
    #[cfg(feature = "receiver-probe")]
    if let Some(receiver) = &mode.receiver {
        return receiver.start(width, height).await.map_err(String::from);
    }
    let _ = mode;
    state
        .lock()
        .map_err(|_| "video-state-unavailable")?
        .start(width, height)
        .map_err(Into::into)
}

#[tauri::command(async)]
fn probe_frame(
    window: WebviewWindow,
    state: State<'_, Mutex<VideoProbe>>,
    mode: State<'_, VideoMode>,
    account: State<'_, AccountMode>,
    request: VideoRequest,
) -> Result<Response, String> {
    authorize(&window)?;
    if account.enabled() {
        return Err("account-mode-media-unavailable".into());
    }
    #[cfg(feature = "receiver-probe")]
    if let Some(receiver) = &mode.receiver {
        return receiver
            .frame(request)
            .map(Response::new)
            .map_err(String::from);
    }
    let _ = mode;
    let bytes = state
        .lock()
        .map_err(|_| "video-state-unavailable")?
        .frame(request)
        .map_err(String::from)?;
    Ok(Response::new(bytes))
}

#[tauri::command]
async fn probe_stop(
    window: WebviewWindow,
    state: State<'_, Mutex<VideoProbe>>,
    mode: State<'_, VideoMode>,
    account: State<'_, AccountMode>,
    generation: u32,
) -> Result<(), String> {
    authorize(&window)?;
    if account.enabled() {
        return Err("account-mode-media-unavailable".into());
    }
    #[cfg(feature = "receiver-probe")]
    if let Some(receiver) = &mode.receiver {
        return receiver.stop(generation).await.map_err(String::from);
    }
    let _ = mode;
    state
        .lock()
        .map_err(|_| "video-state-unavailable")?
        .stop(generation)
        .map_err(Into::into)
}

#[cfg(feature = "account-bridge")]
#[cfg(feature = "hybrid-standard")]
fn run_hybrid(route: private_startup::Route) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    let _installation_lease = zabor_desktop_platform::install_lease::InstallLease::hybrid_client()?;
    let configuration = private_startup::Configuration::production()?;
    let owner = std::sync::Arc::new(configuration.open_owner()?);
    run_private_owner(&configuration, owner, None, route == private_startup::Route::Minimized)
}

#[cfg(feature = "account-bridge")]
fn run_private(route: private_startup::Route) -> Result<(), Box<dyn std::error::Error>> {
    if route == private_startup::Route::Help {
        #[cfg(not(feature = "hybrid-standard"))]
        println!(
            "zabor hybrid private: [--minimized] | --help\nRequires the authenticated private installation and current-user protected client admission."
        );
        #[cfg(feature = "hybrid-standard")]
        println!("zabor hybrid: [--minimized] | --help\nUses the standard server API and a separate hybrid profile; no private activation is required.");
        return Ok(());
    }
    #[cfg(feature = "hybrid-standard")]
    return run_hybrid(route);
    #[cfg(not(feature = "hybrid-standard"))]
    {
    let configuration = private_startup::Configuration::production()?;
    #[cfg(windows)]
    let admission = std::sync::Arc::new(private_admission::Admission::current(&configuration.version()?)?);
    #[cfg(windows)]
    if admission.version() != configuration.version()? { return Err("private-install-version-mismatch".into()); }
    #[cfg(windows)]
    private_activation::ensure(admission.as_ref(), route == private_startup::Route::App)?;
    #[cfg(windows)]
    route.require_runtime(Some(admission.as_ref()))?;
    #[cfg(not(windows))]
    route.require_runtime()?;
    #[cfg(windows)]
    let owner = std::sync::Arc::new(configuration.open_owner()?);
    #[cfg(windows)]
    return run_private_owner(&configuration, owner, Some(admission), route == private_startup::Route::Minimized);
    #[cfg(not(windows))]
    {
        let owner = std::sync::Arc::new(configuration.open_owner()?);
        run_private_owner(&configuration, owner, None, route == private_startup::Route::Minimized)
    }
    }
}

#[cfg(all(feature = "account-bridge", windows))]
fn run_private_migration(arguments: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let configuration = private_startup::Configuration::production()?;
    let admission = std::sync::Arc::new(private_admission::Admission::current(&configuration.version()?)?);
    if admission.version() != configuration.version()? {
        return Err("private-install-version-mismatch".into());
    }
    let Some(profile) = private_migration::run(arguments, &configuration, admission.as_ref())? else {
        return Ok(());
    };
    let owner = std::sync::Arc::new(persistent_profile::Ownership::adopt(
        profile,
        configuration.webview_root(),
    )?);
    run_private_owner(&configuration, owner, Some(admission), false)
}

#[cfg(feature = "account-bridge")]
fn run_private_owner(
    configuration: &private_startup::Configuration,
    owner: std::sync::Arc<persistent_profile::Ownership>,
    admission: Option<PrivateAdmission>,
    minimized: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let data = owner.webview_root().to_path_buf();
    #[cfg(windows)]
    let account = AccountMode::production(configuration, owner, admission)
        .map_err(|_| "private-hybrid-native-owner-unavailable")?;
    #[cfg(not(windows))]
    let account = AccountMode::production(configuration, owner, None)
        .map_err(|_| "private-hybrid-native-owner-unavailable")?;
    run_window(
        account,
        VideoMode::default(),
        data,
        "index.html".into(),
        None,
        minimized,
    )
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(feature = "hybrid-standard")]
    if !arguments.iter().any(|argument| argument == "--ui-prototype") {
        return run_private(private_startup::Route::parse(&arguments)?);
    }
    #[cfg(all(feature = "account-bridge", windows))]
    if private_activation::is_command(&arguments) {
        return private_activation::run(&arguments);
    }
    #[cfg(all(feature = "account-bridge", windows))]
    if arguments.first().is_some_and(|argument| argument == "--private-update-health") {
        return private_helper::run_health(&arguments);
    }
    #[cfg(all(feature = "account-bridge", windows))]
    if arguments.iter().any(|argument| argument == "--private-update-handoff") {
        return private_helper::run(&arguments);
    }
    #[cfg(all(feature = "account-bridge", windows))]
    if private_migration::is_command(&arguments) {
        return run_private_migration(&arguments);
    }
    if !arguments
        .iter()
        .any(|argument| argument == "--ui-prototype")
    {
        #[cfg(feature = "account-bridge")]
        {
            let route = private_startup::Route::parse(&arguments)?;
            return run_private(route);
        }
        #[cfg(not(feature = "account-bridge"))]
        return Err("private-hybrid-account-bridge-feature-required".into());
    }
    if !cfg!(debug_assertions)
        || !arguments
            .iter()
            .any(|argument| argument == "--ui-prototype")
    {
        return Err("only explicit debug --ui-prototype startup is implemented".into());
    }
    let mut screen = "workspace";
    let mut receiver = false;
    let mut account_fixture = false;
    let mut audio_fixture = false;
    let mut achievement_fixture = false;
    let mut persistent_fixture = false;
    let mut stream_fixture = false;
    let mut receiver_arguments = Vec::new();
    for argument in &arguments {
        if let Some(value) = argument.strip_prefix("--screen=") {
            if !matches!(value, "login" | "workspace" | "video" | "video-layout") {
                return Err("invalid prototype screen".into());
            }
            screen = value;
        } else if argument == "--receiver-probe" && !receiver {
            receiver = true;
        } else if argument == "--account-fixture" && !account_fixture {
            account_fixture = true;
        } else if argument == "--audio-fixture" && !audio_fixture {
            audio_fixture = true;
        } else if argument == "--achievement-fixture" && !achievement_fixture {
            achievement_fixture = true;
        } else if argument == "--persistent-fixture" && !persistent_fixture {
            persistent_fixture = true;
        } else if argument == "--stream-fixture" && !stream_fixture {
            stream_fixture = true;
        } else if argument.starts_with("--fixture-window=")
            || argument.starts_with("--fixture-title=")
        {
            receiver_arguments.push(argument.clone());
        } else if argument != "--ui-prototype" {
            return Err("unknown prototype argument".into());
        }
    }
    if !receiver && !stream_fixture && !receiver_arguments.is_empty() {
        return Err("receiver admission required".into());
    }
    if account_fixture && (screen != "login" || receiver) {
        return Err("account fixture requires an isolated login screen".into());
    }
    if achievement_fixture && !account_fixture {
        return Err("achievement-fixture-requires-account-fixture".into());
    }
    if persistent_fixture && (!account_fixture || achievement_fixture || audio_fixture || receiver)
    {
        return Err("persistent-fixture-requires-isolated-account-fixture".into());
    }
    if stream_fixture && (!account_fixture || !audio_fixture || screen != "login" || receiver || persistent_fixture || achievement_fixture) {
        return Err("stream-fixture-requires-isolated-audio-account".into());
    }
    let mut account_mode = AccountMode::admit(account_fixture, audio_fixture)?;
    if stream_fixture {
        #[cfg(all(feature = "account-bridge", feature = "receiver-probe", debug_assertions))]
        account_mode.set_stream_fixture(media_receiver_probe::Configuration::receiver(receiver_arguments.clone())?.source()?)?;
        #[cfg(not(all(feature = "account-bridge", feature = "receiver-probe", debug_assertions)))]
        return Err("stream-fixture-debug-receiver-account-features-required".into());
    }
    let mut video_mode = VideoMode::default();
    if receiver {
        if screen != "video-layout" {
            return Err("receiver requires video-layout screen".into());
        }
        #[cfg(feature = "receiver-probe")]
        {
            video_mode.receiver =
                Some(std::sync::Arc::new(receiver_session::ReceiverSession::new(
                    media_receiver_probe::Configuration::receiver(receiver_arguments)?,
                )));
        }
        #[cfg(not(feature = "receiver-probe"))]
        return Err("receiver-probe feature required".into());
    }
    let _ = &mut video_mode;
    let temp_root = std::path::PathBuf::from(
        std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA unavailable")?,
    )
    .join("Temp");
    let profile_prefix = if account_fixture {
        let id =
            std::env::var("ZABOR_HYBRID_FIXTURE_ID").map_err(|_| "account-fixture-id-required")?;
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("account-fixture-id-required".into());
        }
        format!("zabor-hybrid-account-{id}-")
    } else {
        "zabor-hybrid-probe-".into()
    };
    #[cfg(all(feature = "account-bridge", debug_assertions))]
    let persistent_owner = if persistent_fixture {
        let id =
            std::env::var("ZABOR_HYBRID_FIXTURE_ID").map_err(|_| "account-fixture-id-required")?;
        let owner = std::sync::Arc::new(persistent_profile::Ownership::fixture(&id)?);
        account_mode.set_persistent_owner(owner.clone())?;
        Some(owner)
    } else {
        None
    };
    #[cfg(not(all(feature = "account-bridge", debug_assertions)))]
    if persistent_fixture {
        return Err("persistent-fixture-debug-account-feature-required".into());
    }
    let profile = if persistent_fixture {
        None
    } else {
        Some(
            tempfile::Builder::new()
                .prefix(&profile_prefix)
                .tempdir_in(temp_root)?,
        )
    };
    #[cfg(all(feature = "account-bridge", debug_assertions))]
    let data = persistent_owner
        .as_ref()
        .map(|owner| owner.webview_root().to_path_buf())
        .or_else(|| profile.as_ref().map(|profile| profile.path().to_path_buf()))
        .ok_or("webview-profile-required")?;
    #[cfg(not(all(feature = "account-bridge", debug_assertions)))]
    let data = profile
        .as_ref()
        .ok_or("webview-profile-required")?
        .path()
        .to_path_buf();
    if achievement_fixture {
        account_mode.set_achievement_profile(data.join("native-achievements-fixture"))?;
    }
    let url = format!("index.html?screen={screen}");
    run_window(account_mode, video_mode, data, url, profile, false)
}

fn run_window(
    account_mode: AccountMode,
    video_mode: VideoMode,
    data: std::path::PathBuf,
    url: String,
    profile: Option<tempfile::TempDir>,
    minimized: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let lifecycle = std::sync::Arc::new(WindowLifecycle::default());
    if let Some(profile) = profile {
        #[cfg(windows)]
        {
            let webview_lifecycle = lifecycle.clone();
            std::thread::Builder::new().name("temporary-webview".into()).spawn(move || {
                run_webview_window(account_mode, video_mode, data, url, minimized, true, webview_lifecycle)
                    .map_err(|error| error.to_string())
            })?.join().map_err(|_| "temporary-webview-thread-failed")??;
        }
        #[cfg(not(windows))]
        run_webview_window(account_mode, video_mode, data, url, minimized, true, lifecycle.clone())?;

        let profile_path = profile.keep();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        #[cfg(windows)]
        lifecycle
            .temporary_browser
            .get()
            .ok_or("temporary-webview-process-not-observed")?
            .as_ref()
            .map_err(|error| *error)?
            .wait_exited(deadline.saturating_duration_since(std::time::Instant::now()))?;
        remove_temporary_profile_before(&profile_path, deadline)?;
        return Ok(());
    }
    run_webview_window(account_mode, video_mode, data, url, minimized, false, lifecycle)
}

fn run_webview_window(
    account_mode: AccountMode,
    video_mode: VideoMode,
    data: std::path::PathBuf,
    url: String,
    minimized: bool,
    temporary_profile: bool,
    lifecycle: std::sync::Arc<WindowLifecycle>,
) -> Result<(), Box<dyn std::error::Error>> {
    let window_lifecycle = lifecycle.clone();
    #[cfg(windows)]
    let temporary_profile_lifecycle = temporary_profile.then(|| lifecycle.clone());
    #[cfg(all(feature = "account-bridge", windows))]
    let updater_lifecycle = std::sync::Arc::downgrade(&lifecycle);
    let desktop_mode = DesktopMode::default();
    let updater_mode = UpdaterMode::from_account(&account_mode)?;
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = if temporary_profile { builder.any_thread() } else { builder };
    let application = builder
        .manage(Mutex::new(VideoProbe::default()))
        .manage(video_mode.clone())
        .manage(account_mode.clone())
        .manage(desktop_mode.clone())
        .manage(updater_mode.clone())
        .on_window_event(move |window, event| {
            #[cfg(feature = "account-bridge")]
            if window.label() == "main" {
                if let tauri::WindowEvent::DragDrop(event) = event {
                    if let Some(bridge) = &window.state::<AccountMode>().bridge {
                        use tauri::DragDropEvent;
                        let (kind, position, selection) = match event {
                            DragDropEvent::Enter { paths, position } if !paths.is_empty() =>
                                ("over", Some(position), None),
                            DragDropEvent::Over { position } => ("over", Some(position), None),
                            DragDropEvent::Drop { paths, position } => ("drop", Some(position), bridge.window_drop(paths)),
                            _ => ("leave", None, None),
                        };
                        let _ = window.emit_to("main", "hybrid-chat-file-drop", serde_json::json!({
                            "kind": kind, "position": position, "selection": selection,
                        }));
                    }
                }
            }
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if window.app_handle().state::<DesktopMode>().request_close(false) { api.prevent_close(); return; }
                }
            }
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed
                )
            {
                window.app_handle().state::<VideoMode>().cancel();
                window.app_handle().state::<AccountMode>().cancel();
            }
            if temporary_profile && window.label() == "main"
                && matches!(event, tauri::WindowEvent::CloseRequested { .. })
            {
                if let Some(webview) = window.webviews().into_iter().find(|webview| webview.label() == "main") {
                    let _ = webview.close();
                }
            }
            if window.label() == "main"
                && matches!(
                    event,
                    tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_)
                )
            {
                if let Ok(minimized) = window.is_minimized() {
                    let visible = window.is_visible().unwrap_or(false) && !minimized;
                    window
                        .app_handle()
                        .state::<VideoMode>()
                        .set_visible(!minimized);
                    window
                        .app_handle()
                        .state::<AccountMode>()
                        .set_visible(visible);
                    let _ = window.emit_to("main", "probe-window-minimized", minimized);
                    let _ = window.emit_to("main", "probe-window-hidden", !visible);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            probe_info,
            window_action,
            probe_start,
            probe_frame,
            probe_stop,
            account_action,
            account_events,
            account_logout,
            audio_action,
            stream_state,
            stream_interest,
            stream_frame,
            stream_close_view,
            stream_volume,
            stream_picker_list,
            stream_picker_frame,
            stream_picker_pause,
            stream_capture,
            rc_state,
            rc_select,
            rc_action,
            rc_surface_hints,
            rc_close_view,
            desktop_state,
            desktop_action,
            desktop_window_close,
            private_update_action,
            standard_update_action,
            export_diagnostic_buffer,
            record_frontend_diagnostic,
            open_logs_folder,
            send_bug_report,
            compress_gif_avatar
        ])
        .setup(move |app| {
            let mut config = app.config().app.windows[0].clone();
            config.url = WebviewUrl::App(url.into());
            let window = tauri::WebviewWindowBuilder::from_config(app.handle(), &config)?
                .devtools(cfg!(debug_assertions))
                .additional_browser_args("--autoplay-policy=no-user-gesture-required")
                .data_directory(data)
                .on_navigation(local_url)
                .build()?;
            #[cfg(windows)]
            {
                let temp_lifecycle = temporary_profile_lifecycle;
                window.with_webview(move |platform| {
                    let controller = platform.controller();
                    let _ = zabor_desktop_platform::crash_guard::attach_webview_process_failed_observer(
                        &controller,
                        |detail| {
                            zabor_native::flight_recorder::global().record(
                                zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
                                "webview_process_failed",
                                &detail,
                            );
                        },
                    );
                    if let Some(lifecycle) = temp_lifecycle {
                        let browser = zabor_desktop_platform::install_lease::ProcessExit::capture_webview(&controller);
                        let _ = lifecycle.temporary_browser.set(browser);
                    }
                })?;
            }
            app.state::<AccountMode>()
                .bind_file_dialog_owner(&window)
                .map_err(std::io::Error::other)?;
            if app.state::<AccountMode>().stream_fixture() {
                let id = std::env::var("ZABOR_HYBRID_FIXTURE_ID").map_err(std::io::Error::other)?;
                if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) { return Err(std::io::Error::other("stream-fixture-id-required").into()); }
                window.set_title(&format!("zabor-hybrid-stream-client-{id}"))?;
            }
            app.state::<AccountMode>()
                .initialize_startup()
                .map_err(std::io::Error::other)?;
            app.state::<DesktopMode>().initialize(app.state::<AccountMode>().inner(), &window).map_err(std::io::Error::other)?;
            #[cfg(all(feature = "hybrid-standard", windows))]
            if app.state::<AccountMode>().private_native {
                let handle = app.handle().clone();
                zabor_desktop_platform::install_lease::register_hybrid_setup_close(window.hwnd()?.0 as usize, move || {
                    handle.state::<DesktopMode>().request_close(true);
                })?;
            }
            #[cfg(all(feature = "hybrid-standard", windows))]
            if let Some(runtime) = &app.state::<UpdaterMode>().standard {
                let mut state = runtime.subscribe();
                let stop = runtime.stop_token();
                let window = window.clone();
                let lifecycle = updater_lifecycle.clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = stop.cancelled() => break,
                            changed = state.changed() => if changed.is_err() { break; },
                        }
                        if lifecycle.upgrade().is_none_or(|lifecycle| lifecycle.closing.load(std::sync::atomic::Ordering::Acquire)) { break; }
                        let snapshot = state.borrow_and_update().clone();
                        if window.emit_to("main", "hybrid-standard-update-state", snapshot).is_err() { break; }
                    }
                });
            }
            #[cfg(all(feature = "account-bridge", windows))]
            if let Some(runtime) = &app.state::<UpdaterMode>().runtime {
                let mut state = runtime.subscribe();
                let stop = runtime.stop_token();
                let window = window.clone();
                let lifecycle = updater_lifecycle.clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        tokio::select! {
                            biased;
                            _ = stop.cancelled() => break,
                            changed = state.changed() => if changed.is_err() { break; },
                        }
                        if lifecycle.upgrade().is_none_or(|lifecycle| lifecycle.closing.load(std::sync::atomic::Ordering::Acquire)) { break; }
                        let snapshot = state.borrow_and_update().clone();
                        if window.emit_to("main", "hybrid-private-update-state", snapshot).is_err() { break; }
                    }
                });
            }
            if minimized {
                window.minimize()?;
                app.state::<AccountMode>().set_visible(false);
            }
            Ok(())
        })
        .build(tauri::generate_context!());
    let application = match application {
        Ok(application) => application,
        Err(error) => {
            let media_cleanup = tauri::async_runtime::block_on(video_mode.shutdown());
            let account_cleanup = tauri::async_runtime::block_on(account_mode.shutdown());
            let desktop_cleanup = tauri::async_runtime::block_on(desktop_mode.shutdown());
            let updater_cleanup = tauri::async_runtime::block_on(updater_mode.shutdown());
            media_cleanup?;
            account_cleanup?;
            desktop_cleanup?;
            updater_cleanup?;
            return Err(error.into());
        }
    };
    let exit_code = application.run_return(move |app, event| match event {
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == "main" => {
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
                "window_destroyed",
                "main",
            );
            window_lifecycle
                .destroyed
                .store(true, std::sync::atomic::Ordering::Release);
        }
        tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } => {
            api.prevent_exit();
            if window_lifecycle
                .closing
                .swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                return;
            }
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
                "exit_requested",
                "main",
            );
            let destroyed = window_lifecycle
                .destroyed
                .load(std::sync::atomic::Ordering::Acquire)
                && app.webview_windows().is_empty();
            let video = app.state::<VideoMode>().inner().clone();
            let account = app.state::<AccountMode>().inner().clone();
            let desktop = app.state::<DesktopMode>().inner().clone();
            let updater = app.state::<UpdaterMode>().inner().clone();
            let lifecycle = window_lifecycle.clone();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let updater_result = updater.shutdown().await;
                let desktop_result = desktop.shutdown().await;
                let result = finish_window_close(video, account, destroyed).await;
                let result = updater_result.and(desktop_result).and(result);
                let exit_code = if result.is_ok() { 0 } else { 1 };
                if let Ok(mut completion) = lifecycle.completion.lock() {
                    *completion = Some(result);
                }
                app.exit(exit_code);
            });
        }
        _ => {}
    });
    let media_cleanup = tauri::async_runtime::block_on(video_mode.shutdown());
    let account_cleanup = tauri::async_runtime::block_on(account_mode.shutdown());
    let desktop_cleanup = tauri::async_runtime::block_on(desktop_mode.shutdown());
    let updater_cleanup = tauri::async_runtime::block_on(updater_mode.shutdown());
    media_cleanup?;
    account_cleanup?;
    desktop_cleanup?;
    updater_cleanup?;
    lifecycle
        .completion
        .lock()
        .map_err(|_| "webview-window-cleanup-unavailable")?
        .take()
        .ok_or("webview-window-cleanup-not-observed")??;
    if exit_code != 0 {
        return Err("hybrid event loop failed".into());
    }
    Ok(())
}

fn init_diagnostics() {
    let namespace = if cfg!(feature = "hybrid-standard") {
        "zabor-desktop-hybrid"
    } else {
        "zabor-desktop-hybrid-private"
    };
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let log_dir = std::path::PathBuf::from(local).join(namespace).join("logs");
        let crash_file = log_dir.join("last-crash.txt");
        let _ = zabor_native::flight_recorder::global().attach_file_sink(log_dir);
        zabor_native::flight_recorder::global().reconcile_previous_session(Some(&crash_file));
        #[cfg(windows)]
        {
            let _ = zabor_desktop_platform::crash_guard::install_unhandled_exception_filter(
                &crash_file,
            );
        }
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "unknown".to_owned());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
            .unwrap_or("panic");
        zabor_native::flight_recorder::global().record(
            zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
            "panic",
            &format!("thread={thread_name} at={location} msg={payload}"),
        );
        previous(info);
    }));
    zabor_native::flight_recorder::global().record(
        zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
        "process_start",
        &format!(
            "mode={} version={}",
            if cfg!(feature = "hybrid-standard") { "hybrid-standard" } else { "private" },
            env!("CARGO_PKG_VERSION")
        ),
    );
}

fn main() {
    init_diagnostics();
    match run() {
        Ok(()) => {
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
                "process_exit",
                "code=0",
            );
        }
        Err(error) => {
            zabor_native::flight_recorder::global().record(
                zabor_native::flight_recorder::DiagnosticEventKind::AppLifecycle,
                "fatal_exit",
                &error.to_string(),
            );
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "account-bridge")]
    #[test]
    fn production_info_is_distinct_without_fake_probe_fixture_or_health_receipts() {
        let info = ShellInfo::Private(PrivateInfo {
            protocol: 1,
            mode: private_startup::RUNTIME_KIND,
            version: "0.1.0".into(),
            maximized: false,
            minimized: true,
            runtime_info: private_startup::RuntimeInfo::production(),
            #[cfg(windows)]
            desktop: desktop_runtime::Metadata { protocol: 1, generation: Some(1) },
        });
        let value = serde_json::to_value(info).unwrap();
        assert_eq!(value["mode"], private_startup::RUNTIME_KIND);
        assert_eq!(value["runtimeInfo"]["startup"], "native-session-resume");
        assert_eq!(value.as_object().unwrap().len(), if cfg!(windows) { 7 } else { 6 });
        for key in [
            "accountFixture",
            "persistentFixture",
            "audioFixture",
            "streamFixture",
            "videoFrames",
            "videoSource",
            "receiverStats",
            "health",
            "credentials",
            "jwk",
        ] {
            assert!(value.get(key).is_none());
        }
    }

    #[test]
    fn probe_resize_requires_bounded_explicit_dimensions() {
        assert!(probe_window_size(Some(1280), Some(800)).is_ok());
        for (width, height) in [
            (None, Some(800)),
            (Some(1280), None),
            (Some(799), Some(800)),
            (Some(1280), Some(599)),
            (Some(2049), Some(800)),
            (Some(1280), Some(1441)),
        ] {
            assert!(probe_window_size(width, height).is_err());
        }
    }

    #[test]
    fn only_bundled_webview_origins_are_admitted() {
        for url in [
            "tauri://localhost/index.html",
            "http://tauri.localhost/index.html",
        ] {
            assert!(local_url(&url.parse().unwrap()));
        }
        for url in [
            "https://example.com",
            "http://localhost:5173",
            "https://tauri.localhost.example.com",
            "http://tauri.localhost:5173/index.html",
            "tauri://localhost:1234/index.html",
            "http://user@tauri.localhost/index.html",
            "file:///C:/index.html",
        ] {
            assert!(!local_url(&url.parse().unwrap()));
        }
    }

    #[tokio::test]
    async fn window_cleanup_requires_real_destroy_receipt() {
        assert_eq!(
            finish_window_close(VideoMode::default(), AccountMode::default(), false).await,
            Err("webview-window-destruction-not-observed".into())
        );
    }

    #[cfg(windows)]
    #[test]
    fn temporary_cleanup_cannot_report_success_for_a_locked_file_or_remove_a_sibling_root() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::Builder::new()
            .prefix("zabor-hybrid-window-close-")
            .tempdir()
            .unwrap();
        let profile = root.path().join("owned-webview");
        let sibling = root.path().join("unrelated-owned-sibling");
        std::fs::create_dir(&profile).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(sibling.join("preserved.fixture"), b"preserved").unwrap();
        let path = profile.join("held.fixture");
        std::fs::write(&path, b"held").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(remove_temporary_profile_before(&profile, std::time::Instant::now()).is_err());
        assert!(path.exists());
        drop(held);
        remove_temporary_profile_before(&profile, std::time::Instant::now()).unwrap();
        assert!(!profile.exists());
        assert_eq!(
            std::fs::read(sibling.join("preserved.fixture")).unwrap(),
            b"preserved"
        );
        root.close().unwrap();
    }
}
