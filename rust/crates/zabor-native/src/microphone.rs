use crate::audio_mix::{soft_limit_peak, AudioControls, AudioMixer};
use crate::audio_settings::AudioSettings;
use crate::media::MediaError;
use crate::smart_gate::MicMetrics;
use crate::voice_activity::VoiceActivity;
use futures_util::FutureExt;
use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::{native::NativeAudioSource, AudioSourceOptions};
use libwebrtc::native::apm::AudioProcessingModule;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::Ordering,
    Arc, Mutex,
};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;
use zabor_core::{DenoiserKind, HqProfileConfig, VoiceProfile};
use zabor_dsp::denoiser::{CausalHqPipeline, NullDenoiser, VoiceDenoiser};
use zabor_dsp::expander::Crossfader;
use zabor_dsp::filters::{UllConditioner, FRAME_LEN};

#[cfg(feature = "neural-dsp")]
const DEEPFILTER_LL_MODEL: &[u8] =
    include_bytes!("../assets/models/DeepFilterNet3_ll_onnx.tar.gz");
#[cfg(feature = "neural-dsp")]
const SILERO_VAD_MODEL: &[u8] =
    include_bytes!("../../../../src/renderer/public/silero_vad.onnx");
const RNNOISE_FIXED_STRENGTH_DB: f32 = 30.0;
const ULL_DTX_HANGOVER_SAMPLES: usize = 15_360;
const ULL_DTX_MAX_PEAK: f32 = 0.004;
const MIC_CALIBRATION_VERSION: u32 = 1;
const MIC_CALIBRATION_MAX_AGE_SECS: u64 = 7 * 24 * 60 * 60;
const MIC_CALIBRATION_MAX_DEVICES: usize = 64;
const MIC_CALIBRATION_MAX_BYTES: u64 = 64 * 1024;
const MIC_CALIBRATION_MAX_GAIN_DB: f32 = 6.0;
const MIC_CALIBRATION_CHECK_INTERVAL_FRAMES: u16 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct MicCalibrationEntry {
    gain_db: f32,
    calibrated_at_unix: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct MicCalibrationFile {
    version: u32,
    devices: BTreeMap<String, MicCalibrationEntry>,
}

#[derive(Clone, Debug)]
struct MicCalibrationStore {
    path: PathBuf,
    write_lock: Arc<Mutex<()>>,
}

impl MicCalibrationStore {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            write_lock: Arc::new(Mutex::new(())),
        }
    }

    fn default_store() -> Self {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Self::new(
            base.join("zabor-desktop-hybrid")
                .join("mic-calibration.json"),
        )
    }

    fn device_key(selected_input: &str) -> String {
        let normalized = {
            let trimmed = selected_input.trim();
            if trimmed.is_empty() {
                "default"
            } else {
                trimmed
            }
        };
        let digest = Sha256::digest(normalized.as_bytes());
        let mut hex = String::with_capacity(digest.len() * 2);
        for byte in digest {
            hex.push_str(&format!("{byte:02x}"));
        }
        hex
    }

    fn read_file(&self) -> MicCalibrationFile {
        let Ok(file) = std::fs::File::open(&self.path) else {
            return MicCalibrationFile {
                version: MIC_CALIBRATION_VERSION,
                devices: BTreeMap::new(),
            };
        };
        let mut bytes = Vec::new();
        if file
            .take(MIC_CALIBRATION_MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MIC_CALIBRATION_MAX_BYTES
        {
            return MicCalibrationFile {
                version: MIC_CALIBRATION_VERSION,
                devices: BTreeMap::new(),
            };
        }
        match serde_json::from_slice::<MicCalibrationFile>(&bytes) {
            Ok(parsed) if parsed.version == MIC_CALIBRATION_VERSION => parsed,
            _ => MicCalibrationFile {
                version: MIC_CALIBRATION_VERSION,
                devices: BTreeMap::new(),
            },
        }
    }

    fn is_fresh(entry: MicCalibrationEntry, now_unix: u64) -> bool {
        entry.gain_db.is_finite()
            && (0.0..=MIC_CALIBRATION_MAX_GAIN_DB).contains(&entry.gain_db)
            && entry.calibrated_at_unix > 0
            && entry.calibrated_at_unix <= now_unix
            && now_unix.saturating_sub(entry.calibrated_at_unix) < MIC_CALIBRATION_MAX_AGE_SECS
    }

    fn load_fresh_at(&self, selected_input: &str, now_unix: u64) -> Option<MicCalibrationEntry> {
        let key = Self::device_key(selected_input);
        let data = self.read_file();
        data.devices
            .get(&key)
            .copied()
            .filter(|entry| Self::is_fresh(*entry, now_unix))
    }

    fn save_at(&self, selected_input: &str, gain_db: f32, now_unix: u64) {
        if !gain_db.is_finite() || now_unix == 0 {
            return;
        }
        let Ok(_guard) = self.write_lock.lock() else {
            return;
        };
        let Some(parent) = self.path.parent() else {
            return;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return;
        }
        let mut data = self.read_file();
        data.version = MIC_CALIBRATION_VERSION;
        let key = Self::device_key(selected_input);
        data.devices.insert(
            key,
            MicCalibrationEntry {
                gain_db: gain_db.clamp(0.0, MIC_CALIBRATION_MAX_GAIN_DB),
                calibrated_at_unix: now_unix,
            },
        );
        while data.devices.len() > MIC_CALIBRATION_MAX_DEVICES {
            let Some(oldest_key) = data
                .devices
                .iter()
                .min_by_key(|(_, entry)| entry.calibrated_at_unix)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            data.devices.remove(&oldest_key);
        }
        let Ok(bytes) = serde_json::to_vec(&data) else {
            return;
        };
        let Ok(mut temp) = tempfile::NamedTempFile::new_in(parent) else {
            return;
        };
        use std::io::Write;
        if temp.write_all(&bytes).is_err() || temp.as_file().sync_all().is_err() {
            return;
        }
        let _ = temp.persist(&self.path);
    }

    fn save_async(&self, selected_input: String, gain_db: f32, now_unix: u64) {
        let store = self.clone();
        let _ = std::thread::Builder::new()
            .name("zabor-mic-cal".into())
            .spawn(move || {
                store.save_at(&selected_input, gain_db, now_unix);
            });
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn audio_source() -> NativeAudioSource {
    NativeAudioSource::new(
        AudioSourceOptions {
            echo_cancellation: false,
            noise_suppression: false,
            auto_gain_control: false,
        },
        48000,
        1,
        0,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HqPipelineKey {
    denoiser: DenoiserKind,
    expander_enabled: bool,
    speech_analyzer: bool,
}

struct WarmHqSlot {
    key: HqPipelineKey,
    pipeline: CausalHqPipeline,
}

static WARM_HQ: Mutex<Option<WarmHqSlot>> = Mutex::new(None);

fn hq_pipeline_key(profile: VoiceProfile) -> Option<HqPipelineKey> {
    let VoiceProfile::HighQuality(cfg) = profile else {
        return None;
    };
    if !cfg.expander_enabled && !cfg.speech_analyzer {
        return None;
    }
    Some(HqPipelineKey {
        denoiser: cfg.denoiser,
        expander_enabled: cfg.expander_enabled,
        speech_analyzer: cfg.speech_analyzer,
    })
}

fn effective_hq_strength(cfg: HqProfileConfig) -> f32 {
    if cfg.denoiser == DenoiserKind::RnnoiseV02 {
        RNNOISE_FIXED_STRENGTH_DB
    } else {
        cfg.suppression_strength
    }
}

fn construct_hq_pipeline(cfg: HqProfileConfig) -> Result<CausalHqPipeline, MediaError> {
    let effective_strength = effective_hq_strength(cfg);
    let denoiser: Box<dyn VoiceDenoiser> = if !cfg.expander_enabled {
        Box::new(NullDenoiser)
    } else {
        match cfg.denoiser {
            #[cfg(feature = "neural-dsp")]
            DenoiserKind::RnnoiseV02 => Box::new(
                zabor_dsp::denoiser::RnnoiseV02::new(effective_strength)
                    .map_err(|_| MediaError::Microphone)?,
            ),
            #[cfg(feature = "neural-dsp")]
            DenoiserKind::DeepFilterNet3 | DenoiserKind::DeepFilterNet3Ll => Box::new(
                zabor_dsp::denoiser::DeepFilterOrtDenoiser::from_static_bytes(
                    DEEPFILTER_LL_MODEL,
                    effective_strength,
                    0.0,
                    "deepfilter-ll-ort",
                )
                .map_err(|_| MediaError::Microphone)?,
            ),
            #[cfg(not(feature = "neural-dsp"))]
            _ => Box::new(NullDenoiser),
        }
    };
    let _ = NullDenoiser;
    let pipeline = CausalHqPipeline::new(
        denoiser,
        cfg.expander_enabled,
        cfg.auto_gain,
        effective_strength,
        cfg.manual_threshold_db,
    );
    #[cfg(feature = "neural-dsp")]
    let pipeline = if cfg.speech_analyzer {
        let gate = zabor_dsp::denoiser::SileroSpeechGate::from_bytes(SILERO_VAD_MODEL)
            .map_err(|_| MediaError::Microphone)?;
        pipeline.with_speech_gate(Some(gate))
    } else {
        pipeline
    };
    Ok(pipeline)
}

fn take_warm_hq_pipeline(key: HqPipelineKey, cfg: HqProfileConfig) -> Option<CausalHqPipeline> {
    let mut pipeline = {
        let mut slot = WARM_HQ.lock().ok()?;
        if slot.as_ref().is_some_and(|warm| warm.key == key) {
            slot.take().map(|warm| warm.pipeline)
        } else {
            None
        }
    }?;
    pipeline.set_strength(effective_hq_strength(cfg));
    pipeline.set_manual_threshold_db(cfg.manual_threshold_db);
    pipeline.set_flags(cfg.expander_enabled, cfg.auto_gain);
    pipeline.reset().ok()?;
    Some(pipeline)
}

fn store_warm_hq_pipeline(key: HqPipelineKey, mut pipeline: CausalHqPipeline) {
    if pipeline.reset().is_err() {
        return;
    }
    if let Ok(mut slot) = WARM_HQ.lock() {
        if slot.is_none() {
            *slot = Some(WarmHqSlot { key, pipeline });
        }
    }
}

pub fn prewarm_hq_pipeline(profile: VoiceProfile) {
    #[cfg(not(feature = "neural-dsp"))]
    {
        let _ = profile;
    }
    #[cfg(feature = "neural-dsp")]
    {
        let VoiceProfile::HighQuality(cfg) = profile else {
            return;
        };
        let Some(key) = hq_pipeline_key(profile) else {
            return;
        };
        if WARM_HQ
            .lock()
            .ok()
            .is_some_and(|slot| slot.as_ref().is_some_and(|warm| warm.key == key))
        {
            return;
        }
        let generation = WARM_HQ_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = std::thread::Builder::new()
            .name("zabor-dsp-warmup".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let Ok(mut pipeline) = construct_hq_pipeline(cfg) else {
                    return;
                };
                if pipeline.reset().is_err() {
                    return;
                }
                if WARM_HQ_GENERATION.load(Ordering::Acquire) != generation {
                    return;
                }
                if let Ok(mut slot) = WARM_HQ.lock() {
                    if WARM_HQ_GENERATION.load(Ordering::Acquire) == generation {
                        *slot = Some(WarmHqSlot { key, pipeline });
                    }
                }
            });
    }
}

fn build_hq_pipeline(profile: VoiceProfile) -> Result<Option<CausalHqPipeline>, MediaError> {
    let VoiceProfile::HighQuality(cfg) = profile else {
        return Ok(None);
    };
    let Some(key) = hq_pipeline_key(profile) else {
        return Ok(None);
    };
    if let Some(pipeline) = take_warm_hq_pipeline(key, cfg) {
        return Ok(Some(pipeline));
    }
    construct_hq_pipeline(cfg).map(Some)
}

pub struct MicProcessor {
    controls: Arc<AudioControls>,
    mixer: Arc<AudioMixer>,
    settings: AudioSettings,
    profile: VoiceProfile,
    revision: u64,
    epoch: u64,
    device_epoch: u64,
    hq: Option<CausalHqPipeline>,
    calibration_store: Option<MicCalibrationStore>,
    calibration_saved: bool,
    calibrated_at_unix: Option<u64>,
    calibration_check_frames: u16,
    speaking_vad: VoiceActivity,
    ull: UllConditioner,
    mode_crossfade: Crossfader,
    prev_out: [f32; FRAME_LEN],
    apm: Option<AudioProcessingModule>,
    ull_accum: [f32; FRAME_LEN],
    ull_accum_len: usize,
    ull_tx_accum: [f32; FRAME_LEN],
    ull_tx_accum_len: usize,
    ull_last_tx_frame_len: usize,
    ull_adpcm: zabor_dsp::adpcm::AdpcmEncoder,
    ull_opus: Option<crate::media::ultra_voice::OpusUllEncoder>,
    ull_prev_adpcm: [u8; 64],
    ull_prev_adpcm_len: usize,
    ull_prev_adpcm_epoch: u16,
    ull_cached_peers: Vec<Arc<crate::media::ultra_voice::UllTxPeerHandle>>,
    ull_peer_rev_atom: Option<Arc<std::sync::atomic::AtomicU64>>,
    ull_seen_slot_rev: u64,
    ull_seen_peer_rev: u64,
    ull_dtx_quiet_samples: usize,
    ull_dtx_paused: bool,
    ull_dtx_repeats_left: u8,
    #[cfg(windows)]
    ull_timer_guard: Option<zabor_desktop_platform::mmcss::TimerResolutionGuard>,
    ull_only: bool,
    failed: bool,
    cpu_samples_us: [u32; 64],
    cpu_idx: usize,
    cpu_count: usize,
    consecutive_overruns: u8,
}

pub struct MonitoredMicFrame {
    pub pcm: [i16; 480],
    pub local: Option<[f32; 480]>,
    pub local_metrics: MicMetrics,
    pub network_metrics: MicMetrics,
    pub epoch: u64,
}

#[derive(Clone, Copy)]
struct ProcessingIntent {
    monitoring: bool,
    network: bool,
    publish: bool,
}

impl MicProcessor {
    pub fn new(controls: Arc<AudioControls>, mixer: Arc<AudioMixer>) -> Result<Self, MediaError> {
        Self::new_with_calibration_store(controls, mixer, Some(MicCalibrationStore::default_store()))
    }

    pub fn new_with_calibration_path(
        controls: Arc<AudioControls>,
        mixer: Arc<AudioMixer>,
        path: &Path,
    ) -> Result<Self, MediaError> {
        Self::new_with_calibration_store(
            controls,
            mixer,
            Some(MicCalibrationStore::new(path.to_path_buf())),
        )
    }

    fn new_with_calibration_store(
        controls: Arc<AudioControls>,
        mixer: Arc<AudioMixer>,
        calibration_store: Option<MicCalibrationStore>,
    ) -> Result<Self, MediaError> {
        let (settings, revision) = {
            let settings = controls
                .settings
                .lock()
                .map_err(|_| MediaError::Microphone)?;
            (
                settings.clone(),
                controls.settings_revision.load(Ordering::Acquire),
            )
        };
        let profile = settings.voice_profile();
        let epoch = controls.capture_epoch.load(Ordering::Acquire);
        let device_epoch = controls.input_device_epoch.load(Ordering::Acquire);
        let mut hq = build_hq_pipeline(profile)?;
        if let Some(hq) = &mut hq {
            hq.set_output_gain(settings.input_gain());
        }
        let apm = profile
            .echo_cancellation_enabled()
            .then(|| AudioProcessingModule::new(true, false, false, false));
        let mut processor = Self {
            controls,
            mixer,
            settings,
            profile,
            revision,
            epoch,
            device_epoch,
            hq,
            calibration_store,
            calibration_saved: false,
            calibrated_at_unix: None,
            calibration_check_frames: 0,
            speaking_vad: VoiceActivity::default(),
            ull: UllConditioner::new(48_000.0),
            mode_crossfade: Crossfader::new(FRAME_LEN),
            prev_out: [0.0; FRAME_LEN],
            apm,
            ull_accum: [0.0; FRAME_LEN],
            ull_accum_len: 0,
            ull_tx_accum: [0.0; FRAME_LEN],
            ull_tx_accum_len: 0,
            ull_last_tx_frame_len: 0,
            ull_adpcm: zabor_dsp::adpcm::AdpcmEncoder::new(),
            ull_opus: None,
            ull_prev_adpcm: [0u8; 64],
            ull_prev_adpcm_len: 0,
            ull_prev_adpcm_epoch: 0,
            ull_cached_peers: Vec::new(),
            ull_peer_rev_atom: None,
            ull_seen_slot_rev: 0,
            ull_seen_peer_rev: 0,
            ull_dtx_quiet_samples: 0,
            ull_dtx_paused: false,
            ull_dtx_repeats_left: 0,
            #[cfg(windows)]
            ull_timer_guard: None,
            ull_only: false,
            failed: false,
            cpu_samples_us: [0; 64],
            cpu_idx: 0,
            cpu_count: 0,
            consecutive_overruns: 0,
        };
        processor.apply_calibration_for_current_device();
        processor.publish_profile_diagnostics();
        Ok(processor)
    }

    pub fn new_ull_only(controls: Arc<AudioControls>, mixer: Arc<AudioMixer>) -> Result<Self, MediaError> {
        let (settings, revision) = {
            let settings = controls
                .settings
                .lock()
                .map_err(|_| MediaError::Microphone)?;
            (
                settings.clone(),
                controls.settings_revision.load(Ordering::Acquire),
            )
        };
        let profile = settings.voice_profile();
        let epoch = controls.capture_epoch.load(Ordering::Acquire);
        let device_epoch = controls.input_device_epoch.load(Ordering::Acquire);
        let processor = Self {
            controls,
            mixer,
            settings,
            profile,
            revision,
            epoch,
            device_epoch,
            hq: None,
            calibration_store: None,
            calibration_saved: false,
            calibrated_at_unix: None,
            calibration_check_frames: 0,
            speaking_vad: VoiceActivity::default(),
            ull: UllConditioner::new(48_000.0),
            mode_crossfade: Crossfader::new(FRAME_LEN),
            prev_out: [0.0; FRAME_LEN],
            apm: None,
            ull_accum: [0.0; FRAME_LEN],
            ull_accum_len: 0,
            ull_tx_accum: [0.0; FRAME_LEN],
            ull_tx_accum_len: 0,
            ull_last_tx_frame_len: 0,
            ull_adpcm: zabor_dsp::adpcm::AdpcmEncoder::new(),
            ull_opus: crate::media::ultra_voice::OpusUllEncoder::new(72_000),
            ull_prev_adpcm: [0u8; 64],
            ull_prev_adpcm_len: 0,
            ull_prev_adpcm_epoch: 0,
            ull_cached_peers: Vec::new(),
            ull_peer_rev_atom: None,
            ull_seen_slot_rev: 0,
            ull_seen_peer_rev: 0,
            ull_dtx_quiet_samples: 0,
            ull_dtx_paused: false,
            ull_dtx_repeats_left: 0,
            #[cfg(windows)]
            ull_timer_guard: None,
            ull_only: true,
            failed: false,
            cpu_samples_us: [0; 64],
            cpu_idx: 0,
            cpu_count: 0,
            consecutive_overruns: 0,
        };
        processor.publish_profile_diagnostics();
        Ok(processor)
    }

    fn apply_calibration_for_current_device(&mut self) {
        self.calibration_saved = false;
        self.calibrated_at_unix = None;
        self.calibration_check_frames = 0;
        let auto_gain = matches!(
            self.profile,
            VoiceProfile::HighQuality(cfg) if cfg.auto_gain
        );
        let Some(hq) = &mut self.hq else {
            return;
        };
        if !auto_gain {
            hq.reset_agc();
            return;
        }
        let now = now_unix_secs();
        if let Some(entry) = self
            .calibration_store
            .as_ref()
            .and_then(|store| store.load_fresh_at(&self.settings.selected_input, now))
        {
            hq.apply_saved_agc_calibration(entry.gain_db);
            self.calibration_saved = true;
            self.calibrated_at_unix = Some(entry.calibrated_at_unix);
        } else {
            hq.reset_agc();
        }
    }

    fn maybe_persist_or_expire_calibration(&mut self) {
        let auto_gain = matches!(
            self.profile,
            VoiceProfile::HighQuality(cfg) if cfg.auto_gain
        );
        if !auto_gain {
            return;
        }
        if self.calibration_saved {
            self.calibration_check_frames = self.calibration_check_frames.wrapping_add(1);
            if self.calibration_check_frames < MIC_CALIBRATION_CHECK_INTERVAL_FRAMES {
                return;
            }
            self.calibration_check_frames = 0;
            let now = now_unix_secs();
            let expired = self.calibrated_at_unix.is_some_and(|saved_at| {
                saved_at > now || now.saturating_sub(saved_at) >= MIC_CALIBRATION_MAX_AGE_SECS
            });
            if expired {
                if let Some(hq) = &mut self.hq {
                    hq.reset_agc();
                }
                self.calibration_saved = false;
                self.calibrated_at_unix = None;
            }
            return;
        }
        if self.settings.input_gain() > 1.05 {
            return;
        }
        let Some((calibrated, gain_db)) = self
            .hq
            .as_ref()
            .map(|hq| (hq.is_agc_calibrated(), hq.agc_gain_db()))
        else {
            return;
        };
        if !calibrated {
            return;
        }
        let now = now_unix_secs();
        if now == 0 {
            return;
        }
        if let Some(store) = &self.calibration_store {
            store.save_async(self.settings.selected_input.clone(), gain_db, now);
        }
        self.calibration_saved = true;
        self.calibrated_at_unix = Some(now);
    }

    fn reset(&mut self) -> Result<(), MediaError> {
        self.reset_inner(true)
    }

    fn reset_for_gap(&mut self) -> Result<(), MediaError> {
        self.reset_inner(false)
    }

    fn reset_inner(&mut self, reset_agc: bool) -> Result<(), MediaError> {
        if let Some(hq) = &mut self.hq {
            if reset_agc {
                hq.reset().map_err(|_| MediaError::Microphone)?;
            } else {
                hq.reset_keep_calibration()
                    .map_err(|_| MediaError::Microphone)?;
            }
        }
        self.speaking_vad.reset();
        self.ull.reset();
        self.mode_crossfade.reset();
        self.prev_out.fill(0.0);
        self.ull_accum.fill(0.0);
        self.ull_accum_len = 0;
        self.ull_dtx_quiet_samples = 0;
        self.ull_dtx_paused = false;
        self.ull_dtx_repeats_left = 0;
        self.apm = (!self.ull_only && self.profile.echo_cancellation_enabled())
            .then(|| AudioProcessingModule::new(true, false, false, false));
        self.mixer.clear_reverse();
        self.consecutive_overruns = 0;
        self.failed = false;
        Ok(())
    }

    fn refresh(&mut self, gap: bool) -> Result<(), MediaError> {
        let revision = self.controls.settings_revision.load(Ordering::Acquire);
        let epoch = self.controls.capture_epoch.load(Ordering::Acquire);
        let device_epoch = self.controls.input_device_epoch.load(Ordering::Acquire);
        let device_changed = device_epoch != self.device_epoch;
        let mut reset = (!self.ull_only && gap) || epoch != self.epoch || device_changed;
        let mut reset_agc = device_changed;
        let mut reapply_calibration = device_changed;
        self.epoch = epoch;
        self.device_epoch = device_epoch;
        if revision != self.revision {
            let (settings, revision) = {
                let settings = self
                    .controls
                    .settings
                    .lock()
                    .map_err(|_| MediaError::Microphone)?;
                (
                    settings.clone(),
                    self.controls.settings_revision.load(Ordering::Acquire),
                )
            };
            let next_profile = settings.voice_profile();
            let mode_switched =
                next_profile.is_ultra_low_latency() != self.profile.is_ultra_low_latency();
            let rebuild_hq = match (self.profile, next_profile) {
                (VoiceProfile::HighQuality(a), VoiceProfile::HighQuality(b)) => {
                    a.denoiser != b.denoiser
                        || a.expander_enabled != b.expander_enabled
                        || a.speech_analyzer != b.speech_analyzer
                }
                _ => mode_switched,
            };
            let rebuild_apm = next_profile.echo_cancellation_enabled()
                != self.profile.echo_cancellation_enabled();
            self.settings = settings;
            self.profile = next_profile;
            self.revision = revision;
            if mode_switched {
                self.mode_crossfade.trigger();
            }
            if mode_switched || rebuild_hq {
                self.cpu_idx = 0;
                self.cpu_count = 0;
                self.controls
                    .diagnostics_denoiser_p50_us
                    .store(0, Ordering::Release);
                self.controls
                    .diagnostics_denoiser_p99_us
                    .store(0, Ordering::Release);
                self.controls
                    .diagnostics_denoiser_max_us
                    .store(0, Ordering::Release);
            }
            if !self.ull_only {
                if rebuild_hq {
                    self.hq = build_hq_pipeline(self.profile)?;
                    reapply_calibration = true;
                }
                if let Some(hq) = &mut self.hq {
                    if let VoiceProfile::HighQuality(cfg) = self.profile {
                        let effective_strength = if cfg.denoiser == DenoiserKind::RnnoiseV02 {
                            RNNOISE_FIXED_STRENGTH_DB
                        } else {
                            cfg.suppression_strength
                        };
                        hq.set_strength(effective_strength);
                        hq.set_manual_threshold_db(cfg.manual_threshold_db);
                        hq.set_flags(cfg.expander_enabled, cfg.auto_gain);
                        hq.set_output_gain(self.settings.input_gain());
                    }
                }
                if rebuild_apm {
                    self.apm = self
                        .profile
                        .echo_cancellation_enabled()
                        .then(|| AudioProcessingModule::new(true, false, false, false));
                    reset = true;
                    reset_agc = true;
                    reapply_calibration = true;
                }
            }
            self.publish_profile_diagnostics();
        }
        if reset {
            if reset_agc {
                self.reset()?;
            } else {
                self.reset_for_gap()?;
            }
        }
        if reapply_calibration {
            self.apply_calibration_for_current_device();
        }
        Ok(())
    }

    fn publish_profile_diagnostics(&self) {
        let (kind_code, algo_delay) = match self.profile {
            VoiceProfile::UltraLowLatencyFixed => (1u8, 0u32),
            VoiceProfile::HighQuality(cfg) if !cfg.expander_enabled && !cfg.speech_analyzer => {
                (0u8, 0u32)
            }
            VoiceProfile::HighQuality(cfg) => {
                let code = if !cfg.expander_enabled {
                    #[cfg(feature = "neural-dsp")]
                    {
                        5u8
                    }
                    #[cfg(not(feature = "neural-dsp"))]
                    {
                        4u8
                    }
                } else {
                    match cfg.denoiser {
                        #[cfg(feature = "neural-dsp")]
                        DenoiserKind::RnnoiseV02 => {
                            if cfg.speech_analyzer { 6u8 } else { 2u8 }
                        }
                        #[cfg(feature = "neural-dsp")]
                        DenoiserKind::DeepFilterNet3 | DenoiserKind::DeepFilterNet3Ll => {
                            if cfg.speech_analyzer { 7u8 } else { 3u8 }
                        }
                        #[cfg(not(feature = "neural-dsp"))]
                        _ => 4u8,
                    }
                };
                let delay = self
                    .hq
                    .as_ref()
                    .map(|hq| hq.algorithmic_delay_samples() as u32)
                    .unwrap_or(0);
                (code, delay)
            }
        };
        if !self.ull_only || self.profile.is_ultra_low_latency() {
            self.controls
                .diagnostics_denoiser_kind
                .store(kind_code, Ordering::Release);
            self.controls
                .diagnostics_dsp_algo_delay_samples
                .store(algo_delay, Ordering::Release);
            self.controls
                .diagnostics_aec_enabled
                .store(self.profile.echo_cancellation_enabled(), Ordering::Release);
        }
    }

    fn record_cpu_us(&mut self, elapsed_us: u32) {
        self.controls
            .diagnostics_denoiser_last_us
            .store(elapsed_us, Ordering::Release);
        let mut prev_max = self
            .controls
            .diagnostics_denoiser_max_us
            .load(Ordering::Relaxed);
        while elapsed_us > prev_max {
            match self.controls.diagnostics_denoiser_max_us.compare_exchange_weak(
                prev_max,
                elapsed_us,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(cur) => prev_max = cur,
            }
        }
        self.cpu_samples_us[self.cpu_idx] = elapsed_us;
        self.cpu_idx = (self.cpu_idx + 1) % self.cpu_samples_us.len();
        self.cpu_count = (self.cpu_count + 1).min(self.cpu_samples_us.len());
        if self.cpu_idx == 0 && self.cpu_count > 0 {
            let mut sorted = self.cpu_samples_us[..self.cpu_count].to_vec();
            sorted.sort_unstable();
            let p50 = sorted[sorted.len() / 2];
            let p99 = sorted[(sorted.len().saturating_sub(1) * 99) / 100];
            self.controls
                .diagnostics_denoiser_p50_us
                .store(p50, Ordering::Release);
            self.controls
                .diagnostics_denoiser_p99_us
                .store(p99, Ordering::Release);
        }
    }

    pub fn on_exit_ull(&mut self) {
        #[cfg(windows)]
        {
            self.ull_timer_guard = None;
        }
        crate::files::set_ull_file_pacing(false);
        self.ull_tx_accum_len = 0;
        self.ull_prev_adpcm_len = 0;
        self.ull_last_tx_frame_len = 0;
        self.ull_dtx_quiet_samples = 0;
        self.ull_dtx_paused = false;
        self.ull_dtx_repeats_left = 0;
        self.ull_adpcm.reset();
        self.ull_cached_peers.clear();
        self.ull_peer_rev_atom = None;
        self.ull_seen_slot_rev = 0;
        self.ull_seen_peer_rev = 0;
        self.controls
            .ull_tx_active
            .store(false, Ordering::Release);
        self.controls
            .ull_tx_all_peers_ready
            .store(false, Ordering::Release);
        self.controls
            .set_transport_mode(zabor_core::TransportMode::Rtp10ms);
        self.controls
            .diagnostics_ull_tx_frame_samples
            .store(0, Ordering::Release);
        self.controls
            .diagnostics_ull_tx_queue_samples
            .store(0, Ordering::Release);
        self.controls
            .diagnostics_ull_tx_buffered_bytes
            .store(0, Ordering::Release);
        self.controls
            .diagnostics_ull_p2p_rtt_us
            .store(0, Ordering::Release);
        self.controls
            .diagnostics_ull_p2p_jitter_us
            .store(0, Ordering::Release);
        self.controls
            .diagnostics_ull_route_kind
            .store(0, Ordering::Release);
    }

    fn send_ull_inline(&mut self, samples: &[f32]) {
        if !self.controls.voice_session_active.load(Ordering::Acquire) {
            self.controls.ull_tx_active.store(false, Ordering::Release);
            self.ull_dtx_quiet_samples = 0;
            self.ull_dtx_paused = false;
            if self.ull_tx_accum_len > 0
                || self.ull_prev_adpcm_len > 0
                || self.ull_last_tx_frame_len > 0
            {
                self.ull_tx_accum_len = 0;
                self.ull_prev_adpcm_len = 0;
                self.ull_last_tx_frame_len = 0;
                self.ull_adpcm.reset();
            }
            #[cfg(windows)]
            if self.ull_timer_guard.is_some() {
                self.ull_timer_guard = None;
            }
            return;
        }
        self.controls.ull_tx_active.store(true, Ordering::Release);
        #[cfg(windows)]
        if self.ull_timer_guard.is_none() {
            self.ull_timer_guard =
                zabor_desktop_platform::mmcss::TimerResolutionGuard::acquire_1ms();
        }
        crate::files::set_ull_file_pacing(true);
        let slot_rev = self.controls.ull_tx_peers_slot_rev();
        let peer_rev_unchanged = self
            .ull_peer_rev_atom
            .as_ref()
            .is_some_and(|a| a.load(Ordering::Acquire) == self.ull_seen_peer_rev);
        if slot_rev != self.ull_seen_slot_rev
            || !peer_rev_unchanged
            || !self.ull_cached_peers.iter().all(|h| h.lifetime.is_alive())
        {
            self.controls.refresh_ull_tx_peers(
                &mut self.ull_seen_slot_rev,
                &mut self.ull_seen_peer_rev,
                &mut self.ull_peer_rev_atom,
                &mut self.ull_cached_peers,
            );
        }
        let all_adpcm = !self.ull_cached_peers.is_empty()
            && self.ull_cached_peers.iter().all(|h| h.supports_adpcm());
        let target_cadence = self
            .ull_cached_peers
            .iter()
            .map(|h| h.current_cadence())
            .max_by_key(|c| c.samples_48k())
            .unwrap_or(if all_adpcm {
                zabor_dsp::jitter::FrameCadence::Ms2
            } else {
                zabor_dsp::jitter::FrameCadence::Ms2_5
            });
        let (send_cadence, send_codec) =
            if all_adpcm && target_cadence == zabor_dsp::jitter::FrameCadence::Ms2 {
                (
                    zabor_dsp::jitter::FrameCadence::Ms2,
                    zabor_dsp::jitter::UllCodec::Adpcm,
                )
            } else if target_cadence == zabor_dsp::jitter::FrameCadence::Ms2 {
                (
                    zabor_dsp::jitter::FrameCadence::Ms2_5,
                    zabor_dsp::jitter::UllCodec::Opus,
                )
            } else {
                (target_cadence, zabor_dsp::jitter::UllCodec::Opus)
            };
        let target_frame = send_cadence.samples_48k();
        if self.ull_last_tx_frame_len != 0
            && self.ull_last_tx_frame_len != target_frame
            && send_codec != zabor_dsp::jitter::UllCodec::Adpcm
        {
            self.ull_prev_adpcm_len = 0;
            self.ull_adpcm.reset();
        }
        self.ull_last_tx_frame_len = target_frame;
        if self.ull_tx_accum_len + samples.len() > self.ull_tx_accum.len() {
            let overflow = (self.ull_tx_accum_len + samples.len()) - self.ull_tx_accum.len();
            if overflow >= self.ull_tx_accum_len {
                self.ull_tx_accum_len = 0;
            } else {
                self.ull_tx_accum
                    .copy_within(overflow..self.ull_tx_accum_len, 0);
                self.ull_tx_accum_len -= overflow;
            }
        }
        let copy_n = samples.len().min(self.ull_tx_accum.len() - self.ull_tx_accum_len);
        self.ull_tx_accum[self.ull_tx_accum_len..self.ull_tx_accum_len + copy_n]
            .copy_from_slice(&samples[..copy_n]);
        self.ull_tx_accum_len += copy_n;
        self.controls
            .diagnostics_ull_tx_frame_samples
            .store(target_frame as u32, Ordering::Release);
        let mut encoded_buf = [0u8; 512];
        while self.ull_tx_accum_len >= target_frame {
            let now = Instant::now();
            let epoch = self.controls.capture_epoch.load(Ordering::Acquire) as u16;
            if epoch != self.ull_prev_adpcm_epoch {
                self.ull_prev_adpcm_len = 0;
                self.ull_prev_adpcm_epoch = epoch;
                self.ull_adpcm.reset();
            }
            let mut mode = zabor_core::TransportMode::Rtp10ms;
            let mut max_buffered = 0u64;
            let mut encode_us = 0u32;
            let mut any_sent = false;
            let mut all_udp = true;
            let mut all_ready = !self.ull_cached_peers.is_empty();
            let encoded_len = if self.ull_cached_peers.is_empty() {
                None
            } else {
                let encode_started = Instant::now();
                let len = match send_codec {
                    zabor_dsp::jitter::UllCodec::Adpcm => self
                        .ull_adpcm
                        .encode_block(&self.ull_tx_accum[..target_frame], &mut encoded_buf),
                    zabor_dsp::jitter::UllCodec::Opus => {
                        if self.ull_opus.is_none() {
                            self.ull_opus = crate::media::ultra_voice::OpusUllEncoder::new(72_000);
                        }
                        self.ull_opus.as_ref().and_then(|enc| {
                            enc.encode(&self.ull_tx_accum[..target_frame], send_cadence, &mut encoded_buf)
                        })
                    }
                };
                encode_us = encode_started
                    .elapsed()
                    .as_micros()
                    .min(u128::from(u32::MAX)) as u32;
                len
            };
            let prev_slice = if send_codec == zabor_dsp::jitter::UllCodec::Adpcm
                && self.ull_prev_adpcm_len > 0
            {
                Some(&self.ull_prev_adpcm[..self.ull_prev_adpcm_len])
            } else {
                None
            };
            for peer in &self.ull_cached_peers {
                let outcome = match encoded_len {
                    Some(len) => peer.send_encoded(
                        send_cadence,
                        send_codec,
                        &encoded_buf[..len],
                        prev_slice,
                        epoch,
                        now,
                    ),
                    None => crate::media::ultra_voice::UllSendOutcome {
                        decision: crate::media::ultra_voice::CadenceDecision::Drop,
                        buffered_bytes: 0,
                        via_udp: false,
                    },
                };
                max_buffered = max_buffered.max(outcome.buffered_bytes);
                match outcome.decision {
                    crate::media::ultra_voice::CadenceDecision::Send(_) => {
                        any_sent = true;
                        if !outcome.via_udp {
                            all_udp = false;
                        }
                        self.controls
                            .diagnostics_ull_tx_packets_sent
                            .fetch_add(1, Ordering::Relaxed);
                        mode = if all_udp
                            && send_cadence == zabor_dsp::jitter::FrameCadence::Ms2
                            && send_codec == zabor_dsp::jitter::UllCodec::Adpcm
                        {
                            zabor_core::TransportMode::UdpAdpcm2ms
                        } else {
                            match (send_cadence, send_codec) {
                                (
                                    zabor_dsp::jitter::FrameCadence::Ms2,
                                    zabor_dsp::jitter::UllCodec::Adpcm,
                                ) => zabor_core::TransportMode::DataChannelAdpcm2ms,
                                (zabor_dsp::jitter::FrameCadence::Ms2_5, _)
                                | (zabor_dsp::jitter::FrameCadence::Ms2, _) => {
                                    zabor_core::TransportMode::DataChannel2_5ms
                                }
                                (zabor_dsp::jitter::FrameCadence::Ms5, _) => {
                                    zabor_core::TransportMode::DataChannel5ms
                                }
                                (zabor_dsp::jitter::FrameCadence::Ms10, _) => {
                                    zabor_core::TransportMode::DataChannel10ms
                                }
                            }
                        };
                    }
                    crate::media::ultra_voice::CadenceDecision::Drop => {
                        all_ready = false;
                        self.controls
                            .diagnostics_ull_tx_packets_dropped
                            .fetch_add(1, Ordering::Relaxed);
                    }
                    crate::media::ultra_voice::CadenceDecision::FallbackToRtp => {
                        all_ready = false;
                    }
                }
            }
            if send_codec == zabor_dsp::jitter::UllCodec::Adpcm {
                if any_sent {
                    if let Some(len) = encoded_len {
                        if len <= self.ull_prev_adpcm.len() {
                            self.ull_prev_adpcm[..len].copy_from_slice(&encoded_buf[..len]);
                            self.ull_prev_adpcm_len = len;
                        }
                    }
                }
            } else {
                self.ull_prev_adpcm_len = 0;
            }
            self.controls
                .ull_tx_all_peers_ready
                .store(all_ready, Ordering::Release);
            self.controls
                .diagnostics_ull_tx_buffered_bytes
                .store(max_buffered, Ordering::Release);
            if encode_us > 0 {
                self.controls
                    .diagnostics_ull_tx_encode_us
                    .store(encode_us, Ordering::Release);
            }
            self.controls.set_transport_mode(mode);
            let rem = self.ull_tx_accum_len - target_frame;
            self.ull_tx_accum.copy_within(target_frame..self.ull_tx_accum_len, 0);
            self.ull_tx_accum_len = rem;
        }
        self.controls
            .diagnostics_ull_tx_queue_samples
            .store(self.ull_tx_accum_len as u32, Ordering::Release);
    }

    fn send_ull_dtx_pause(&mut self) {
        if !self.controls.voice_session_active.load(Ordering::Acquire)
            || self.ull_cached_peers.is_empty()
        {
            return;
        }
        let all_adpcm = self.ull_cached_peers.iter().all(|h| h.supports_adpcm());
        let cadence = self
            .ull_cached_peers
            .iter()
            .map(|h| h.current_cadence())
            .max_by_key(|c| c.samples_48k())
            .unwrap_or(if all_adpcm {
                zabor_dsp::jitter::FrameCadence::Ms2
            } else {
                zabor_dsp::jitter::FrameCadence::Ms2_5
            });
        let codec = if all_adpcm && cadence == zabor_dsp::jitter::FrameCadence::Ms2 {
            zabor_dsp::jitter::UllCodec::Adpcm
        } else {
            zabor_dsp::jitter::UllCodec::Opus
        };
        let epoch = self.controls.capture_epoch.load(Ordering::Acquire) as u16;
        for peer in &self.ull_cached_peers {
            peer.send_dtx_pause(cadence, codec, epoch);
        }
        self.ull_prev_adpcm_len = 0;
        self.ull_adpcm.reset();
    }

    pub fn process_ull_quantum(
        &mut self,
        samples: &[f32],
        channels: usize,
        gap: bool,
    ) -> Option<MonitoredMicFrame> {
        if !(1..=2).contains(&channels) || !samples.len().is_multiple_of(channels) {
            return None;
        }
        let _ = self.refresh(gap);
        if !self.profile.is_ultra_low_latency() {
            return None;
        }
        let frames = samples.len() / channels;
        if frames == 0 || frames > FRAME_LEN {
            return None;
        }
        let started = Instant::now();
        let muted = self.controls.effectively_muted();
        let gain = self.settings.input_gain();
        let mut mono = [0.0_f32; FRAME_LEN];
        if !muted {
            for (i, chunk) in samples.chunks_exact(channels).enumerate() {
                let sum: f32 = chunk
                    .iter()
                    .map(|s| if s.is_finite() { *s } else { 0.0 })
                    .sum();
                mono[i] = (sum / channels as f32).clamp(-1.0, 1.0);
            }
            self.ull.process_slice(&mut mono[..frames]);
            let mut slice_peak = 0.0_f32;
            for s in &mut mono[..frames] {
                let amplified = *s * gain;
                *s = soft_limit_peak(amplified.abs(), 0.891, 0.995).copysign(amplified);
                slice_peak = slice_peak.max(s.abs());
            }
            self.record_cpu_us(started.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
            let frame_quiet = self.ull.is_quiet() && slice_peak < ULL_DTX_MAX_PEAK;
            if frame_quiet {
                self.ull_dtx_quiet_samples = self.ull_dtx_quiet_samples.saturating_add(frames);
            } else {
                self.ull_dtx_quiet_samples = 0;
                self.ull_dtx_paused = false;
                self.ull_dtx_repeats_left = 0;
            }
            let slot_rev_unchanged = self.controls.ull_tx_peers_slot_rev() == self.ull_seen_slot_rev;
            let peer_rev_unchanged = self
                .ull_peer_rev_atom
                .as_ref()
                .is_some_and(|a| a.load(Ordering::Acquire) == self.ull_seen_peer_rev);
            let can_dtx_pause = self.ull_dtx_quiet_samples >= ULL_DTX_HANGOVER_SAMPLES
                && self.ull_tx_accum_len == 0
                && slot_rev_unchanged
                && peer_rev_unchanged
                && self.controls.voice_session_active.load(Ordering::Acquire)
                && self.controls.ull_tx_all_peers_ready.load(Ordering::Acquire)
                && !self.ull_cached_peers.is_empty()
                && self
                    .ull_cached_peers
                    .iter()
                    .all(|h| h.lifetime.is_alive() && h.peer_confirmed_ull.load(Ordering::Acquire));
            if can_dtx_pause {
                if !self.ull_dtx_paused {
                    self.send_ull_dtx_pause();
                    self.ull_dtx_paused = true;
                    self.ull_dtx_repeats_left = 1;
                } else if self.ull_dtx_repeats_left > 0 {
                    self.send_ull_dtx_pause();
                    self.ull_dtx_repeats_left -= 1;
                }
            } else {
                self.ull_dtx_paused = false;
                self.ull_dtx_repeats_left = 0;
                self.send_ull_inline(&mono[..frames]);
            }
        } else {
            self.record_cpu_us(started.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
            self.ull_dtx_quiet_samples = 0;
            if !self.ull_dtx_paused {
                self.send_ull_dtx_pause();
                self.ull_dtx_paused = true;
                self.ull_dtx_repeats_left = 1;
            } else if self.ull_dtx_repeats_left > 0 {
                self.send_ull_dtx_pause();
                self.ull_dtx_repeats_left -= 1;
            }
            if self.ull_tx_accum_len > 0
                || self.ull_prev_adpcm_len > 0
                || self.ull_last_tx_frame_len > 0
            {
                self.ull_tx_accum_len = 0;
                self.ull_prev_adpcm_len = 0;
                self.ull_last_tx_frame_len = 0;
                self.ull_adpcm.reset();
                self.controls
                    .diagnostics_ull_tx_queue_samples
                    .store(0, Ordering::Release);
            }
        }
        let take = frames.min(FRAME_LEN - self.ull_accum_len);
        self.ull_accum[self.ull_accum_len..self.ull_accum_len + take]
            .copy_from_slice(&mono[..take]);
        self.ull_accum_len += take;
        if self.ull_accum_len < FRAME_LEN {
            return None;
        }
        let full = self.ull_accum;
        self.ull_accum_len = 0;
        if take < frames {
            let rem = frames - take;
            self.ull_accum[..rem].copy_from_slice(&mono[take..frames]);
            self.ull_accum_len = rem;
        }
        let mut pcm = [0i16; 480];
        let mut sum_sq = 0.0_f64;
        for (dst, &src) in pcm.iter_mut().zip(full.iter()) {
            *dst = to_pcm(src);
            sum_sq += f64::from(src) * f64::from(src);
        }
        let db = (20.0 * (sum_sq / 480.0).sqrt().max(1e-6).log10()).clamp(-100.0, 0.0) as f32;
        let speaking = if muted || self.settings.input_gain() <= 1e-4 {
            self.speaking_vad.reset();
            false
        } else {
            self.speaking_vad.process(&full)
        };
        self.controls.mic_db.store(db.to_bits(), Ordering::Release);
        self.controls.speaking.store(speaking, Ordering::Release);
        let metrics = MicMetrics {
            db,
            speaking,
            ..MicMetrics::default()
        };
        Some(MonitoredMicFrame {
            pcm,
            local: Some(full),
            local_metrics: metrics,
            network_metrics: metrics,
            epoch: self.epoch,
        })
    }

    pub fn process(&mut self, samples: &[f32], channels: usize, gap: bool) -> [i16; 480] {
        self.process_frame(
            samples,
            channels,
            gap,
            ProcessingIntent {
                monitoring: false,
                network: true,
                publish: true,
            },
        )
        .pcm
    }

    pub fn process_monitored(
        &mut self,
        samples: &[f32],
        channels: usize,
        gap: bool,
    ) -> MonitoredMicFrame {
        self.process_frame(
            samples,
            channels,
            gap,
            ProcessingIntent {
                monitoring: true,
                network: true,
                publish: true,
            },
        )
    }

    pub fn process_shared(
        &mut self,
        samples: &[f32],
        channels: usize,
        gap: bool,
        monitoring: bool,
        network: bool,
    ) -> MonitoredMicFrame {
        self.process_frame(
            samples,
            channels,
            gap,
            ProcessingIntent {
                monitoring,
                network,
                publish: false,
            },
        )
    }

    fn process_frame(
        &mut self,
        samples: &[f32],
        channels: usize,
        gap: bool,
        intent: ProcessingIntent,
    ) -> MonitoredMicFrame {
        let mut frame = MonitoredMicFrame {
            pcm: [0; 480],
            local: None,
            local_metrics: MicMetrics {
                db: -100.0,
                ..MicMetrics::default()
            },
            network_metrics: MicMetrics {
                db: -100.0,
                ..MicMetrics::default()
            },
            epoch: self.epoch,
        };
        let result = self.process_inner(samples, channels, gap, intent, &mut frame);
        frame.epoch = self.epoch;
        if result.is_err() {
            self.failed = true;
            frame.pcm.fill(0);
            frame.local = None;
            if intent.publish {
                self.controls.speaking.store(false, Ordering::Release);
                self.controls
                    .mic_db
                    .store((-100.0_f32).to_bits(), Ordering::Release);
            }
        }
        if intent.publish {
            self.controls
                .processor_failed
                .store(self.failed, Ordering::Release);
        }
        frame
    }

    pub(crate) fn failed(&self) -> bool {
        self.failed
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn rebuild(&mut self) -> Result<(), MediaError> {
        self.controls.capture_restarting();
        match Self::new_with_calibration_store(
            self.controls.clone(),
            self.mixer.clone(),
            self.calibration_store.clone(),
        ) {
            Ok(processor) => {
                *self = processor;
                self.controls
                    .processor_failed
                    .store(false, Ordering::Release);
                Ok(())
            }
            Err(error) => {
                self.failed = true;
                self.controls
                    .processor_failed
                    .store(true, Ordering::Release);
                Err(error)
            }
        }
    }

    fn process_inner(
        &mut self,
        samples: &[f32],
        channels: usize,
        gap: bool,
        intent: ProcessingIntent,
        frame: &mut MonitoredMicFrame,
    ) -> Result<(), MediaError> {
        let ProcessingIntent {
            monitoring,
            network,
            publish,
        } = intent;
        if !(1..=2).contains(&channels)
            || samples.len() != FRAME_LEN * channels
            || samples.iter().any(|sample| !sample.is_finite())
        {
            return Err(MediaError::Microphone);
        }
        self.refresh(gap)?;
        if self.failed {
            return Err(MediaError::Microphone);
        }
        let muted = self.controls.effectively_muted() && !monitoring;
        let mut input = [0.0_f32; FRAME_LEN];
        if !muted {
            for (dst, chunk) in input.iter_mut().zip(samples.chunks_exact(channels)) {
                *dst = (chunk.iter().map(|s| f64::from(*s)).sum::<f64>() / channels as f64)
                    .clamp(-1.0, 1.0) as f32;
            }
        }
        if let Some(apm) = &mut self.apm {
            let mut reverse = [0_i16; FRAME_LEN];
            while self.mixer.drain_reverse_frame(&mut reverse) {
                apm.process_reverse_stream(&mut reverse, 48000, 1)
                    .map_err(|_| MediaError::Microphone)?;
            }
            for (sample, target) in input.iter().zip(frame.pcm.iter_mut()) {
                *target = to_pcm(*sample);
            }
            apm.set_stream_delay_ms(
                (self.controls.render_delay_ms.load(Ordering::Acquire) + 10).min(500) as i32,
            )
            .map_err(|_| MediaError::Microphone)?;
            apm.process_stream(&mut frame.pcm, 48000, 1)
                .map_err(|_| MediaError::Microphone)?;
            for (sample, source) in input.iter_mut().zip(frame.pcm.iter()) {
                *sample = f32::from(*source) / 32768.0;
            }
        } else {
            self.mixer.clear_reverse();
        }
        let mut output = [0.0_f32; FRAME_LEN];
        let mut metrics = if self.profile.is_ultra_low_latency() {
            output.copy_from_slice(&input);
            self.ull.process_slice(&mut output);
            let gain = self.settings.input_gain();
            for s in &mut output {
                let amplified = *s * gain;
                *s = soft_limit_peak(amplified.abs(), 0.95, 0.995).copysign(amplified);
            }
            self.send_ull_inline(&output);
            let rms = frame_rms(&output);
            let db = (20.0 * rms.max(1e-6).log10()).clamp(-100.0, 0.0) as f32;
            MicMetrics {
                db,
                speaking: !muted && db > -48.0,
                ..MicMetrics::default()
            }
        } else if let Some(hq) = &mut self.hq {
            let started = Instant::now();
            let fell_back = match hq.process_frame(&input, &mut output) {
                Ok(fb) => fb,
                Err(_) => {
                    hq.process_fallback_frame(&input, &mut output);
                    true
                }
            };
            let elapsed_us = started.elapsed().as_micros() as u32;
            if elapsed_us > 18_000 {
                self.consecutive_overruns = self.consecutive_overruns.saturating_add(1);
            } else {
                self.consecutive_overruns = 0;
            }
            let cpu_overload = elapsed_us > 40_000 || self.consecutive_overruns >= 6;
            if fell_back || cpu_overload {
                self.controls
                    .diagnostics_cpu_fallbacks
                    .fetch_add(1, Ordering::Relaxed);
                if cpu_overload && !fell_back {
                    hq.process_fallback_frame(&input, &mut output);
                }
            }
            let level_db = hq.level_db();
            let active = hq.is_speech_active();
            self.maybe_persist_or_expire_calibration();
            self.record_cpu_us(elapsed_us);
            MicMetrics {
                db: level_db,
                speaking: !muted && active,
                ..MicMetrics::default()
            }
        } else {
            let started = Instant::now();
            output.copy_from_slice(&input);
            let rms = frame_rms(&output);
            let db = (20.0 * rms.max(1e-6).log10()).clamp(-100.0, 0.0) as f32;
            self.record_cpu_us(started.elapsed().as_micros().min(u128::from(u32::MAX)) as u32);
            MicMetrics {
                db,
                speaking: !muted && db > -48.0,
                ..MicMetrics::default()
            }
        };
        if self.mode_crossfade.is_active() {
            self.mode_crossfade.mix_in_place(&self.prev_out, &mut output);
        }
        self.prev_out.copy_from_slice(&output);
        if output.iter().any(|sample| !sample.is_finite()) {
            output.fill(0.0);
        }
        let mut local = [0.0; FRAME_LEN];
        let is_ull = self.profile.is_ultra_low_latency();
        let gain = if is_ull {
            1.0
        } else {
            self.settings.input_gain()
        };
        for ((target, local), sample) in frame.pcm.iter_mut().zip(&mut local).zip(output) {
            if is_ull {
                *local = sample;
            } else {
                let amplified = sample * gain;
                *local = soft_limit_peak(amplified.abs(), 0.95, 0.995).copysign(amplified);
            }
            *target = to_pcm(*local);
        }
        let voice_muted = self.controls.effectively_muted();
        metrics.speaking = if voice_muted || self.settings.input_gain() <= 1e-4 {
            self.speaking_vad.reset();
            false
        } else {
            self.speaking_vad.process(&output)
        };
        let current_epoch = self.controls.capture_epoch.load(Ordering::Acquire) == self.epoch;
        if monitoring
            && current_epoch
            && self.controls.input_device_epoch.load(Ordering::Acquire)
                == self.controls.input_route_epoch.load(Ordering::Acquire)
        {
            frame.local = Some(local);
            frame.local_metrics = metrics;
        }
        let muted = !network || self.controls.effectively_muted() || !current_epoch;
        if muted {
            frame.pcm.fill(0);
        }
        frame.network_metrics = MicMetrics {
            db: if muted { -100.0 } else { metrics.db },
            speaking: !muted && metrics.speaking,
            ..metrics
        };
        if publish {
            self.controls
                .mic_db
                .store(frame.network_metrics.db.to_bits(), Ordering::Release);
            self.controls
                .speaking
                .store(frame.network_metrics.speaking, Ordering::Release);
        }
        Ok(())
    }
}

impl Drop for MicProcessor {
    fn drop(&mut self) {
        if self.failed || self.ull_only {
            return;
        }
        if let (Some(key), Some(hq)) = (hq_pipeline_key(self.profile), self.hq.take()) {
            store_warm_hq_pipeline(key, hq);
        }
    }
}

fn frame_rms(samples: &[f32]) -> f64 {
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn to_pcm(sample: f32) -> i16 {
    (f64::from(sample.clamp(-1.0, 1.0)) * if sample < 0.0 { 32768.0 } else { 32767.0 }).round()
        as i16
}

pub struct MicSubmission {
    source: NativeAudioSource,
    controls: Arc<AudioControls>,
    stop: CancellationToken,
}

impl MicSubmission {
    pub fn new(
        source: NativeAudioSource,
        controls: Arc<AudioControls>,
        stop: CancellationToken,
    ) -> Self {
        Self {
            source,
            controls,
            stop,
        }
    }
    pub fn submit(&self, pcm: &mut [i16; 480], epoch: u64) -> Result<(), MediaError> {
        if self.stop.is_cancelled() {
            pcm.fill(0);
            return Ok(());
        }
        if self.controls.effectively_muted()
            || self.controls.processor_failed.load(Ordering::Acquire)
            || self.controls.capture_epoch.load(Ordering::Acquire) != epoch
            || self.controls.input_device_epoch.load(Ordering::Acquire)
                != self.controls.input_route_epoch.load(Ordering::Acquire)
        {
            pcm.fill(0);
        }
        let frame = AudioFrame {
            data: Cow::Borrowed(pcm),
            sample_rate: 48000,
            num_channels: 1,
            samples_per_channel: 480,
        };
        match self.source.capture_frame(&frame).now_or_never() {
            Some(Ok(())) => Ok(()),
            _ => {
                self.controls
                    .processor_failed
                    .store(true, Ordering::Release);
                Err(MediaError::Microphone)
            }
        }
    }
}

#[cfg(test)]
mod calibration_tests {
    use super::*;

    #[test]
    fn calibration_store_persists_per_device_hashes_id_and_expires_weekly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic-calibration.json");
        let store = MicCalibrationStore::new(path.clone());
        let now = 1_800_000_000;
        let mic_a = "{0.0.1.00000000}.{aaaa-1111}";
        let mic_b = "{0.0.1.00000000}.{bbbb-2222}";
        store.save_at(mic_a, 4.2, now);
        store.save_at(mic_b, 1.5, now);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains(mic_a));
        assert!(!raw.contains(mic_b));
        let loaded_a = store.load_fresh_at(mic_a, now + 60).unwrap();
        assert!((loaded_a.gain_db - 4.2).abs() < 1e-4);
        let loaded_b = store.load_fresh_at(mic_b, now + MIC_CALIBRATION_MAX_AGE_SECS - 1).unwrap();
        assert!((loaded_b.gain_db - 1.5).abs() < 1e-4);
        assert!(store.load_fresh_at(mic_a, now + MIC_CALIBRATION_MAX_AGE_SECS).is_none());
        assert!(store.load_fresh_at(mic_a, now - 10).is_none());
    }

    #[test]
    fn calibration_store_fails_closed_on_corrupt_or_out_of_range_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic-calibration.json");
        let store = MicCalibrationStore::new(path.clone());
        std::fs::write(&path, b"{not json").unwrap();
        assert!(store.load_fresh_at("default", 1_800_000_000).is_none());
        let key = MicCalibrationStore::device_key("default");
        std::fs::write(
            &path,
            format!(
                r#"{{"version":1,"devices":{{"{key}":{{"gain_db":12.0,"calibrated_at_unix":1800000000}}}}}}"#
            ),
        )
        .unwrap();
        assert!(store.load_fresh_at("default", 1_800_000_010).is_none());
    }
}
