use super::{Application, ApplicationError, Command, CommandQueue};
use crate::auth::{AuthError, Captcha, Credentials, Registration};
use crate::critical_intents::{
    CriticalAction, CriticalIntents, IntentScope, IntentTicket, LogoutCompletion,
    VoiceLeaveCompletion,
};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

mod presentation;
pub use presentation::{Presentation, UserStatus};
mod settings;
pub use settings::Settings;
mod privacy;
pub use privacy::{PrivacyAction, PrivacyPreferences};
pub(super) mod roster;
pub use roster::RosterAction;
mod profile;
pub use profile::ProfileAction;
mod voice;
pub use voice::{PeerConnection, VoiceAction, VoiceEvidence, VoiceFailure, VoiceResult};
#[cfg(windows)]
pub(super) mod stream;
#[cfg(windows)]
pub use stream::{StreamAction, StreamBinding, StreamContext, StreamResult, StreamSource, StreamSources, StreamDemand, StreamDemandResult, StreamVolume};
pub(super) mod chat;
pub use chat::{ChatAction, ChatFile, ChatResult, ChatView, Message as ChatMessage};
pub(super) mod files;
pub use super::file_control::FileCancellation;
pub use files::{FileAction, FileDialogOwner, SourceSelection, TargetSelection};
#[cfg(test)]
mod chat_tests;

const MAX_TIMEOUT: Duration = Duration::from_secs(180);

pub enum Operation {
    Connect,
    ResumeSession,
    CheckUserExists(String),
    Authenticate {
        credentials: Credentials,
        registration: Option<Registration>,
    },
    Captcha,
    ReadSettings,
    SaveSettings(Box<Settings>),
    Privacy(PrivacyAction),
    Roster(RosterAction),
    Profile(ProfileAction),
    Voice(VoiceAction),
    VoiceEvidence(String),
    #[cfg(windows)]
    Stream(StreamAction),
    #[cfg(windows)]
    StreamSources(StreamBinding),
    #[cfg(windows)]
    StreamDemand(StreamDemand),
    #[cfg(windows)]
    StreamVolume(StreamVolume),
    Achievements(crate::achievements::AchievementQuery),
    Chat(ChatAction),
    Files(FileAction),
}

pub enum Outcome {
    Connected,
    SessionResumed(Option<String>),
    UserExists(bool),
    NeedsRegistration,
    SignedIn(Box<Presentation>),
    Captcha(Captcha),
    Settings(Box<Settings>),
    Privacy(PrivacyPreferences),
    Roster(Box<Presentation>),
    User(Option<Box<crate::auth::User>>),
    Members(Vec<crate::auth::User>),
    Confirmed,
    Deleted,
    Voice(VoiceResult),
    VoiceEvidence(VoiceEvidence),
    #[cfg(windows)]
    Stream(StreamResult),
    #[cfg(windows)]
    StreamSources(StreamSources),
    #[cfg(windows)]
    StreamDemand(StreamDemandResult),
    #[cfg(windows)]
    StreamVolume(StreamVolume),
    Achievements {
        query: crate::achievements::AchievementQuery,
        settled: bool,
    },
    Chat(ChatResult),
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("account-application: {0}")]
    Application(ApplicationError),
    #[error("account-auth: {}", .0.key())]
    Auth(AuthError),
    #[error("account-cancelled")]
    Cancelled,
    #[error("account-timeout")]
    Timeout,
    #[error("account-invalid-timeout")]
    InvalidTimeout,
    #[error("account-busy")]
    Busy,
    #[error("account-session-storage-unavailable")]
    SessionStorage,
    #[error("account-session-owner-mismatch")]
    SessionOwner,
    #[error("account-chat-storage-unavailable")]
    ChatStorage,
    #[error("account-chat-unavailable")]
    ChatUnavailable,
    #[error("account-chat-key-changed")]
    ChatIdentity,
    #[error("account-chat-epoch-mismatch")]
    ChatEpochMismatch,
    #[error("account-chat-protocol-incompatible")]
    ChatProtocolIncompatible,
    #[error("account-chat-offline-queue-full")]
    ChatOfflineQueueFull,
    #[error("account-chat-offline-recipient-unsupported")]
    ChatOfflineRecipientUnsupported,
    #[error("account-file-unavailable")]
    FileUnavailable,
    #[error("account-file-busy")]
    FileBusy,
    #[error("account-stream-unavailable")]
    StreamUnavailable,
    #[error("account-stream: {0}")]
    Stream(crate::media::MediaError),
}

pub struct Request {
    pub(super) ticket: IntentTicket,
    operation: Operation,
    reply: Reply,
}

impl Operation {
    pub fn scope(&self) -> IntentScope {
        #[cfg(windows)]
        if matches!(self, Self::Stream(_) | Self::StreamSources(_) | Self::StreamDemand(_) | Self::StreamVolume(_)) {
            return IntentScope::Voice;
        }
        if matches!(self, Self::Voice(_) | Self::VoiceEvidence(_)) {
            IntentScope::Voice
        } else {
            IntentScope::Session
        }
    }
}

pub(super) struct Reply {
    stop: CancellationToken,
    sender: Option<oneshot::Sender<Result<Outcome, Error>>>,
}

impl Request {
    pub(crate) fn scope(&self) -> IntentScope {
        self.operation.scope()
    }

    pub(super) fn into_command(self) -> (Command, Reply) {
        let command = match self.operation {
            Operation::Connect => Command::Connect,
            Operation::ResumeSession => Command::ResumeSession,
            Operation::CheckUserExists(username) => Command::CheckUserExists(username),
            Operation::Authenticate {
                credentials,
                registration,
            } => Command::Authenticate {
                credentials,
                registration,
            },
            Operation::Captcha => Command::Captcha,
            Operation::ReadSettings => Command::ReadAudioSettings,
            Operation::SaveSettings(settings) => Command::SaveAudioSettings(settings),
            Operation::Privacy(action) => Command::AccountPrivacy(action),
            Operation::Roster(action) => Command::Roster(action),
            Operation::Profile(action) => Command::AccountProfile(action),
            Operation::Voice(action) => action.into_command(),
            Operation::VoiceEvidence(id) => Command::VoiceEvidence(id),
            #[cfg(windows)]
            Operation::Stream(action) => Command::AccountStream(action),
            #[cfg(windows)]
            Operation::StreamSources(binding) => Command::AccountStreamSources(binding),
            #[cfg(windows)]
            Operation::StreamDemand(action) => Command::AccountStreamDemand(action),
            #[cfg(windows)]
            Operation::StreamVolume(action) => Command::AccountStreamVolume(action),
            Operation::Achievements(query) => Command::Achievements(query),
            Operation::Chat(action) => Command::AccountChat(action),
            Operation::Files(action) => Command::AccountFiles(action),
        };
        (command, self.reply)
    }
}

impl Reply {
    pub(super) fn stop(&self) -> CancellationToken {
        self.stop.clone()
    }

    pub(super) fn is_closed(&self) -> bool {
        self.sender.as_ref().is_none_or(oneshot::Sender::is_closed)
    }

    pub(super) fn finish(&mut self, result: Result<Outcome, Error>) {
        if let Some(sender) = self.sender.take() {
            let result = if self.stop.is_cancelled() {
                Err(Error::Cancelled)
            } else {
                result
            };
            let _ = sender.send(result);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.finish(Err(Error::Cancelled));
    }
}

struct Pending {
    queue: CommandQueue,
    ticket: IntentTicket,
    stop: CancellationToken,
    armed: bool,
    scope: IntentScope,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.cancel();
        if self.armed {
            if self.scope == IntentScope::Voice {
                self.queue.intents.request_voice_leave(self.ticket);
            } else {
                self.queue
                    .intents
                    .request_if_current(self.ticket, CriticalAction::Logout);
            }
        }
    }
}

struct LeaveObserver<'a> {
    intents: &'a CriticalIntents,
    ticket: IntentTicket,
}

impl Drop for LeaveObserver<'_> {
    fn drop(&mut self) {
        self.intents.release_voice_leave_reply(self.ticket);
    }
}

pub struct LogoutRequest {
    queue: CommandQueue,
    stop: CancellationToken,
    ticket: IntentTicket,
    receipt: tokio::sync::watch::Receiver<Option<LogoutCompletion>>,
}

impl LogoutRequest {
    pub async fn wait(mut self, timeout: Duration) -> Result<LogoutCompletion, Error> {
        if timeout.is_zero() || timeout > MAX_TIMEOUT {
            return Err(Error::InvalidTimeout);
        }
        let completed = async {
            loop {
                if let Some(result) = *self.receipt.borrow_and_update() {
                    return Ok::<_, Error>(result);
                }
                self.receipt.changed().await.map_err(|_| Error::Cancelled)?;
            }
        };
        let result = tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(Error::Application(ApplicationError::Closed)),
            result = tokio::time::timeout(timeout, completed) => result.map_err(|_| Error::Timeout)??,
        };
        if result.ticket != self.ticket
            || !self
                .queue
                .intents
                .is_current(self.ticket, IntentScope::Session)
        {
            return Err(Error::Cancelled);
        }
        if !result.session_cleared {
            return Err(Error::SessionStorage);
        }
        if !result.cleanup_complete {
            return Err(Error::Application(ApplicationError::Session));
        }
        Ok(result)
    }
}

impl Drop for LogoutRequest {
    fn drop(&mut self) {
        self.queue.intents.release_logout_reply(self.ticket);
    }
}

impl Application {
    pub async fn cancel_file_with_ticket(
        &self,
        owner: String,
        peer: String,
        id: String,
        ticket: IntentTicket,
        timeout: Duration,
    ) -> Result<FileCancellation, Error> {
        if timeout.is_zero() || timeout > MAX_TIMEOUT {
            return Err(Error::InvalidTimeout);
        }
        if owner.is_empty()
            || owner.len() > 4096
            || owner.chars().any(char::is_control)
            || !(FileAction::Request {
                peer: peer.clone(),
                id: id.clone(),
            })
            .valid()
        {
            return Err(Error::FileUnavailable);
        }
        if self.stop_token().is_cancelled() {
            return Err(Error::Application(ApplicationError::Closed));
        }
        let binding = files::Binding {
            intents: self.queue.intents.clone(),
            ticket,
            owner: owner.clone(),
            peer: peer.clone(),
        };
        let mut request = self.file_controls.request(&binding, &id)?;
        let completed = async {
            loop {
                if let Some(result) = request.result.borrow_and_update().clone() {
                    return result;
                }
                request
                    .result
                    .changed()
                    .await
                    .map_err(|_| Error::Cancelled)?;
            }
        };
        let result = tokio::select! {
            biased;
            _ = self.stop_token().cancelled() => return Err(Error::Application(ApplicationError::Closed)),
            result = self.intents().run(ticket, IntentScope::Session, tokio::time::timeout(timeout, completed)) => result,
        };
        match result {
            Some(Ok(Ok(result)))
                if result.view.owner == owner
                    && result.view.peer == peer
                    && result.view.valid()
                    && self.intents().is_current(ticket, IntentScope::Session) =>
            {
                Ok(result)
            }
            Some(Ok(Err(error))) => Err(error),
            Some(Err(_)) => Err(Error::Timeout),
            _ => Err(Error::Cancelled),
        }
    }

    pub fn begin_logout_with_ticket(&self, ticket: IntentTicket) -> Result<LogoutRequest, Error> {
        if self.stop_token().is_cancelled() || self.queue.sender.is_closed() {
            return Err(Error::Application(ApplicationError::Closed));
        }
        let (ticket, receipt) = self
            .intents()
            .request_logout_with_reply(ticket)
            .ok_or(Error::Application(ApplicationError::Stale))?;
        Ok(LogoutRequest {
            queue: self.queue.clone(),
            stop: self.stop_token().clone(),
            ticket,
            receipt,
        })
    }

    pub async fn logout_with_ticket(
        &self,
        ticket: IntentTicket,
        timeout: Duration,
    ) -> Result<LogoutCompletion, Error> {
        if timeout.is_zero() || timeout > MAX_TIMEOUT {
            return Err(Error::InvalidTimeout);
        }
        self.begin_logout_with_ticket(ticket)?.wait(timeout).await
    }

    pub async fn leave_voice(&self) -> Result<VoiceLeaveCompletion, Error> {
        self.leave_voice_with_ticket(self.intents().ticket(), MAX_TIMEOUT)
            .await
    }

    pub async fn leave_voice_with_ticket(
        &self,
        ticket: IntentTicket,
        timeout: Duration,
    ) -> Result<VoiceLeaveCompletion, Error> {
        if timeout.is_zero() || timeout > MAX_TIMEOUT {
            return Err(Error::InvalidTimeout);
        }
        if self.stop_token().is_cancelled() || self.queue.sender.is_closed() {
            return Err(Error::Application(ApplicationError::Closed));
        }
        let (ticket, mut completion) = self
            .intents()
            .request_voice_leave_with_reply(ticket)
            .ok_or(Error::Application(ApplicationError::Stale))?;
        let _observer = LeaveObserver {
            intents: self.intents(),
            ticket,
        };
        let completed = async {
            loop {
                if let Some(result) = *completion.borrow_and_update() {
                    return Ok::<_, Error>(result);
                }
                completion.changed().await.map_err(|_| Error::Cancelled)?;
            }
        };
        let result = tokio::select! {
            biased;
            _ = self.stop_token().cancelled() => return Err(Error::Application(ApplicationError::Closed)),
            result = self.intents().run(ticket, IntentScope::Session, tokio::time::timeout(timeout, completed)) => result,
        };
        match result {
            Some(Ok(Ok(result)))
                if result.ticket == ticket
                    && self.intents().is_current(ticket, IntentScope::Voice) =>
            {
                Ok(result)
            }
            Some(Err(_)) => Err(Error::Timeout),
            _ => Err(Error::Cancelled),
        }
    }

    pub async fn account(&self, operation: Operation) -> Result<Outcome, Error> {
        self.account_with_timeout(operation, MAX_TIMEOUT).await
    }

    pub async fn account_with_timeout(
        &self,
        operation: Operation,
        timeout: Duration,
    ) -> Result<Outcome, Error> {
        self.account_with_ticket(operation, timeout, self.intents().ticket())
            .await
    }

    pub async fn account_with_ticket(
        &self,
        operation: Operation,
        timeout: Duration,
        ticket: IntentTicket,
    ) -> Result<Outcome, Error> {
        if timeout.is_zero() || timeout > MAX_TIMEOUT {
            return Err(Error::InvalidTimeout);
        }
        #[cfg(windows)]
        if let Operation::Stream(action) = &operation {
            if action.binding.ticket != ticket {
                return Err(Error::Application(ApplicationError::Stale));
            }
            if !action.valid() {
                return Err(Error::StreamUnavailable);
            }
        }
        #[cfg(windows)]
        {
            let binding = match &operation {
                Operation::StreamSources(binding) => Some(binding),
                Operation::StreamDemand(action) => Some(&action.binding),
                _ => None,
            };
            if let Some(binding) = binding {
                if binding.ticket != ticket { return Err(Error::Application(ApplicationError::Stale)); }
                if !binding.valid() || matches!(&operation, Operation::StreamDemand(action) if !action.valid()) { return Err(Error::StreamUnavailable); }
            }
        }
        if matches!(&operation, Operation::SaveSettings(settings) if !settings.valid()) {
            return Err(Error::Auth(AuthError::Validation(
                "validation.connectionError",
            )));
        }
        if matches!(&operation, Operation::Roster(action) if !action.valid()) {
            return Err(Error::Auth(AuthError::Validation("validation.maxChars")));
        }
        if let Operation::Profile(action) = &operation {
            action.validate().map_err(Error::Auth)?;
        }
        if matches!(&operation, Operation::Chat(action) if !action.valid()) {
            return Err(Error::ChatUnavailable);
        }
        if matches!(&operation, Operation::Files(action) if !action.valid()) {
            return Err(Error::FileUnavailable);
        }
        if matches!(&operation, Operation::Voice(action) if !action.valid()) {
            return Err(Error::Auth(AuthError::Validation("validation.maxChars")));
        }
        if matches!(&operation, Operation::VoiceEvidence(id) if id.is_empty() || id.len() > 4096 || id.chars().any(char::is_control))
        {
            return Err(Error::Auth(AuthError::Validation("validation.maxChars")));
        }
        if matches!(&operation, Operation::Achievements(query) if query.ticket() != ticket || !query.alive())
        {
            return Err(Error::Auth(AuthError::Validation(
                "validation.connectionError",
            )));
        }
        let scope = operation.scope();
        let lane = &self.account_lane;
        #[cfg(windows)]
        let lane = if matches!(&operation, Operation::Stream(_) | Operation::StreamSources(_) | Operation::StreamDemand(_)) { &self.stream_lane } else { lane };
        let _lane = lane.try_acquire().map_err(|_| Error::Busy)?;
        let stop = self.stop_token().child_token();
        let authentication = matches!(operation, Operation::Authenticate { .. });
        let chat = matches!(operation, Operation::Chat(_) | Operation::Files(_));
        let (sender, receiver) = oneshot::channel();
        self.submit_with_ticket(
            Command::Account(Request {
                ticket,
                operation,
                reply: Reply {
                    stop: stop.clone(),
                    sender: Some(sender),
                },
            }),
            ticket,
        )
        .map_err(Error::Application)?;
        let mut pending = Pending {
            queue: self.queue.clone(),
            ticket,
            stop,
            armed: !chat,
            scope,
        };
        let result = tokio::select! {
            biased;
            _ = self.stop_token().cancelled() => Err(Error::Application(ApplicationError::Closed)),
            result = self.intents().run(ticket, scope, tokio::time::timeout(timeout, receiver)) => {
                match result {
                    Some(Ok(Ok(result))) => result,
                    Some(Ok(Err(_))) | None => Err(Error::Cancelled),
                    Some(Err(_)) => Err(Error::Timeout),
                }
            }
        };
        pending.armed = !chat
            && (matches!(result, Err(Error::Cancelled | Error::Timeout))
                || (authentication && result.is_err()));
        result
    }
}
