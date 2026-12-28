use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinHandle;
use zabor_native::application::Application;
use zabor_native::audio_runtime::SharedAudio;
use zabor_native::critical_intents::{IntentScope, IntentTicket};
use zabor_native::mic_test::{MicTestIssue, MicTestSnapshot, MicTestStage};
use zabor_native::mic_test_ui::MicTestUi;
use zabor_native::native_audio::NativeAudio;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    Prepare {},
    Release {},
    Record {},
    Play { offset: Option<f64> },
    Pause {},
    Seek { seconds: f64 },
    Dispose {},
    Close {},
    Meter { enabled: bool },
    Snapshot {},
    Devices {},
    Patch { edits: Vec<Edit> },
    PeerVolume { id: String, volume: f32 },
    UserState {},
    SetUserState { muted: bool, deafened: bool },
    Diagnostics {},
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Preference {
    InputVolume,
    OutputVolume,
    SelectedInput,
    SelectedOutput,
    NoiseSuppression,
    MicThresholdMode,
    ManualThresholdValue,
    SmartNoiseModel,
    SpeechAnalyzer,
    EchoCancellation,
    SuppressionStrength,
    UltraLowLatency,
}

impl Preference {
    fn key(self) -> &'static str {
        match self {
            Self::InputVolume => "inputVolume",
            Self::OutputVolume => "outputVolume",
            Self::SelectedInput => "selectedInput",
            Self::SelectedOutput => "selectedOutput",
            Self::NoiseSuppression => "noiseSuppression",
            Self::MicThresholdMode => "micThresholdMode",
            Self::ManualThresholdValue => "manualThresholdValue",
            Self::SmartNoiseModel => "smartNoiseModel",
            Self::SpeechAnalyzer => "speechAnalyzer",
            Self::EchoCancellation => "echoCancellation",
            Self::SuppressionStrength => "suppressionStrength",
            Self::UltraLowLatency => "ultraLowLatency",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    key: Preference,
    value: Value,
}

impl Request {
    pub fn decode(value: Value) -> Result<Self, &'static str> {
        crate::account_bridge::size(&value, 128 * 1024).map_err(|_| "audio-invalid-request")?;
        let request: Self = serde_json::from_value(value).map_err(|_| "audio-invalid-request")?;
        let seconds = match &request {
            Self::Play { offset } => *offset,
            Self::Seek { seconds } => Some(*seconds),
            _ => None,
        };
        if seconds.is_some_and(|value| !value.is_finite() || !(0.0..=5.0).contains(&value)) {
            return Err("audio-invalid-request");
        }
        match &request {
            Self::Patch { edits } => {
                if edits.is_empty()
                    || edits.len() > 12
                    || edits.iter().enumerate().any(|(index, edit)| {
                        edits[..index]
                            .iter()
                            .any(|previous| previous.key == edit.key)
                            || zabor_native::audio_settings::AudioSettings::default()
                                .edited(edit.key.key(), edit.value.clone())
                                .is_none()
                    })
                {
                    return Err("audio-invalid-request");
                }
            }
            Self::PeerVolume { id, volume }
                if id.is_empty()
                    || id.len() > 4096
                    || !volume.is_finite()
                    || !(0.0..=200.0).contains(volume) =>
            {
                return Err("audio-invalid-request");
            }
            Self::Diagnostics {} if !cfg!(debug_assertions) => {
                return Err("audio-invalid-request");
            }
            _ => {}
        }
        Ok(request)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    device_id: String,
    label: String,
}

#[derive(Clone, Serialize)]
pub struct Devices {
    inputs: Vec<Device>,
    outputs: Vec<Device>,
}

fn enumerate() -> Result<Devices, &'static str> {
    let native = zabor_native::audio_device::devices().map_err(|_| "audio-devices-unavailable")?;
    if native.len() > 128
        || native.iter().any(|device| {
            device.id.is_empty() || device.id.len() > 4096 || device.name.len() > 1024
        })
    {
        return Err("audio-devices-invalid");
    }
    let mut devices = Devices {
        inputs: Vec::new(),
        outputs: Vec::new(),
    };
    for device in native {
        let input = device.input;
        let device = Device {
            device_id: device.id,
            label: device.name,
        };
        if input {
            devices.inputs.push(device);
        } else {
            devices.outputs.push(device);
        }
    }
    Ok(devices)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    stage: &'static str,
    issue: Option<&'static str>,
    prepared: bool,
    visible: bool,
    playing: bool,
    captured_samples: usize,
    stored_samples: usize,
    duration_seconds: f64,
    position_seconds: f64,
    peak_db: Option<i32>,
    meter_db: f32,
}

impl Snapshot {
    fn new(snapshot: MicTestSnapshot, prepared: bool) -> Self {
        Self {
            stage: match snapshot.stage {
                MicTestStage::Idle => "idle",
                MicTestStage::Arming => "arming",
                MicTestStage::Recording => "recording",
                MicTestStage::Ready => "ready",
            },
            issue: match snapshot.issue {
                Some(MicTestIssue::Silent) => Some("silent"),
                Some(MicTestIssue::Failed) => Some("failed"),
                None => None,
            },
            prepared,
            visible: snapshot.visible,
            playing: snapshot.playing,
            captured_samples: snapshot.captured_samples,
            stored_samples: snapshot.stored_samples,
            duration_seconds: snapshot.duration_seconds,
            position_seconds: snapshot.position_seconds,
            peak_db: snapshot.peak_db,
            meter_db: snapshot.meter_db,
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Reply {
    Snapshot { sequence: u64, snapshot: Snapshot },
    Devices { devices: Devices },
    Applied,
    UserState { state: UserState },
    Diagnostics { diagnostics: Diagnostics },
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostics {
    active_profile_ull: bool,
    denoiser_name: &'static str,
    transport_mode: &'static str,
    aec_enabled: bool,
    muted: bool,
    deafened: bool,
    ull_tx_active: bool,
    ull_rx_active: bool,
    capture_category: &'static str,
    capture_period_ms: f32,
    capture_min_period_ms: f32,
    capture_quantum_ms: f32,
    capture_sample_rate: u32,
    capture_resampling: bool,
    capture_raw: bool,
    capture_mmcss: bool,
    capture_discontinuities: u64,
    capture_overruns: u64,
    dsp_queue_wait_us: u32,
    dsp_algo_delay_ms: f32,
    denoiser_p50_us: u32,
    denoiser_p99_us: u32,
    denoiser_last_us: u32,
    denoiser_max_us: u32,
    cpu_fallback_count: u64,
    ull_tx_frame_ms: f32,
    ull_tx_encode_us: u32,
    ull_tx_queue_ms: f32,
    ull_tx_buffered_bytes: u64,
    ull_tx_packets_sent: u64,
    ull_tx_packets_dropped: u64,
    ull_rx_packets: u64,
    ull_rx_plc_frames: u64,
    ull_rx_fec_recovered: u64,
    ull_rx_decode_us: u32,
    ull_p2p_rtt_ms: f32,
    ull_p2p_jitter_ms: f32,
    ull_route_kind: &'static str,
    peer_loss_pct: u8,
    local_rx_loss_pct: u8,
    jitter_target_ms: f32,
    jitter_buffered_ms: f32,
    mixer_queue_ms: f32,
    active_voice_lanes: u32,
    render_category: &'static str,
    wasapi_period_ms: f32,
    render_min_period_ms: f32,
    render_padding_ms: f32,
    render_late_write_ms: f32,
    render_delay_ms: u32,
    render_sample_rate: u32,
    render_resampling: bool,
    raw_enabled: bool,
    mmcss_active: bool,
    underrun_count: u64,
}

impl From<zabor_native::audio_mix::AudioPipelineDiagnostics> for Diagnostics {
    fn from(d: zabor_native::audio_mix::AudioPipelineDiagnostics) -> Self {
        Self {
            active_profile_ull: d.active_profile_ull,
            denoiser_name: d.denoiser_name,
            transport_mode: d.transport_mode.as_str(),
            aec_enabled: d.aec_enabled,
            muted: d.muted,
            deafened: d.deafened,
            ull_tx_active: d.ull_tx_active,
            ull_rx_active: d.ull_rx_active,
            capture_category: d.capture_category,
            capture_period_ms: d.capture_period_ms,
            capture_min_period_ms: d.capture_min_period_ms,
            capture_quantum_ms: d.capture_quantum_ms,
            capture_sample_rate: d.capture_sample_rate,
            capture_resampling: d.capture_resampling,
            capture_raw: d.capture_raw,
            capture_mmcss: d.capture_mmcss,
            capture_discontinuities: d.capture_discontinuities,
            capture_overruns: d.capture_overruns,
            dsp_queue_wait_us: d.dsp_queue_wait_us,
            dsp_algo_delay_ms: d.dsp_algo_delay_ms,
            denoiser_p50_us: d.denoiser_p50_us,
            denoiser_p99_us: d.denoiser_p99_us,
            denoiser_last_us: d.denoiser_last_us,
            denoiser_max_us: d.denoiser_max_us,
            cpu_fallback_count: d.cpu_fallback_count,
            ull_tx_frame_ms: d.ull_tx_frame_ms,
            ull_tx_encode_us: d.ull_tx_encode_us,
            ull_tx_queue_ms: d.ull_tx_queue_ms,
            ull_tx_buffered_bytes: d.ull_tx_buffered_bytes,
            ull_tx_packets_sent: d.ull_tx_packets_sent,
            ull_tx_packets_dropped: d.ull_tx_packets_dropped,
            ull_rx_packets: d.ull_rx_packets,
            ull_rx_plc_frames: d.ull_rx_plc_frames,
            ull_rx_fec_recovered: d.ull_rx_fec_recovered,
            ull_rx_decode_us: d.ull_rx_decode_us,
            ull_p2p_rtt_ms: d.ull_p2p_rtt_ms,
            ull_p2p_jitter_ms: d.ull_p2p_jitter_ms,
            ull_route_kind: d.ull_route_kind,
            peer_loss_pct: d.peer_loss_pct,
            local_rx_loss_pct: d.local_rx_loss_pct,
            jitter_target_ms: d.jitter_target_ms,
            jitter_buffered_ms: d.jitter_buffered_ms,
            mixer_queue_ms: d.mixer_queue_ms,
            active_voice_lanes: d.active_voice_lanes,
            render_category: d.render_category,
            wasapi_period_ms: d.wasapi_period_ms,
            render_min_period_ms: d.render_min_period_ms,
            render_padding_ms: d.render_padding_ms,
            render_late_write_ms: d.render_late_write_ms,
            render_delay_ms: d.render_delay_ms,
            render_sample_rate: d.render_sample_rate,
            render_resampling: d.render_resampling,
            raw_enabled: d.raw_enabled,
            mmcss_active: d.mmcss_active,
            underrun_count: d.underrun_count,
        }
    }
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserState {
    muted: bool,
    deafened: bool,
    server_muted: bool,
    server_deafened: bool,
}

struct State {
    ui: Option<MicTestUi<NativeAudio>>,
    owner: Option<(String, IntentTicket)>,
    prepared: bool,
    test_enabled: bool,
    meter: bool,
    visible: bool,
    sequence: u64,
    enumeration: Option<JoinHandle<()>>,
    enumeration_completion: Option<watch::Receiver<Option<Result<Devices, &'static str>>>>,
    preparation_cleanup: tokio::task::JoinSet<Result<(), tokio::task::JoinError>>,
}

pub struct Controller {
    application: Weak<Application>,
    shared: Arc<SharedAudio<NativeAudio>>,
    runtime: tokio::runtime::Handle,
    state: Mutex<State>,
    enumeration_lane: Arc<Semaphore>,
}

impl Controller {
    pub fn new(application: &Arc<Application>, visible: bool) -> Self {
        Self {
            application: Arc::downgrade(application),
            shared: application.audio_runtime.clone(),
            runtime: tokio::runtime::Handle::current(),
            state: Mutex::new(State {
                ui: Some(MicTestUi::new(application.audio_runtime.clone())),
                owner: None,
                prepared: false,
                test_enabled: false,
                meter: false,
                visible,
                sequence: 0,
                enumeration: None,
                enumeration_completion: None,
                preparation_cleanup: tokio::task::JoinSet::new(),
            }),
            enumeration_lane: Arc::new(Semaphore::new(1)),
        }
    }

    fn current(&self, ticket: IntentTicket) -> bool {
        self.application.upgrade().is_some_and(|application| {
            !application.stop_token().is_cancelled()
                && application
                    .intents()
                    .is_current(ticket, IntentScope::Session)
        })
    }

    fn synchronize(&self, state: &mut State) -> Result<(), &'static str> {
        while let Some(result) = state.preparation_cleanup.try_join_next() {
            if !matches!(result, Ok(Ok(()))) {
                return Err("audio-preparation-cleanup-incomplete");
            }
        }
        let (owner, _) = state.owner.as_ref().ok_or("audio-owner-required")?;
        let ui = state.ui.as_mut().ok_or("audio-closed")?;
        let open = state.test_enabled || state.meter;
        let active = state.visible && (state.prepared || state.meter);
        if open && active && state.preparation_cleanup.len() >= 8 {
            return Err("audio-preparation-busy");
        }
        if !open
            || !active
                && !matches!(
                    ui.snapshot(Instant::now()).stage,
                    MicTestStage::Arming | MicTestStage::Recording
                )
        {
            if let Some(cleanup) = ui.cancel_preparation_retained() {
                state.preparation_cleanup.spawn_on(cleanup, &self.runtime);
            }
        }
        ui.synchronize(owner, open, active, true, &self.runtime);
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.visible = visible;
            if let Some((_, ticket)) = &state.owner {
                if self.current(*ticket) {
                    let _ = self.synchronize(&mut state);
                } else if let Some(ui) = &mut state.ui {
                    let cleanup = ui.cancel_preparation_retained();
                    ui.close();
                    if let Some(cleanup) = cleanup {
                        state.preparation_cleanup.spawn_on(cleanup, &self.runtime);
                    }
                }
            }
        }
    }

    pub async fn action(
        &self,
        owner: &str,
        ticket: IntentTicket,
        request: Request,
    ) -> Result<Reply, &'static str> {
        if !self.current(ticket) {
            return Err("audio-stale-session");
        }
        {
            let mut state = self.state.lock().map_err(|_| "audio-state-unavailable")?;
            if state.ui.is_none() {
                return Err("audio-closed");
            }
            if state
                .owner
                .as_ref()
                .is_some_and(|(bound, original)| bound != owner || !self.current(*original))
            {
                return Err("audio-stale-owner");
            }
            state.owner = Some((owner.into(), ticket));
        }
        if matches!(request, Request::Devices {}) {
            return self.devices(ticket).await;
        }
        if matches!(request, Request::Diagnostics {}) {
            let application = self.application.upgrade().ok_or("audio-closed")?;
            let diagnostics = application
                .intents()
                .commit(ticket, IntentScope::Session, || {
                    if application.stop_token().is_cancelled() {
                        return None;
                    }
                    Some(Diagnostics::from(
                        application
                            .audio_preferences
                            .controls
                            .diagnostics_snapshot(),
                    ))
                })
                .flatten()
                .ok_or("audio-stale-session")?;
            if !self.current(ticket) {
                return Err("audio-stale-session");
            }
            return Ok(Reply::Diagnostics { diagnostics });
        }
        if matches!(
            request,
            Request::UserState {} | Request::SetUserState { .. }
        ) {
            let application = self.application.upgrade().ok_or("audio-closed")?;
            let state = application
                .intents()
                .commit(ticket, IntentScope::Session, || {
                    if application.stop_token().is_cancelled() {
                        return None;
                    }
                    let controls = &application.audio_preferences.controls;
                    if let Request::SetUserState { muted, deafened } = request {
                        controls.set_user_state(muted, deafened);
                    }
                    let (muted, deafened) = controls.user_state();
                    let (server_muted, server_deafened) = controls.server_state();
                    Some(UserState {
                        muted,
                        deafened,
                        server_muted,
                        server_deafened,
                    })
                })
                .flatten()
                .ok_or("audio-stale-session")?;
            if !self.current(ticket) {
                return Err("audio-stale-session");
            }
            return Ok(Reply::UserState { state });
        }
        if matches!(request, Request::Patch { .. } | Request::PeerVolume { .. }) {
            let application = self.application.upgrade().ok_or("audio-closed")?;
            let applied = application
                .intents()
                .commit(ticket, IntentScope::Session, || {
                    if application.stop_token().is_cancelled() {
                        return false;
                    }
                    match request {
                        Request::Patch { edits } => {
                            let fields = edits
                                .into_iter()
                                .map(|edit| (edit.key.key().into(), edit.value))
                                .collect::<Vec<_>>();
                            application.audio_preferences.edit_fields(owner, &fields)
                        }
                        Request::PeerVolume { id, volume } => application
                            .audio_preferences
                            .peer_volume(owner, &id, volume),
                        _ => false,
                    }
                });
            if applied != Some(true) || !self.current(ticket) {
                return Err("audio-preference-edit-failed");
            }
            return Ok(Reply::Applied);
        }
        let mut state = self.state.lock().map_err(|_| "audio-state-unavailable")?;
        if !self.current(ticket) {
            return Err("audio-stale-session");
        }
        match request {
            Request::Prepare {} => {
                state.prepared = true;
                state.test_enabled = true;
            }
            Request::Release {} => state.prepared = false,
            Request::Meter { enabled } => state.meter = enabled,
            Request::Dispose {} => {
                state.prepared = false;
                state.test_enabled = false;
                if let Some(ui) = &mut state.ui {
                    let cleanup = ui.cancel_preparation_retained();
                    ui.close();
                    if let Some(cleanup) = cleanup {
                        state.preparation_cleanup.spawn_on(cleanup, &self.runtime);
                    }
                }
                self.shared.mic_test.dispose();
            }
            Request::Close {} => {
                state.prepared = false;
                state.test_enabled = false;
                state.meter = false;
            }
            _ => {}
        }
        self.synchronize(&mut state)?;
        let prepared = state.prepared;
        let ui = state.ui.as_mut().ok_or("audio-closed")?;
        let snapshot = ui.snapshot(Instant::now());
        let mutated = matches!(
            request,
            Request::Record {} | Request::Play { .. } | Request::Pause {} | Request::Seek { .. }
        );
        let accepted = match request {
            Request::Record {} => {
                prepared && ui.record(Instant::now(), &tokio::runtime::Handle::current())
            }
            Request::Play { offset } => {
                prepared && snapshot.stage == MicTestStage::Ready && ui.play(offset)
            }
            Request::Pause {} => !snapshot.playing || ui.toggle_playback(),
            Request::Seek { seconds } => prepared && ui.seek(seconds),
            _ => true,
        };
        if !accepted {
            return Err("audio-operation-not-admitted");
        }
        let snapshot = Snapshot::new(
            if mutated {
                ui.snapshot(Instant::now())
            } else {
                snapshot
            },
            ui.is_prepared(),
        );
        state.sequence = state
            .sequence
            .checked_add(1)
            .filter(|value| *value <= 9_007_199_254_740_991)
            .ok_or("audio-sequence-exhausted")?;
        if !self.current(ticket) {
            return Err("audio-stale-session");
        }
        Ok(Reply::Snapshot {
            sequence: state.sequence,
            snapshot,
        })
    }

    async fn devices(&self, ticket: IntentTicket) -> Result<Reply, &'static str> {
        let mut completion = {
            let mut state = self.state.lock().map_err(|_| "audio-state-unavailable")?;
            if state.ui.is_none() || !self.current(ticket) {
                return Err("audio-closed");
            }
            match self.enumeration_lane.clone().try_acquire_owned() {
                Ok(permit) => {
                    let (completed, completion) = watch::channel(None);
                    state.enumeration_completion = Some(completion.clone());
                    state.enumeration = Some(tokio::spawn(async move {
                        let _permit = permit;
                        let result = tokio::task::spawn_blocking(enumerate)
                            .await
                            .unwrap_or(Err("audio-devices-unavailable"));
                        completed.send_replace(Some(result));
                    }));
                    completion
                }
                Err(_) => state
                    .enumeration_completion
                    .clone()
                    .ok_or("audio-devices-busy")?,
            }
        };
        let application = self.application.upgrade().ok_or("audio-closed")?;
        let result = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(result) = completion.borrow_and_update().clone() { return result; }
                tokio::select! {
                    biased;
                    _ = application.stop_token().cancelled() => return Err("audio-closed"),
                    result = completion.changed() => { result.map_err(|_| "audio-devices-unavailable")?; },
                }
            }
        }).await.map_err(|_| "audio-devices-timeout")??;
        if !self.current(ticket) {
            return Err("audio-stale-session");
        }
        Ok(Reply::Devices { devices: result })
    }

    pub async fn shutdown(&self) -> Result<(), &'static str> {
        let (ui, enumeration, mut pending) = {
            let mut state = self.state.lock().map_err(|_| "audio-state-unavailable")?;
            state.owner = None;
            state.prepared = false;
            state.test_enabled = false;
            state.meter = false;
            state.enumeration_completion = None;
            (
                state.ui.take(),
                state.enumeration.take(),
                std::mem::take(&mut state.preparation_cleanup),
            )
        };
        let preparation = if let Some(mut ui) = ui {
            ui.close_retained()
                .await
                .map_err(|_| "audio-preparation-cleanup-incomplete")
        } else {
            Ok(())
        };
        let enumerated = if let Some(enumeration) = enumeration {
            enumeration
                .await
                .map_err(|_| "audio-enumeration-cleanup-incomplete")
        } else {
            Ok(())
        };
        let mut drained = Ok(());
        while let Some(result) = pending.join_next().await {
            if !matches!(result, Ok(Ok(()))) {
                drained = Err("audio-preparation-cleanup-incomplete");
            }
        }
        preparation?;
        enumerated?;
        drained
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_bounded_metadata_commands_are_admitted() {
        for value in [
            json!({"kind":"record","pcm":[0]}),
            json!({"kind":"record","durationMs":5000}),
            json!({"kind":"seek","seconds":-1}),
            json!({"kind":"play","offset":5.1}),
            json!({"kind":"prepare","owner":"other"}),
            json!({"kind":"unknown"}),
            json!({"kind":"patch","edits":[{"key":"password","value":"rejected"}]}),
            json!({"kind":"patch","edits":[{"key":"inputVolume","value":125},{"key":"inputVolume","value":150}]}),
            json!({"kind":"patch","edits":[{"key":"speechAnalyzer","value":"true"}]}),
            json!({"kind":"peer-volume","id":"","volume":125}),
            json!({"kind":"set-user-state","muted":true,"deafened":false,"serverMuted":false}),
            json!({"kind":"set-user-state","muted":"true","deafened":false}),
            json!({"kind":"user-state","owner":"other"}),
        ] {
            assert!(Request::decode(value).is_err());
        }
        assert!(Request::decode(json!({"kind":"play","offset":0})).is_ok());
        assert!(Request::decode(json!({"kind":"diagnostics"})).is_ok());
        assert!(
            Request::decode(json!({"kind":"set-user-state","muted":true,"deafened":false})).is_ok()
        );
        assert!(Request::decode(json!({"kind":"patch","edits":[{"key":"micThresholdMode","value":"manual"},{"key":"manualThresholdValue","value":-35}]})).is_ok());
        let snapshot =
            serde_json::to_value(Snapshot::new(MicTestSnapshot::default(), false)).unwrap();
        assert_eq!(snapshot.as_object().unwrap().len(), 11);
        assert!(snapshot.get("pcm").is_none());
    }

    #[tokio::test]
    async fn native_user_state_is_atomic_owner_scoped_preserves_server_masks_and_never_acquires_microphone(
    ) {
        let application = Arc::new(
            Application::start(
                "http://127.0.0.1:1234/zabor_v3".into(),
                None,
                Arc::new(|_| {}),
                Arc::new(|_| panic!("user state cannot create media")),
            )
            .unwrap(),
        );
        let controller = Controller::new(&application, true);
        let ticket = application.intents().ticket();
        application
            .audio_preferences
            .controls
            .set_server_state(true, true);
        for (muted, deafened) in [(true, false), (true, true), (false, false)] {
            let reply = controller
                .action("owner", ticket, Request::SetUserState { muted, deafened })
                .await
                .unwrap();
            let value = serde_json::to_value(reply).unwrap();
            assert_eq!(value["kind"], "user-state");
            assert_eq!(value["state"]["muted"], muted);
            assert_eq!(value["state"]["deafened"], deafened);
            assert_eq!(value["state"]["serverMuted"], true);
            assert_eq!(value["state"]["serverDeafened"], true);
            assert_eq!(value["state"].as_object().unwrap().len(), 4);
        }
        assert!(!application.audio_runtime.demand.has_voice());
        assert!(!application.audio_runtime.mic_test.has_demand());
        assert!(application.audio_preferences.controls.effectively_muted());
        assert!(application
            .audio_preferences
            .controls
            .effectively_deafened());
        assert!(controller
            .action(
                "other",
                ticket,
                Request::SetUserState {
                    muted: true,
                    deafened: true
                }
            )
            .await
            .is_err());
        assert_eq!(
            application.audio_preferences.controls.user_state(),
            (false, false)
        );
        application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Leave);
        assert!(controller
            .action("owner", ticket, Request::UserState {})
            .await
            .is_ok());
        application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Logout);
        assert!(controller
            .action(
                "owner",
                ticket,
                Request::SetUserState {
                    muted: true,
                    deafened: true
                }
            )
            .await
            .is_err());
        assert_eq!(
            application.audio_preferences.controls.user_state(),
            (false, false)
        );
        assert!(controller.shutdown().await.is_ok());
        assert!(application.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn native_diagnostics_returns_atomic_snapshot_without_acquiring_microphone() {
        let application = Arc::new(
            Application::start(
                "http://127.0.0.1:1234/zabor_v3".into(),
                None,
                Arc::new(|_| {}),
                Arc::new(|_| panic!("diagnostics cannot create media")),
            )
            .unwrap(),
        );
        let controller = Controller::new(&application, true);
        let ticket = application.intents().ticket();
        application
            .audio_preferences
            .controls
            .diagnostics_capture_period_us
            .store(2670, std::sync::atomic::Ordering::Release);
        application
            .audio_preferences
            .controls
            .diagnostics_denoiser_last_us
            .store(145, std::sync::atomic::Ordering::Release);
        let reply = controller
            .action("owner", ticket, Request::Diagnostics {})
            .await
            .unwrap();
        let value = serde_json::to_value(reply).unwrap();
        assert_eq!(value["kind"], "diagnostics");
        assert!((value["diagnostics"]["capturePeriodMs"].as_f64().unwrap() - 2.67).abs() < 0.01);
        assert_eq!(value["diagnostics"]["denoiserLastUs"], 145);
        assert!(!application.audio_runtime.demand.has_voice());
        assert!(!application.audio_runtime.mic_test.has_demand());
        assert!(controller.shutdown().await.is_ok());
        assert!(application.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn closed_controller_rejects_new_work_and_awaits_retained_enumeration() {
        let application = Arc::new(
            Application::start(
                "http://127.0.0.1:1234/zabor_v3".into(),
                None,
                Arc::new(|_| {}),
                Arc::new(|_| {}),
            )
            .unwrap(),
        );
        let controller = Controller::new(&application, true);
        let (release, held) = tokio::sync::oneshot::channel();
        controller.state.lock().unwrap().enumeration = Some(tokio::spawn(async move {
            let _ = held.await;
        }));
        let shutdown = controller.shutdown();
        tokio::pin!(shutdown);
        tokio::select! {
            _ = &mut shutdown => panic!("enumeration was not retained"),
            _ = tokio::task::yield_now() => {},
        }
        assert!(controller
            .action(
                "owner",
                application.intents().ticket(),
                Request::Snapshot {}
            )
            .await
            .is_err());
        release.send(()).unwrap();
        assert!(shutdown.await.is_ok());
        assert!(application.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn concurrent_device_enumerations_join_inflight_scan_instead_of_busy() {
        let application = Arc::new(
            Application::start(
                "http://127.0.0.1:1234/zabor_v3".into(),
                None,
                Arc::new(|_| {}),
                Arc::new(|_| {}),
            )
            .unwrap(),
        );
        let controller = Arc::new(Controller::new(&application, true));
        let ticket = application.intents().ticket();
        let _permit = controller
            .enumeration_lane
            .clone()
            .try_acquire_owned()
            .unwrap();
        let (tx, rx) = watch::channel(None);
        controller.state.lock().unwrap().enumeration_completion = Some(rx);

        let first = tokio::spawn({
            let controller = controller.clone();
            async move { controller.devices(ticket).await }
        });
        let second = tokio::spawn({
            let controller = controller.clone();
            async move { controller.devices(ticket).await }
        });
        tokio::task::yield_now().await;
        tx.send_replace(Some(Ok(Devices {
            inputs: vec![Device {
                device_id: "mic-1".into(),
                label: "Mic 1".into(),
            }],
            outputs: vec![Device {
                device_id: "spk-1".into(),
                label: "Speaker 1".into(),
            }],
        })));

        let r1 = first.await.unwrap().expect("first caller joins inflight scan");
        let r2 = second.await.unwrap().expect("second caller joins inflight scan");
        for reply in [r1, r2] {
            let Reply::Devices { devices } = reply else {
                panic!("expected Devices reply");
            };
            assert_eq!(devices.inputs.len(), 1);
            assert_eq!(devices.inputs[0].device_id, "mic-1");
            assert_eq!(devices.outputs.len(), 1);
            assert_eq!(devices.outputs[0].device_id, "spk-1");
        }
        drop(_permit);
        assert!(controller.shutdown().await.is_ok());
        assert!(application.shutdown().await.is_ok());
    }
}
