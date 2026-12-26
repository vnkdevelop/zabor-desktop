use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio::sync::{watch, Notify, Semaphore};
use tokio_util::sync::CancellationToken;
use zabor_native::application::account::{
    Error as AccountError, Operation, Outcome, PeerConnection, Presentation, ProfileAction,
    RosterAction, Settings, VoiceAction,
};
use zabor_native::application::{Application, ApplicationError, UiEvent};
use zabor_native::auth::{AuthError, Credentials, Registration};
use zabor_native::critical_intents::{IntentScope, IntentTicket};
use zabor_native::media::PeerLifetime;
use zeroize::Zeroizing;

#[path = "account_desktop.rs"]
mod desktop;
pub use desktop::DesktopOwner;
pub(crate) use desktop::DesktopIdentity;

#[path = "account_desktop_effects.rs"]
mod desktop_effects;

const MAX_INPUT: usize = 8 * 1024 * 1024;
const MAX_PASTED_IMAGE_INPUT: usize = 24 * 1024 * 1024;
const MAX_OUTPUT: usize = 16 * 1024 * 1024;
const MAX_EVENTS: usize = 32;
const MAX_EVENT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct Error {
    code: &'static str,
    key: &'static str,
    minutes: Option<u64>,
}

impl Error {
    fn new(code: &'static str) -> Self {
        Self {
            code,
            key: "validation.connectionError",
            minutes: None,
        }
    }
}

impl From<AccountError> for Error {
    fn from(error: AccountError) -> Self {
        match error {
            AccountError::Auth(error) => Self {
                code: match error {
                    AuthError::InvalidPassword => "invalid-password",
                    AuthError::Throttled(_) => "throttled",
                    AuthError::CaptchaRequired => "CAPTCHA_REQUIRED",
                    AuthError::CaptchaInvalid => "CAPTCHA_INVALID",
                    AuthError::CaptchaExpired => "CAPTCHA_EXPIRED",
                    AuthError::ClientRejected => "client-rejected",
                    AuthError::Validation(_) => "validation",
                    AuthError::Network => "network",
                },
                key: error.key(),
                minutes: if let AuthError::Throttled(minutes) = error {
                    Some(minutes.min(10080))
                } else {
                    None
                },
            },
            AccountError::Busy => Self::new("busy"),
            AccountError::Timeout => Self::new("timeout"),
            AccountError::Cancelled => Self::new("cancelled"),
            AccountError::StreamUnavailable | AccountError::Stream(_) => Self::new("stream-unavailable"),
            AccountError::Application(ApplicationError::Full) => Self::new("queue-full"),
            AccountError::Application(_) => Self::new("application-unavailable"),
            AccountError::InvalidTimeout => Self::new("invalid-timeout"),
            AccountError::FileUnavailable | AccountError::FileBusy => Self {
                code: if error == AccountError::FileBusy {
                    "file-busy"
                } else {
                    "file-unavailable"
                },
                key: "chat.file.failed",
                minutes: None,
            },
            AccountError::ChatStorage => Self {
                code: "chat-storage-unavailable",
                key: "chat.storageFailed",
                minutes: None,
            },
            AccountError::ChatUnavailable => Self {
                code: "chat-unavailable",
                key: "chat.file.failed",
                minutes: None,
            },
            AccountError::ChatIdentity => Self {
                code: "chat-key-changed",
                key: "chat.keyChanged",
                minutes: None,
            },
            AccountError::ChatEpochMismatch => Self {
                code: "epoch_mismatch",
                key: "chat.errors.epochMismatch",
                minutes: None,
            },
            AccountError::ChatProtocolIncompatible => Self {
                code: "protocol_incompatible",
                key: "chat.errors.protocolIncompatible",
                minutes: None,
            },
            AccountError::ChatOfflineQueueFull => Self {
                code: "offline_queue_full",
                key: "chat.errors.offlineQueueFull",
                minutes: None,
            },
            AccountError::ChatOfflineRecipientUnsupported => Self {
                code: "offline_recipient_unsupported",
                key: "chat.errors.offlineRecipientUnsupported",
                minutes: None,
            },
            AccountError::SessionStorage | AccountError::SessionOwner => Self {
                code: if error == AccountError::SessionOwner {
                    "session-owner-mismatch"
                } else {
                    "session-storage-unavailable"
                },
                key: "validation.sessionSaveError",
                minutes: None,
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Request {
    Connect {},
    ResumeSession {
        generation: Option<u32>,
    },
    Exists {
        username: String,
    },
    Login {
        username: String,
        password: Zeroizing<String>,
    },
    Register {
        username: String,
        password: Zeroizing<String>,
        name: String,
        avatar: Option<String>,
        color: String,
        #[serde(rename = "captchaId")]
        captcha_id: String,
        answer: String,
    },
    Captcha {},
    ReadSettings {},
    SaveSettings {
        settings: Box<Settings>,
    },
    Privacy {
        generation: u32,
        owner: String,
        action: zabor_native::application::account::PrivacyAction,
    },
    Roster {
        action: RosterAction,
    },
    Profile {
        action: ProfileAction,
    },
    Chat {
        generation: u32,
        owner: String,
        action: zabor_native::application::account::ChatAction,
    },
    Files {
        generation: u32,
        owner: String,
        action: zabor_native::application::account::FileAction,
    },
    SendDroppedFiles {
        generation: u32,
        owner: String,
        peer: String,
        #[serde(rename = "dropId")]
        drop_id: uuid::Uuid,
    },
    DiscardDroppedFiles {
        generation: u32,
        owner: String,
        #[serde(rename = "dropId")]
        drop_id: uuid::Uuid,
    },
    CancelFile {
        generation: u32,
        owner: String,
        peer: String,
        id: String,
    },
    Voice {
        generation: u32,
        action: VoiceAction,
    },
    LeaveVoice {
        generation: u32,
    },
    VoiceState {
        generation: u32,
    },
    VoiceEvidence {
        generation: u32,
        id: String,
    },
    Achievements {
        generation: u32,
        revision: u32,
        #[serde(rename = "userId")]
        user_id: Option<String>,
    },
    CloseAchievements {
        generation: u32,
        revision: u32,
    },
    AcknowledgeAchievements {
        generation: u32,
        revision: u32,
        accept: bool,
    },
}

impl Request {
    fn operation(self) -> Result<Operation, Error> {
        Ok(match self {
            Self::Connect {} => Operation::Connect,
            Self::ResumeSession { .. } => Operation::ResumeSession,
            Self::Exists { username } => Operation::CheckUserExists(username),
            Self::Login { username, password } => Operation::Authenticate {
                credentials: Credentials { username, password },
                registration: None,
            },
            Self::Register {
                username,
                password,
                name,
                avatar,
                color,
                captcha_id,
                answer,
            } => {
                if avatar
                    .as_ref()
                    .is_some_and(|avatar| avatar.len() > zabor_native::avatar::MAX_WIRE_BYTES)
                    || color.len() != 7
                    || !color.starts_with('#')
                    || !color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
                    || captcha_id.len() > 4096
                    || answer.len() > 64
                {
                    return Err(Error::new("invalid-request"));
                }
                Operation::Authenticate {
                    credentials: Credentials { username, password },
                    registration: Some(Registration {
                        name,
                        avatar,
                        color,
                        captcha_id,
                        answer,
                    }),
                }
            }
            Self::Captcha {} => Operation::Captcha,
            Self::ReadSettings {} => Operation::ReadSettings,
            Self::Privacy { action, .. } => Operation::Privacy(action),
            Self::SaveSettings { settings } => {
                if !settings.valid() {
                    return Err(Error::new("invalid-request"));
                }
                Operation::SaveSettings(settings)
            }
            Self::Roster { action } => {
                if !action.valid() {
                    return Err(Error::new("invalid-request"));
                }
                Operation::Roster(action)
            }
            Self::Profile { action } => {
                action
                    .validate()
                    .map_err(|error| Error::from(AccountError::Auth(error)))?;
                Operation::Profile(action)
            }
            Self::Voice { action, .. } => {
                if !action.valid() {
                    return Err(Error::new("invalid-request"));
                }
                Operation::Voice(action)
            }
            Self::VoiceEvidence { id, .. } => Operation::VoiceEvidence(id),
            Self::Chat { action, .. } => {
                if !action.valid() {
                    return Err(Error::new("invalid-request"));
                }
                Operation::Chat(action)
            }
            Self::Files { action, .. } => {
                if !action.valid() {
                    return Err(Error::new("invalid-request"));
                }
                Operation::Files(action)
            }
            Self::SendDroppedFiles { .. }
            | Self::DiscardDroppedFiles { .. }
            | Self::LeaveVoice { .. }
            | Self::CancelFile { .. }
            | Self::VoiceState { .. }
            | Self::Achievements { .. }
            | Self::CloseAchievements { .. }
            | Self::AcknowledgeAchievements { .. } => {
                return Err(Error::new("invalid-request"));
            }
        })
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Reply {
    Connected,
    SessionResumed {
        data: Option<Box<Presentation>>,
    },
    Exists {
        exists: bool,
    },
    NeedsRegistration,
    SignedIn {
        data: Box<Presentation>,
    },
    Captcha {
        id: String,
        #[serde(rename = "imageBase64")]
        image: String,
    },
    Settings {
        settings: Box<Settings>,
    },
    Privacy {
        preferences: zabor_native::application::account::PrivacyPreferences,
    },
    Roster {
        data: Box<Presentation>,
    },
    User {
        user: Option<Box<zabor_native::auth::User>>,
    },
    Members {
        members: Vec<zabor_native::auth::User>,
    },
    Confirmed,
    Deleted,
    Voice {
        result: zabor_native::application::account::VoiceResult,
        state: crate::voice_presentation::PresentationState,
    },
    VoiceLeft {
        #[serde(rename = "channelHintSent")]
        channel_hint_sent: bool,
        #[serde(rename = "streamHintSent")]
        stream_hint_sent: bool,
        state: crate::voice_presentation::PresentationState,
    },
    VoiceState {
        state: crate::voice_presentation::PresentationState,
    },
    VoiceEvidence {
        evidence: zabor_native::application::account::VoiceEvidence,
    },
    Achievements {
        presentation: crate::achievement_bridge::Presentation,
    },
    AchievementClosed {
        closed: bool,
    },
    AchievementAcknowledged {
        accepted: bool,
    },
    ChatReady {
        owner: String,
    },
    FileCancelled,
    FilePreview {
        #[serde(rename = "dataUrl")]
        data_url: String,
    },
    Chat {
        data: Box<zabor_native::application::account::ChatView>,
    },
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum Event {
    Snapshot {
        data: Box<Presentation>,
    },
    UserStatus {
        status: zabor_native::application::account::UserStatus,
    },
    Ping {
        milliseconds: Option<u32>,
    },
    Disconnected,
    SignedOut,
    ForceLogout,
    Error {
        error: Error,
    },
    Toast {
        key: &'static str,
    },
    Voice {
        state: crate::voice_presentation::PresentationState,
    },
    PeerConnection {
        id: String,
        connection: PeerConnection,
    },
    AchievementProposal {
        proposal: crate::achievement_bridge::Proposal,
    },
    IncomingChannelCall {
        invite: zabor_native::auth::ChannelInvite,
    },
    AchievementUnlocked {
        id: String,
        #[serde(rename = "hiddenDef", skip_serializing_if = "Option::is_none")]
        hidden_def: Option<zabor_native::achievements::HiddenDefinition>,
    },
    Chat {
        data: Box<zabor_native::application::account::ChatView>,
    },
    ChatFileProgress {
        data: Box<FileProgress>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileProgress {
    owner: String,
    peer: String,
    id: String,
    progress: f64,
    view_sequence: u64,
    #[serde(skip)]
    original: zabor_native::chat::FileProgressReceipt,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReplyMessage {
    generation: u32,
    event_sequence: u64,
    result: Reply,
}

#[derive(Serialize)]
struct PublicEvent {
    sequence: u64,
    event: Event,
}

#[derive(Serialize)]
struct EventMessage {
    generation: u32,
    events: Vec<PublicEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    voice: Option<VoiceHeartbeat>,
    #[serde(rename = "streamRevision", skip_serializing_if = "Option::is_none")]
    stream_revision: Option<u32>,
    #[serde(rename = "rcChanged", skip_serializing_if = "Option::is_none")]
    rc_changed: Option<bool>,
}

#[derive(Serialize)]
struct VoiceSnapshot {
    sequence: u64,
    state: crate::voice_presentation::PresentationState,
}

#[derive(Serialize)]
struct VoiceHeartbeat {
    sequence: u64,
    #[serde(rename = "baseSequence")]
    base_sequence: u64,
    compact: bool,
    state: VoiceTelemetry,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceTelemetry {
    channel_id: Option<String>,
    call_id: Option<String>,
    users: Vec<zabor_native::application::account::UserStatus>,
    accepted: bool,
    incoming: Option<crate::voice_presentation::Caller>,
    peers: Vec<crate::voice_presentation::Peer>,
}

struct CountWriter {
    remaining: usize,
}

impl Write for CountWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.remaining = self
            .remaining
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("account-payload-too-large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn size(value: &impl Serialize, limit: usize) -> Result<usize, Error> {
    let mut writer = CountWriter { remaining: limit };
    serde_json::to_writer(&mut writer, value).map_err(|_| Error::new("payload-too-large"))?;
    Ok(limit - writer.remaining)
}

fn bounded_value(value: &impl Serialize) -> Result<Value, Error> {
    size(value, MAX_OUTPUT)?;
    serde_json::to_value(value).map_err(|_| Error::new("invalid-response"))
}

struct QueuedEvent {
    sequence: u64,
    guards: Vec<(IntentTicket, IntentScope)>,
    lifetimes: Vec<PeerLifetime>,
    event: Event,
    bytes: usize,
}

struct PeerState {
    guards: Vec<(IntentTicket, IntentScope)>,
    lifetime: PeerLifetime,
    connection: PeerConnection,
}

struct AchievementEvent {
    guards: Vec<(IntentTicket, IntentScope)>,
    owner: String,
    event: zabor_native::application::app_ui::Event,
}

struct ChatState {
    guards: Vec<(IntentTicket, IntentScope)>,
    data: Box<zabor_native::application::account::ChatView>,
    sequence: u64,
    bytes: usize,
}

struct MailboxState {
    queue: VecDeque<QueuedEvent>,
    bytes: usize,
    failed: bool,
    sequence: u64,
    voice_sequence: u64,
    presentation: Option<(Vec<(IntentTicket, IntentScope)>, Presentation)>,
    voice: Option<(
        Vec<(IntentTicket, IntentScope)>,
        crate::voice_presentation::PresentationState,
    )>,
    peers: BTreeMap<String, PeerState>,
    achievement_events: VecDeque<AchievementEvent>,
    chats: BTreeMap<String, ChatState>,
}

struct Mailbox {
    state: Mutex<MailboxState>,
    changed: Notify,
    stop: OnceLock<CancellationToken>,
    owner: OnceLock<Weak<Application>>,
    achievements: crate::achievement_bridge::Controller,
}

impl Mailbox {
    fn new() -> Self {
        Self {
            state: Mutex::new(MailboxState {
                queue: VecDeque::new(),
                bytes: 0,
                failed: false,
                sequence: 0,
                voice_sequence: 0,
                presentation: None,
                voice: None,
                peers: BTreeMap::new(),
                achievement_events: VecDeque::new(),
                chats: BTreeMap::new(),
            }),
            changed: Notify::new(),
            stop: OnceLock::new(),
            owner: OnceLock::new(),
            achievements: crate::achievement_bridge::Controller::default(),
        }
    }

    fn fail(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.failed = true;
            state.queue.clear();
            state.bytes = 0;
            state.presentation = None;
            state.voice = None;
            state.peers.clear();
            state.achievement_events.clear();
            state.chats.clear();
        }
        if let Some(stop) = self.stop.get() {
            stop.cancel();
        }
        self.changed.notify_waiters();
    }

    fn failed(&self) -> bool {
        self.state.lock().map(|state| state.failed).unwrap_or(true)
    }

    fn sequence(&self) -> Result<u64, Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if state.failed {
            return Err(Error::new("events-overflow"));
        }
        Ok(state.sequence)
    }

    fn authenticated_owner(&self, application: &Application) -> Result<String, Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if state.failed {
            return Err(Error::new("events-overflow"));
        }
        let (guards, data) = state
            .presentation
            .as_ref()
            .ok_or_else(|| Error::new("not-authenticated"))?;
        if application.stop_token().is_cancelled()
            || guards
                .iter()
                .any(|(ticket, scope)| !application.intents().is_current(*ticket, *scope))
        {
            return Err(Error::new("stale-session"));
        }
        Ok(data.user.id.clone())
    }

    fn snapshot_reply(&self, owner: &str) -> Result<(Box<Presentation>, u64), Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if state.failed {
            return Err(Error::new("events-overflow"));
        }
        let (guards, data) = state
            .presentation
            .as_ref()
            .filter(|(_, data)| data.user.id == owner)
            .ok_or_else(|| Error::new("snapshot-unavailable"))?;
        if self.stop.get().is_some_and(CancellationToken::is_cancelled)
            || self.owner.get().is_some_and(|owner| {
                owner.upgrade().is_none_or(|owner| {
                    owner.stop_token().is_cancelled()
                        || guards
                            .iter()
                            .any(|(ticket, scope)| !owner.intents().is_current(*ticket, *scope))
                })
            })
        {
            return Err(Error::new("stale-session"));
        }
        let mut data = Box::new(data.clone());
        if let Some(application) = self.owner.get().and_then(Weak::upgrade) {
            Self::project_local_controls(&mut data, &application);
        }
        Ok((data, state.sequence))
    }

    fn chat_reply(
        &self,
        application: &Application,
        owner: &str,
        peer: &str,
    ) -> Result<(Box<zabor_native::application::account::ChatView>, u64), Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if state.failed {
            return Err(Error::new("events-overflow"));
        }
        let chat = state
            .chats
            .get(peer)
            .ok_or_else(|| Error::new("chat-unavailable"))?;
        if application.stop_token().is_cancelled()
            || chat.data.owner != owner
            || chat
                .guards
                .iter()
                .any(|(ticket, scope)| !application.intents().is_current(*ticket, *scope))
            || !state.presentation.as_ref().is_some_and(|(guards, data)| {
                data.user.id == owner
                    && data.friends.iter().any(|friend| friend.id == peer)
                    && guards
                        .iter()
                        .all(|(ticket, scope)| application.intents().is_current(*ticket, *scope))
            })
        {
            return Err(Error::new("stale-session"));
        }
        Ok((chat.data.clone(), chat.sequence))
    }

    fn local_speaking_override(application: &Application) -> Option<bool> {
        application.audio_runtime.demand.has_voice().then(|| {
            application
                .audio_preferences
                .controls
                .speaking
                .load(std::sync::atomic::Ordering::Acquire)
                && !application.audio_preferences.controls.effectively_muted()
        })
    }

    fn project_local_mute_state(data: &mut Presentation, application: &Application) {
        let state = application.audio_preferences.controls.user_state();
        (data.user.is_muted, data.user.is_deafened) = state;
        let owner_id = data.user.id.clone();
        for member in data
            .channel_users
            .values_mut()
            .flatten()
            .filter(|member| member.id == owner_id)
        {
            (member.is_muted, member.is_deafened) = state;
        }
    }

    fn project_local_controls(data: &mut Presentation, application: &Application) {
        let state = application.audio_preferences.controls.user_state();
        (data.user.is_muted, data.user.is_deafened) = state;
        let speaking = Self::local_speaking_override(application);
        if let Some(speaking) = speaking {
            data.user.is_speaking = speaking;
        }
        let owner_id = data.user.id.clone();
        for member in data
            .channel_users
            .values_mut()
            .flatten()
            .filter(|member| member.id == owner_id)
        {
            (member.is_muted, member.is_deafened) = state;
            if let Some(speaking) = speaking {
                member.is_speaking = speaking;
            }
        }
    }

    fn voice_reply(
        &self,
        application: &Application,
    ) -> Result<crate::voice_presentation::PresentationState, Error> {
        self.voice_snapshot(application)
            .map(|snapshot| snapshot.state)
    }

    fn voice_snapshot(&self, application: &Application) -> Result<VoiceSnapshot, Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if state.failed {
            return Err(Error::new("events-overflow"));
        }
        let mut voice = state
            .voice
            .as_ref()
            .filter(|(guards, _)| {
                guards
                    .iter()
                    .all(|(ticket, scope)| application.intents().is_current(*ticket, *scope))
            })
            .map(|(_, data)| data.clone())
            .unwrap_or_default();
        if voice.channel_id.is_some() || voice.call_id.is_some() {
            let speaking = Self::local_speaking_override(application);
            if let Some((_, account)) = &state.presentation {
                for user in voice
                    .users
                    .iter_mut()
                    .filter(|user| user.id == account.user.id)
                {
                    (user.is_muted, user.is_deafened) =
                        application.audio_preferences.controls.user_state();
                    if let Some(speaking) = speaking {
                        user.is_speaking = speaking;
                    }
                }
            }
            voice.peers = state
                .peers
                .iter()
                .filter(|(_, peer)| {
                    peer.lifetime.is_alive()
                        && peer.guards.iter().all(|(ticket, scope)| {
                            application.intents().is_current(*ticket, *scope)
                        })
                })
                .map(|(id, peer)| crate::voice_presentation::Peer {
                    id: id.clone(),
                    connection: peer.connection,
                })
                .collect();
        }
        Ok(VoiceSnapshot {
            sequence: state.sequence,
            state: voice,
        })
    }

    fn stream_voice_context(
        &self,
        application: &Application,
        owner: &str,
        ticket: IntentTicket,
    ) -> Result<Option<crate::stream_contract::VoiceContext>, crate::stream_contract::Error> {
        use crate::stream_contract::{Error, VoiceContext};
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.failed {
            return Err(Error::Unavailable);
        }
        let voice = state.voice.as_ref().filter(|(guards, _)| {
            guards.iter().all(|(ticket, scope)| application.intents().is_current(*ticket, *scope))
        });
        let Some((guards, voice)) = voice else { return Ok(None); };
        let context = match (voice.channel_id.as_deref(), voice.call_id.as_deref(), voice.accepted) {
            (Some(id), None, false) => VoiceContext::Channel { id: id.into() },
            (None, Some(id), true) if id != owner => VoiceContext::Call { id: id.into() },
            (None, _, false) => return Ok(None),
            _ => return Err(Error::Stale),
        };
        if guards.iter().find(|(_, scope)| *scope == IntentScope::Voice).map(|(ticket, _)| *ticket) != Some(ticket) {
            return Err(Error::Stale);
        }
        Ok(Some(context))
    }

    fn voice_heartbeat(&self, application: &Application) -> Result<VoiceHeartbeat, Error> {
        let state = self.state.lock().map_err(|_| Error::new("events-unavailable"))?;
        if state.failed { return Err(Error::new("events-overflow")); }
        let voice = state.voice.as_ref().filter(|(guards, _)| guards.iter().all(|(ticket, scope)| application.intents().is_current(*ticket, *scope)));
        let telemetry = if let Some((_, voice)) = voice {
            let mut users: Vec<_> = voice.users.iter().map(zabor_native::application::account::UserStatus::from).collect();
            let speaking = Self::local_speaking_override(application);
            if let Some((_, account)) = &state.presentation {
                for user in users.iter_mut().filter(|user| user.id == account.user.id) {
                    (user.is_muted, user.is_deafened) = application.audio_preferences.controls.user_state();
                    if let Some(speaking) = speaking {
                        user.is_speaking = speaking;
                    }
                }
            }
            let active = voice.channel_id.is_some() || voice.call_id.is_some();
            let peers = state.peers.iter().filter(|(_, peer)| active && peer.lifetime.is_alive()
                && peer.guards.iter().all(|(ticket, scope)| application.intents().is_current(*ticket, *scope)))
                .map(|(id, peer)| crate::voice_presentation::Peer { id: id.clone(), connection: peer.connection }).collect();
            VoiceTelemetry { channel_id: voice.channel_id.clone(), call_id: voice.call_id.clone(), users,
                accepted: voice.accepted, incoming: voice.incoming.clone(), peers }
        } else {
            VoiceTelemetry { channel_id: None, call_id: None, users: Vec::new(), accepted: false, incoming: None, peers: Vec::new() }
        };
        Ok(VoiceHeartbeat { sequence: state.sequence, base_sequence: state.voice_sequence, compact: true, state: telemetry })
    }

    fn sync_voice_from_hub_event(
        voice: &mut crate::voice_presentation::PresentationState,
        event: &zabor_native::hub::HubEvent,
        data: &Presentation,
        application: Option<&Application>,
    ) -> bool {
        match event.target.as_str() {
            "UserJoinedChannel" => {
                let Ok(mut user) = serde_json::from_value::<zabor_native::auth::User>(
                    event.arguments.first().cloned().unwrap_or(Value::Null),
                ) else {
                    return false;
                };
                let Some(channel) = event
                    .arguments
                    .get(1)
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                else {
                    return false;
                };
                if voice.channel_id.as_deref() != Some(channel) || user.id.is_empty() {
                    return false;
                }
                user.current_channel_id = Some(channel.into());
                user.current_call_user_id = None;
                user.is_online = true;
                if user.id == data.user.id {
                    if let Some(existing) = voice.users.iter().find(|existing| existing.id == user.id) {
                        user.is_speaking = existing.is_speaking;
                    }
                    if let Some(application) = application {
                        (user.is_muted, user.is_deafened) =
                            application.audio_preferences.controls.user_state();
                        if let Some(speaking) = Self::local_speaking_override(application) {
                            user.is_speaking = speaking;
                        }
                    }
                }
                if let Some(existing) = voice.users.iter_mut().find(|existing| existing.id == user.id) {
                    if *existing == user {
                        return false;
                    }
                    *existing = user;
                    true
                } else {
                    voice.users.push(user);
                    true
                }
            }
            "UserLeftChannel" => {
                let (Some(id), Some(channel)) = (
                    event.arguments.first().and_then(Value::as_str),
                    event.arguments.get(1).and_then(Value::as_str),
                ) else {
                    return false;
                };
                if voice.channel_id.as_deref() != Some(channel)
                    || id.is_empty()
                    || id == data.user.id
                {
                    return false;
                }
                let before = voice.users.len();
                voice.users.retain(|existing| existing.id != id);
                voice.users.len() != before
            }
            "UserLeft" | "UserDeleted" => {
                let Some(id) = event.arguments.first().and_then(Value::as_str) else {
                    return false;
                };
                if voice.channel_id.is_none() || id.is_empty() || id == data.user.id {
                    return false;
                }
                let before = voice.users.len();
                voice.users.retain(|existing| existing.id != id);
                voice.users.len() != before
            }
            "SyncFullChannelState" => {
                let Some(channel) = voice.channel_id.as_deref() else {
                    return false;
                };
                let mut next = data.channel_users.get(channel).cloned().unwrap_or_default();
                if let Some(existing) = voice.users.iter().find(|user| user.id == data.user.id) {
                    if let Some(local) = next.iter_mut().find(|user| user.id == data.user.id) {
                        local.is_speaking = existing.is_speaking;
                    } else {
                        next.push(existing.clone());
                    }
                }
                if let Some(application) = application {
                    for local in next.iter_mut().filter(|user| user.id == data.user.id) {
                        (local.is_muted, local.is_deafened) =
                            application.audio_preferences.controls.user_state();
                        if let Some(speaking) = Self::local_speaking_override(application) {
                            local.is_speaking = speaking;
                        }
                    }
                }
                if voice.users == next {
                    return false;
                }
                voice.users = next;
                true
            }
            "UserUpdated" => {
                let Ok(updated) = serde_json::from_value::<zabor_native::auth::User>(
                    event.arguments.first().cloned().unwrap_or(Value::Null),
                ) else {
                    return false;
                };
                let Some(existing) = voice.users.iter_mut().find(|user| user.id == updated.id) else {
                    return false;
                };
                let mut next = existing.clone();
                next.username = updated.username;
                next.display_name = updated.display_name;
                next.avatar_base64 = updated.avatar_base64;
                next.avatar_color = updated.avatar_color;
                next.about_me = updated.about_me;
                next.show_last_online = updated.show_last_online;
                if *existing == next {
                    return false;
                }
                *existing = next;
                true
            }
            _ => false,
        }
    }

    fn publish(&self, mut event: UiEvent) {
        let mut guards = Vec::new();
        let mut lifetimes = Vec::new();
        loop {
            if guards.len() + lifetimes.len() > 4 {
                self.fail();
                return;
            }
            match event {
                UiEvent::Guarded(ticket, scope, inner) => {
                    guards.push((ticket, scope));
                    event = *inner;
                }
                UiEvent::PeerGuarded(lifetime, inner) => {
                    lifetimes.push(lifetime);
                    event = *inner;
                }
                _ => break,
            }
        }
        let owner = self.owner.get().and_then(Weak::upgrade);
        let current = |guards: &[(IntentTicket, IntentScope)]| {
            !self.stop.get().is_some_and(CancellationToken::is_cancelled)
                && owner.as_ref().is_none_or(|owner| {
                    !owner.stop_token().is_cancelled()
                        && guards
                            .iter()
                            .all(|(ticket, scope)| owner.intents().is_current(*ticket, *scope))
                })
        };
        let Ok(mut state) = self.state.lock() else {
            self.fail();
            return;
        };
        if state.failed
            || !current(&guards)
            || lifetimes.iter().any(|lifetime| !lifetime.is_alive())
        {
            return;
        }
        if let UiEvent::App(event) = event {
            let query = match &event {
                zabor_native::application::app_ui::Event::Achievements(result)
                | zabor_native::application::app_ui::Event::AchievementProposal {
                    result, ..
                } => &result.query,
                zabor_native::application::app_ui::Event::AchievementsStored { query, .. } => query,
                _ => return,
            };
            let Some((_, data)) = state
                .presentation
                .as_ref()
                .filter(|(_, data)| data.user.id == query.owner())
            else {
                return;
            };
            if !lifetimes.is_empty()
                || !guards.iter().any(|(ticket, scope)| {
                    *ticket == query.ticket() && *scope == IntentScope::Session
                })
                || guards
                    .iter()
                    .any(|(_, scope)| *scope != IntentScope::Session)
            {
                return;
            }
            let owner = data.user.id.clone();
            if state.achievement_events.len() >= 4 {
                drop(state);
                self.fail();
                return;
            }
            state.achievement_events.push_back(AchievementEvent {
                guards,
                owner,
                event,
            });
            drop(state);
            self.changed.notify_one();
            return;
        }
        if state
            .presentation
            .as_ref()
            .is_some_and(|(guards, _)| !current(guards))
        {
            state.presentation = None;
            state.voice = None;
            state.peers.clear();
            state.chats.clear();
        }
        if state
            .voice
            .as_ref()
            .is_some_and(|(guards, _)| !current(guards))
        {
            state.voice = None;
            state.peers.clear();
        }
        state
            .peers
            .retain(|_, peer| current(&peer.guards) && peer.lifetime.is_alive());
        if let UiEvent::Hub(event) = &event {
            if matches!(event.target.as_str(), "UserStateChanged" | "UserSpeaking" | "UserStartedStreaming" | "UserStoppedStreaming") {
                let Some((_, account)) = state.presentation.as_mut() else { return; };
                if let Some(application) = &owner { Self::project_local_mute_state(account, application); }
                let owner_id = account.user.id.clone();
                let account_status = account.apply_status_event(event);
                if let Some(application) = owner.as_ref().filter(|_| account_status.is_some()) {
                    Self::project_local_controls(account, application);
                }
                let voice_status = state.voice.as_mut().and_then(|(_, voice)| {
                    voice.users.iter_mut().find_map(|user| {
                        let previous = zabor_native::application::account::UserStatus::from(&*user);
                        let local = user.id == owner_id;
                        if !zabor_native::roster::apply_user_event(user, event, local) { return None; }
                        let status = zabor_native::application::account::UserStatus::from(&*user);
                        let changed = status != previous;
                        Some((status, changed))
                    })
                });
                let mut status = match (voice_status, account_status) {
                    (Some((status, true)), _) | (Some((status, false)), Some(_)) | (None, Some(status)) => status,
                    _ => return,
                };
                if let Some(application) = owner.as_ref().filter(|_| status.id == owner_id) {
                    (status.is_muted, status.is_deafened) = application.audio_preferences.controls.user_state();
                    if let Some(speaking) = Self::local_speaking_override(application) { status.is_speaking = speaking; }
                }
                let event = Event::UserStatus { status };
                let Ok(bytes) = size(&event, MAX_OUTPUT - 1024).map(|size| size + 64) else {
                    drop(state);
                    self.fail();
                    return;
                };
                if let Some(index) = state.queue.iter().position(|queued| {
                    queued.guards == guards && queued.lifetimes.is_empty()
                        && matches!((&queued.event, &event), (Event::UserStatus { status: previous }, Event::UserStatus { status }) if previous.id == status.id)
                }) {
                    let previous = state.queue.remove(index).unwrap();
                    state.bytes -= previous.bytes;
                }
                if state.queue.len() >= MAX_EVENTS || state.bytes + bytes > MAX_EVENT_BYTES
                    || state.sequence >= 9_007_199_254_740_991 {
                    drop(state);
                    self.fail();
                    return;
                }
                state.sequence += 1;
                let sequence = state.sequence;
                state.bytes += bytes;
                state.queue.push_back(QueuedEvent { sequence, guards, lifetimes, event, bytes });
                drop(state);
                self.changed.notify_one();
                return;
            }
        }
        if let UiEvent::ChatFileProgress(receipt) = &event {
            let Some(chat) = state.chats.get(receipt.peer()) else {
                return;
            };
            if guards.is_empty()
                || !lifetimes.is_empty()
                || guards
                    .iter()
                    .any(|(_, scope)| *scope != IntentScope::Session)
                || !current(&chat.guards)
                || !chat.data.accepts_progress(receipt)
                || !state.presentation.as_ref().is_some_and(|(_, account)| {
                    account.user.id == receipt.owner()
                        && account
                            .friends
                            .iter()
                            .any(|friend| friend.id == receipt.peer())
                })
            {
                return;
            }
            let event = Event::ChatFileProgress {
                data: Box::new(FileProgress {
                    owner: receipt.owner().into(),
                    peer: receipt.peer().into(),
                    id: receipt.id().into(),
                    progress: receipt.progress(),
                    view_sequence: chat.sequence,
                    original: receipt.clone(),
                }),
            };
            let Ok(bytes) = size(&event, MAX_OUTPUT - 1024).map(|size| size + 64) else {
                drop(state);
                self.fail();
                return;
            };
            if let Some(index) = state.queue.iter().position(|queued| {
                matches!(&queued.event, Event::ChatFileProgress { data } if data.peer == receipt.peer() && data.id == receipt.id())
            }) {
                let previous = state.queue.remove(index).unwrap();
                state.bytes -= previous.bytes;
            }
            if state.queue.len() >= MAX_EVENTS
                || state.bytes + bytes > MAX_EVENT_BYTES
                || state.sequence >= 9_007_199_254_740_991
            {
                drop(state);
                self.fail();
                return;
            }
            state.sequence += 1;
            let sequence = state.sequence;
            state.bytes += bytes;
            state.queue.push_back(QueuedEvent {
                sequence,
                guards,
                lifetimes,
                event,
                bytes,
            });
            drop(state);
            self.changed.notify_one();
            return;
        }
        let voice = state.presentation.as_ref().and_then(|(_, account)| {
            let mut data = state
                .voice
                .as_ref()
                .map(|(_, data)| data.clone())
                .unwrap_or_default();
            data.apply(&event, account).then_some(data)
        });
        let mut hub_voice_update = None;
        let mut event = if let Some(data) = voice {
            if !data.valid() {
                drop(state);
                self.fail();
                return;
            }
            Event::Voice { state: data }
        } else {
            match event {
                UiEvent::SignedIn(data) => Event::Snapshot {
                    data: Box::new(Presentation::from(data.as_ref())),
                },
                UiEvent::Data(data) => {
                    let fresh = Presentation::from(data.as_ref());
                    let data = if let Some((_, previous)) = state
                        .presentation
                        .as_ref()
                        .filter(|(_, previous)| previous.user.id == fresh.user.id)
                    {
                        let mut merged = previous.clone();
                        merged.merge_roster(fresh);
                        merged
                    } else {
                        fresh
                    };
                    Event::Snapshot {
                        data: Box::new(data),
                    }
                }
                UiEvent::ProfileSaved(user, _) => {
                    let Some((_, previous)) = state
                        .presentation
                        .as_ref()
                        .filter(|(_, data)| data.user.id == user.id)
                    else {
                        return;
                    };
                    let mut data = previous.clone();
                    if !data.apply_roster_event(&zabor_native::hub::HubEvent {
                        target: "UserUpdated".into(),
                        arguments: vec![json!(user)],
                    }) {
                        return;
                    }
                    Event::Snapshot {
                        data: Box::new(data),
                    }
                }
                UiEvent::ShowLastOnline(show) => {
                    let Some((_, previous)) = &state.presentation else {
                        return;
                    };
                    let mut data = previous.clone();
                    data.user.show_last_online = Some(show);
                    Event::Snapshot {
                        data: Box::new(data),
                    }
                }
                UiEvent::Disconnected => Event::Disconnected,
                UiEvent::Ping(milliseconds) => Event::Ping { milliseconds },
                UiEvent::SignedOut => {
                    state.presentation = None;
                    state.voice = None;
                    state.peers.clear();
                    state.achievement_events.clear();
                    state.chats.clear();
                    Event::SignedOut
                }
                UiEvent::Error(error) => Event::Error {
                    error: AccountError::Auth(error).into(),
                },
                UiEvent::Toast(key) => Event::Toast { key },
                UiEvent::VoicePeer(id, connection) => {
                    if state.presentation.is_none()
                        || state.voice.as_ref().is_none_or(|(_, voice)| {
                            voice.channel_id.is_none() && voice.call_id.is_none()
                        })
                        || lifetimes.len() != 1
                        || !guards.iter().any(|(_, scope)| *scope == IntentScope::Voice)
                    {
                        return;
                    }
                    if id.is_empty()
                        || id.len() > 4096
                        || id.chars().any(char::is_control)
                        || (state.peers.len() >= 128 && !state.peers.contains_key(&id))
                    {
                        drop(state);
                        self.fail();
                        return;
                    }
                    Event::PeerConnection { id, connection }
                }
                UiEvent::Hub(event) if event.target == "ForceLogout" => Event::ForceLogout,
                UiEvent::Hub(event) if event.target == "IncomingChannelCall" => {
                    let Some((_, previous)) = &state.presentation else {
                        return;
                    };
                    let Some(call) = event.arguments.first() else {
                        return;
                    };
                    let (Some(sender_id), Some(channel_id)) = (
                        call.get("callerId").or_else(|| call.get("CallerId")).and_then(Value::as_str),
                        event.arguments.get(1).and_then(Value::as_str),
                    ) else {
                        return;
                    };
                    let sender_name = call.get("callerName").or_else(|| call.get("CallerName")).and_then(Value::as_str).unwrap_or("");
                    let channel_name = event.arguments.get(2).and_then(Value::as_str).unwrap_or("");
                    let valid_id = |value: &str| !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control);
                    if !valid_id(sender_id)
                        || sender_id == previous.user.id
                        || !valid_id(channel_id)
                        || sender_name.len() > 4096
                        || channel_name.len() > 4096
                    {
                        return;
                    }
                    Event::IncomingChannelCall {
                        invite: zabor_native::auth::ChannelInvite {
                            sender_id: sender_id.into(),
                            sender_name: sender_name.into(),
                            channel_id: channel_id.into(),
                            channel_name: channel_name.into(),
                        },
                    }
                }
                UiEvent::Hub(event) if event.target == "AchievementUnlocked" => {
                    if state.presentation.is_none() {
                        return;
                    }
                    let Some(id) = event
                        .arguments
                        .first()
                        .and_then(Value::as_str)
                        .filter(|id| !id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
                    else {
                        return;
                    };
                    let hidden_def = match event.arguments.get(1) {
                        None | Some(Value::Null) => None,
                        Some(value) => match serde_json::from_value::<zabor_native::achievements::HiddenDefinition>(value.clone()) {
                            Ok(def) if def.id == id && def.validate().is_ok() => Some(def),
                            _ => None,
                        },
                    };
                    Event::AchievementUnlocked {
                        id: id.into(),
                        hidden_def,
                    }
                }
                UiEvent::Hub(event) => {
                    let Some((_, previous)) = &state.presentation else {
                        return;
                    };
                    let mut data = previous.clone();
                    if !data.apply_roster_event(&event) {
                        return;
                    }
                    if state.voice.as_ref().is_some_and(|(_, voice)| {
                        voice.channel_id.is_some() || voice.call_id.is_some()
                    }) && (data.user.current_channel_id.is_some()
                        || data.user.current_call_user_id.is_some())
                    {
                        data.user.is_speaking = previous.user.is_speaking;
                        for member in data
                            .channel_users
                            .values_mut()
                            .flatten()
                            .filter(|member| member.id == data.user.id)
                        {
                            member.is_speaking = previous.user.is_speaking;
                        }
                    }
                    hub_voice_update = Some(event);
                    Event::Snapshot {
                        data: Box::new(data),
                    }
                }
                UiEvent::Chat(data) => {
                    let Some((_, account)) = state.presentation.as_ref() else {
                        return;
                    };
                    if guards.is_empty()
                        || !lifetimes.is_empty()
                        || guards
                            .iter()
                            .any(|(_, scope)| *scope != IntentScope::Session)
                        || data.owner != account.user.id
                        || !account.friends.iter().any(|friend| friend.id == data.peer)
                    {
                        return;
                    }
                    if !data.valid() {
                        drop(state);
                        self.fail();
                        return;
                    }
                    Event::Chat { data }
                }
                _ => return,
            }
        };
        if let (Event::Snapshot { data }, Some(application)) = (&mut event, &owner) {
            Self::project_local_controls(data, application);
        }
        if matches!(&event, Event::Snapshot { data } if !data.valid()) {
            drop(state);
            self.fail();
            return;
        }
        let Ok(bytes) = size(&event, MAX_OUTPUT - 1024).map(|size| size + 64) else {
            drop(state);
            self.fail();
            return;
        };
        if matches!(
            &event,
            Event::Snapshot { .. }
                | Event::Voice { .. }
                | Event::Ping { .. }
                | Event::PeerConnection { .. }
                | Event::Chat { .. }
                | Event::Toast { .. }
                | Event::Error { .. }
        ) {
            let mut index = 0;
            while index < state.queue.len() {
                let queued = &state.queue[index];
                let unguarded_lifetimes = queued.lifetimes.is_empty() && lifetimes.is_empty();
                let superseded = queued.guards == guards
                    && match (&queued.event, &event) {
                        (Event::Snapshot { data: previous }, Event::Snapshot { data }) if unguarded_lifetimes => previous.user.id == data.user.id,
                        (Event::UserStatus { .. }, Event::Snapshot { .. }) if unguarded_lifetimes => true,
                        (Event::Voice { .. }, Event::Voice { .. }) if unguarded_lifetimes => true,
                        (Event::Ping { .. }, Event::Ping { .. }) if unguarded_lifetimes => true,
                        (Event::PeerConnection { id: previous, .. }, Event::PeerConnection { id, .. }) => previous == id,
                        (Event::Chat { data: previous }, Event::Chat { data }) if unguarded_lifetimes => {
                            previous.owner == data.owner && previous.peer == data.peer
                        }
                        (Event::Toast { key: previous }, Event::Toast { key }) if unguarded_lifetimes => previous == key,
                        (Event::Error { error: previous }, Event::Error { error }) if unguarded_lifetimes => {
                            previous.code == error.code && previous.key == error.key && previous.minutes == error.minutes
                        }
                        _ => false,
                    };
                if superseded {
                    let previous = state.queue.remove(index).unwrap();
                    state.bytes -= previous.bytes;
                } else { index += 1; }
            }
        }
        if state.queue.len() >= MAX_EVENTS
            || state.bytes + bytes > MAX_EVENT_BYTES
            || state.sequence >= 9_007_199_254_740_991
        {
            drop(state);
            self.fail();
            return;
        }
        state.sequence += 1;
        let sequence = state.sequence;
        if let Event::Chat { data } = &event {
            let retained_bytes: usize = state
                .chats
                .iter()
                .filter(|(peer, _)| *peer != &data.peer)
                .map(|(_, chat)| chat.bytes)
                .sum();
            if retained_bytes + bytes > MAX_EVENT_BYTES
                || (state.chats.len() >= 128 && !state.chats.contains_key(&data.peer))
            {
                drop(state);
                self.fail();
                return;
            }
            state.chats.insert(
                data.peer.clone(),
                ChatState {
                    guards: guards.clone(),
                    data: data.clone(),
                    sequence,
                    bytes,
                },
            );
        }
        let mut hub_voice_sync = None;
        if let Event::Snapshot { data } = &event {
            state.chats.retain(|peer, chat| {
                chat.data.owner == data.user.id
                    && data.friends.iter().any(|friend| &friend.id == peer)
            });
            let owner_guards = guards
                .iter()
                .map(|(ticket, _)| (*ticket, IntentScope::Session))
                .collect();
            state.presentation = Some((owner_guards, data.as_ref().clone()));
            if let Some(hub_event) = hub_voice_update {
                hub_voice_sync = Some((hub_event, data.as_ref().clone()));
            }
        }
        if let Event::Voice { state: data } = &event {
            state.voice_sequence = sequence;
            if state.voice.as_ref().is_none_or(|(_, previous)| {
                previous.channel_id != data.channel_id || previous.call_id != data.call_id
            }) || (data.channel_id.is_none() && data.call_id.is_none())
            {
                state.peers.clear();
            }
            state.voice = Some((guards.clone(), data.clone()));
        }
        if let Event::PeerConnection { id, connection } = &event {
            state.peers.insert(
                id.clone(),
                PeerState {
                    guards: guards.clone(),
                    lifetime: lifetimes[0].clone(),
                    connection: *connection,
                },
            );
        }
        state.bytes += bytes;
        state.queue.push_back(QueuedEvent {
            sequence,
            guards,
            lifetimes,
            event,
            bytes,
        });
        if let Some((hub_event, snapshot_data)) = hub_voice_sync {
            if let Some((voice_guards, mut next_voice)) = state
                .voice
                .as_ref()
                .filter(|(voice_guards, _)| current(voice_guards))
                .cloned()
            {
                if Self::sync_voice_from_hub_event(
                    &mut next_voice,
                    &hub_event,
                    &snapshot_data,
                    owner.as_deref(),
                ) {
                    if !next_voice.valid() {
                        drop(state);
                        self.fail();
                        return;
                    }
                    let voice_event = Event::Voice {
                        state: next_voice.clone(),
                    };
                    let Ok(voice_bytes) = size(&voice_event, MAX_OUTPUT - 1024).map(|size| size + 64) else {
                        drop(state);
                        self.fail();
                        return;
                    };
                    let mut index = 0;
                    while index < state.queue.len() {
                        let queued = &state.queue[index];
                        if queued.guards == voice_guards
                            && queued.lifetimes.is_empty()
                            && matches!(queued.event, Event::Voice { .. })
                        {
                            let previous = state.queue.remove(index).unwrap();
                            state.bytes -= previous.bytes;
                        } else {
                            index += 1;
                        }
                    }
                    if state.queue.len() >= MAX_EVENTS
                        || state.bytes + voice_bytes > MAX_EVENT_BYTES
                        || state.sequence >= 9_007_199_254_740_991
                    {
                        drop(state);
                        self.fail();
                        return;
                    }
                    state.sequence += 1;
                    let voice_sequence = state.sequence;
                    state.voice_sequence = voice_sequence;
                    state.voice = Some((voice_guards.clone(), next_voice));
                    state.bytes += voice_bytes;
                    state.queue.push_back(QueuedEvent {
                        sequence: voice_sequence,
                        guards: voice_guards,
                        lifetimes: Vec::new(),
                        event: voice_event,
                        bytes: voice_bytes,
                    });
                }
            }
        }
        drop(state);
        self.changed.notify_one();
    }

    fn process_achievements(&self, application: &Application) -> Result<(), Error> {
        let owner = self.authenticated_owner(application)?;
        let events = {
            let mut state = self
                .state
                .lock()
                .map_err(|_| Error::new("events-unavailable"))?;
            std::mem::take(&mut state.achievement_events)
        };
        for event in events {
            if event.owner != owner
                || event
                    .guards
                    .iter()
                    .any(|(ticket, scope)| !application.intents().is_current(*ticket, *scope))
            {
                continue;
            }
            let proposal = self
                .achievements
                .stage(&owner, event.event)
                .map_err(|code| {
                    self.fail();
                    Error::new(code)
                })?;
            if let Some(proposal) = proposal {
                let event_data = Event::AchievementProposal { proposal };
                let bytes = size(&event_data, MAX_OUTPUT - 1024)? + 64;
                let mut state = self
                    .state
                    .lock()
                    .map_err(|_| Error::new("events-unavailable"))?;
                if state.failed
                    || state.queue.len() >= MAX_EVENTS
                    || state.bytes + bytes > MAX_EVENT_BYTES
                    || state.sequence >= 9_007_199_254_740_991
                {
                    drop(state);
                    self.fail();
                    return Err(Error::new("events-overflow"));
                }
                state.sequence += 1;
                let sequence = state.sequence;
                state.bytes += bytes;
                state.queue.push_back(QueuedEvent {
                    sequence,
                    guards: event.guards,
                    lifetimes: Vec::new(),
                    event: event_data,
                    bytes,
                });
                drop(state);
                self.changed.notify_one();
            }
        }
        Ok(())
    }

    fn drain(&self, application: &Application) -> Result<Vec<PublicEvent>, Error> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if state.failed {
            return Err(Error::new("events-overflow"));
        }
        let mut result = Vec::new();
        let mut bytes = 0;
        while let Some(queued) = state.queue.front() {
            if !result.is_empty() && bytes + queued.bytes > MAX_OUTPUT - 1024 {
                break;
            }
            let mut queued = state.queue.pop_front().unwrap();
            state.bytes -= queued.bytes;
            if !application.stop_token().is_cancelled()
                && queued.lifetimes.iter().all(PeerLifetime::is_alive)
                && queued
                    .guards
                    .iter()
                    .all(|(ticket, scope)| application.intents().is_current(*ticket, *scope))
            {
                if let Event::Snapshot { data } = &mut queued.event {
                    Self::project_local_controls(data, application);
                }
                if let Event::UserStatus { status } = &mut queued.event {
                    if state.presentation.as_ref().is_some_and(|(_, data)| data.user.id == status.id) {
                        (status.is_muted, status.is_deafened) = application.audio_preferences.controls.user_state();
                        if let Some(speaking) = Self::local_speaking_override(application) {
                            status.is_speaking = speaking;
                        }
                    }
                }
                if let Event::Chat { data } = &queued.event {
                    if !state.presentation.as_ref().is_some_and(|(_, account)| {
                        account.user.id == data.owner
                            && account.friends.iter().any(|friend| friend.id == data.peer)
                    }) {
                        continue;
                    }
                }
                if let Event::ChatFileProgress { data } = &queued.event {
                    if !state.chats.get(&data.peer).is_some_and(|chat| {
                        chat.sequence == data.view_sequence
                            && chat.data.accepts_progress(&data.original)
                            && chat.guards.iter().all(|(ticket, scope)| {
                                application.intents().is_current(*ticket, *scope)
                            })
                    }) || !state.presentation.as_ref().is_some_and(|(_, account)| {
                        account.user.id == data.owner
                            && account.friends.iter().any(|friend| friend.id == data.peer)
                    }) {
                        continue;
                    }
                }
                bytes += queued.bytes;
                result.push(PublicEvent {
                    sequence: queued.sequence,
                    event: queued.event,
                });
            }
        }
        Ok(result)
    }
}

struct WindowDrop {
    id: uuid::Uuid,
    ticket: IntentTicket,
    created: std::time::Instant,
    peer: String,
    paths: Vec<std::path::PathBuf>,
}

#[derive(Default)]
struct ChatDropState {
    peer: Option<String>,
    pending: Option<WindowDrop>,
}

struct Session {
    generation: u32,
    application: Arc<Application>,
    mailbox: Arc<Mailbox>,
    audio: Option<Arc<crate::audio_bridge::Controller>>,
    streams: Arc<crate::stream_registry::StreamRegistry>,
    rc: Arc<crate::rc_registry::Registry>,
    window_owner: Option<Arc<zabor_native::application::account::FileDialogOwner>>,
    chat_drop: Mutex<ChatDropState>,
    #[cfg(debug_assertions)]
    stream_fixture_source: Option<zabor_native::screen::ScreenSource>,
    _persistent_owner: Option<Arc<crate::persistent_profile::Ownership>>,
    cleanup: OnceLock<Arc<Cleanup>>,
    desktop_effects: Arc<desktop_effects::Effects>,
}

impl crate::stream_registry::StreamOwner for Session {
    fn application(&self) -> Arc<Application> { self.application.clone() }
    fn capture_window(&self) -> Option<u64> { self.window_owner.as_ref().and_then(|owner| owner.capture_window()) }
    fn control_source(&self, request: &crate::stream_contract::FrameRequest) -> Result<(String, zabor_native::video::VideoSourceLease), crate::stream_contract::Error> { self.streams.control_source(request) }
    #[cfg(debug_assertions)]
    fn picker_fixture_source(&self) -> Option<zabor_native::screen::ScreenSource> { self.stream_fixture_source.clone() }

    fn binding(&self, generation: u32, owner: &str) -> Result<Option<(crate::stream_contract::VoiceContext, IntentTicket)>, crate::stream_contract::Error> {
        use crate::stream_contract::Error as StreamError;
        if generation != self.generation || self.mailbox.authenticated_owner(&self.application).map_err(|_| StreamError::Stale)? != owner {
            return Err(StreamError::Stale);
        }
        let ticket = self.application.intents().ticket();
        let context = self.mailbox.stream_voice_context(&self.application, owner, ticket)?;
        if self.application.stop_token().is_cancelled()
            || !self.application.intents().is_current(ticket, IntentScope::Voice)
            || self.mailbox.authenticated_owner(&self.application).map_err(|_| StreamError::Stale)? != owner
        { return Err(StreamError::Stale); }
        Ok(context.map(|context| (context, ticket)))
    }
}
struct Cleanup {
    completion: watch::Receiver<Option<Result<(), Error>>>,
    stop: CancellationToken,
    closing: CancellationToken,
    streams: Arc<crate::stream_registry::StreamRegistry>,
    rc: Arc<crate::rc_registry::Registry>,
    process_closed: bool,
}

impl Session {
    fn begin_cleanup(self: &Arc<Self>, close: bool, logout: bool) -> Arc<Cleanup> {
        self.cleanup.get_or_init(|| {
            let session = self.clone();
            let rc = session.rc.retire().map_err(|_| Error::new("rc-cleanup-incomplete"));
            let streams = session.streams.retire().map_err(|_| Error::new("stream-cleanup-incomplete"));
            let logout = logout.then(|| {
                session.application.begin_logout_with_ticket(session.application.intents().ticket())
            });
            if logout.is_none() { session.application.stop_token().cancel(); }
            session.mailbox.achievements.close_all();
            let (completed, completion) = watch::channel(None);
            let closing = CancellationToken::new();
            let cleanup = Arc::new(Cleanup {
                completion,
                stop: session.application.stop_token().clone(),
                closing: closing.clone(),
                streams: session.streams.clone(),
                rc: session.rc.clone(),
                process_closed: close,
            });
            tokio::spawn(async move {
                let logout = match logout {
                    Some(Ok(request)) => match request.wait(Duration::from_secs(180)).await {
                        Err(AccountError::Application(ApplicationError::Closed)) if closing.is_cancelled() => Ok(()),
                        result => result.map(|_| ()).map_err(Error::from),
                    },
                    Some(Err(error)) => Err(Error::from(error)),
                    None => Ok(()),
                };
                session.application.stop_token().cancel();
                let audio = if let Some(audio) = &session.audio {
                    audio.shutdown().await.map_err(|_| Error::new("audio-cleanup-incomplete"))
                } else { Ok(()) };
                let application = session.application.shutdown().await.map_err(|_| Error::new("cleanup-incomplete"));
                let rc_owner = session.rc.owner_joined(application.is_ok()).map_err(|_| Error::new("rc-cleanup-incomplete"));
                let rc_cleanup = session.rc.wait_for_cleanup().await.map_err(|_| Error::new("rc-cleanup-incomplete"));
                let desktop_effects = session.desktop_effects.wait().await.map_err(|_| Error::new("desktop-effect-cleanup-incomplete"));
                let stream_cleanup = session.streams.wait_for_cleanup().await.map_err(|_| Error::new("stream-cleanup-incomplete"));
                completed.send_replace(Some(logout.and(audio).and(application).and(rc).and(rc_owner).and(rc_cleanup).and(desktop_effects).and(streams).and(stream_cleanup)));
            });
            cleanup
        }).clone()
    }
}

impl Cleanup {
    async fn wait(&self) -> Result<(), Error> {
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = completion.borrow_and_update().clone() {
                return result;
            }
            completion
                .changed()
                .await
                .map_err(|_| Error::new("cleanup-incomplete"))?;
        }
    }
}

struct State {
    current: Option<Arc<Session>>,
    cleanup: Option<Arc<Cleanup>>,
    generation: u32,
    revision: u64,
    closed: bool,
}

pub struct Bridge {
    endpoint: String,
    achievement_profile: Option<crate::achievement_profile_fixture::AchievementProfileFixture>,
    persistent_owner: Option<Arc<crate::persistent_profile::Ownership>>,
    file_dialogs: std::sync::OnceLock<Arc<zabor_native::application::account::FileDialogOwner>>,
    audio_enabled: bool,
    admission_version: String,
    visible: std::sync::atomic::AtomicBool,
    #[cfg(debug_assertions)]
    stream_fixture_source: Option<zabor_native::screen::ScreenSource>,
    state: Mutex<State>,
    lane: Semaphore,
    poll_lane: Semaphore,
}

impl Bridge {
    pub(crate) fn private_update_profile(&self) -> Option<Arc<zabor_native::profile::Profile>> {
        self.persistent_owner.as_ref().map(|owner| owner.profile())
    }

    pub(crate) fn admission_version(&self) -> &str {
        &self.admission_version
    }

    pub(crate) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn fixture(endpoint: String) -> Result<Self, Error> {
        let url = zabor_native::hub::validate_endpoint(&endpoint)
            .map_err(|_| Error::new("fixture-endpoint-required"))?;
        if url.scheme() != "http"
            || !url
                .host_str()
                .is_some_and(|host| matches!(host, "127.0.0.1" | "[::1]"))
            || url.port().is_none()
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::new("fixture-endpoint-required"));
        }
        Ok(Self::new(endpoint, None, false))
    }

    pub fn production(
        configuration: &crate::private_startup::Configuration,
        owner: Arc<crate::persistent_profile::Ownership>,
    ) -> Result<Self, Error> {
        let endpoint =
            crate::private_startup::Configuration::validate_endpoint(configuration.endpoint())
                .map_err(|_| Error::new("private-production-endpoint-required"))?;
        if !owner.matches(configuration) {
            return Err(Error::new("private-production-profile-owner-required"));
        }
        if !cfg!(feature = "neural-dsp") {
            return Err(Error::new("private-production-neural-dsp-feature-required"));
        }
        let version = configuration.version().map_err(|_| Error::new("private-admission-version-required"))?;
        #[cfg(feature = "hybrid-standard")]
        return Self::new(endpoint, Some(owner), true).with_hybrid_version(&version);
        #[cfg(not(feature = "hybrid-standard"))]
        Self::new(endpoint, Some(owner), true).with_private_admission(&version)
    }

    fn new(
        endpoint: String,
        persistent_owner: Option<Arc<crate::persistent_profile::Ownership>>,
        audio_enabled: bool,
    ) -> Self {
        Self {
            endpoint,
            achievement_profile: None,
            persistent_owner,
            file_dialogs: std::sync::OnceLock::new(),
            audio_enabled,
            admission_version: zabor_native::release::TARGET_BETA_VERSION.into(),
            visible: std::sync::atomic::AtomicBool::new(true),
            #[cfg(debug_assertions)]
            stream_fixture_source: None,
            state: Mutex::new(State {
                current: None,
                cleanup: None,
                generation: 0,
                revision: 0,
                closed: false,
            }),
            lane: Semaphore::new(1),
            poll_lane: Semaphore::new(1),
        }
    }

    pub fn with_private_admission(mut self, version: &str) -> Result<Self, Error> {
        zabor_native::private_update::InstalledState::new(version, 1, 0)
            .map_err(|_| Error::new("private-admission-version-required"))?;
        if self.persistent_owner.is_none() || self.state.lock().map_err(|_| Error::new("state-unavailable"))?.generation != 0 {
            return Err(Error::new("private-admission-original-owner-required"));
        }
        self.admission_version = version.into();
        Ok(self)
    }

    #[cfg(feature = "hybrid-standard")]
    fn with_hybrid_version(mut self, version: &str) -> Result<Self, Error> {
        if !zabor_native::release::hybrid_version(version) {
            return Err(Error::new("hybrid-version-required"));
        }
        if self.persistent_owner.is_none() || self.state.lock().map_err(|_| Error::new("state-unavailable"))?.generation != 0 {
            return Err(Error::new("hybrid-original-owner-required"));
        }
        self.admission_version = version.into();
        Ok(self)
    }

    pub fn bind_file_dialog_owner(&self, window: usize) -> Result<(), Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.closed
            || state.generation != 0
            || state.current.is_some()
            || self.file_dialogs.get().is_some()
        {
            return Err(Error::new("file-dialog-owner-unavailable"));
        }
        let owner = zabor_native::application::account::FileDialogOwner::bind(window)
            .map_err(|_| Error::new("file-dialog-owner-unavailable"))?;
        self.file_dialogs
            .set(owner)
            .map_err(|_| Error::new("file-dialog-owner-unavailable"))
    }

    pub(crate) fn window_drop(&self, paths: &[std::path::PathBuf]) -> Option<Value> {
        let session = self.current().ok()?;
        let ticket = session.application.intents().ticket();
        let owner = session.mailbox.authenticated_owner(&session.application).ok()?;
        if paths.is_empty() || paths.len() > 20 {
            return None;
        }
        let names = paths.iter().map(|path| {
            path.file_name()?.to_str().filter(|name| {
                name.encode_utf16().count() <= 255 && !name.chars().any(char::is_control)
            })
        }).collect::<Option<Vec<_>>>()?;
        let mut chat = session.chat_drop.lock().ok()?;
        let peer = chat.peer.clone()?;
        let id = uuid::Uuid::new_v4();
        chat.pending = Some(WindowDrop { id, ticket, peer: peer.clone(), created: std::time::Instant::now(), paths: paths.to_vec() });
        Some(json!({ "dropId": id.to_string(), "names": names, "owner": owner, "peer": peer, "generation": session.generation }))
    }

    #[cfg(debug_assertions)]
    pub fn set_stream_fixture_source(&mut self, source: zabor_native::screen::ScreenSource) -> Result<(), Error> {
        if self.persistent_owner.is_some() || !self.audio_enabled || self.stream_fixture_source.is_some()
            || self.state.get_mut().map_err(|_| Error::new("state-unavailable"))?.generation != 0 {
            return Err(Error::new("stream-fixture-isolated-account-required"));
        }
        let token = source.title.strip_prefix("zabor-hybrid-capture-").ok_or_else(|| Error::new("stream-fixture-source-required"))?;
        if !matches!(source.kind, zabor_native::screen::SourceKind::Window) || source.id == 0
            || token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::new("stream-fixture-source-required"));
        }
        self.stream_fixture_source = Some(source);
        Ok(())
    }

    pub fn is_stream_fixture(&self) -> bool {
        #[cfg(debug_assertions)]
        { self.stream_fixture_source.is_some() }
        #[cfg(not(debug_assertions))]
        false
    }

    fn current(&self) -> Result<Arc<Session>, Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.closed {
            return Err(Error::new("closed"));
        }
        state
            .current
            .clone()
            .ok_or_else(|| Error::new("not-connected"))
    }

    fn is_current(&self, session: &Session) -> bool {
        self.state.lock().is_ok_and(|state| {
            !state.closed
                && state
                    .current
                    .as_ref()
                    .is_some_and(|current| current.generation == session.generation)
        })
    }

    fn retire(&self, close: bool, logout: bool) -> Result<Option<Arc<Cleanup>>, Error> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?;
        Self::retire_state(&mut state, close, logout)
    }

    fn retire_state(state: &mut State, close: bool, logout: bool) -> Result<Option<Arc<Cleanup>>, Error> {
        state.closed |= close;
        match state.revision.checked_add(1) {
            Some(revision) => state.revision = revision,
            None => state.closed = true,
        }
        if close {
            if let Some(cleanup) = &state.cleanup {
                cleanup.closing.cancel();
                cleanup.stop.cancel();
            }
        }
        if let Some(session) = state.current.take() {
            state.cleanup = Some(session.begin_cleanup(close, logout));
        }
        Ok(state.cleanup.clone())
    }

    fn revision(&self) -> Result<u64, Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.closed {
            return Err(Error::new("closed"));
        }
        Ok(state.revision)
    }

    async fn cancel_file_action(
        &self,
        generation: u32,
        owner: String,
        peer: String,
        id: String,
    ) -> Result<Value, Error> {
        let session = self.current()?;
        if generation != session.generation
            || session.mailbox.authenticated_owner(&session.application)? != owner
        {
            return Err(Error::new("stale-session"));
        }
        if session.mailbox.failed() {
            return Err(Error::new("events-overflow"));
        }
        let ticket = session.application.intents().ticket();
        let result = session
            .application
            .cancel_file_with_ticket(
                owner.clone(),
                peer.clone(),
                id.clone(),
                ticket,
                Duration::from_secs(180),
            )
            .await
            .map_err(Error::from)?;
        if result.view.owner != owner || result.view.peer != peer {
            return Err(Error::new("stale-session"));
        }
        self.file_cancellation_reply(&session, ticket, &id, &result)
    }

    fn file_cancellation_reply(
        &self,
        session: &Arc<Session>,
        ticket: IntentTicket,
        id: &str,
        result: &zabor_native::application::account::FileCancellation,
    ) -> Result<Value, Error> {
        let owner = &result.view.owner;
        let peer = &result.view.peer;
        if !self.is_current(session)
            || !session
                .application
                .intents()
                .is_current(ticket, IntentScope::Session)
        {
            return Err(Error::new("stale-session"));
        }
        if !result.view.valid()
            || session.mailbox.authenticated_owner(&session.application)? != *owner
            || result
                .view
                .messages
                .iter()
                .find(|message| message.id == id)
                .is_none_or(|message| {
                    message.sender_id != *peer
                        || message
                            .file
                            .as_ref()
                            .is_none_or(|file| file.saved_path.is_some() != result.saved)
                })
        {
            return Err(Error::new("stale-session"));
        }
        let (data, sequence) = session
            .mailbox
            .chat_reply(&session.application, owner, peer)?;
        if data
            .messages
            .iter()
            .find(|message| message.id == id)
            .and_then(|message| message.file.as_ref())
            .is_none_or(|file| file.saved_path.is_some() != result.saved)
        {
            return Err(Error::new("stale-session"));
        }
        let value = bounded_value(
            &json!({"generation":session.generation,"eventSequence":sequence,"result":{"kind":"file-transfer-cancelled","saved":result.saved,"data":data}}),
        )?;
        if !self.is_current(session)
            || session.application.stop_token().is_cancelled()
            || !session
                .application
                .intents()
                .is_current(ticket, IntentScope::Session)
            || session.mailbox.authenticated_owner(&session.application)? != *owner
        {
            return Err(Error::new("stale-session"));
        }
        Ok(value)
    }

    async fn session(&self, revision: u64) -> Result<Arc<Session>, Error> {
        let cleanup = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?
            .cleanup
            .clone();
        if let Some(cleanup) = cleanup {
            cleanup.wait().await?;
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.closed {
            return Err(Error::new("closed"));
        }
        if state.revision != revision {
            return Err(Error::new("stale-session"));
        }
        if let Some(current) = &state.current {
            if current.mailbox.failed() {
                return Err(Error::new("events-overflow"));
            }
            return Ok(current.clone());
        }
        let generation = state
            .generation
            .checked_add(1)
            .ok_or_else(|| Error::new("generation-exhausted"))?;
        let mailbox = Arc::new(Mailbox::new());
        let sink = mailbox.clone();
        let streams = Arc::new(crate::stream_registry::StreamRegistry::new());
        let events = Arc::downgrade(&streams);
        let video = Arc::downgrade(&streams);
        let rc = Arc::new(crate::rc_registry::Registry::new());
        rc.set_visible(self.visible.load(std::sync::atomic::Ordering::Acquire));
        let rc_events = Arc::downgrade(&rc);
        let rc_video = Arc::downgrade(&rc);
        let application = Arc::new(
            Application::start_with_admission_version(
                self.endpoint.clone(),
                self.achievement_profile
                    .as_ref()
                    .map(|profile| profile.open(generation))
                    .transpose()
                    .map_err(|_| Error::new("achievement-fixture-profile-unavailable"))?
                    .or_else(|| self.persistent_owner.as_ref().map(|owner| owner.profile())),
                Arc::new(move |event| {
                    if let Some(rc) = rc_events.upgrade() { rc.event(&event); }
                    if let Some(streams) = events.upgrade() { streams.event(&event); }
                    sink.publish(event);
                }),
                Arc::new(move |frame| {
                    if let Some(rc) = rc_video.upgrade() { rc.decoded(&frame); }
                    if let Some(streams) = video.upgrade() { streams.publish(frame); }
                }),
                self.file_dialogs.get().cloned(),
                &self.admission_version,
            )
            .map_err(|_| Error::new("application-unavailable"))?,
        );
        let _ = mailbox.stop.set(application.stop_token().clone());
        let _ = mailbox.owner.set(Arc::downgrade(&application));
        if mailbox.failed() {
            application.stop_token().cancel();
        }
        let audio = self.audio_enabled.then(|| {
            Arc::new(crate::audio_bridge::Controller::new(
                &application,
                self.visible.load(std::sync::atomic::Ordering::Acquire),
            ))
        });
        let session = Arc::new(Session {
            generation,
            application,
            mailbox,
            audio,
            streams,
            rc,
            window_owner: self.file_dialogs.get().cloned(),
            chat_drop: Mutex::default(),
            #[cfg(debug_assertions)]
            stream_fixture_source: self.stream_fixture_source.clone(),
            _persistent_owner: self.persistent_owner.clone(),
            cleanup: OnceLock::new(),
            desktop_effects: desktop_effects::Effects::new(),
        });
        let stream_owner: Arc<dyn crate::stream_registry::StreamOwner> = session.clone();
        session.streams.bind(&stream_owner).map_err(|_| Error::new("stream-owner-unavailable"))?;
        session.rc.bind(&stream_owner).map_err(|_| Error::new("rc-owner-unavailable"))?;
        session.streams.set_visible(self.visible.load(std::sync::atomic::Ordering::Acquire));
        state.generation = generation;
        state.current = Some(session.clone());
        Ok(session)
    }

    pub async fn initialize_startup(&self) -> Result<u32, Error> {
        if self.persistent_owner.is_none() || self.file_dialogs.get().is_none() {
            return Err(Error::new("native-session-startup-owner-required"));
        }
        let _lane = self.lane.try_acquire().map_err(|_| Error::new("busy"))?;
        let session = self.session(self.revision()?).await?;
        if !self.is_current(&session) || session.application.stop_token().is_cancelled() {
            return Err(Error::new("stale-session"));
        }
        Ok(session.generation)
    }

    pub async fn initialize_health_probe(&self) -> Result<(), Error> {
        let owner = self.persistent_owner.as_ref().ok_or_else(|| Error::new("native-session-startup-owner-required"))?;
        let _lane = self.lane.try_acquire().map_err(|_| Error::new("busy"))?;
        let profile = owner.profile();
        profile.read_settings().map_err(|_| Error::new("native-profile-store-unavailable"))?;
        let application = Application::start_with_admission_version(
            self.endpoint.clone(),
            Some(profile),
            Arc::new(|_| {}),
            Arc::new(|_| {}),
            self.file_dialogs.get().cloned(),
            &self.admission_version,
        )
        .map_err(|_| Error::new("application-unavailable"))?;
        application.stop_token().cancel();
        Ok(())
    }

    pub async fn stream_state(&self, generation: u32, owner: &str) -> Result<Option<crate::stream_contract::Snapshot>, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let snapshot = session.streams.snapshot(generation, owner).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(snapshot)
    }

    pub async fn stream_view_state(&self, context: &crate::stream_contract::Context) -> Result<crate::stream_contract::Snapshot, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let snapshot = session.streams.refresh(context).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(snapshot)
    }

    pub async fn stream_interest(&self, interest: crate::stream_contract::Interest) -> Result<crate::stream_contract::InterestReceipt, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let receipt = session.streams.interest(interest).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(receipt)
    }

    pub fn stream_frame(&self, request: &crate::stream_contract::FrameRequest) -> Result<Vec<u8>, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let bytes = session.streams.frame(request)?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(bytes)
    }

    pub async fn stream_volume(&self, request: crate::stream_contract::VolumeRequest) -> Result<crate::stream_contract::VolumeReceipt, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let receipt = session.streams.volume(request).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(receipt)
    }

    pub async fn stream_close(&self, context: &crate::stream_contract::Context) -> Result<(), crate::stream_contract::Error> {
        let streams = {
            let state = self.state.lock().map_err(|_| crate::stream_contract::Error::Unavailable)?;
            state.current.as_ref().filter(|session| session.generation == context.account_generation).map(|session| session.streams.clone())
                .or_else(|| state.cleanup.as_ref().map(|cleanup| cleanup.streams.clone()))
                .ok_or(crate::stream_contract::Error::Stale)?
        };
        streams.close(context).await
    }

    pub async fn stream_picker_list(&self, context: &crate::stream_contract::Context, kind: crate::stream_contract::PickerKind) -> Result<crate::stream_contract::PickerSnapshot, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let snapshot = session.streams.picker_list(context, kind).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(snapshot)
    }

    pub fn stream_picker_frame(&self, context: &crate::stream_contract::Context, source: &str, after: u32) -> Result<Vec<u8>, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        let bytes = session.streams.picker_frame(context, source, after)?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(bytes)
    }

    pub async fn stream_picker_pause(&self, context: &crate::stream_contract::Context) -> Result<(), crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        session.streams.picker_pause(context).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(())
    }

    pub async fn stream_capture(&self, action: crate::stream_contract::CaptureAction) -> Result<crate::stream_dispatch::CaptureReceipt, crate::stream_contract::Error> {
        let session = self.current().map_err(|_| crate::stream_contract::Error::Stale)?;
        if matches!(&action, crate::stream_contract::CaptureAction::Start { allow_remote_control: true, .. }) {
            session.rc.prepare_host(action.context().account_generation, &action.context().owner).await
                .map_err(|_| crate::stream_contract::Error::ControlUnsupported)?;
            if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        }
        let receipt = session.streams.capture(action).await?;
        if !self.is_current(&session) { return Err(crate::stream_contract::Error::Stale); }
        Ok(receipt)
    }

    pub async fn rc_state(&self, generation: u32, owner: &str) -> Result<Option<crate::rc_contract::Projection>, crate::rc_guard::Error> {
        let session = self.current().map_err(|_| crate::rc_guard::Error::Stale)?;
        let projection = session.rc.snapshot(generation, owner).await?;
        if !self.is_current(&session) { return Err(crate::rc_guard::Error::Stale); }
        Ok(projection)
    }

    pub async fn rc_projection(&self, context: &crate::rc_contract::Context) -> Result<crate::rc_contract::Projection, crate::rc_guard::Error> {
        let session = self.current().map_err(|_| crate::rc_guard::Error::Stale)?;
        let projection = session.rc.projection(context).await?;
        if !self.is_current(&session) { return Err(crate::rc_guard::Error::Stale); }
        Ok(projection)
    }

    pub async fn rc_select(&self, context: &crate::rc_contract::Context, request: &crate::stream_contract::FrameRequest, bounds: [f64; 4]) -> Result<crate::rc_contract::Reference, crate::rc_guard::Error> {
        let session = self.current().map_err(|_| crate::rc_guard::Error::Stale)?;
        let (peer, source) = session.streams.control_source(request).map_err(|_| crate::rc_guard::Error::Prerequisite)?;
        let reference = session.rc.select(context, request, source, &peer, bounds).await?;
        if !self.is_current(&session) { return Err(crate::rc_guard::Error::Stale); }
        Ok(reference)
    }

    pub async fn rc_action(&self, action: crate::rc_contract::Action) -> Result<crate::rc_contract::Submission, crate::rc_guard::Error> {
        let session = self.current().map_err(|_| crate::rc_guard::Error::Stale)?;
        let receipt = session.rc.action(action).await?;
        if !self.is_current(&session) { return Err(crate::rc_guard::Error::Stale); }
        Ok(receipt)
    }

    pub async fn rc_surface_hints(&self, context: &crate::rc_contract::Context, source: String, bounds: [f64; 4], blocked: bool) -> Result<(), crate::rc_guard::Error> {
        let session = self.current().map_err(|_| crate::rc_guard::Error::Stale)?;
        session.rc.hints(context, source, bounds, blocked).await?;
        if !self.is_current(&session) { return Err(crate::rc_guard::Error::Stale); }
        Ok(())
    }

    pub async fn rc_close(&self, context: &crate::rc_contract::Context) -> Result<(), crate::rc_guard::Error> {
        let rc = {
            let state = self.state.lock().map_err(|_| crate::rc_guard::Error::Cleanup)?;
            state.current.as_ref().filter(|session| session.generation == context.account_generation).map(|session| session.rc.clone())
                .or_else(|| state.cleanup.as_ref().map(|cleanup| cleanup.rc.clone())).ok_or(crate::rc_guard::Error::Stale)?
        };
        rc.close(context).await
    }

    pub async fn action(&self, request: Value) -> Result<Value, Error> {
        let is_pasted_image = request.get("kind").and_then(Value::as_str) == Some("files")
            && request
                .get("action")
                .and_then(|action| action.get("kind"))
                .and_then(Value::as_str)
                == Some("send-pasted-image");
        size(
            &request,
            if is_pasted_image {
                MAX_PASTED_IMAGE_INPUT
            } else {
                MAX_INPUT
            },
        )?;
        let request: Request =
            serde_json::from_value(request).map_err(|_| Error::new("invalid-request"))?;
        let request = match request {
            Request::Achievements {
                generation,
                revision,
                user_id,
            } => return self.achievement_action(generation, revision, user_id).await,
            Request::CloseAchievements {
                generation,
                revision,
            } => return self.achievement_control(generation, revision, None),
            Request::AcknowledgeAchievements {
                generation,
                revision,
                accept,
            } => return self.achievement_control(generation, revision, Some(accept)),
            request => request,
        };
        if let Request::LeaveVoice { generation } = request {
            return self.leave_voice_action(generation).await;
        }
        if let Request::CancelFile {
            generation,
            owner,
            peer,
            id,
        } = request
        {
            return self.cancel_file_action(generation, owner, peer, id).await;
        }
        if let Request::VoiceState { generation } = request {
            return self.voice_state_action(generation);
        }
        if let Request::DiscardDroppedFiles { generation, owner, drop_id } = &request {
            let session = self.current()?;
            if *generation != session.generation || session.mailbox.authenticated_owner(&session.application)? != *owner {
                return Err(Error::new("stale-session"));
            }
            session.chat_drop.lock().map_err(|_| AccountError::FileUnavailable)?
                .pending.take_if(|drop| drop.id == *drop_id);
            return bounded_value(&ReplyMessage {
                generation: session.generation,
                event_sequence: session.mailbox.sequence()?,
                result: Reply::FileCancelled,
            });
        }
        let voice_generation = if let Request::Voice { generation, .. }
        | Request::VoiceEvidence { generation, .. } = &request
        {
            Some(*generation)
        } else {
            None
        };
        let resume = match &request {
            Request::ResumeSession { generation } => Some(*generation),
            _ => None,
        };
        let chat_owner = match &request {
            Request::Chat {
                generation, owner, ..
            }
            | Request::Files {
                generation, owner, ..
            }
            | Request::SendDroppedFiles {
                generation, owner, ..
            }
            | Request::Privacy {
                generation, owner, ..
            } => Some((*generation, owner.clone())),
            _ => None,
        };
        let connect = matches!(
            request,
            Request::Connect {} | Request::ResumeSession { generation: None }
        );
        let (operation, dropped) = match request {
            Request::SendDroppedFiles { peer, drop_id, .. } => (None, Some((peer, drop_id))),
            request => (Some(request.operation()?), None),
        };
        let _lane = self.lane.try_acquire().map_err(|_| Error::new("busy"))?;
        let revision = self.revision()?;
        let session = if connect {
            self.session(revision).await?
        } else {
            self.current()?
        };
        if session.mailbox.failed() {
            return Err(Error::new("events-overflow"));
        }
        if resume
            .flatten()
            .is_some_and(|generation| generation != session.generation)
        {
            return Err(Error::new("stale-session"));
        }
        let voice_owner = if let Some(generation) = voice_generation {
            if !self.audio_enabled {
                return Err(Error::new("audio-mode-disabled"));
            }
            if session.generation != generation {
                return Err(Error::new("stale-session"));
            }
            Some(session.mailbox.authenticated_owner(&session.application)?)
        } else {
            None
        };
        let ticket = session.application.intents().ticket();
        if let Some((generation, owner)) = &chat_owner {
            if *generation != session.generation
                || session.mailbox.authenticated_owner(&session.application)? != *owner
            {
                return Err(Error::new("stale-session"));
            }
        }
        let operation = match (operation, dropped, &chat_owner) {
            (Some(operation), _, _) => operation,
            (None, Some((peer, id)), Some((_, owner))) => {
                let mut chat = session.chat_drop.lock().map_err(|_| AccountError::FileUnavailable)?;
                if chat.peer.as_deref() != Some(peer.as_str()) {
                    return Err(AccountError::FileUnavailable.into());
                }
                let drop = chat.pending.take_if(|drop| drop.id == id && drop.peer == peer)
                    .filter(|drop| session.application.intents().is_current(drop.ticket, IntentScope::Session)
                        && drop.created.elapsed() < Duration::from_secs(120))
                    .ok_or(AccountError::FileUnavailable)?;
                Operation::Files(zabor_native::application::account::FileAction::from_window_drop(
                    &session.application, ticket, owner.clone(), peer, drop.paths,
                )?)
            }
            _ => unreachable!(),
        };
        let opened_peer = match &operation {
            Operation::Chat(zabor_native::application::account::ChatAction::Open { peer }) => Some(peer.clone()),
            _ => None,
        };
        let scope = operation.scope();
        if matches!(&operation, Operation::Voice(_)) { session.rc.hide(); }
        let timeout = if matches!(&operation, Operation::Voice(VoiceAction::Join { .. })) {
            Duration::from_secs(55)
        } else {
            Duration::from_secs(180)
        };
        let result = session
            .application
            .account_with_ticket(operation, timeout, ticket)
            .await
            .map_err(Error::from)?;
        if !self.is_current(&session) {
            return Err(Error::new("stale-session"));
        }
        if !session.application.intents().is_current(ticket, scope) {
            return Err(Error::new("stale-session"));
        }
        if session.mailbox.failed() {
            return Err(Error::new("events-overflow"));
        }
        if let Some(peer) = opened_peer {
            let mut chat = session.chat_drop.lock().map_err(|_| AccountError::FileUnavailable)?;
            if chat.peer.as_deref() != Some(peer.as_str()) {
                chat.pending = None;
                chat.peer = Some(peer);
            }
        }
        let mut event_sequence = session.mailbox.sequence()?;
        let mut evidence_lifetime = None;
        let mut resumed_owner = None;
        let result = match result {
            Outcome::Connected => Reply::Connected,
            Outcome::SessionResumed(owner) => {
                let data = match owner {
                    Some(owner) => {
                        if session.mailbox.authenticated_owner(&session.application)? != owner {
                            return Err(Error::new("stale-session"));
                        }
                        let (data, sequence) = session.mailbox.snapshot_reply(&owner)?;
                        event_sequence = sequence;
                        resumed_owner = Some(owner);
                        Some(data)
                    }
                    None => None,
                };
                Reply::SessionResumed { data }
            }
            Outcome::UserExists(exists) => Reply::Exists { exists },
            Outcome::NeedsRegistration => Reply::NeedsRegistration,
            Outcome::SignedIn(data) => {
                let (data, sequence) = session.mailbox.snapshot_reply(&data.user.id)?;
                event_sequence = sequence;
                Reply::SignedIn { data }
            }
            Outcome::Captcha(captcha) => Reply::Captcha {
                id: captcha.id,
                image: captcha.image,
            },
            Outcome::Settings(settings) => Reply::Settings { settings },
            Outcome::Privacy(preferences) => Reply::Privacy { preferences },
            Outcome::Roster(data) => {
                let (data, sequence) = session.mailbox.snapshot_reply(&data.user.id)?;
                event_sequence = sequence;
                Reply::Roster { data }
            }
            Outcome::User(user) => Reply::User { user },
            Outcome::Members(members) => Reply::Members { members },
            Outcome::Confirmed => Reply::Confirmed,
            Outcome::Chat(result) => match result {
                zabor_native::application::account::ChatResult::FileCancelled => {
                    Reply::FileCancelled
                }
                zabor_native::application::account::ChatResult::FilePreview { data_url } => {
                    Reply::FilePreview { data_url }
                }
                zabor_native::application::account::ChatResult::Ready { owner } => {
                    Reply::ChatReady { owner }
                }
                zabor_native::application::account::ChatResult::View(data) => {
                    let (data, sequence) = session.mailbox.chat_reply(
                        &session.application,
                        &data.owner,
                        &data.peer,
                    )?;
                    event_sequence = sequence;
                    Reply::Chat { data }
                }
            },
            Outcome::Achievements { .. } => return Err(Error::new("invalid-response")),
            #[cfg(windows)]
            Outcome::Stream(_) | Outcome::StreamSources(_) | Outcome::StreamDemand(_) | Outcome::StreamVolume(_) => return Err(Error::new("invalid-response")),
            Outcome::Voice(result) => Reply::Voice {
                result,
                state: session.mailbox.voice_reply(&session.application)?,
            },
            Outcome::VoiceEvidence(evidence) => {
                if !evidence.lifetime.is_alive() {
                    return Err(Error::new("stale-session"));
                }
                evidence_lifetime = Some(evidence.lifetime.clone());
                Reply::VoiceEvidence { evidence }
            }
            Outcome::Deleted => {
                if let Some(cleanup) = self.retire(false, false)? {
                    cleanup.wait().await?;
                }
                return bounded_value(&ReplyMessage {
                    generation: session.generation,
                    event_sequence,
                    result: Reply::Deleted,
                });
            }
        };
        let value = bounded_value(&ReplyMessage {
            generation: session.generation,
            event_sequence,
            result,
        });
        if value.is_err() {
            session.mailbox.fail();
        }
        if !self.is_current(&session)
            || session.application.stop_token().is_cancelled()
            || !session.application.intents().is_current(ticket, scope)
        {
            return Err(Error::new("stale-session"));
        }
        if let Some(owner) = voice_owner {
            if session.mailbox.authenticated_owner(&session.application)? != owner {
                return Err(Error::new("stale-session"));
            }
        }
        if let Some((_, owner)) = chat_owner {
            if session.mailbox.authenticated_owner(&session.application)? != owner {
                return Err(Error::new("stale-session"));
            }
        }
        if resume.is_some() {
            return self.commit_resume(&session, ticket, resumed_owner.as_deref(), value);
        }
        if let Some(lifetime) = evidence_lifetime {
            let mut value = Some(value);
            return session
                .application
                .intents()
                .commit(ticket, IntentScope::Voice, || {
                    lifetime.commit(|| {
                        if session.application.stop_token().is_cancelled() {
                            return Err(Error::new("stale-session"));
                        }
                        value.take().unwrap()
                    })
                })
                .flatten()
                .ok_or_else(|| Error::new("stale-session"))?;
        }
        value
    }

    fn commit_resume(
        &self,
        session: &Arc<Session>,
        ticket: IntentTicket,
        owner: Option<&str>,
        value: Result<Value, Error>,
    ) -> Result<Value, Error> {
        let state = self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.closed
            || state
                .current
                .as_ref()
                .is_none_or(|current| !Arc::ptr_eq(current, session))
        {
            return Err(Error::new("stale-session"));
        }
        let mailbox = session
            .mailbox
            .state
            .lock()
            .map_err(|_| Error::new("events-unavailable"))?;
        if mailbox.failed {
            return Err(Error::new("events-overflow"));
        }
        match (owner, mailbox.presentation.as_ref()) {
            (Some(owner), Some((guards, data)))
                if data.user.id == owner
                    && !guards.is_empty()
                    && guards.iter().all(|(ticket, scope)| {
                        *scope == IntentScope::Session
                            && session.application.intents().is_current(*ticket, *scope)
                    }) => {}
            (None, None) => {}
            _ => return Err(Error::new("stale-session")),
        }
        let mut value = Some(value);
        session
            .application
            .intents()
            .commit(ticket, IntentScope::Session, || {
                if session.application.stop_token().is_cancelled() {
                    return Err(Error::new("stale-session"));
                }
                value.take().unwrap()
            })
            .ok_or_else(|| Error::new("stale-session"))?
    }

    async fn achievement_action(
        &self,
        generation: u32,
        revision: u32,
        user_id: Option<String>,
    ) -> Result<Value, Error> {
        let _lane = self.lane.try_acquire().map_err(|_| Error::new("busy"))?;
        let session = self.current()?;
        if generation != session.generation {
            return Err(Error::new("stale-session"));
        }
        let owner = session.mailbox.authenticated_owner(&session.application)?;
        let query = session
            .mailbox
            .achievements
            .begin(&session.application, &owner, revision, user_id)
            .map_err(Error::new)?;
        let ticket = query.ticket();
        let result = session
            .application
            .account_with_ticket(
                Operation::Achievements(query.clone()),
                Duration::from_secs(180),
                ticket,
            )
            .await;
        let settled = match result {
            Ok(Outcome::Achievements {
                query: completed,
                settled,
            }) if completed == query => settled,
            Err(error) => {
                let _ = session.mailbox.achievements.close(&owner, revision);
                return Err(Error::from(error));
            }
            _ => return Err(Error::new("invalid-response")),
        };
        if !self.is_current(&session)
            || session.mailbox.authenticated_owner(&session.application)? != owner
        {
            return Err(Error::new("stale-session"));
        }
        session.mailbox.process_achievements(&session.application)?;
        let presentation = session
            .mailbox
            .achievements
            .presentation(&session.application, &owner, revision, &query, settled)
            .map_err(Error::new)?;
        let value = bounded_value(&ReplyMessage {
            generation,
            event_sequence: session.mailbox.sequence()?,
            result: Reply::Achievements { presentation },
        });
        if value.is_err() {
            session.mailbox.fail();
        }
        if !self.is_current(&session)
            || session.mailbox.authenticated_owner(&session.application)? != owner
        {
            return Err(Error::new("stale-session"));
        }
        let mut value = Some(value);
        session
            .mailbox
            .achievements
            .commit(&session.application, &owner, revision, &query, || {
                if session.application.stop_token().is_cancelled() {
                    return Err(Error::new("stale-session"));
                }
                value.take().unwrap()
            })
            .ok_or_else(|| Error::new("achievement-closed"))?
    }

    fn achievement_control(
        &self,
        generation: u32,
        revision: u32,
        accept: Option<bool>,
    ) -> Result<Value, Error> {
        let session = self.current()?;
        if generation != session.generation {
            return Err(Error::new("stale-session"));
        }
        let owner = session.mailbox.authenticated_owner(&session.application)?;
        session.mailbox.process_achievements(&session.application)?;
        let result = match accept {
            Some(accept) => Reply::AchievementAcknowledged {
                accepted: session
                    .mailbox
                    .achievements
                    .acknowledge(&session.application, &owner, revision, accept)
                    .map_err(Error::new)?,
            },
            None => Reply::AchievementClosed {
                closed: session
                    .mailbox
                    .achievements
                    .close(&owner, revision)
                    .map_err(Error::new)?,
            },
        };
        if !self.is_current(&session)
            || session.application.stop_token().is_cancelled()
            || session.mailbox.authenticated_owner(&session.application)? != owner
        {
            return Err(Error::new("stale-session"));
        }
        bounded_value(&ReplyMessage {
            generation,
            event_sequence: session.mailbox.sequence()?,
            result,
        })
    }

    fn voice_state_action(&self, generation: u32) -> Result<Value, Error> {
        let _lane = self.lane.try_acquire().map_err(|_| Error::new("busy"))?;
        if !self.audio_enabled {
            return Err(Error::new("audio-mode-disabled"));
        }
        let session = self.current()?;
        if session.generation != generation {
            return Err(Error::new("stale-session"));
        }
        let owner = session.mailbox.authenticated_owner(&session.application)?;
        let ticket = session.application.intents().ticket();
        let snapshot = session.mailbox.voice_snapshot(&session.application)?;
        let value = bounded_value(&ReplyMessage {
            generation,
            event_sequence: snapshot.sequence,
            result: Reply::VoiceState {
                state: snapshot.state,
            },
        });
        if value.is_err() {
            session.mailbox.fail();
        }
        if !self.is_current(&session)
            || session.mailbox.authenticated_owner(&session.application)? != owner
            || !session
                .application
                .intents()
                .is_current(ticket, IntentScope::Voice)
        {
            return Err(Error::new("stale-session"));
        }
        value
    }

    async fn leave_voice_action(&self, generation: u32) -> Result<Value, Error> {
        if !self.audio_enabled {
            return Err(Error::new("audio-mode-disabled"));
        }
        let session = self.current()?;
        if session.generation != generation {
            return Err(Error::new("stale-session"));
        }
        let owner = session.mailbox.authenticated_owner(&session.application)?;
        let ticket = session.application.intents().ticket();
        session.rc.hide();
        let completed = session
            .application
            .leave_voice_with_ticket(ticket, Duration::from_secs(180))
            .await
            .map_err(Error::from)?;
        session.rc.voice_joined(ticket).map_err(|_| Error::new("rc-cleanup-incomplete"))?;
        session.rc.wait_for_cleanup().await.map_err(|_| Error::new("rc-cleanup-incomplete"))?;
        if !self.is_current(&session)
            || session.mailbox.authenticated_owner(&session.application)? != owner
            || !session
                .application
                .intents()
                .is_current(completed.ticket, IntentScope::Voice)
        {
            return Err(Error::new("stale-session"));
        }
        let value = bounded_value(&ReplyMessage {
            generation,
            event_sequence: session.mailbox.sequence()?,
            result: Reply::VoiceLeft {
                channel_hint_sent: completed.channel_hint_sent,
                stream_hint_sent: completed.stream_hint_sent,
                state: session.mailbox.voice_reply(&session.application)?,
            },
        });
        if value.is_err() {
            session.mailbox.fail();
        }
        if !self.is_current(&session)
            || session.mailbox.authenticated_owner(&session.application)? != owner
            || !session
                .application
                .intents()
                .is_current(completed.ticket, IntentScope::Voice)
        {
            return Err(Error::new("stale-session"));
        }
        value
    }

    pub async fn events(&self, generation: u32) -> Result<Value, Error> {
        let _lane = self
            .poll_lane
            .try_acquire()
            .map_err(|_| Error::new("poll-busy"))?;
        let session = self.current()?;
        if session.generation != generation {
            return Err(Error::new("stale-session"));
        }
        let changed = session.mailbox.changed.notified();
        if session
            .mailbox
            .authenticated_owner(&session.application)
            .is_ok()
        {
            session.mailbox.process_achievements(&session.application)?;
        }
        let mut events = session.mailbox.drain(&session.application)?;
        if events.is_empty() {
            let mut rc_changes = session.rc.unreported_changes().map_err(|error| Error::new(error.code()))?;
            tokio::select! {
                biased;
                _ = session.application.stop_token().cancelled() => return Err(self.event_session_error("session-closed")),
                _ = tokio::time::sleep(Duration::from_millis(250)) => {},
                _ = changed => {},
                _ = rc_changes.changed() => {},
            }
            if session
                .mailbox
                .authenticated_owner(&session.application)
                .is_ok()
            {
                session.mailbox.process_achievements(&session.application)?;
            }
            events = session.mailbox.drain(&session.application)?;
        }
        if !self.is_current(&session) {
            return Err(self.event_session_error("stale-session"));
        }
        let voice = if self.audio_enabled
            && session
                .mailbox
                .authenticated_owner(&session.application)
                .is_ok()
        {
            Some(session.mailbox.voice_heartbeat(&session.application)?)
        } else {
            None
        };
        let voice = voice.filter(|voice| {
            size(voice, MAX_OUTPUT).is_ok_and(|bytes| {
                events.iter().map(|event| size(event, MAX_OUTPUT).unwrap_or(MAX_OUTPUT)).sum::<usize>() + bytes + 256 <= MAX_OUTPUT
            })
        });
        let value = bounded_value(&EventMessage {
            generation,
            events,
            voice,
            stream_revision: if session.mailbox.authenticated_owner(&session.application).is_ok() {
                Some(session.streams.revision().map_err(|_| Error::new("stream-generation-exhausted"))?)
            } else { None },
            rc_changed: session.rc.take_changes().map_err(|error| Error::new(error.code()))?.then_some(true),
        });
        if value.is_err() {
            session.mailbox.fail();
        }
        if !self.is_current(&session) || session.application.stop_token().is_cancelled() {
            return Err(self.event_session_error("stale-session"));
        }
        value
    }

    fn event_session_error(&self, code: &'static str) -> Error {
        Error::new(if self.state.lock().is_ok_and(|state| state.closed) { "closed" } else { code })
    }

    pub async fn logout(&self) -> Result<Value, Error> {
        self.revision()?;
        if self.persistent_owner.is_some()
            && self
                .state
                .lock()
                .map_err(|_| Error::new("state-unavailable"))?
                .generation
                == 0
        {
            return Err(Error::new("native-session-startup-required"));
        }
        if let Some(cleanup) = self.retire(false, true)? {
            cleanup.wait().await?;
        }
        if self
            .state
            .lock()
            .map_err(|_| Error::new("state-unavailable"))?
            .closed
        {
            return Err(Error::new("closed"));
        }
        Ok(json!({"closed": true}))
    }

    pub fn with_audio(mut self, enabled: bool) -> Self {
        self.audio_enabled = enabled;
        self
    }

    pub fn set_achievement_profile(&mut self, root: std::path::PathBuf) -> Result<(), Error> {
        let state = self
            .state
            .get_mut()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.current.is_some()
            || state.generation != 0
            || state.closed
            || self.achievement_profile.is_some()
            || self.persistent_owner.is_some()
        {
            return Err(Error::new("achievement-fixture-already-started"));
        }
        self.achievement_profile =
            Some(crate::achievement_profile_fixture::AchievementProfileFixture::new(root));
        Ok(())
    }

    #[cfg(debug_assertions)]
    pub fn set_persistent_owner(
        &mut self,
        owner: Arc<crate::persistent_profile::Ownership>,
    ) -> Result<(), Error> {
        let state = self
            .state
            .get_mut()
            .map_err(|_| Error::new("state-unavailable"))?;
        if state.current.is_some()
            || state.generation != 0
            || state.closed
            || self.achievement_profile.is_some()
            || self.persistent_owner.is_some()
        {
            return Err(Error::new("persistent-fixture-already-started"));
        }
        self.persistent_owner = Some(owner);
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) {
        self.visible
            .store(visible, std::sync::atomic::Ordering::Release);
        if let Ok(session) = self.current() {
            if let Some(audio) = &session.audio {
                audio.set_visible(visible);
            }
            session.streams.set_visible(visible);
            session.rc.set_visible(visible);
        }
    }

    pub async fn audio_action(&self, generation: u32, request: Value) -> Result<Value, Error> {
        let request = crate::audio_bridge::Request::decode(request).map_err(Error::new)?;
        let session = self.current()?;
        if session.generation != generation {
            return Err(Error::new("stale-session"));
        }
        let audio = session
            .audio
            .as_ref()
            .ok_or_else(|| Error::new("audio-mode-disabled"))?;
        let owner = session.mailbox.authenticated_owner(&session.application)?;
        let ticket = session.application.intents().ticket();
        let result = audio
            .action(&owner, ticket, request)
            .await
            .map_err(Error::new)?;
        if !self.is_current(&session)
            || session.mailbox.authenticated_owner(&session.application)? != owner
            || !session
                .application
                .intents()
                .is_current(ticket, IntentScope::Session)
        {
            return Err(Error::new("stale-session"));
        }
        bounded_value(&json!({"generation":generation,"result":result}))
    }

    pub fn cancel(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            if let Some(current) = &state.current {
                current.application.stop_token().cancel();
            }
            if let Some(cleanup) = &state.cleanup {
                cleanup.closing.cancel();
                cleanup.stop.cancel();
            }
        }
    }

    pub async fn shutdown(&self) -> Result<(), Error> {
        if let Some(cleanup) = self.retire(true, false)? {
            cleanup.wait().await?;
        }
        Ok(())
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore]
    async fn real_standard_bridge_diagnostic() {
        let label = std::env::var("HYBRID_DIAGNOSTIC_ACCOUNT").unwrap_or_else(|_| "A".into());
        let owner = if label == "saved" {
            Some(Arc::new(crate::persistent_profile::Ownership::open(
                &std::path::PathBuf::from(std::env::var_os("APPDATA").unwrap()).join("zabor-desktop-hybrid/native-profile"),
                &std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap()).join("zabor-desktop-hybrid/webview"),
            ).unwrap()))
        } else { None };
        let mut bridge = Bridge::new(std::env::var("ZABOR_HYBRID_TEST_SERVER_URL").unwrap(), owner, true);
        bridge.admission_version = "3.7.2-beta.hybrid.2".into();
        bridge.session(bridge.revision().unwrap()).await.unwrap();
        bridge.action(json!({"kind":"connect"})).await.unwrap();
        let request = if label == "saved" { json!({"kind":"resume-session","generation":null}) } else {
            json!({"kind":"login", "username":std::env::var(format!("ZABOR_HYBRID_TEST_USER_{label}")).unwrap(),
                "password":std::env::var(format!("ZABOR_HYBRID_TEST_PASSWORD_{label}")).unwrap()})
        };
        let login = bridge.action(request).await.unwrap();
        let generation = login["generation"].as_u64().unwrap() as u32;
        let channels = login["result"]["data"]["channels"].as_array().unwrap();
        eprintln!("diagnostic-bridge-login: channels={}", channels.len());
        eprintln!("diagnostic-bridge-snapshot: bytes={} avatar-bytes={}", serde_json::to_vec(&login).unwrap().len(), login["result"]["data"]["user"]["avatarBase64"].as_str().map(str::len).unwrap_or(0));
        for channel in channels {
            eprintln!("diagnostic-bridge-channel: name-units={}", channel["name"].as_str().unwrap().encode_utf16().count());
            let members = bridge.action(json!({"kind":"roster","action":{"kind":"members","id":channel["id"]}})).await;
            match members {
                Ok(value) => eprintln!("diagnostic-bridge-members: {}", value["result"]["members"].as_array().unwrap().len()),
                Err(error) => panic!("diagnostic-bridge-members-error: {}", error.code),
            }
        }
        let channel = if label == "saved" { channels.first().unwrap() } else { channels.last().unwrap() };
        let joined = bridge.action(json!({"kind":"voice","generation":generation,"action":{"kind":"join","id":channel["id"]}})).await;
        match joined {
            Ok(value) => {
                eprintln!("diagnostic-bridge-join: {}", value["result"]["result"]["kind"]);
                assert_eq!(value["result"]["result"]["kind"], "joined");
            },
            Err(error) => panic!("diagnostic-bridge-join-error: {}", error.code),
        }
        let mut largest_poll = 0;
        let mut smallest_poll = usize::MAX;
        let mut ping = false;
        for _ in 0..60 {
            match bridge.events(generation).await {
                Ok(value) => {
                    let bytes = serde_json::to_vec(&value).unwrap().len();
                    largest_poll = largest_poll.max(bytes);
                    smallest_poll = smallest_poll.min(bytes);
                    ping |= value["events"].as_array().unwrap().iter().any(|event| event["event"]["kind"] == "ping" && event["event"]["milliseconds"].as_u64().is_some());
                },
                Err(error) => panic!("diagnostic-bridge-events-error: {}", error.code),
            }
        }
        eprintln!("diagnostic-bridge-polls: min={smallest_poll} max={largest_poll} ping={ping}");
        assert!(ping);
        assert!(smallest_poll < 8192);
        let session = bridge.current().unwrap();
        eprintln!("diagnostic-bridge-stopped: {}", session.application.stop_token().is_cancelled());
        eprintln!("diagnostic-bridge-mailbox-failed: {}", session.mailbox.failed());
        assert!(!session.application.stop_token().is_cancelled());
        assert!(!session.mailbox.failed());
        session.application.shutdown().await.unwrap();
        drop(session);
        bridge.cancel();
    }

    #[cfg(debug_assertions)]
    mod desktop {
        include!("account_desktop_tests.rs");
    }

    #[cfg(debug_assertions)]
    mod desktop_registry {
        include!("desktop_registry_tests.rs");
    }

    #[cfg(all(debug_assertions, windows))]
    mod desktop_native {
        include!("desktop_native_tests.rs");
        mod recovery {
            include!("desktop_recovery_tests.rs");
        }
    }

    trait FixtureGuard {
        fn fixture_guard(self, ticket: IntentTicket) -> Self;
    }

    impl FixtureGuard for UiEvent {
        fn fixture_guard(self, ticket: IntentTicket) -> Self {
            Self::Guarded(ticket, IntentScope::Session, Box::new(self))
        }
    }

    #[tokio::test]
    async fn large_avatar_snapshots_coalesce_and_status_heartbeats_remain_small_without_losing_errors() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap().with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let data = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User { id: "owner".into(), username: "owner".into(),
                avatar_base64: Some("x".repeat(6 * 1024 * 1024)), ..Default::default() },
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::SignedIn(Box::new(data.clone())).fixture_guard(ticket));
        session.mailbox.publish(UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::Voice("channel".into(), vec![data.user.clone()]))));
        session.mailbox.publish(UiEvent::Error(AuthError::Network).fixture_guard(ticket));
        for _ in 0..8 {
            session.mailbox.publish(UiEvent::Data(Box::new(data.clone())).fixture_guard(ticket));
        }
        {
            let state = session.mailbox.state.lock().unwrap();
            assert!(!state.failed && state.queue.len() == 3);
            assert!(state.bytes < 16 * 1024 * 1024);
        }
        let events = session.mailbox.drain(&session.application).unwrap();
        assert!(events.iter().any(|event| matches!(event.event, Event::Error { .. })));
        assert_eq!(events.iter().filter(|event| matches!(event.event, Event::Snapshot { .. })).count(), 1);
        for speaking in [true, false, true, false, true] {
            session.mailbox.publish(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "UserSpeaking".into(), arguments: vec![json!("owner"), json!(speaking)]
            }).fixture_guard(ticket));
        }
        let status = session.mailbox.drain(&session.application).unwrap();
        assert_eq!(status.len(), 1);
        assert!(size(&status, 2048).is_ok());
        let heartbeat = session.mailbox.voice_heartbeat(&session.application).unwrap();
        assert!(size(&heartbeat, 2048).is_ok());
        assert!(heartbeat.state.users[0].is_speaking);
        assert_eq!(session.mailbox.snapshot_reply("owner").unwrap().0.user.avatar_base64.as_ref().unwrap().len(), 6 * 1024 * 1024);
        assert!(!session.application.stop_token().is_cancelled());
        assert!(bridge.shutdown().await.is_ok());
    }

    fn progress_engine() -> (
        zabor_native::chat::ChatEngine,
        zabor_native::chat::DownloadTicket,
    ) {
        use zabor_native::chat::{ChatEngine, DownloadTicket};
        use zabor_native::chat_crypto::ChatIdentity;
        use zabor_native::chat_store::{ChatMessage, ChatStore};
        let store = ChatStore::open(std::path::Path::new(":memory:")).unwrap();
        store.save(&ChatMessage {
            id: "message".into(), owner_id: "owner".into(), conversation_id: "peer".into(),
            sender_id: "peer".into(), target_id: "owner".into(), kind: "file".into(), text: String::new(),
            created_at: 90_000_000, sequence: 1, delivery: "delivered".into(),
            file: Some(json!({"name":"owned.bin","size":1,"sha256":"a".repeat(64),"storedName":null,
                "savedPath":null,"sourceAvailable":false,"transferState":"missing","progress":0})),
        }, 90_000_000).unwrap();
        let mut engine = ChatEngine::new("owner".into(), ChatIdentity::generate(), store);
        engine.set_friends(["peer".into()]);
        let mut peer = ChatEngine::new(
            "peer".into(),
            ChatIdentity::generate(),
            ChatStore::open(std::path::Path::new(":memory:")).unwrap(),
        );
        peer.set_friends(["owner".into()]);
        engine
            .receive("peer", &peer.open("owner").unwrap().payload, 90_000_000)
            .unwrap();
        let (_, original): (_, DownloadTicket) = engine
            .request_file_tracked("peer", "message", 90_000_001)
            .unwrap();
        (engine, original)
    }

    #[tokio::test]
    async fn progress_mailbox_coalesces_inside_original_bounds_without_advancing_full_or_sibling_watermarks(
    ) {
        use zabor_native::application::account::ChatView;
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(
            UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                friends: vec![
                    zabor_native::auth::User {
                        id: "peer".into(),
                        ..Default::default()
                    },
                    zabor_native::auth::User {
                        id: "other".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }))
            .fixture_guard(ticket),
        );
        let (engine, _) = progress_engine();
        session.mailbox.publish(
            UiEvent::Chat(Box::new(
                ChatView::from_engine(&engine, "peer", 90_000_002).unwrap(),
            ))
            .fixture_guard(ticket),
        );
        session.mailbox.publish(
            UiEvent::Chat(Box::new(
                ChatView::from_messages("owner", "other", Vec::new()).unwrap(),
            ))
            .fixture_guard(ticket),
        );
        session.mailbox.drain(&session.application).unwrap();
        let (_, full_sequence) = session
            .mailbox
            .chat_reply(&session.application, "owner", "peer")
            .unwrap();
        let (_, sibling_sequence) = session
            .mailbox
            .chat_reply(&session.application, "owner", "other")
            .unwrap();
        let receipt = engine.file_progress("peer", "message").unwrap();
        for _ in 0..512 {
            session
                .mailbox
                .publish(UiEvent::ChatFileProgress(receipt.clone()).fixture_guard(ticket));
            let state = session.mailbox.state.lock().unwrap();
            assert!(!state.failed && state.queue.len() == 1 && state.bytes < 1024);
        }
        assert_eq!(
            session
                .mailbox
                .chat_reply(&session.application, "owner", "peer")
                .unwrap()
                .1,
            full_sequence
        );
        assert_eq!(
            session
                .mailbox
                .chat_reply(&session.application, "owner", "other")
                .unwrap()
                .1,
            sibling_sequence
        );
        let events = session.mailbox.drain(&session.application).unwrap();
        assert_eq!(events.len(), 1);
        let data = serde_json::to_value(&events[0]).unwrap();
        assert_eq!(data["event"]["kind"], "chat-file-progress");
        assert_eq!(data["event"]["data"]["viewSequence"], full_sequence);
        assert_eq!(data["event"]["data"].as_object().unwrap().len(), 5);
        assert!(events[0].sequence > full_sequence);
        bridge.logout().await.unwrap();
    }

    #[tokio::test]
    async fn progress_mailbox_rejects_unbound_foreign_original_cancel_retry_and_retired_queued_receipts(
    ) {
        use zabor_native::application::account::ChatView;
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(
            UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                friends: vec![zabor_native::auth::User {
                    id: "peer".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }))
            .fixture_guard(ticket),
        );
        let (mut engine, original) = progress_engine();
        let receipt = engine.file_progress("peer", "message").unwrap();
        session.mailbox.publish(
            UiEvent::Chat(Box::new(
                ChatView::from_messages(
                    "owner",
                    "peer",
                    engine.messages("peer", 90_000_002).unwrap(),
                )
                .unwrap(),
            ))
            .fixture_guard(ticket),
        );
        session.mailbox.drain(&session.application).unwrap();
        session
            .mailbox
            .publish(UiEvent::ChatFileProgress(receipt.clone()).fixture_guard(ticket));
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        session.mailbox.publish(
            UiEvent::Chat(Box::new(
                ChatView::from_engine(&engine, "peer", 90_000_002).unwrap(),
            ))
            .fixture_guard(ticket),
        );
        session.mailbox.drain(&session.application).unwrap();
        let (foreign, _) = progress_engine();
        session.mailbox.publish(
            UiEvent::ChatFileProgress(foreign.file_progress("peer", "message").unwrap())
                .fixture_guard(ticket),
        );
        session
            .mailbox
            .publish(UiEvent::ChatFileProgress(receipt.clone()));
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        session
            .mailbox
            .publish(UiEvent::ChatFileProgress(receipt.clone()).fixture_guard(ticket));
        engine.cancel_file_tracked(&original, 90_000_003).unwrap();
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        engine
            .request_file_tracked("peer", "message", 90_000_004)
            .unwrap();
        let replacement = engine.file_progress("peer", "message").unwrap();
        session
            .mailbox
            .publish(UiEvent::ChatFileProgress(replacement.clone()).fixture_guard(ticket));
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        session.mailbox.publish(
            UiEvent::Chat(Box::new(
                ChatView::from_engine(&engine, "peer", 90_000_005).unwrap(),
            ))
            .fixture_guard(ticket),
        );
        session.mailbox.drain(&session.application).unwrap();
        session
            .mailbox
            .publish(UiEvent::ChatFileProgress(receipt).fixture_guard(ticket));
        session
            .mailbox
            .publish(UiEvent::ChatFileProgress(replacement).fixture_guard(ticket));
        drop(engine);
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        bridge.logout().await.unwrap();
    }

    #[tokio::test]
    async fn chat_mailbox_retains_exact_peer_watermarks_and_rejects_unowned_unguarded_and_retired_views(
    ) {
        use zabor_native::application::account::ChatView;
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let account = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User {
                id: "owner".into(),
                ..Default::default()
            },
            friends: vec![
                zabor_native::auth::User {
                    id: "peer".into(),
                    ..Default::default()
                },
                zabor_native::auth::User {
                    id: "other".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let guarded =
            |event: UiEvent| UiEvent::Guarded(ticket, IntentScope::Session, Box::new(event));
        session
            .mailbox
            .publish(guarded(UiEvent::SignedIn(Box::new(account.clone()))));
        let view = |owner, peer| {
            UiEvent::Chat(Box::new(
                ChatView::from_messages(owner, peer, Vec::new()).unwrap(),
            ))
        };
        session.mailbox.publish(view("owner", "peer"));
        session.mailbox.publish(guarded(view("foreign", "peer")));
        session.mailbox.publish(guarded(view("owner", "stranger")));
        assert!(session.mailbox.state.lock().unwrap().chats.is_empty());
        session.mailbox.publish(guarded(view("owner", "peer")));
        let (_, peer_sequence) = session
            .mailbox
            .chat_reply(&session.application, "owner", "peer")
            .unwrap();
        session.mailbox.publish(guarded(view("owner", "other")));
        session
            .mailbox
            .publish(guarded(UiEvent::Data(Box::new(account.clone()))));
        assert_eq!(
            session
                .mailbox
                .chat_reply(&session.application, "owner", "peer")
                .unwrap()
                .1,
            peer_sequence
        );
        let (_, other_sequence) = session
            .mailbox
            .chat_reply(&session.application, "owner", "other")
            .unwrap();
        assert!(other_sequence > peer_sequence);
        session.mailbox.drain(&session.application).unwrap();
        assert_eq!(
            session
                .mailbox
                .chat_reply(&session.application, "owner", "peer")
                .unwrap()
                .1,
            peer_sequence
        );
        let mut removed = account;
        removed.friends.retain(|user| user.id != "peer");
        session
            .mailbox
            .publish(guarded(UiEvent::Data(Box::new(removed))));
        assert!(session
            .mailbox
            .chat_reply(&session.application, "owner", "peer")
            .is_err());
        session
            .application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Logout);
        assert!(session
            .mailbox
            .chat_reply(&session.application, "owner", "other")
            .is_err());
        bridge.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn chat_ipc_requires_generation_owner_and_allowlisted_native_file_projection() {
        use zabor_native::application::account::{ChatFile, ChatMessage, ChatView};
        for request in [
            json!({"kind":"chat","owner":"owner","action":{"kind":"ready"}}),
            json!({"kind":"chat","generation":1,"action":{"kind":"ready"}}),
            json!({"kind":"chat","generation":1,"owner":"owner","action":{"kind":"save-message","message":{}}}),
        ] {
            assert!(serde_json::from_value::<Request>(request).is_err());
        }
        assert!(serde_json::from_value::<Request>(json!({"kind":"chat","generation":1,"owner":"owner","action":{"kind":"read","peer":"peer"}})).is_ok());
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let guarded =
            |event: UiEvent| UiEvent::Guarded(ticket, IntentScope::Session, Box::new(event));
        session.mailbox.publish(guarded(UiEvent::SignedIn(Box::new(
            zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                friends: vec![zabor_native::auth::User {
                    id: "peer".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ))));
        let mut data = ChatView::from_messages("owner", "peer", Vec::new()).unwrap();
        data.messages.push(ChatMessage {
            id: "message".into(),
            owner_id: "owner".into(),
            conversation_id: "peer".into(),
            sender_id: "owner".into(),
            target_id: "peer".into(),
            kind: "file".into(),
            text: String::new(),
            created_at: 1,
            sequence: 1,
            delivery: "pending".into(),
            file: Some(ChatFile {
                name: "fixture.bin".into(),
                size: 1,
                sha256: "a".repeat(64),
                stored_name: None,
                saved_path: Some("C:\\private\\fixture.bin".into()),
                source_available: true,
                transfer_state: "available".into(),
                progress: 1.0,
            }),
        });
        session
            .mailbox
            .publish(guarded(UiEvent::Chat(Box::new(data))));
        assert!(session.mailbox.failed());
        assert!(session.mailbox.state.lock().unwrap().chats.is_empty());
        for (native, code, key) in [
            (
                AccountError::ChatStorage,
                "chat-storage-unavailable",
                "chat.storageFailed",
            ),
            (
                AccountError::ChatIdentity,
                "chat-key-changed",
                "chat.keyChanged",
            ),
        ] {
            let error = Error::from(native);
            assert_eq!((error.code, error.key), (code, key));
        }
        bridge.shutdown().await.unwrap();
    }

    #[cfg(debug_assertions)]
    async fn persistent_profile_fixture() -> (
        Bridge,
        Arc<crate::persistent_profile::Ownership>,
        tempfile::TempDir,
    ) {
        let root = tempfile::Builder::new()
            .prefix("zabor-hybrid-persistent-bridge-")
            .tempdir()
            .unwrap();
        let namespace = crate::private_startup::PROFILE_NAMESPACE;
        let owner = Arc::new(
            crate::persistent_profile::Ownership::open(
                &root
                    .path()
                    .join("roaming")
                    .join(namespace)
                    .join("native-profile"),
                &root.path().join("local").join(namespace).join("webview"),
            )
            .unwrap(),
        );
        owner
            .profile()
            .write_settings(&json!({"language":"ru"}))
            .unwrap();
        let mut bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        bridge.set_persistent_owner(owner.clone()).unwrap();
        assert_eq!(
            bridge
                .action(json!({"kind":"resume-session","generation":null}))
                .await
                .unwrap()["result"]["data"],
            Value::Null
        );
        owner
            .profile()
            .save_session(
                "owner",
                &Credentials {
                    username: "fixture".into(),
                    password: Zeroizing::new("fixture-only".into()),
                },
            )
            .unwrap();
        (bridge, owner, root)
    }

    #[tokio::test]
    async fn relay_privacy_requires_original_authenticated_owner_before_any_preferences_action() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let before = session.application.audio_preferences.relay_only();
        let result = bridge.action(json!({"kind":"privacy","generation":session.generation,"owner":"owner","action":{"kind":"set-relay-only","enabled":true}})).await;
        let code = result.unwrap_err().code;
        assert_eq!(session.application.audio_preferences.relay_only(), before);
        bridge.shutdown().await.unwrap();
        assert_eq!(code, "not-authenticated");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn private_admission_version_is_bound_before_original_session_and_never_uses_native_beta_default() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-private-version-")
            .tempdir().unwrap();
        let namespace = crate::private_startup::PROFILE_NAMESPACE;
        let owner = Arc::new(crate::persistent_profile::Ownership::open(
            &root.path().join(namespace).join("native-profile"),
            &root.path().join(namespace).join("webview")).unwrap());
        let mut bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        bridge.set_persistent_owner(owner.clone()).unwrap();
        let bridge = bridge.with_private_admission("3.7.2-private.1").unwrap();
        assert_eq!(bridge.admission_version(), "3.7.2-private.1");
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        bridge.shutdown().await.unwrap();
        assert!(bridge.with_private_admission("3.7.2-private.2").is_err());
        drop(session);
        drop(owner);
        root.close().unwrap();
        assert!(Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap()
            .with_private_admission("3.8.0-rust").is_err());
    }

    #[cfg(feature = "hybrid-standard")]
    #[test]
    fn standard_factory_accepts_its_version_without_private_admission_before_any_session() {
        let root = tempfile::Builder::new().prefix("zabor-hybrid-standard-version-")
            .tempdir().unwrap();
        let namespace = crate::private_startup::PROFILE_NAMESPACE;
        let owner = Arc::new(crate::persistent_profile::Ownership::open(
            &root.path().join(namespace).join("native-profile"),
            &root.path().join(namespace).join("webview")).unwrap());
        let configured = |version| {
            let bridge = Bridge::new("https://example.invalid/zabor_v3".into(), Some(owner.clone()), true);
            bridge.with_hybrid_version(version)
        };
        let bridge = configured("3.7.2-beta.hybrid.1").unwrap();
        assert_eq!(bridge.admission_version(), "3.7.2-beta.hybrid.1");
        assert!(bridge.state.lock().unwrap().current.is_none());
        assert!(configured("3.7.2-private.1").is_err());
        assert!(configured("3.8.0-rust").is_err());
        assert!(configured("3.7.2").is_err());
        drop(bridge);
        let _ = configured;
        drop(owner);
        root.close().unwrap();
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn persistent_factory_keeps_one_original_profile_across_durable_logout_and_awaited_replacement(
    ) {
        let (bridge, owner, root) = persistent_profile_fixture().await;
        let original = bridge.current().unwrap();
        let profile = owner.profile();
        let (release, job) = hold_logout_profile(profile.clone()).await;
        let cleanup = bridge.retire(false, true).unwrap().unwrap();
        let mut replacement = Box::pin(bridge.session(bridge.revision().unwrap()));
        assert!(
            tokio::time::timeout(Duration::from_millis(30), replacement.as_mut())
                .await
                .is_err()
        );
        assert_eq!(bridge.state.lock().unwrap().generation, 1);
        assert!(matches!(
            zabor_native::profile::Profile::open(profile.root()),
            Err(zabor_native::profile::ProfileError::Locked)
        ));
        release.send(()).unwrap();
        job.await.unwrap();
        cleanup.wait().await.unwrap();
        let next = replacement.await.unwrap();
        assert_eq!(next.generation, 2);
        assert!(original.application.stop_token().is_cancelled());
        assert!(Arc::ptr_eq(
            &next._persistent_owner.as_ref().unwrap().profile(),
            &profile
        ));
        assert!(profile.load_session().unwrap().is_none());
        assert_eq!(
            bridge
                .action(json!({"kind":"resume-session","generation":2}))
                .await
                .unwrap()["result"]["data"],
            Value::Null
        );
        assert_eq!(profile.read_settings().unwrap()["language"], "ru");
        bridge.shutdown().await.unwrap();
        drop(next);
        drop(original);
        drop(profile);
        drop(bridge);
        drop(owner);
        root.close().unwrap();
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn persistent_window_close_preserves_native_and_webview_bytes_and_session_retains_paired_locks(
    ) {
        let (bridge, owner, root) = persistent_profile_fixture().await;
        let session = bridge.current().unwrap();
        let native = owner.profile().root().to_path_buf();
        let webview = owner.webview_root().to_path_buf();
        let original = std::fs::read(native.join("session.enc")).unwrap();
        std::fs::write(webview.join("owned-cache.fixture"), b"preserved").unwrap();
        let weak = Arc::downgrade(&owner);
        bridge.shutdown().await.unwrap();
        drop(bridge);
        drop(owner);
        assert!(weak.upgrade().is_some());
        assert!(matches!(
            crate::persistent_profile::Ownership::open(&native, &webview),
            Err(crate::private_startup::Error::ProfileLocked)
        ));
        drop(session);
        tokio::time::timeout(Duration::from_secs(3), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let reopened = crate::persistent_profile::Ownership::open(&native, &webview).unwrap();
        assert_eq!(std::fs::read(native.join("session.enc")).unwrap(), original);
        assert_eq!(
            reopened.profile().load_session().unwrap().unwrap().user_id,
            "owner"
        );
        assert_eq!(
            std::fs::read(webview.join("owned-cache.fixture")).unwrap(),
            b"preserved"
        );
        drop(reopened);
        root.close().unwrap();
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn persistent_cleanup_failure_cannot_admit_replacement_or_release_window_owned_profile() {
        use std::os::windows::fs::OpenOptionsExt;
        let (bridge, owner, root) = persistent_profile_fixture().await;
        let native = owner.profile().root().to_path_buf();
        let exclusive = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(native.join("session.enc"))
            .unwrap();
        assert!(matches!(
            bridge.logout().await,
            Err(Error {
                code: "session-storage-unavailable",
                ..
            })
        ));
        assert!(bridge
            .action(json!({"kind":"resume-session","generation":null}))
            .await
            .is_err());
        assert_eq!(bridge.state.lock().unwrap().generation, 1);
        assert!(matches!(
            zabor_native::profile::Profile::open(&native),
            Err(zabor_native::profile::ProfileError::Locked)
        ));
        drop(exclusive);
        assert!(bridge.shutdown().await.is_err());
        drop(bridge);
        drop(owner);
        drop(zabor_native::profile::Profile::open(&native).unwrap());
        root.close().unwrap();
    }

    async fn logout_profile_fixture() -> (
        Bridge,
        Arc<Session>,
        Arc<zabor_native::profile::Profile>,
        tempfile::TempDir,
    ) {
        let root = tempfile::Builder::new()
            .prefix("zabor-hybrid-logout-bridge-")
            .tempdir()
            .unwrap();
        let profile =
            Arc::new(zabor_native::profile::Profile::open(&root.path().join("profile")).unwrap());
        profile.write_settings(&json!({"language":"ru"})).unwrap();
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let mailbox = Arc::new(Mailbox::new());
        let sink = mailbox.clone();
        let application = Arc::new(
            Application::start(
                bridge.endpoint.clone(),
                Some(profile.clone()),
                Arc::new(move |event| sink.publish(event)),
                Arc::new(|_| panic!("Logout fixture cannot capture media")),
            )
            .unwrap(),
        );
        mailbox.stop.set(application.stop_token().clone()).unwrap();
        mailbox.owner.set(Arc::downgrade(&application)).unwrap();
        assert!(matches!(
            application.account(Operation::ResumeSession).await,
            Ok(Outcome::SessionResumed(None))
        ));
        profile
            .save_session(
                "owner",
                &Credentials {
                    username: "fixture".into(),
                    password: Zeroizing::new("fixture-only".into()),
                },
            )
            .unwrap();
        let session = Arc::new(Session {
            generation: 1,
            application,
            mailbox,
            audio: None,
            streams: Arc::new(crate::stream_registry::StreamRegistry::new()),
            rc: Arc::new(crate::rc_registry::Registry::new()),
            window_owner: None,
            chat_drop: Mutex::default(),
            #[cfg(debug_assertions)]
            stream_fixture_source: None,
            _persistent_owner: None,
            cleanup: OnceLock::new(),
            desktop_effects: desktop_effects::Effects::new(),
        });
        let stream_owner: Arc<dyn crate::stream_registry::StreamOwner> = session.clone();
        session.streams.bind(&stream_owner).unwrap();
        session.rc.bind(&stream_owner).unwrap();
        let mut state = bridge.state.lock().unwrap();
        state.current = Some(session.clone());
        state.generation = 1;
        drop(state);
        (bridge, session, profile, root)
    }

    async fn hold_logout_profile(
        profile: Arc<zabor_native::profile::Profile>,
    ) -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
        let prepared = profile
            .prepare_session(
                "unused-holder",
                &Credentials {
                    username: "fixture".into(),
                    password: Zeroizing::new("fixture-only".into()),
                },
            )
            .unwrap();
        let entered = Arc::new(Notify::new());
        let notify = entered.clone();
        let (release, waiting) = std::sync::mpsc::channel();
        let job = tokio::task::spawn_blocking(move || {
            assert!(!profile
                .commit_session_if(
                    prepared,
                    || {
                        notify.notify_one();
                        waiting.recv().unwrap();
                        false
                    },
                    || false
                )
                .unwrap());
        });
        tokio::time::timeout(Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        (release, job)
    }

    #[tokio::test]
    async fn explicit_logout_retires_ipc_admission_but_waits_for_original_durable_clear_and_cleanup(
    ) {
        let (bridge, session, profile, root) = logout_profile_fixture().await;
        let (release, job) = hold_logout_profile(profile.clone()).await;
        let lane = bridge.lane.try_acquire().unwrap();
        let cleanup = bridge.retire(false, true).unwrap().unwrap();
        assert!(!session.application.stop_token().is_cancelled());
        assert!(bridge.state.lock().unwrap().current.is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), cleanup.wait())
                .await
                .is_err()
        );
        drop(lane);
        release.send(()).unwrap();
        job.await.unwrap();
        cleanup.wait().await.unwrap();
        assert!(session.application.stop_token().is_cancelled());
        assert!(profile.load_session().unwrap().is_none());
        assert_eq!(profile.read_settings().unwrap()["language"], "ru");
        assert_eq!(bridge.logout().await.unwrap(), json!({"closed":true}));
        assert!(bridge.shutdown().await.is_ok());
        drop(session);
        drop(profile);
        root.close().unwrap();
    }

    #[tokio::test]
    async fn close_during_explicit_logout_cancels_observer_without_success_ack_and_still_drains_registered_clear(
    ) {
        let (bridge, session, profile, root) = logout_profile_fixture().await;
        let (release, job) = hold_logout_profile(profile.clone()).await;
        let cleanup = bridge.retire(false, true).unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if session
                    .mailbox
                    .state
                    .lock()
                    .unwrap()
                    .queue
                    .iter()
                    .any(|event| matches!(event.event, Event::SignedOut))
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        bridge.cancel();
        assert!(session.application.stop_token().is_cancelled());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), cleanup.wait())
                .await
                .is_err()
        );
        release.send(()).unwrap();
        job.await.unwrap();
        assert!(bridge.shutdown().await.is_ok());
        assert!(matches!(
            bridge.logout().await,
            Err(Error { code: "closed", .. })
        ));
        assert!(profile.load_session().unwrap().is_none());
        drop(session);
        drop(profile);
        root.close().unwrap();
    }

    #[tokio::test]
    async fn failed_original_logout_clear_cannot_ack_success_or_admit_replacement_and_remains_a_cleanup_error(
    ) {
        use std::fs::OpenOptions;
        use std::os::windows::fs::OpenOptionsExt;
        let (bridge, session, profile, root) = logout_profile_fixture().await;
        let path = profile.root().join("session.enc");
        let original = std::fs::read(&path).unwrap();
        let exclusive = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(matches!(
            bridge.logout().await,
            Err(Error {
                code: "session-storage-unavailable",
                ..
            })
        ));
        drop(exclusive);
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert!(bridge
            .action(json!({"kind":"resume-session","generation":null}))
            .await
            .is_err());
        assert!(bridge.shutdown().await.is_err());
        drop(session);
        drop(profile);
        root.close().unwrap();
    }

    #[tokio::test]
    async fn ordinary_window_shutdown_preserves_saved_session_bytes_and_settings_without_requesting_logout(
    ) {
        let (bridge, session, profile, root) = logout_profile_fixture().await;
        let ticket = session.application.intents().ticket();
        let original = std::fs::read(profile.root().join("session.enc")).unwrap();
        assert!(bridge.shutdown().await.is_ok());
        assert_eq!(session.application.intents().ticket(), ticket);
        assert_eq!(
            std::fs::read(profile.root().join("session.enc")).unwrap(),
            original
        );
        assert_eq!(profile.load_session().unwrap().unwrap().user_id, "owner");
        assert_eq!(profile.read_settings().unwrap()["language"], "ru");
        drop(session);
        drop(profile);
        root.close().unwrap();
    }

    #[test]
    fn resume_schema_rejects_credentials_paths_unknown_fields_and_invalid_generations() {
        for request in [
            json!({"kind":"resume-session","generation":null}),
            json!({"kind":"resume-session","generation":1}),
        ] {
            let request = serde_json::from_value::<Request>(request).unwrap();
            assert!(matches!(
                request.operation().unwrap(),
                Operation::ResumeSession
            ));
        }
        for request in [
            json!({"kind":"resume-session","generation":null,"username":"fixture"}),
            json!({"kind":"resume-session","generation":null,"password":"fixture-only"}),
            json!({"kind":"resume-session","generation":null,"profile":"fixture"}),
            json!({"kind":"resume-session","generation":null,"server":"fixture"}),
            json!({"kind":"resume-session","generation":-1}),
            json!({"kind":"resume-session","generation":1.5}),
            json!({"kind":"resume-session","generation":4294967296_u64}),
            json!({"kind":"resume-session","generation":"1"}),
        ] {
            assert!(serde_json::from_value::<Request>(request).is_err());
        }
        for (native, code) in [
            (AccountError::SessionStorage, "session-storage-unavailable"),
            (AccountError::SessionOwner, "session-owner-mismatch"),
        ] {
            let error = Error::from(native);
            assert_eq!(error.code, code);
            assert_eq!(error.key, "validation.sessionSaveError");
            assert!(error.minutes.is_none());
        }
    }

    #[tokio::test]
    async fn empty_resume_creates_one_original_session_without_connect_and_checks_generation_before_work(
    ) {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let reply = bridge
            .action(json!({"kind":"resume-session","generation":null}))
            .await
            .unwrap();
        assert_eq!(
            reply,
            json!({"generation":1,"eventSequence":0,"result":{"kind":"session-resumed","data":null}})
        );
        let session = bridge.current().unwrap();
        let ticket = session.application.intents().ticket();
        assert!(matches!(
            bridge
                .action(json!({"kind":"resume-session","generation":2}))
                .await,
            Err(Error {
                code: "stale-session",
                ..
            })
        ));
        assert!(session
            .application
            .intents()
            .is_current(ticket, IntentScope::Session));
        assert!(Arc::ptr_eq(&session, &bridge.current().unwrap()));
        let lane = bridge.lane.try_acquire().unwrap();
        assert!(matches!(
            bridge
                .action(json!({"kind":"resume-session","generation":1}))
                .await,
            Err(Error { code: "busy", .. })
        ));
        drop(lane);
        assert_eq!(
            bridge
                .action(json!({"kind":"resume-session","generation":1}))
                .await
                .unwrap(),
            reply
        );
        assert!(!session.application.audio_runtime.demand.has_voice());
        assert!(bridge.shutdown().await.is_ok());
        assert!(matches!(
            bridge
                .action(json!({"kind":"resume-session","generation":null}))
                .await,
            Err(Error { code: "closed", .. })
        ));
    }

    #[test]
    fn priority_file_cancel_schema_accepts_only_generation_owner_peer_message_metadata() {
        for request in [
            json!({"kind":"cancel-file","generation":1,"owner":"owner","peer":"peer","id":"message","path":"C:\\forbidden"}),
            json!({"kind":"cancel-file","generation":1,"owner":"owner","peer":"peer","id":"message","bytes":[1]}),
            json!({"kind":"cancel-file","generation":1,"owner":"owner","peer":"peer","id":"message","downloadTicket":{}}),
            json!({"kind":"cancel-file","generation":-1,"owner":"owner","peer":"peer","id":"message"}),
        ] {
            assert!(serde_json::from_value::<Request>(request).is_err());
        }
        assert!(serde_json::from_value::<Request>(json!({"kind":"cancel-file","generation":1,"owner":"owner","peer":"peer","id":"message"})).is_ok());
    }

    #[tokio::test]
    async fn priority_file_cancel_denial_bypasses_bridge_lane_without_forging_native_operation() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        let lane = bridge.lane.try_acquire().unwrap();
        assert!(matches!(bridge.action(json!({"kind":"cancel-file","generation":session.generation,"owner":"owner","peer":"peer","id":"unknown"})).await, Err(Error { code: "file-unavailable", .. })));
        assert!(matches!(bridge.action(json!({"kind":"cancel-file","generation":session.generation+1,"owner":"owner","peer":"peer","id":"unknown"})).await, Err(Error { code: "stale-session", .. })));
        assert!(matches!(bridge.action(json!({"kind":"cancel-file","generation":session.generation,"owner":"other","peer":"peer","id":"unknown"})).await, Err(Error { code: "stale-session", .. })));
        assert!(session
            .application
            .intents()
            .is_current(ticket, IntentScope::Session));
        drop(lane);
        bridge.shutdown().await.unwrap();
    }

    fn cancellation_view(
        state: &str,
        saved: bool,
    ) -> Box<zabor_native::application::account::ChatView> {
        use zabor_native::application::account::{ChatFile, ChatMessage, ChatView};
        let mut view = ChatView::from_messages("owner", "peer", Vec::new()).unwrap();
        view.messages.push(ChatMessage {
            id: "message".into(),
            owner_id: "owner".into(),
            conversation_id: "peer".into(),
            sender_id: "peer".into(),
            target_id: "owner".into(),
            kind: "file".into(),
            text: String::new(),
            created_at: 1,
            sequence: 1,
            delivery: "delivered".into(),
            file: Some(ChatFile {
                name: "owned.bin".into(),
                size: 1,
                sha256: "a".repeat(64),
                stored_name: None,
                saved_path: saved.then(|| "native-saved:message".into()),
                source_available: false,
                transfer_state: state.into(),
                progress: if state == "transferring" { 0.25 } else { 0.0 },
            }),
        });
        Box::new(view)
    }

    #[tokio::test]
    async fn priority_file_cancel_reply_uses_atomic_current_peer_snapshot_not_terminal_view_with_newer_unrelated_watermark(
    ) {
        use zabor_native::application::account::{ChatView, FileCancellation};
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let guarded = |event| UiEvent::Guarded(ticket, IntentScope::Session, Box::new(event));
        let bootstrap = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User {
                id: "owner".into(),
                ..Default::default()
            },
            friends: ["peer", "other"]
                .into_iter()
                .map(|id| zabor_native::auth::User {
                    id: id.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        session
            .mailbox
            .publish(guarded(UiEvent::SignedIn(Box::new(bootstrap.clone()))));
        let terminal = FileCancellation {
            saved: false,
            view: cancellation_view("missing", false),
        };
        session
            .mailbox
            .publish(guarded(UiEvent::Chat(terminal.view.clone())));
        let retry = cancellation_view("transferring", false);
        session
            .mailbox
            .publish(guarded(UiEvent::Chat(retry.clone())));
        let (_, retry_sequence) = session
            .mailbox
            .chat_reply(&session.application, "owner", "peer")
            .unwrap();
        session.mailbox.publish(guarded(UiEvent::Chat(Box::new(
            ChatView::from_messages("owner", "other", Vec::new()).unwrap(),
        ))));
        assert!(session.mailbox.sequence().unwrap() > retry_sequence);
        let lane = bridge.lane.try_acquire().unwrap();
        let reply = bridge
            .file_cancellation_reply(&session, ticket, "message", &terminal)
            .unwrap();
        assert_eq!(reply["eventSequence"], retry_sequence);
        assert_eq!(
            reply["result"]["data"],
            serde_json::to_value(retry).unwrap()
        );
        assert_eq!(reply["result"]["saved"], false);
        assert_eq!(reply["result"]["kind"], "file-transfer-cancelled");
        assert!(bridge
            .file_cancellation_reply(&session, ticket, "wrong", &terminal)
            .is_err());
        drop(lane);
        let mut removed = bootstrap;
        removed.friends.retain(|friend| friend.id != "peer");
        session
            .mailbox
            .publish(guarded(UiEvent::Data(Box::new(removed))));
        assert!(bridge
            .file_cancellation_reply(&session, ticket, "message", &terminal)
            .is_err());
        bridge.logout().await.unwrap();
        let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert_ne!(replacement.generation, session.generation);
        assert!(bridge
            .file_cancellation_reply(&session, ticket, "message", &terminal)
            .is_err());
        bridge.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn priority_file_cancel_reply_rejects_mismatched_saved_native_receipt_outgoing_file_and_mailbox_failure(
    ) {
        use zabor_native::application::account::FileCancellation;
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let guarded = |event| UiEvent::Guarded(ticket, IntentScope::Session, Box::new(event));
        session.mailbox.publish(guarded(UiEvent::SignedIn(Box::new(
            zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                friends: vec![zabor_native::auth::User {
                    id: "peer".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        ))));
        let saved = FileCancellation {
            saved: true,
            view: cancellation_view("available", true),
        };
        session
            .mailbox
            .publish(guarded(UiEvent::Chat(saved.view.clone())));
        assert_eq!(
            bridge
                .file_cancellation_reply(&session, ticket, "message", &saved)
                .unwrap()["result"]["saved"],
            true
        );
        let missing = FileCancellation {
            saved: false,
            view: cancellation_view("missing", false),
        };
        assert!(bridge
            .file_cancellation_reply(&session, ticket, "message", &missing)
            .is_err());
        let mut outgoing = saved.clone();
        outgoing.view.messages[0].sender_id = "owner".into();
        outgoing.view.messages[0].target_id = "peer".into();
        assert!(bridge
            .file_cancellation_reply(&session, ticket, "message", &outgoing)
            .is_err());
        session.mailbox.fail();
        assert!(bridge
            .file_cancellation_reply(&session, ticket, "message", &saved)
            .is_err());
        bridge.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn resume_final_commit_requires_exact_session_current_ticket_and_allowlisted_native_owner(
    ) {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let bootstrap = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User {
                id: "owner".into(),
                username: "fixture".into(),
                ..Default::default()
            },
            audio_settings: Some(json!({"fixturePrivateNativePayload":"not-for-webview"})),
            ice_config: Some(json!({"fixturePrivateIcePayload":"not-for-webview"})),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap))),
        ));
        let (data, event_sequence) = session.mailbox.snapshot_reply("owner").unwrap();
        let value = bounded_value(&ReplyMessage {
            generation: session.generation,
            event_sequence,
            result: Reply::SessionResumed { data: Some(data) },
        })
        .unwrap();
        let serialized = value.to_string();
        for private in [
            "password",
            "credentials",
            "fixturePrivateNativePayload",
            "fixturePrivateIcePayload",
        ] {
            assert!(!serialized.contains(private));
        }
        assert_eq!(
            bridge
                .commit_resume(&session, ticket, Some("owner"), Ok(value.clone()))
                .unwrap(),
            value
        );
        assert!(bridge
            .commit_resume(&session, ticket, Some("foreign"), Ok(value.clone()))
            .is_err());
        assert!(bridge
            .commit_resume(&session, ticket, None, Ok(value.clone()))
            .is_err());
        session
            .application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Logout);
        assert!(bridge
            .commit_resume(&session, ticket, Some("owner"), Ok(value.clone()))
            .is_err());
        assert!(bridge.logout().await.is_ok());
        let replacement = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert_ne!(replacement.generation, session.generation);
        assert!(bridge
            .commit_resume(&session, ticket, Some("owner"), Ok(value))
            .is_err());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn peer_connection_metadata_requires_original_voice_and_lifetime_and_retired_snapshots_cannot_restore_it(
    ) {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into())
            .unwrap()
            .with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        assert!(bridge.voice_state_action(session.generation).is_err());
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![])),
        ));
        session.mailbox.drain(&session.application).unwrap();
        let (mut engine, _) = zabor_native::media::MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into()]);
        engine
            .create_data_channel("peer", "connection-fixture", Default::default())
            .unwrap();
        let original = engine.peer_lifetime("peer").unwrap();
        session
            .mailbox
            .publish(UiEvent::VoicePeer("peer".into(), PeerConnection::Connected));
        assert!(session
            .mailbox
            .voice_reply(&session.application)
            .unwrap()
            .peers
            .is_empty());
        let publish = |lifetime: &PeerLifetime, connection| {
            session.mailbox.publish(UiEvent::Guarded(
                ticket,
                IntentScope::Voice,
                Box::new(UiEvent::PeerGuarded(
                    lifetime.clone(),
                    Box::new(UiEvent::VoicePeer("peer".into(), connection)),
                )),
            ))
        };
        publish(&original, PeerConnection::Connected);
        let value = bridge.voice_state_action(session.generation).unwrap();
        assert_eq!(
            value["result"]["state"]["peers"],
            json!([{"id":"peer","connection":"connected"}])
        );
        let lane = bridge.lane.try_acquire().unwrap();
        assert!(matches!(
            bridge.voice_state_action(session.generation),
            Err(Error { code: "busy", .. })
        ));
        drop(lane);
        assert!(bridge.voice_state_action(session.generation + 1).is_err());
        engine.disconnect_peer("peer");
        assert!(session
            .mailbox
            .voice_reply(&session.application)
            .unwrap()
            .peers
            .is_empty());
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        engine
            .create_data_channel("peer", "replacement-fixture", Default::default())
            .unwrap();
        let current = engine.peer_lifetime("peer").unwrap();
        publish(&current, PeerConnection::Connecting);
        let sequence = session.mailbox.sequence().unwrap();
        publish(&original, PeerConnection::Connected);
        assert_eq!(session.mailbox.sequence().unwrap(), sequence);
        assert_eq!(
            bridge.voice_state_action(session.generation).unwrap()["result"]["state"]["peers"][0]
                ["connection"],
            "connecting"
        );
        let message = bridge.events(session.generation).await.unwrap();
        assert_eq!(
            message["voice"]["state"]["peers"][0]["connection"],
            "connecting"
        );
        assert_eq!(message["events"][0]["event"]["kind"], "peer-connection");
        engine.disconnect_peer("peer");
        let message = bridge.events(session.generation).await.unwrap();
        assert_eq!(message["voice"]["sequence"], sequence);
        assert_eq!(message["voice"]["state"]["peers"], json!([]));
        assert_eq!(
            session
                .mailbox
                .authenticated_owner(&session.application)
                .unwrap(),
            "owner"
        );
        assert!(!session.application.audio_runtime.demand.has_voice());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn stream_owner_requires_exact_guarded_mailbox_account_voice_context_and_ticket_without_authorizing_the_worker() {
        use crate::stream_contract::{Error as StreamError, VoiceContext};
        use crate::stream_registry::StreamOwner;
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        assert_eq!(session.binding(session.generation, "owner"), Err(StreamError::Stale));
        session.mailbox.publish(UiEvent::Guarded(ticket, IntentScope::Session, Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User { id: "owner".into(), ..Default::default() },
            ..Default::default()
        })))));
        session.mailbox.publish(UiEvent::Voice("channel".into(), vec![]));
        assert_eq!(session.binding(session.generation, "owner"), Err(StreamError::Stale));
        session.mailbox.publish(UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::Voice("channel".into(), vec![]))));
        assert_eq!(session.binding(session.generation, "owner"), Ok(Some((VoiceContext::Channel { id: "channel".into() }, ticket))));
        assert_eq!(session.binding(session.generation + 1, "owner"), Err(StreamError::Stale));
        assert_eq!(session.binding(session.generation, "foreign"), Err(StreamError::Stale));
        assert_eq!(bridge.stream_state(session.generation, "owner").await, Err(StreamError::Unavailable));
        let voice = serde_json::to_value(session.mailbox.voice_snapshot(&session.application).unwrap()).unwrap();
        assert!(voice.get("ticket").is_none());
        session.mailbox.publish(UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::Calling("peer".into()))));
        assert_eq!(session.binding(session.generation, "owner"), Ok(None));
        session.mailbox.publish(UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::Voice(String::new(), vec![zabor_native::auth::User { id: "peer".into(), ..Default::default() }]))));
        assert_eq!(session.binding(session.generation, "owner"), Ok(Some((VoiceContext::Call { id: "peer".into() }, ticket))));
        session.application.intents().request(zabor_native::critical_intents::CriticalAction::Leave);
        assert_eq!(session.binding(session.generation, "owner"), Err(StreamError::Stale));
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn voice_requires_explicit_media_admission_native_auth_and_matching_generation_while_leave_bypasses_the_lane(
    ) {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into())
            .unwrap()
            .with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        for request in [
            json!({"kind":"voice","generation":session.generation,"action":{"kind":"join","id":"channel"}}),
            json!({"kind":"leave-voice","generation":session.generation}),
            json!({"kind":"voice-evidence","generation":session.generation,"id":"peer"}),
        ] {
            assert!(bridge.action(request).await.is_err());
        }
        let original = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            original,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            original,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![])),
        ));
        assert_eq!(
            session
                .mailbox
                .voice_reply(&session.application)
                .unwrap()
                .channel_id
                .as_deref(),
            Some("channel")
        );
        assert!(bridge
            .action(json!({"kind":"leave-voice","generation":session.generation + 1}))
            .await
            .is_err());
        let lane = bridge.lane.try_acquire().unwrap();
        let reply = bridge
            .action(json!({"kind":"voice-evidence","generation":session.generation,"id":"peer"}))
            .await;
        assert!(matches!(reply, Err(Error { code: "busy", .. })));
        let reply = bridge
            .action(json!({"kind":"leave-voice","generation":session.generation}))
            .await
            .unwrap();
        assert_eq!(reply["result"]["kind"], "voice-left");
        assert_eq!(reply["result"]["channelHintSent"], false);
        assert_eq!(reply["result"]["streamHintSent"], false);
        assert!(reply["result"]["state"]["channelId"].is_null());
        assert_eq!(
            session
                .mailbox
                .authenticated_owner(&session.application)
                .unwrap(),
            "owner"
        );
        drop(lane);
        assert!(!session.application.audio_runtime.demand.has_voice());
        assert!(bridge.shutdown().await.is_ok());
        let denied = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        assert!(denied
            .action(json!({"kind":"leave-voice","generation":1}))
            .await
            .is_err());
        assert!(denied
            .action(json!({"kind":"voice-evidence","generation":1,"id":"peer"}))
            .await
            .is_err());
        assert!(denied.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn malformed_or_stale_voice_presentation_cannot_replace_the_authenticated_owner() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        session
            .application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Leave);
        assert_eq!(
            session.application.intents().next().await,
            zabor_native::critical_intents::CriticalAction::Leave
        );
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Calling("stale-peer".into())),
        ));
        assert!(session
            .mailbox
            .voice_reply(&session.application)
            .unwrap()
            .call_id
            .is_none());
        assert_eq!(
            session
                .mailbox
                .authenticated_owner(&session.application)
                .unwrap(),
            "owner"
        );
        let fresh = session.application.intents().ticket();
        let user = zabor_native::auth::User {
            id: "duplicate".into(),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            fresh,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![user.clone(), user])),
        ));
        assert!(session.mailbox.failed());
        assert!(session.mailbox.state.lock().unwrap().voice.is_none());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn audio_requires_explicit_admission_current_generation_and_authenticated_native_owner() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into())
            .unwrap()
            .with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert!(bridge
            .audio_action(session.generation, json!({"kind":"prepare"}))
            .await
            .is_err());
        assert!(
            !session
                .application
                .audio_runtime
                .mic_test
                .snapshot(std::time::Instant::now())
                .visible
        );
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owned".into(),
                    username: "owned".into(),
                    display_name: "Owned".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        let snapshot = bridge
            .audio_action(session.generation, json!({"kind":"snapshot"}))
            .await
            .unwrap();
        assert_eq!(snapshot["result"]["snapshot"]["stage"], "idle");
        assert!(bridge
            .audio_action(session.generation + 1, json!({"kind":"prepare"}))
            .await
            .is_err());
        assert!(bridge
            .audio_action(
                session.generation,
                json!({"kind":"snapshot","owner":"other"})
            )
            .await
            .is_err());
        assert!(bridge.logout().await.is_ok());
        assert!(bridge
            .audio_action(session.generation, json!({"kind":"snapshot"}))
            .await
            .is_err());
        assert!(bridge.shutdown().await.is_ok());
        let denied = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = denied.session(denied.revision().unwrap()).await.unwrap();
        assert!(denied
            .audio_action(session.generation, json!({"kind":"snapshot"}))
            .await
            .is_err());
        assert!(denied.shutdown().await.is_ok());
    }

    #[test]
    fn fixture_admission_rejects_remote_dns_userinfo_redirect_queries_and_implicit_ports() {
        assert!(Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).is_ok());
        for url in [
            "https://127.0.0.1:1234/zabor_v3",
            "http://localhost:1234/zabor_v3",
            "http://example.com:1234/zabor_v3",
            "http://127.0.0.1/zabor_v3",
            "http://user@127.0.0.1:1234/zabor_v3",
            "http://127.0.0.1:1234/zabor_v3?redirect=1",
        ] {
            assert!(Bridge::fixture(url.into()).is_err());
        }
    }

    #[tokio::test]
    async fn achievements_stage_privately_and_exact_ack_and_close_bypass_held_read_without_retiring_owner(
    ) {
        use zabor_native::achievements::{AchievementData, HiddenCatalog};
        use zabor_native::application::app_ui::{AchievementResult, Event as NativeEvent};
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert!(bridge
            .achievement_control(session.generation, 1, None)
            .is_err());
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        session.mailbox.drain(&session.application).unwrap();
        let query = session
            .mailbox
            .achievements
            .begin(&session.application, "owner", 1, None)
            .unwrap();
        let data = AchievementData::default();
        let catalog = HiddenCatalog::empty("owner").unwrap();
        let plan = catalog.prepare_response(&query, &data).unwrap().unwrap();
        let (acknowledge, mut receipt) = tokio::sync::oneshot::channel();
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::App(NativeEvent::AchievementProposal {
                result: Box::new(AchievementResult {
                    query: query.clone(),
                    result: Ok(data),
                    catalog: Some(catalog),
                    storage_failed: false,
                }),
                plan,
                acknowledge,
            })),
        ));
        assert_eq!(
            session
                .mailbox
                .state
                .lock()
                .unwrap()
                .achievement_events
                .len(),
            1
        );
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        assert!(receipt.try_recv().is_err());
        let lane = bridge.lane.try_acquire().unwrap();
        let reply = bridge
            .achievement_control(session.generation, 2, Some(true))
            .unwrap();
        assert_eq!(reply["result"]["accepted"], false);
        assert!(receipt.try_recv().is_err());
        let public = session.mailbox.drain(&session.application).unwrap();
        let public = serde_json::to_value(public).unwrap();
        assert_eq!(public[0]["event"]["kind"], "achievement-proposal");
        assert_eq!(
            public[0]["event"]["proposal"],
            json!({"revision":1,"userId":null})
        );
        assert!(!public.to_string().contains("unlockedHiddenDefs"));
        assert!(bridge
            .achievement_control(session.generation + 1, 1, Some(true))
            .is_err());
        assert_eq!(
            bridge
                .achievement_control(session.generation, 1, Some(true))
                .unwrap()["result"]["accepted"],
            true
        );
        assert!(receipt.await.unwrap().is_some());
        assert_eq!(
            bridge
                .achievement_control(session.generation, 1, None)
                .unwrap()["result"]["closed"],
            true
        );
        assert!(!query.alive());
        assert!(session
            .application
            .intents()
            .is_current(ticket, IntentScope::Session));
        assert_eq!(
            session
                .mailbox
                .authenticated_owner(&session.application)
                .unwrap(),
            "owner"
        );
        drop(lane);
        bridge.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn achievement_private_mailbox_is_bounded_and_never_publishes_unowned_or_unguarded_data()
    {
        use zabor_native::achievements::{AchievementTarget, AchievementsView};
        use zabor_native::application::app_ui::{AchievementResult, Event as NativeEvent};
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
                user: zabor_native::auth::User {
                    id: "owner".into(),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ));
        let mut view = AchievementsView::default();
        let query = view
            .begin(
                session.application.intents(),
                ticket,
                "foreign",
                AchievementTarget::Own,
            )
            .unwrap();
        let result = |query| {
            UiEvent::App(NativeEvent::Achievements(Box::new(AchievementResult {
                query,
                result: Ok(Default::default()),
                catalog: None,
                storage_failed: false,
            })))
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(result(query)),
        ));
        let query = session
            .mailbox
            .achievements
            .begin(&session.application, "owner", 1, None)
            .unwrap();
        session.mailbox.publish(result(query.clone()));
        assert!(session
            .mailbox
            .state
            .lock()
            .unwrap()
            .achievement_events
            .is_empty());
        for _ in 0..4 {
            session.mailbox.publish(UiEvent::Guarded(
                ticket,
                IntentScope::Session,
                Box::new(result(query.clone())),
            ));
        }
        assert_eq!(
            session
                .mailbox
                .state
                .lock()
                .unwrap()
                .achievement_events
                .len(),
            4
        );
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(result(query)),
        ));
        assert!(session.mailbox.failed());
        assert!(session
            .mailbox
            .state
            .lock()
            .unwrap()
            .achievement_events
            .is_empty());
        bridge.shutdown().await.unwrap();
    }

    #[test]
    fn request_and_reply_limits_and_error_dtos_do_not_echo_raw_server_payloads() {
        assert!(size(&"abcd", 5).is_err());
        assert!(size(&"abcd", 6).is_ok());
        assert!(serde_json::from_value::<Request>(
            json!({"kind":"connect","endpoint":"http://other"})
        )
        .is_err());
        assert!(serde_json::from_value::<Request>(
            json!({"kind":"voice-evidence","generation":1,"id":"peer","rtp":{"packetsReceived":1}})
        )
        .is_err());
        assert!(serde_json::from_value::<Request>(
            json!({"kind":"voice-evidence","generation":1,"id":"peer"})
        )
        .is_ok());
        let error: Error = AccountError::Auth(AuthError::from(
            zabor_native::hub::HubError::Server("raw-server-payload".into()),
        ))
        .into();
        let value = serde_json::to_string(&error).unwrap();
        assert!(!value.contains("raw-server-payload"));
    }

    #[tokio::test]
    async fn mailbox_rejects_old_tickets_and_generic_connected_events_and_overflow_cancels_runtime()
    {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        session.mailbox.publish(UiEvent::Connected);
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        let old = session.application.intents().ticket();
        session.mailbox.publish(UiEvent::Guarded(
            old,
            IntentScope::Session,
            Box::new(UiEvent::Disconnected),
        ));
        session
            .application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Logout);
        assert!(session
            .mailbox
            .drain(&session.application)
            .unwrap()
            .is_empty());
        for _ in 0..=MAX_EVENTS {
            session.mailbox.publish(UiEvent::Disconnected);
        }
        assert!(session.mailbox.failed());
        assert!(session.application.stop_token().is_cancelled());
        assert!(bridge.events(session.generation).await.is_err());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn logout_cleanup_is_repeatable_and_precedes_replacement_while_close_is_terminal() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let first = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert!(bridge.logout().await.is_ok());
        assert!(bridge.logout().await.is_ok());
        assert!(first.application.stop_token().is_cancelled());
        let next = bridge.session(bridge.revision().unwrap()).await.unwrap();
        assert!(next.generation > first.generation);
        assert!(bridge.events(first.generation).await.is_err());
        assert!(bridge.shutdown().await.is_ok());
        assert!(bridge.shutdown().await.is_ok());
        assert!(bridge.session(0).await.is_err());
    }

    #[tokio::test]
    async fn connect_waiting_on_retained_cleanup_cannot_recreate_a_session_after_logout() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let original = bridge.revision().unwrap();
        let (completed, completion) = watch::channel(None);
        bridge.state.lock().unwrap().cleanup = Some(Arc::new(Cleanup {
            completion,
            stop: CancellationToken::new(),
            closing: CancellationToken::new(),
            streams: Arc::new(crate::stream_registry::StreamRegistry::new()),
            rc: Arc::new(crate::rc_registry::Registry::new()),
            process_closed: false,
        }));
        let request = bridge.session(original);
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("retained cleanup was not awaited"); }
            _ = tokio::task::yield_now() => {},
        }
        assert!(bridge.retire(false, false).is_ok());
        completed.send_replace(Some(Ok(())));
        assert!(matches!(
            request.await,
            Err(Error {
                code: "stale-session",
                ..
            })
        ));
        assert!(bridge.state.lock().unwrap().current.is_none());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn safe_roster_events_update_only_the_owned_presentation_and_snapshot_watermark() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let bootstrap = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User {
                id: "owner".into(),
                username: "owner".into(),
                display_name: "Owner".into(),
                ..Default::default()
            },
            joke: "retained".into(),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap.clone()))),
        ));
        session.mailbox.publish(UiEvent::Guarded(ticket, IntentScope::Session, Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
            target: "FriendAdded".into(), arguments: vec![json!({"id":"peer","username":"peer","displayName":"Peer","password":"fixture-only"})],
        }))));
        let (data, sequence) = session.mailbox.snapshot_reply("owner").unwrap();
        assert_eq!(sequence, 2);
        assert_eq!(data.friends.len(), 1);
        assert!(!serde_json::to_string(&data)
            .unwrap()
            .contains("fixture-only"));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::Data(Box::new(bootstrap))),
        ));
        assert_eq!(
            session.mailbox.snapshot_reply("owner").unwrap().0.joke,
            "retained"
        );
        let before = session.mailbox.sequence().unwrap();
        session
            .mailbox
            .publish(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "ReceiveChatRelay".into(),
                arguments: vec![json!("private-native-only")],
            }));
        assert_eq!(session.mailbox.sequence().unwrap(), before);
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn local_native_controls_survive_late_speaking_roster_and_queued_snapshots_without_changing_peer_or_server_flags(
    ) {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into())
            .unwrap()
            .with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let bootstrap = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User {
                id: "owner".into(),
                ..Default::default()
            },
            friends: vec![zabor_native::auth::User {
                id: "peer".into(),
                is_muted: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap.clone()))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Voice(
                "channel".into(),
                vec![bootstrap.user.clone(), bootstrap.friends[0].clone()],
            )),
        ));
        session.mailbox.drain(&session.application).unwrap();
        for (muted, deafened) in [(true, false), (false, false), (true, true), (true, false)] {
            session
                .application
                .audio_preferences
                .controls
                .set_user_state(muted, deafened);
            for event in [
                UiEvent::Hub(zabor_native::hub::HubEvent {
                    target: "UserSpeaking".into(),
                    arguments: vec![json!("owner"), json!(false)],
                }),
                UiEvent::Data(Box::new(bootstrap.clone())),
                UiEvent::Hub(zabor_native::hub::HubEvent {
                    target: "UserStateChanged".into(),
                    arguments: vec![
                        json!({"userId":"owner","isMuted":false,"isDeafened":false,"isServerMuted":true}),
                    ],
                }),
            ] {
                session.mailbox.publish(UiEvent::Guarded(
                    ticket,
                    IntentScope::Session,
                    Box::new(event),
                ));
                let (data, _) = session.mailbox.snapshot_reply("owner").unwrap();
                assert_eq!(
                    (data.user.is_muted, data.user.is_deafened),
                    (muted, deafened)
                );
                assert!(data.friends[0].is_muted);
                assert!(!data.friends[0].is_deafened);
                let voice = session.mailbox.voice_reply(&session.application).unwrap();
                assert_eq!(
                    (voice.users[0].is_muted, voice.users[0].is_deafened),
                    (muted, deafened)
                );
                assert!(voice.users[1].is_muted && !voice.users[1].is_deafened);
            }
            let (data, _) = session.mailbox.snapshot_reply("owner").unwrap();
            assert!(data.user.is_server_muted);
            let events = session.mailbox.drain(&session.application).unwrap();
            assert!((1..=2).contains(&events.len()));
            for event in events {
                match event.event {
                    Event::Snapshot { data } => {
                        assert_eq!((data.user.is_muted, data.user.is_deafened), (muted, deafened));
                        assert!(data.friends[0].is_muted);
                    }
                    Event::UserStatus { status } => {
                        assert_eq!(status.id, "owner");
                        assert_eq!((status.is_muted, status.is_deafened), (muted, deafened));
                        assert!(status.is_server_muted);
                    }
                    _ => panic!("expected account snapshot or compact status"),
                }
            }
        }
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "UserSpeaking".into(),
                arguments: vec![json!("owner"), json!(true)],
            })),
        ));
        session
            .application
            .audio_preferences
            .controls
            .set_user_state(false, false);
        let (data, _) = session.mailbox.snapshot_reply("owner").unwrap();
        assert!(!data.user.is_muted && !data.user.is_deafened);
        let events = session.mailbox.drain(&session.application).unwrap();
        let Event::UserStatus { status } = &events[0].event else {
            panic!("expected queued compact status");
        };
        assert!(!status.is_muted && !status.is_deafened);
        assert!(status.is_server_muted && status.is_speaking);
        assert!(data.friends[0].is_muted);
        assert!(!session.application.audio_runtime.demand.has_voice());
        assert!(!session.application.audio_runtime.mic_test.has_demand());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn compact_stream_status_reaches_channel_and_call_peers_without_a_roster_entry() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let publish = |scope, event| session.mailbox.publish(UiEvent::Guarded(ticket, scope, Box::new(event)));
        let owner = zabor_native::auth::User { id: "owner".into(), ..Default::default() };
        let peer = zabor_native::auth::User {
            id: "peer".into(), display_name: "Peer".into(), avatar_color: "#123abc".into(),
            is_muted: true, is_server_deafened: true, ..Default::default()
        };
        publish(IntentScope::Session, UiEvent::SignedIn(Box::new(zabor_native::auth::Bootstrap {
            user: owner.clone(), ..Default::default()
        })));
        session.mailbox.drain(&session.application).unwrap();
        let hub = |target: &str, arguments| publish(IntentScope::Session, UiEvent::Hub(zabor_native::hub::HubEvent { target: target.into(), arguments }));
        for (channel, initial) in [("channel", vec![owner, peer.clone()]), ("", vec![peer])] {
            publish(IntentScope::Voice, UiEvent::Voice(channel.into(), initial.clone()));
            session.mailbox.drain(&session.application).unwrap();
            hub("UserStartedStreaming", vec![json!("outside"), json!("medium")]);
            assert!(session.mailbox.drain(&session.application).unwrap().is_empty());
            for (target, args, quality, allowed) in [
                ("UserStartedStreaming", vec![json!("peer"), json!("medium")], Some("medium"), true),
                ("UserStoppedStreaming", vec![json!("peer")], None, false),
                ("UserStartedStreaming", vec![json!("peer"), json!("low")], Some("low"), false),
            ] {
                hub(target, args);
                let events = session.mailbox.drain(&session.application).unwrap();
                assert_eq!(events.len(), 1);
                let Event::UserStatus { status } = &events[0].event else { panic!("expected compact stream status"); };
                assert_eq!(status.id, "peer");
                assert_eq!((status.is_streaming, status.stream_quality.as_deref(), status.allow_remote_control), (quality.is_some(), quality, allowed));
                let heartbeat = session.mailbox.voice_heartbeat(&session.application).unwrap();
                assert_eq!(heartbeat.state.users.len(), initial.len());
                assert!(heartbeat.state.users.iter().any(|user| user == status));
                let voice = session.mailbox.voice_reply(&session.application).unwrap();
                let mut expected = initial.clone();
                let member = expected.iter_mut().find(|user| user.id == "peer").unwrap();
                member.is_streaming = quality.is_some();
                member.stream_quality = quality.map(str::to_owned);
                member.allow_remote_control = allowed;
                assert_eq!(voice.users, expected);
            }
            let (account, _) = session.mailbox.snapshot_reply("owner").unwrap();
            assert!(account.friends.is_empty() && account.channel_users.is_empty() && account.call_user.is_none());
        }
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn stale_hub_events_cannot_poison_a_replacement_presentation_before_drain() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let original = session.application.intents().ticket();
        session
            .application
            .intents()
            .request(zabor_native::critical_intents::CriticalAction::Logout);
        let current = session.application.intents().ticket();
        tokio::time::timeout(Duration::from_secs(3), async {
            while !session
                .application
                .intents()
                .is_current(current, IntentScope::Session)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let bootstrap = zabor_native::auth::Bootstrap {
            user: zabor_native::auth::User {
                id: "replacement".into(),
                username: "next".into(),
                display_name: "Next".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            current,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap))),
        ));
        let sequence = session.mailbox.sequence().unwrap();
        session.mailbox.publish(UiEvent::Guarded(
            original,
            IntentScope::Session,
            Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "FriendAdded".into(),
                arguments: vec![json!({"id":"stale","username":"stale","displayName":"Stale"})],
            })),
        ));
        let (data, retained) = session.mailbox.snapshot_reply("replacement").unwrap();
        assert_eq!(retained, sequence);
        assert!(data.friends.is_empty());
        assert!(session.mailbox.snapshot_reply("old-owner").is_err());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn invalid_roster_shape_cancels_runtime_and_releases_retained_snapshot_memory() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        session.mailbox.publish(UiEvent::SignedIn(Box::default()));
        assert!(session.mailbox.failed());
        assert!(session.application.stop_token().is_cancelled());
        assert!(session.mailbox.state.lock().unwrap().presentation.is_none());
        assert!(bridge.shutdown().await.is_ok());
    }

    #[test]
    fn mailbox_byte_and_sequence_exhaustion_fail_closed_without_unbounded_allocations() {
        for sequence in [0, 9_007_199_254_740_991] {
            let mailbox = Mailbox::new();
            let stop = CancellationToken::new();
            mailbox.stop.set(stop.clone()).unwrap();
            {
                let mut state = mailbox.state.lock().unwrap();
                state.sequence = sequence;
                if sequence == 0 {
                    state.bytes = MAX_EVENT_BYTES;
                }
            }
            mailbox.publish(UiEvent::Disconnected);
            assert!(mailbox.failed());
            assert!(stop.is_cancelled());
            assert!(mailbox.state.lock().unwrap().queue.is_empty());
        }
    }

    #[tokio::test]
    async fn local_speaking_survives_join_echo_snapshot_and_updates_heartbeat() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into())
            .unwrap()
            .with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let owner = zabor_native::auth::User {
            id: "owner".into(),
            is_speaking: true,
            current_channel_id: Some("channel".into()),
            ..Default::default()
        };
        let bootstrap = zabor_native::auth::Bootstrap {
            user: owner.clone(),
            channels: vec![zabor_native::auth::Channel {
                id: "channel".into(),
                name: "General".into(),
                owner_id: "owner".into(),
                max_users: None,
                created_at: None,
            }],
            channel_users: [("channel".into(), vec![owner.clone()])].into_iter().collect(),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![owner.clone()])),
        ));
        session.mailbox.drain(&session.application).unwrap();
        let joined_echo = json!([{
            "id": "owner",
            "username": "owner",
            "displayName": "Owner",
            "isSpeaking": false
        }, "channel"]);
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "UserJoinedChannel".into(),
                arguments: serde_json::from_value(joined_echo).unwrap(),
            })),
        ));
        let (data, _) = session.mailbox.snapshot_reply("owner").unwrap();
        assert!(data.user.is_speaking);
        assert!(data.channel_users.get("channel").unwrap()[0].is_speaking);
        let voice = session.mailbox.voice_reply(&session.application).unwrap();
        assert!(voice.users[0].is_speaking);
        let events = session.mailbox.drain(&session.application).unwrap();
        let Event::Snapshot { data } = &events[0].event else {
            panic!("expected snapshot");
        };
        assert!(data.user.is_speaking);
        assert!(data.channel_users.get("channel").unwrap()[0].is_speaking);
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn local_speaking_hub_event_is_not_swallowed_by_local_projection_and_notifies_waiters() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into())
            .unwrap()
            .with_audio(true);
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let owner = zabor_native::auth::User {
            id: "owner".into(),
            current_channel_id: Some("channel".into()),
            ..Default::default()
        };
        let mut bootstrap = zabor_native::auth::Bootstrap {
            user: owner.clone(),
            channel_users: [("channel".into(), vec![owner.clone()])].into_iter().collect(),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap.clone()))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![owner])),
        ));
        session.mailbox.drain(&session.application).unwrap();

        session
            .application
            .audio_preferences
            .controls
            .speaking
            .store(true, std::sync::atomic::Ordering::Release);
        session
            .application
            .audio_preferences
            .controls
            .set_user_state(true, false);
        let mut presentation = Presentation::from(&bootstrap);
        Mailbox::project_local_mute_state(&mut presentation, &session.application);
        assert!(!presentation.user.is_speaking);
        assert!(!presentation.channel_users["channel"][0].is_speaking);
        assert!(presentation.user.is_muted);
        bootstrap.user.is_muted = true;

        for expected in [true, false] {
            session
                .application
                .audio_preferences
                .controls
                .speaking
                .store(expected, std::sync::atomic::Ordering::Release);
            let notified = session.mailbox.changed.notified();
            session.mailbox.publish(UiEvent::Guarded(
                ticket,
                IntentScope::Session,
                Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                    target: "UserSpeaking".into(),
                    arguments: vec![json!("owner"), json!(expected)],
                })),
            ));
            tokio::time::timeout(Duration::from_millis(50), notified)
                .await
                .expect("UserSpeaking hub event must notify mailbox immediately");
            let events = session.mailbox.drain(&session.application).unwrap();
            assert_eq!(events.len(), 1);
            let Event::UserStatus { status } = &events[0].event else {
                panic!("expected Event::UserStatus for UserSpeaking({expected})");
            };
            assert_eq!(status.is_speaking, expected);
        }
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn channel_peer_join_and_leave_hub_events_update_voice_state_and_advance_voice_sequence() {
        let bridge = Bridge::fixture("http://127.0.0.1:1234/zabor_v3".into()).unwrap();
        let session = bridge.session(bridge.revision().unwrap()).await.unwrap();
        let ticket = session.application.intents().ticket();
        let owner = zabor_native::auth::User {
            id: "owner".into(),
            username: "owner".into(),
            display_name: "Owner".into(),
            current_channel_id: Some("channel".into()),
            ..Default::default()
        };
        let bootstrap = zabor_native::auth::Bootstrap {
            user: owner.clone(),
            channels: vec![zabor_native::auth::Channel {
                id: "channel".into(),
                name: "General".into(),
                owner_id: "owner".into(),
                max_users: None,
                created_at: None,
            }],
            channel_users: [("channel".into(), vec![owner.clone()])].into_iter().collect(),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![owner])),
        ));
        session.mailbox.drain(&session.application).unwrap();

        let peer = json!({
            "id": "peer",
            "username": "peer",
            "displayName": "Peer",
            "avatarColor": "#123abc",
            "isOnline": true
        });
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "UserJoinedChannel".into(),
                arguments: vec![peer, json!("channel")],
            })),
        ));
        let voice = session.mailbox.voice_reply(&session.application).unwrap();
        assert_eq!(voice.users.len(), 2);
        assert_eq!(voice.users[1].id, "peer");
        let events = session.mailbox.drain(&session.application).unwrap();
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0].event, Event::Snapshot { .. }));
        let Event::Voice { state } = &events[1].event else {
            panic!("expected Event::Voice after UserJoinedChannel snapshot");
        };
        assert_eq!(state.users.len(), 2);
        assert_eq!(state.users[1].id, "peer");
        let heartbeat = session.mailbox.voice_heartbeat(&session.application).unwrap();
        assert_eq!(heartbeat.base_sequence, events[1].sequence);
        assert_eq!(heartbeat.state.users.len(), 2);

        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "UserStateChanged".into(),
                arguments: vec![json!({"userId":"peer","isMuted":true,"isDeafened":false})],
            })),
        ));
        let status_events = session.mailbox.drain(&session.application).unwrap();
        assert_eq!(status_events.len(), 1);
        let Event::UserStatus { status } = &status_events[0].event else {
            panic!("expected Event::UserStatus for joined channel peer");
        };
        assert_eq!(status.id, "peer");
        assert!(status.is_muted);
        assert!(!status.is_deafened);

        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::Hub(zabor_native::hub::HubEvent {
                target: "UserLeftChannel".into(),
                arguments: vec![json!("peer"), json!("channel")],
            })),
        ));
        let voice = session.mailbox.voice_reply(&session.application).unwrap();
        assert_eq!(voice.users.len(), 1);
        assert_eq!(voice.users[0].id, "owner");
        let left_events = session.mailbox.drain(&session.application).unwrap();
        assert_eq!(left_events.len(), 2);
        assert!(matches!(left_events[1].event, Event::Voice { .. }));
        assert!(bridge.shutdown().await.is_ok());
    }

    #[tokio::test]
    async fn burst_peer_connection_chat_and_toast_events_coalesce_without_mailbox_overflow() {
        let bridge = Bridge::new("http://127.0.0.1:9000/zabor_v3".into(), None, true);
        let revision = bridge.revision().unwrap();
        let session = bridge.session(revision).await.unwrap();
        let ticket = session.application.intents().ticket();
        let owner = zabor_native::auth::User {
            id: "owner".into(),
            username: "owner".into(),
            display_name: "Owner".into(),
            avatar_color: "#123abc".into(),
            is_online: true,
            ..Default::default()
        };
        let peer = zabor_native::auth::User {
            id: "peer".into(),
            username: "peer".into(),
            display_name: "Peer".into(),
            avatar_color: "#456def".into(),
            is_online: true,
            ..Default::default()
        };
        let bootstrap = zabor_native::auth::Bootstrap {
            user: owner.clone(),
            friends: vec![peer.clone()],
            channels: vec![zabor_native::auth::Channel {
                id: "channel".into(),
                name: "General".into(),
                owner_id: "owner".into(),
                max_users: None,
                created_at: None,
            }],
            channel_users: [("channel".into(), vec![owner.clone()])].into_iter().collect(),
            ..Default::default()
        };
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Session,
            Box::new(UiEvent::SignedIn(Box::new(bootstrap))),
        ));
        session.mailbox.publish(UiEvent::Guarded(
            ticket,
            IntentScope::Voice,
            Box::new(UiEvent::Voice("channel".into(), vec![owner])),
        ));
        session.mailbox.drain(&session.application).unwrap();

        let (mut engine, _) = zabor_native::media::MediaEngine::new_data_only("owner".into());
        let peer_ids: Vec<String> = (0..12).map(|index| format!("peer-{index}")).collect();
        engine.authorize_peers(peer_ids.iter().cloned());
        let lifetimes: Vec<_> = peer_ids
            .iter()
            .map(|id| {
                engine
                    .create_data_channel(id, "coalesce-fixture", Default::default())
                    .unwrap();
                engine.peer_lifetime(id).unwrap()
            })
            .collect();
        for round in 0..5 {
            for (peer_id, lifetime) in peer_ids.iter().zip(lifetimes.iter()) {
                let state = if round == 4 {
                    PeerConnection::Connected
                } else {
                    PeerConnection::Connecting
                };
                session.mailbox.publish(UiEvent::Guarded(
                    ticket,
                    IntentScope::Voice,
                    Box::new(UiEvent::PeerGuarded(
                        lifetime.clone(),
                        Box::new(UiEvent::VoicePeer(peer_id.clone(), state)),
                    )),
                ));
            }
        }
        for _ in 0..40 {
            let view =
                zabor_native::application::account::ChatView::from_messages("owner", "peer", Vec::new())
                    .unwrap();
            session.mailbox.publish(UiEvent::Guarded(
                ticket,
                IntentScope::Session,
                Box::new(UiEvent::Chat(Box::new(view))),
            ));
        }
        for _ in 0..20 {
            session.mailbox.publish(UiEvent::Toast("toasts.notification".into()));
        }

        assert!(!session.mailbox.failed());
        let drained = session.mailbox.drain(&session.application).unwrap();
        let peer_events: Vec<_> = drained
            .iter()
            .filter_map(|item| match &item.event {
                Event::PeerConnection { id, connection } => Some((id.as_str(), *connection)),
                _ => None,
            })
            .collect();
        assert_eq!(peer_events.len(), 12);
        assert!(peer_events
            .iter()
            .all(|(_, state)| *state == PeerConnection::Connected));
        let chat_count = drained
            .iter()
            .filter(|item| matches!(&item.event, Event::Chat { data } if data.owner == "owner" && data.peer == "peer"))
            .count();
        assert_eq!(chat_count, 1);
        let toast_count = drained
            .iter()
            .filter(|item| matches!(&item.event, Event::Toast { key } if *key == "toasts.notification"))
            .count();
        assert_eq!(toast_count, 1);
        assert!(bridge.shutdown().await.is_ok());
    }
}
