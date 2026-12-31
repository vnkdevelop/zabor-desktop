use super::{HubConnection, MediaEvent, StreamDropGrace, UiEvent, VideoReceiver, VoiceSession};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use zabor_native::audio_runtime::AudioDemand;
use zabor_native::call_recovery::CallRecovery;
use zabor_native::critical_intents::{CriticalIntents, IntentScope, IntentTicket};

pub(super) struct VoiceLeave<'a> {
    pub voice: &'a mut Option<VoiceSession>,
    pub media_events: &'a mut Option<mpsc::Receiver<MediaEvent>>,
    pub voice_ticket: &'a mut Option<IntentTicket>,
    pub pending_join: &'a mut Option<String>,
    pub video_jobs: &'a mut BTreeMap<String, VideoReceiver>,
    pub paused_video: &'a mut BTreeSet<String>,
    pub stream_drops: &'a mut StreamDropGrace,
    pub call_recovery: &'a mut CallRecovery,
    pub abandoned_call: &'a mut bool,
    pub pending_stop_stream: &'a mut bool,
    pub call_connected: &'a mut bool,
    pub sent_audio_state: &'a mut Option<(bool, bool)>,
    pub sent_speaking: &'a mut bool,
    pub speaking_release: &'a mut Option<tokio::time::Instant>,
    pub local_speaking: &'a mut bool,
    pub video_generation: &'a AtomicU64,
    pub audio_demand: &'a AudioDemand,
}

impl VoiceLeave<'_> {
    pub(super) async fn leave(
        &mut self,
        intents: &CriticalIntents,
        ticket: IntentTicket,
        stop: &CancellationToken,
        hub: Option<&HubConnection>,
        update: &(dyn Fn(UiEvent) + Send + Sync),
    ) {
        self.audio_demand.reset();
        self.call_recovery.clear();
        *self.pending_join = None;
        self.video_generation.fetch_add(1, Ordering::AcqRel);
        let retired = take_ending_media(
            self.voice,
            self.media_events,
            self.video_jobs,
            self.voice_ticket,
        );
        self.paused_video.clear();
        self.stream_drops.clear();
        *self.abandoned_call |= retired
            .0
            .as_ref()
            .is_some_and(|session| session.call_peer.is_some());
        *self.pending_stop_stream |= retired.0.as_ref().is_some_and(VoiceSession::is_sharing);
        *self.call_connected = false;
        *self.sent_audio_state = None;
        *self.sent_speaking = false;
        *self.speaking_release = None;
        *self.local_speaking = false;
        drop(retired);
        if !stop.is_cancelled() && intents.is_current(ticket, IntentScope::Voice) {
            update(UiEvent::VoiceEnded.guarded(ticket, IntentScope::Voice));
        }
        let was_sharing = *self.pending_stop_stream;
        let mut completed = LeaveHintResult {
            stream_stopped: !*self.pending_stop_stream,
            left: false,
        };
        if let Some(connection) = hub.filter(|connection| connection.is_connected()) {
            let result = send_leave_hints(
                intents,
                ticket,
                stop,
                *self.pending_stop_stream,
                *self.abandoned_call,
                |target| async move {
                    if target == "LeaveChannel" {
                        let confirmed = connection.invoke(target, Vec::new(), Duration::from_secs(8)).await.is_ok();
                        if !confirmed { connection.close(); }
                        confirmed
                    } else {
                        connection.send(target, Vec::new()).await.is_ok()
                    }
                },
            )
            .await;
            if result.stream_stopped {
                *self.pending_stop_stream = false;
            }
            if result.left {
                *self.abandoned_call = false;
            }
            completed = result;
        }
        if !stop.is_cancelled() {
            intents.complete_voice_leave(
                ticket,
                completed.left,
                was_sharing && completed.stream_stopped,
            );
        }
    }
}

type EndingMedia = (
    Option<VoiceSession>,
    Option<mpsc::Receiver<MediaEvent>>,
    BTreeMap<String, VideoReceiver>,
    Option<IntentTicket>,
);

pub(super) fn take_ending_media(
    voice: &mut Option<VoiceSession>,
    events: &mut Option<mpsc::Receiver<MediaEvent>>,
    videos: &mut BTreeMap<String, VideoReceiver>,
    resource_ticket: &mut Option<IntentTicket>,
) -> EndingMedia {
    (
        voice.take(),
        events.take(),
        std::mem::take(videos),
        resource_ticket.take(),
    )
}

pub(super) struct LeaveHintResult {
    pub stream_stopped: bool,
    pub left: bool,
}

struct LogoutConnection(HubConnection);

impl Drop for LogoutConnection {
    fn drop(&mut self) {
        self.0.close();
    }
}

pub(super) async fn close_logout_connection(
    connection: HubConnection,
    stop: &CancellationToken,
    was_sharing: bool,
    was_call: bool,
) -> LeaveHintResult {
    let connection = LogoutConnection(connection);
    send_logout_hints(stop, was_sharing, was_call, |target| {
        let connection = &connection.0;
        async move { connection.send(target, Vec::new()).await.is_ok() }
    })
    .await
}

pub(super) async fn send_logout_hints<F: Future<Output = bool>>(
    stop: &CancellationToken,
    was_sharing: bool,
    was_call: bool,
    mut send: impl FnMut(&'static str) -> F,
) -> LeaveHintResult {
    let mut result = LeaveHintResult {
        stream_stopped: !was_sharing,
        left: !was_call,
    };
    if was_sharing {
        result.stream_stopped = tokio::select! {
            biased;
            _ = stop.cancelled() => false,
            sent = tokio::time::timeout(Duration::from_millis(250), send("StopStream")) => matches!(sent, Ok(true)),
        };
    }
    if was_call {
        result.left = tokio::select! {
            biased;
            _ = stop.cancelled() => false,
            sent = tokio::time::timeout(Duration::from_millis(750), send("EndCall")) => matches!(sent, Ok(true)),
        };
    }
    result
}

pub(super) async fn send_leave_hints<F: Future<Output = bool>>(
    intents: &CriticalIntents,
    ticket: IntentTicket,
    stop: &CancellationToken,
    was_sharing: bool,
    was_call: bool,
    mut send: impl FnMut(&'static str) -> F,
) -> LeaveHintResult {
    let mut result = LeaveHintResult {
        stream_stopped: !was_sharing,
        left: false,
    };
    if was_sharing && was_call {
        result.stream_stopped = tokio::select! {
            biased;
            _ = stop.cancelled() => false,
            sent = intents.run(ticket, IntentScope::Voice, tokio::time::timeout(Duration::from_millis(250), send("StopStream"))) => matches!(sent, Some(Ok(true))),
        };
    }
    let target = if was_call { "EndCall" } else { "LeaveChannel" };
    let timeout = if was_call { Duration::from_millis(750) } else { Duration::from_secs(9) };
    result.left = tokio::select! {
        biased;
        _ = stop.cancelled() => false,
        sent = intents.run(ticket, IntentScope::Voice, tokio::time::timeout(timeout, send(target))) => matches!(sent, Some(Ok(true))),
    };
    if !was_call { result.stream_stopped = !was_sharing || result.left; }
    result
}
