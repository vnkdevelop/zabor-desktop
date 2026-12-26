use crate::audio_settings::AudioSettings;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum PrivacyAction {
    Snapshot {},
    SetRelayOnly { enabled: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrivacyApplication {
    NextVoiceSession,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyPreferences {
    pub relay_only: bool,
    pub applies_to: PrivacyApplication,
}

impl From<&AudioSettings> for PrivacyPreferences {
    fn from(settings: &AudioSettings) -> Self {
        Self {
            relay_only: settings.relay_only,
            applies_to: PrivacyApplication::NextVoiceSession,
        }
    }
}
