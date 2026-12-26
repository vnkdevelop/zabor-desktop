use crate::audio_settings::{AudioSettings, NoiseModel, ThresholdMode};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub input_volume: f32,
    pub output_volume: f32,
    pub selected_input: String,
    pub selected_output: String,
    pub noise_suppression: bool,
    pub user_volumes: Option<BTreeMap<String, f32>>,
    pub language: Option<String>,
    pub mic_threshold_mode: Option<ThresholdMode>,
    pub manual_threshold_value: Option<f32>,
    pub smart_noise_model: Option<NoiseModel>,
    pub speech_analyzer: Option<bool>,
    pub echo_cancellation: Option<bool>,
    pub suppression_strength: Option<f32>,
    pub ultra_low_latency: Option<bool>,
}

impl From<&AudioSettings> for Settings {
    fn from(settings: &AudioSettings) -> Self {
        Self {
            input_volume: settings.input_volume,
            output_volume: settings.output_volume,
            selected_input: settings.selected_input.clone(),
            selected_output: settings.selected_output.clone(),
            noise_suppression: settings.noise_suppression,
            user_volumes: Some(settings.user_volumes.clone()),
            language: Some(settings.language.clone()),
            mic_threshold_mode: Some(settings.mic_threshold_mode),
            manual_threshold_value: Some(settings.manual_threshold_value),
            smart_noise_model: Some(settings.smart_noise_model),
            speech_analyzer: Some(settings.speech_analyzer),
            echo_cancellation: Some(settings.echo_cancellation),
            suppression_strength: Some(settings.suppression_strength),
            ultra_low_latency: Some(settings.ultra_low_latency),
        }
    }
}

impl Settings {
    pub fn valid(&self) -> bool {
        self.input_volume.is_finite()
            && self.output_volume.is_finite()
            && [&self.selected_input, &self.selected_output]
                .into_iter()
                .all(|id| !id.is_empty() && id.len() <= 4096)
            && self
                .language
                .as_ref()
                .is_none_or(|language| matches!(language.as_str(), "ru" | "en"))
            && [self.manual_threshold_value, self.suppression_strength]
                .into_iter()
                .flatten()
                .all(f32::is_finite)
            && self.user_volumes.as_ref().is_none_or(|volumes| {
                volumes.len() <= 4096
                    && volumes.iter().all(|(id, volume)| {
                        !id.is_empty() && id.len() <= 4096 && volume.is_finite()
                    })
            })
    }

    pub(crate) fn apply(&self, current: &AudioSettings) -> Option<AudioSettings> {
        if !self.valid() {
            return None;
        }
        let mut settings = current.clone();
        settings.input_volume = self.input_volume.clamp(0.0, 200.0);
        settings.output_volume = self.output_volume.clamp(0.0, 200.0);
        settings.selected_input.clone_from(&self.selected_input);
        settings.selected_output.clone_from(&self.selected_output);
        settings.noise_suppression = self.noise_suppression;
        if let Some(volumes) = &self.user_volumes {
            settings.user_volumes = volumes
                .iter()
                .map(|(id, volume)| (id.clone(), volume.clamp(0.0, 200.0)))
                .collect();
        }
        if let Some(language) = &self.language {
            settings.language.clone_from(language);
        }
        if let Some(mode) = self.mic_threshold_mode {
            settings.mic_threshold_mode = mode;
        }
        if let Some(value) = self.manual_threshold_value {
            settings.manual_threshold_value = if value >= 0.0 {
                -42.0
            } else {
                value.clamp(-60.0, -12.0)
            };
        }
        if let Some(model) = self.smart_noise_model {
            settings.smart_noise_model = model;
        }
        if let Some(value) = self.speech_analyzer {
            settings.speech_analyzer = value;
        }
        if let Some(value) = self.echo_cancellation {
            settings.echo_cancellation = value;
        }
        if let Some(value) = self.suppression_strength {
            settings.suppression_strength = value.clamp(5.0, 30.0).round();
        }
        if let Some(value) = self.ultra_low_latency {
            settings.ultra_low_latency = value;
        }
        Some(settings)
    }
}

#[allow(dead_code)]
pub struct SettingsAdapter;

#[allow(dead_code)]
impl SettingsAdapter {
    pub fn to_wire(settings: &AudioSettings) -> Settings {
        Settings::from(settings)
    }

    pub fn to_profile(settings: &AudioSettings) -> zabor_core::VoiceProfile {
        settings.voice_profile()
    }

    pub fn apply_profile(
        current: &AudioSettings,
        profile: zabor_core::VoiceProfile,
    ) -> AudioSettings {
        let mut next = current.clone();
        match profile {
            zabor_core::VoiceProfile::UltraLowLatencyFixed => {
                next.ultra_low_latency = true;
            }
            zabor_core::VoiceProfile::HighQuality(cfg) => {
                next.ultra_low_latency = false;
                next.noise_suppression = cfg.expander_enabled;
                next.speech_analyzer = cfg.speech_analyzer;
                next.echo_cancellation = cfg.echo_cancellation;
                next.suppression_strength = cfg.suppression_strength.clamp(5.0, 30.0).round();
                next.smart_noise_model = match cfg.denoiser {
                    zabor_core::DenoiserKind::RnnoiseV02 => NoiseModel::Rnnoise,
                    zabor_core::DenoiserKind::DeepFilterNet3
                    | zabor_core::DenoiserKind::DeepFilterNet3Ll => NoiseModel::Deepfilter,
                };
                if let Some(db) = cfg.manual_threshold_db {
                    next.mic_threshold_mode = ThresholdMode::Manual;
                    next.manual_threshold_value = db.clamp(-60.0, -12.0);
                } else {
                    next.mic_threshold_mode = ThresholdMode::Auto;
                }
            }
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn projection_excludes_unknown_local_and_server_fields_and_patch_preserves_them() {
        let original = AudioSettings::from_json(
            &json!({"inputVolume":75,"relayOnly":true,"nativeOnly":{"fixture":"private"},"userVolumes":{"peer":125}}),
        );
        let mut dto = Settings::from(&original);
        let wire = serde_json::to_value(&dto).unwrap();
        assert!(wire.get("nativeOnly").is_none());
        assert!(wire.get("relayOnly").is_none());
        dto.input_volume = 150.0;
        dto.user_volumes = None;
        let updated = dto.apply(&original).unwrap();
        assert_eq!(updated.input_volume, 150.0);
        assert_eq!(updated.extra, original.extra);
        assert_eq!(updated.user_volumes, original.user_volumes);
        assert!(updated.relay_only);
    }

    #[test]
    fn inbound_settings_reject_unknown_fields_and_invalid_bounded_values() {
        let mut wire = serde_json::to_value(Settings::from(&AudioSettings::default())).unwrap();
        wire["password"] = json!("fixture-only");
        assert!(serde_json::from_value::<Settings>(wire).is_err());
        let mut dto = Settings::from(&AudioSettings::default());
        dto.input_volume = f32::NAN;
        assert!(!dto.valid());
        dto.input_volume = 100.0;
        dto.selected_input.clear();
        assert!(!dto.valid());
        dto.selected_input = "default".into();
        dto.user_volumes = Some((0..4097).map(|id| (id.to_string(), 100.0)).collect());
        assert!(!dto.valid());
    }

    #[test]
    fn legacy_numeric_normalization_and_optional_fields_keep_original_preferences() {
        let original = AudioSettings::default();
        let mut dto = Settings::from(&original);
        dto.input_volume = 250.0;
        dto.manual_threshold_value = Some(0.5);
        dto.suppression_strength = Some(16.6);
        dto.speech_analyzer = None;
        let updated = dto.apply(&original).unwrap();
        assert_eq!(updated.input_volume, 200.0);
        assert_eq!(updated.manual_threshold_value, -42.0);
        assert_eq!(updated.suppression_strength, 17.0);
        assert_eq!(updated.speech_analyzer, original.speech_analyzer);
    }

    #[test]
    fn settings_adapter_round_trips_profile_without_losing_hq_preferences() {
        let hq = AudioSettings::from_json(&json!({
            "noiseSuppression": true,
            "smartNoiseModel": "deepfilter",
            "suppressionStrength": 22,
            "echoCancellation": true,
            "micThresholdMode": "manual",
            "manualThresholdValue": -38,
            "ultraLowLatency": false
        }));
        let ull_settings =
            SettingsAdapter::apply_profile(&hq, zabor_core::VoiceProfile::UltraLowLatencyFixed);
        assert!(ull_settings.ultra_low_latency);
        assert!(SettingsAdapter::to_profile(&ull_settings).is_ultra_low_latency());
        assert_eq!(ull_settings.smart_noise_model, NoiseModel::Deepfilter);
        assert_eq!(ull_settings.suppression_strength, 22.0);
        assert!(ull_settings.echo_cancellation);
        let wire = serde_json::to_value(SettingsAdapter::to_wire(&ull_settings)).unwrap();
        assert_eq!(wire["ultraLowLatency"], true);
        let back: Settings = serde_json::from_value(wire).unwrap();
        let restored = back.apply(&ull_settings).unwrap();
        let mut hq_again = restored.clone();
        hq_again.ultra_low_latency = false;
        assert_eq!(SettingsAdapter::to_profile(&hq_again), SettingsAdapter::to_profile(&hq));
    }
}
