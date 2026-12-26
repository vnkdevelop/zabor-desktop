use super::{
    achievement_io::AchievementIo, worker, Command, CommandQueue, FrameUpdate, QueuedCommand,
    SessionIo, UiEvent, WorkerMedia,
};
use crate::audio_preferences::AudioPreferences;
use crate::audio_runtime::SharedAudio;
use crate::critical_intents::{CriticalIntents, IntentScope, IntentTicket};
use crate::dispatch::ScopedCommand;
use crate::native_audio::NativeAudio;
use crate::profile::Profile;
use std::sync::{atomic::AtomicU64, Arc};
use tokio::sync::{mpsc, watch, Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ApplicationError {
    #[error("application-runtime-unavailable")]
    Runtime,
    #[error("application-invalid-endpoint")]
    Endpoint,
    #[error("application-profile-unavailable")]
    Profile,
    #[error("application-command-queue-full")]
    Full,
    #[error("application-command-stale")]
    Stale,
    #[error("application-closed")]
    Closed,
    #[error("application-worker-incomplete")]
    Worker,
    #[error("application-settings-incomplete")]
    Settings,
    #[error("application-session-incomplete")]
    Session,
    #[error("application-achievements-incomplete")]
    Achievements,
    #[error("application-audio-incomplete")]
    Audio,
    #[error("application-file-dialog-owner-unavailable")]
    FileDialogs,
}

pub struct Application {
    pub(super) queue: CommandQueue,
    pub(super) account_lane: Semaphore,
    #[cfg(windows)]
    pub(super) stream_lane: Semaphore,
    pub(super) file_controls: Arc<super::file_control::Controls>,
    #[cfg(test)]
    pub(super) chat_io: std::sync::Weak<super::chat_io::ChatIo>,
    stop: CancellationToken,
    completion: watch::Receiver<Option<Result<(), ApplicationError>>>,
    pub audio_preferences: Arc<AudioPreferences>,
    pub audio_runtime: Arc<SharedAudio<NativeAudio>>,
    pub video_generation: Arc<AtomicU64>,
}

fn original_ticket(command: &Command) -> Option<(IntentTicket, IntentScope)> {
    match command {
        Command::Account(request) => Some((request.ticket, request.scope())),
        #[cfg(windows)]
        Command::AccountStream(action) => Some((action.binding.ticket, IntentScope::Voice)),
        #[cfg(windows)]
        Command::AccountStreamSources(binding) => Some((binding.ticket, IntentScope::Voice)),
        #[cfg(windows)]
        Command::AccountStreamDemand(action) => Some((action.binding.ticket, IntentScope::Voice)),
        #[cfg(all(test, windows))]
        Command::StreamFixture(fixture) => Some((fixture.binding.ticket, IntentScope::Voice)),
        Command::UpdateProfile(_, query) => Some((query.ticket, IntentScope::Session)),
        Command::LookupProfile(query) | Command::ProfileAddFriend(query) => {
            Some((query.ticket, IntentScope::Session))
        }
        Command::Achievements(query) => Some((query.ticket(), IntentScope::Session)),
        Command::MemberAction(request) => Some((request.ticket, request.scope())),
        Command::ToggleControl(target)
        | Command::ControlInput(target, _)
        | Command::ReleaseControlRequest(target)
        | Command::RevokeControlTarget(target, _) => target
            .input_ticket()
            .map(|ticket| (ticket, IntentScope::Voice)),
        _ => None,
    }
}

impl Application {
    pub fn start(
        server: String,
        profile: Option<Arc<Profile>>,
        update: Arc<dyn Fn(UiEvent) + Send + Sync>,
        video_sink: Arc<dyn Fn(FrameUpdate) + Send + Sync>,
    ) -> Result<Self, ApplicationError> {
        Self::start_with_file_dialogs(server, profile, update, video_sink, None)
    }

    pub fn start_with_file_dialogs(
        server: String,
        profile: Option<Arc<Profile>>,
        update: Arc<dyn Fn(UiEvent) + Send + Sync>,
        video_sink: Arc<dyn Fn(FrameUpdate) + Send + Sync>,
        dialogs: Option<Arc<super::account::FileDialogOwner>>,
    ) -> Result<Self, ApplicationError> {
        Self::start_with_admission_version(server, profile, update, video_sink, dialogs, crate::release::TARGET_BETA_VERSION)
    }

    pub fn start_with_admission_version(
        server: String,
        profile: Option<Arc<Profile>>,
        update: Arc<dyn Fn(UiEvent) + Send + Sync>,
        video_sink: Arc<dyn Fn(FrameUpdate) + Send + Sync>,
        dialogs: Option<Arc<super::account::FileDialogOwner>>,
        admission_version: &str,
    ) -> Result<Self, ApplicationError> {
        if admission_version != crate::release::TARGET_BETA_VERSION
            && crate::private_update::private_version(admission_version).is_none()
            && !(cfg!(feature = "hybrid-standard") && crate::release::hybrid_version(admission_version)) { return Err(ApplicationError::Endpoint); }
        tokio::runtime::Handle::try_current().map_err(|_| ApplicationError::Runtime)?;
        crate::hub::validate_endpoint(&server).map_err(|_| ApplicationError::Endpoint)?;
        if !cfg!(debug_assertions) && crate::private_update::private_version(admission_version).is_some() {
            crate::attestation::Attestation::from_private_local(admission_version).map_err(|_| ApplicationError::Endpoint)?;
        }
        if dialogs.as_ref().is_some_and(|owner| !owner.current()) {
            return Err(ApplicationError::FileDialogs);
        }
        let settings = match profile.as_ref() {
            Some(profile) => profile
                .read_settings()
                .map_err(|_| ApplicationError::Profile)?,
            None => serde_json::json!({}),
        };
        if !settings.is_object() {
            return Err(ApplicationError::Profile);
        }
        let audio_preferences = AudioPreferences::new(&settings);
        let stop = CancellationToken::new();
        let intents = Arc::new(CriticalIntents::default());
        let audio_runtime =
            SharedAudio::native(audio_preferences.controls.clone(), stop.child_token());
        let video_generation = Arc::new(AtomicU64::new(0));
        let session_io = SessionIo::new(profile.clone(), intents.clone(), stop.clone());
        let file_controls = session_io.chat_io.controls.clone();
        #[cfg(test)]
        let chat_io = Arc::downgrade(&session_io.chat_io);
        if let Some(dialogs) = dialogs {
            session_io
                .chat_io
                .dialogs
                .set(dialogs)
                .map_err(|_| ApplicationError::FileDialogs)?;
        }
        let achievement_io = AchievementIo::new(profile.clone(), intents.clone(), stop.clone());
        let (sender, receiver) = mpsc::channel(16);
        let queue = CommandQueue {
            sender,
            intents: intents.clone(),
        };
        let failed_update = update.clone();
        let failed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            failed_update(UiEvent::Toast("validation.sessionSaveError"));
        });
        let has_profile = profile.is_some();
        let mut local = tokio::spawn(audio_preferences.clone().run_local_checked(
            profile.clone(),
            stop.clone(),
            failed.clone(),
        ));
        let mut remote = tokio::spawn(audio_preferences.clone().run_remote(stop.clone(), failed));
        let mut audio = tokio::spawn(audio_runtime.clone().run());
        let mut worker = tokio::spawn(worker(
            server,
            receiver,
            update,
            stop.clone(),
            profile,
            WorkerMedia {
                video_sink,
                video_generation: video_generation.clone(),
                audio_preferences: audio_preferences.clone(),
                audio_runtime: audio_runtime.clone(),
                intents,
                session_io: session_io.clone(),
                achievement_io: achievement_io.clone(),
                admission_version: admission_version.into(),
            },
        ));
        let (completed, completion) = watch::channel(None);
        let shutdown = stop.clone();
        let cleanup_audio = audio_runtime.clone();
        tokio::spawn(async move {
            let mut worker_result = None;
            let mut local_result = None;
            let mut remote_result = None;
            let mut audio_result = None;
            let expected_stop = loop {
                tokio::select! {
                    biased;
                    result = &mut worker => {
                        worker_result = Some(result);
                        break shutdown.is_cancelled();
                    }
                    result = &mut remote => {
                        remote_result = Some(result);
                        break shutdown.is_cancelled();
                    }
                    result = &mut audio => {
                        audio_result = Some(result);
                        break shutdown.is_cancelled();
                    }
                    result = &mut local, if local_result.is_none() => {
                        let failed = !matches!(result, Ok(Ok(())));
                        local_result = Some(result);
                        if failed || has_profile {
                            break shutdown.is_cancelled();
                        }
                    }
                }
            };
            shutdown.cancel();
            let worker_result = match worker_result {
                Some(result) => result,
                None => worker.await,
            };
            let local_result = match local_result {
                Some(result) => result,
                None => local.await,
            };
            let remote_result = match remote_result {
                Some(result) => result,
                None => remote.await,
            };
            let audio_result = match audio_result {
                Some(result) => result,
                None => audio.await,
            };
            let session_result = session_io.finish().await;
            let achievement_result = achievement_io.finish().await;
            let seal_result = cleanup_audio.seal_cleanup();
            let cleanup_result = cleanup_audio.wait_for_cleanup().await;
            let result = if worker_result.is_err() || remote_result.is_err() || !expected_stop {
                Err(ApplicationError::Worker)
            } else if !matches!(local_result, Ok(Ok(()))) {
                Err(ApplicationError::Settings)
            } else if session_result.is_err() {
                Err(ApplicationError::Session)
            } else if achievement_result.is_err() {
                Err(ApplicationError::Achievements)
            } else if audio_result.is_err() || seal_result.is_err() || cleanup_result.is_err() {
                Err(ApplicationError::Audio)
            } else {
                Ok(())
            };
            #[cfg(debug_assertions)]
            crate::file_trace::FileTrace::write(Some(session_io.chat_io.trace.snapshot()));
            drop(session_io);
            drop(achievement_io);
            completed.send_replace(Some(result));
        });
        Ok(Self {
            queue,
            account_lane: Semaphore::new(1),
            #[cfg(windows)]
            stream_lane: Semaphore::new(1),
            file_controls,
            #[cfg(test)]
            chat_io,
            stop,
            completion,
            audio_preferences,
            audio_runtime,
            video_generation,
        })
    }

    pub fn intents(&self) -> &CriticalIntents {
        &self.queue.intents
    }

    pub fn shared_intents(&self) -> Arc<CriticalIntents> {
        self.queue.intents.clone()
    }

    pub fn stop_token(&self) -> &CancellationToken {
        &self.stop
    }

    pub fn submit(&self, command: Command) -> Result<(), ApplicationError> {
        if let Some((ticket, _)) = original_ticket(&command) {
            return self.submit_with_ticket(command, ticket);
        }
        self.submit_with_ticket(command, self.intents().ticket())
    }

    pub fn submit_with_ticket(
        &self,
        command: Command,
        ticket: IntentTicket,
    ) -> Result<(), ApplicationError> {
        if self.stop.is_cancelled() {
            return Err(ApplicationError::Closed);
        }
        if !self.intents().is_current(ticket, command.scope()) {
            return Err(ApplicationError::Stale);
        }
        if original_ticket(&command).is_some_and(|(original, scope)| {
            original != ticket || !self.intents().is_current(original, scope)
        }) {
            return Err(ApplicationError::Stale);
        }
        let result = if command.critical_action().is_some() {
            self.queue.try_send(command)
        } else {
            self.queue
                .sender
                .try_send(QueuedCommand { command, ticket })
                .map_err(Box::new)
        };
        result.map_err(|error| match *error {
            mpsc::error::TrySendError::Full(_) => ApplicationError::Full,
            mpsc::error::TrySendError::Closed(_) => ApplicationError::Closed,
        })
    }

    pub async fn shutdown(&self) -> Result<(), ApplicationError> {
        self.stop.cancel();
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = *completion.borrow_and_update() {
                return result;
            }
            if completion.changed().await.is_err() {
                return Err(ApplicationError::Worker);
            }
        }
    }
}

impl Drop for Application {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn start(profile: Option<Arc<Profile>>) -> Application {
        Application::start(
            "https://application-lifecycle.invalid/zabor".into(),
            profile,
            Arc::new(|_| {}),
            Arc::new(|_| panic!("idle lifecycle must not produce video")),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn idle_worker_shutdown_is_awaited_repeatable_and_rejects_late_commands() {
        let application = start(None);
        let (first, second) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(application.shutdown(), application.shutdown())
        })
        .await
        .unwrap();
        assert_eq!(first, Ok(()));
        assert_eq!(second, Ok(()));
        assert_eq!(application.shutdown().await, Ok(()));
        assert_eq!(
            application.submit(Command::Leave),
            Err(ApplicationError::Closed)
        );
    }

    #[tokio::test]
    async fn dropped_owner_still_drains_original_workers_and_releases_only_the_owned_profile() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Arc::new(Profile::open(directory.path()).unwrap());
        let application = start(Some(profile));
        let mut completion = application.completion.clone();
        drop(application);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(result) = *completion.borrow_and_update() {
                    assert_eq!(result, Ok(()));
                    break;
                }
                completion.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
        let reopened = Profile::open(directory.path()).unwrap();
        assert!(reopened.read_settings().unwrap().is_object());
    }

    #[tokio::test]
    async fn invalid_endpoint_cannot_start_an_application_or_touch_the_owned_profile() {
        let result = Application::start(
            "file:///C:/untrusted".into(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        );
        assert!(matches!(result, Err(ApplicationError::Endpoint)));
    }

    #[tokio::test]
    async fn original_lookup_ticket_cannot_be_renewed_after_logout() {
        let application = start(None);
        let query = super::super::profile_lookup::Request::new(
            "owner",
            "peer",
            "peer",
            application.intents(),
        )
        .unwrap();
        let ticket = query.ticket;
        application
            .intents()
            .request(crate::critical_intents::CriticalAction::Logout);
        assert_eq!(
            application.submit(Command::LookupProfile(query.clone())),
            Err(ApplicationError::Stale)
        );
        assert_eq!(
            application.submit_with_ticket(
                Command::LookupProfile(query),
                application.intents().ticket()
            ),
            Err(ApplicationError::Stale)
        );
        assert_eq!(
            application.submit_with_ticket(Command::ChatOpen("peer".into()), ticket),
            Err(ApplicationError::Stale)
        );
        assert_eq!(application.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn priority_shutdown_actions_bypass_full_application_queue_without_a_second_dispatcher() {
        let application = start(None);
        for _ in 0..16 {
            assert_eq!(application.submit(Command::ChatOpen("peer".into())), Ok(()));
        }
        assert_eq!(
            application.submit(Command::ChatOpen("overflow".into())),
            Err(ApplicationError::Full)
        );
        let original = application.intents().ticket();
        assert_eq!(application.submit(Command::Leave), Ok(()));
        assert!(!application
            .intents()
            .is_current(original, IntentScope::Voice));
        assert!(application
            .intents()
            .is_current(original, IntentScope::Session));
        assert_eq!(application.submit(Command::Logout), Ok(()));
        assert!(!application
            .intents()
            .is_current(original, IntentScope::Session));
        assert_eq!(application.shutdown().await, Ok(()));
    }

    #[test]
    fn missing_async_runtime_is_reported_before_any_background_work() {
        let result = Application::start(
            "https://application-lifecycle.invalid/zabor".into(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| {}),
        );
        assert!(matches!(result, Err(ApplicationError::Runtime)));
    }
}
