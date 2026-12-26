use super::super::{Command, UiEvent};
use crate::auth::{AuthError, User};
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceEvidence {
    pub id: String,
    pub rtp: crate::media::audio_evidence::AudioRtpEvidence,
    pub playback: Option<crate::audio_mix::AudioLaneEvidence>,
    pub shared_output: Option<crate::audio_mix::AudioOutputEvidence>,
    #[serde(skip)]
    pub lifetime: crate::media::PeerLifetime,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum VoiceAction {
    Join { id: String },
    Call { id: String },
    Answer { id: String, accept: bool },
}

impl VoiceAction {
    pub fn valid(&self) -> bool {
        let id = match self {
            Self::Join { id } | Self::Call { id } | Self::Answer { id, .. } => id,
        };
        !id.is_empty() && id.len() <= 4096 && !id.chars().any(char::is_control)
    }

    pub(super) fn into_command(self) -> Command {
        match self {
            Self::Join { id } => Command::Join(id),
            Self::Call { id } => Command::Call(id),
            Self::Answer { id, accept } => Command::AnswerCall(id, accept),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum VoiceResult {
    Joined { id: String, users: Vec<User> },
    Calling { id: String },
    Declined,
    Rejected { reason: VoiceFailure },
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum VoiceFailure {
    Microphone,
    Full,
    Network,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PeerConnection {
    New,
    Connecting,
    Connected,
    Disconnected,
    Failed,
    Closed,
}

impl From<libwebrtc::peer_connection::PeerConnectionState> for PeerConnection {
    fn from(state: libwebrtc::peer_connection::PeerConnectionState) -> Self {
        use libwebrtc::peer_connection::PeerConnectionState;
        match state {
            PeerConnectionState::New => Self::New,
            PeerConnectionState::Connecting => Self::Connecting,
            PeerConnectionState::Connected => Self::Connected,
            PeerConnectionState::Disconnected => Self::Disconnected,
            PeerConnectionState::Failed => Self::Failed,
            PeerConnectionState::Closed => Self::Closed,
        }
    }
}

impl VoiceResult {
    pub(crate) fn from_event(event: &UiEvent) -> Result<Self, AuthError> {
        match event {
            UiEvent::Voice(id, users) if !id.is_empty() => Ok(Self::Joined {
                id: id.clone(),
                users: users.clone(),
            }),
            UiEvent::Calling(id) => Ok(Self::Calling { id: id.clone() }),
            UiEvent::IncomingDismissed => Ok(Self::Declined),
            UiEvent::VoiceEnded => Ok(Self::Rejected {
                reason: VoiceFailure::Network,
            }),
            UiEvent::Toast(key) => Ok(Self::Rejected {
                reason: match *key {
                    "toasts.micNotFound" => VoiceFailure::Microphone,
                    "modals.channelFull.title" => VoiceFailure::Full,
                    _ => VoiceFailure::Network,
                },
            }),
            UiEvent::Error(error) => Err(error.clone()),
            _ => Err(AuthError::Network),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn voice_actions_reject_foreign_ownership_and_unbounded_ids() {
        assert!(serde_json::from_value::<VoiceAction>(
            json!({"kind":"join","id":"channel","owner":"other"})
        )
        .is_err());
        for id in [String::new(), "channel\n".into(), "x".repeat(4097)] {
            assert!(!VoiceAction::Join { id }.valid());
        }
        assert!(VoiceAction::Call { id: "peer".into() }.valid());
        assert!(VoiceAction::Answer {
            id: "peer".into(),
            accept: false
        }
        .valid());
    }

    #[test]
    fn terminal_voice_result_cannot_be_invented_from_generic_connection_or_enqueue_events() {
        assert!(VoiceResult::from_event(&UiEvent::Connected).is_err());
        assert!(VoiceResult::from_event(&UiEvent::Voice(String::new(), Vec::new())).is_err());
        assert!(matches!(
            VoiceResult::from_event(&UiEvent::Toast("modals.channelFull.title")),
            Ok(VoiceResult::Rejected {
                reason: VoiceFailure::Full
            })
        ));
        assert!(matches!(
            VoiceResult::from_event(&UiEvent::Toast("toasts.micNotFound")),
            Ok(VoiceResult::Rejected {
                reason: VoiceFailure::Microphone
            })
        ));
        let result = VoiceResult::from_event(&UiEvent::Calling("peer".into())).unwrap();
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            json!({"kind":"calling","id":"peer"})
        );
    }
}
