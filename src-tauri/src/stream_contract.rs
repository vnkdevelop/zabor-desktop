use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_STREAMS: usize = 3;
pub const MAX_PICKER_SOURCES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum VoiceContext {
    Channel { id: String },
    Call { id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Context {
    pub account_generation: u32,
    pub view_generation: u32,
    pub owner: String,
    pub voice: VoiceContext,
}

impl Context {
    pub fn valid(&self) -> bool {
        let (VoiceContext::Channel { id } | VoiceContext::Call { id }) = &self.voice;
        self.account_generation != 0
            && self.view_generation != 0
            && valid_id(&self.owner)
            && valid_id(id)
    }

    pub fn permits_peer(&self, peer: &str) -> bool {
        match &self.voice {
            VoiceContext::Channel { .. } => valid_id(peer) && peer != self.owner,
            VoiceContext::Call { id } => peer == id && peer != self.owner,
        }
    }
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub slot: u8,
    pub peer: String,
    pub source_generation: u32,
    pub native_generation: String,
    pub source_epoch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub context: Context,
    pub revision: u32,
    pub sharing: bool,
    pub sources: Vec<Source>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FrameRequest {
    pub context: Context,
    pub slot: u8,
    pub source_generation: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VolumeRequest {
    pub context: Context,
    pub slot: u8,
    pub source_generation: u32,
    pub volume: u16,
}

impl VolumeRequest {
    pub fn valid(&self) -> bool {
        self.context.valid() && usize::from(self.slot) < MAX_STREAMS && self.source_generation != 0 && self.volume <= 200
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeReceipt {
    pub context: Context,
    pub source: Source,
    pub volume: u16,
    pub configured: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Interest {
    pub context: Context,
    pub revision: u32,
    pub state_revision: u32,
    pub visible: bool,
    pub slots: Vec<u8>,
    #[serde(default)]
    pub focus: Option<u8>,
}

impl Interest {
    pub fn valid(&self) -> bool {
        let mut unique = BTreeSet::new();
        self.context.valid()
            && self.revision != 0
            && self.state_revision != 0
            && self.slots.len() <= MAX_STREAMS
            && (self.visible || self.slots.is_empty())
            && self.focus.is_none_or(|focus| self.slots.contains(&focus))
            && self
                .slots
                .iter()
                .all(|slot| usize::from(*slot) < MAX_STREAMS && unique.insert(*slot))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InterestReceipt {
    pub context: Context,
    pub revision: u32,
    pub slots: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PickerKind { Screen, Window, Camera }

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerSource {
    pub id: String,
    pub name: String,
    pub kind: PickerKind,
    pub preview_revision: u32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerSnapshot {
    pub context: Context,
    pub revision: u32,
    pub sources: Vec<PickerSource>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum CaptureAction {
    Start {
        context: Context,
        source: String,
        quality: Quality,
        #[serde(rename = "includeAudio")]
        include_audio: bool,
        #[serde(rename = "allowRemoteControl")]
        allow_remote_control: bool,
    },
    Stop { context: Context },
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Quality {
    Low,
    Medium,
    High,
    Camera,
}

impl CaptureAction {
    pub fn context(&self) -> &Context {
        match self {
            Self::Start { context, .. } | Self::Stop { context } => context,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Stale,
    Busy,
    Unavailable,
    Exhausted,
    DemandHookRequired,
    CaptureHookRequired,
    CleanupHookRequired,
    AudioUnsupported,
    ControlUnsupported,
    Timeout,
    CleanupIncomplete,
    SourcesChanged,
    HostHidden,
}

impl Error {
    pub fn code(self) -> &'static str {
        match self {
            Self::Invalid => "invalid-native-stream-request",
            Self::Stale => "stale-native-stream-context",
            Self::Busy => "native-stream-busy",
            Self::Unavailable => "native-stream-unavailable",
            Self::Exhausted => "native-stream-generation-exhausted",
            Self::DemandHookRequired => "native-stream-demand-hook-required",
            Self::CaptureHookRequired => "native-stream-capture-hook-required",
            Self::CleanupHookRequired => "native-stream-cleanup-hook-required",
            Self::AudioUnsupported => "native-stream-volume-hook-required",
            Self::ControlUnsupported => "native-stream-host-control-hook-required",
            Self::Timeout => "native-stream-timeout",
            Self::CleanupIncomplete => "native-stream-cleanup-incomplete",
            Self::SourcesChanged => "native-stream-sources-changed",
            Self::HostHidden => "native-stream-host-hidden",
        }
    }
}
