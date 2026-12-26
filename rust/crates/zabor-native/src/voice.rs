use crate::audio_mix::AudioControls;
use crate::audio_playback::AudioPlayback;
#[cfg(windows)]
use crate::audio_runtime::{SharedAudio, VoiceLease};
use crate::auth::User;
#[cfg(windows)]
use crate::camera::CameraCapture;
use crate::hub::{HubConnection, HubError};
use crate::media::PeerLifetime;
use crate::media::{IceServerSettings, MediaEngine, MediaError, MediaEvent};
#[cfg(windows)]
use crate::native_audio::NativeAudio;
use crate::screen::{capture_format, ScreenCapture, ScreenSource};
#[cfg(windows)]
use crate::stream_audio::StreamAudioCapture;
use libwebrtc::audio_track::RtcAudioTrack;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::{atomic::Ordering, Arc};
use std::time::Duration;
use tokio::sync::mpsc;

mod stream_delivery;
use stream_delivery::StreamRoutes;
#[cfg(windows)]
mod remote_control;
#[cfg(windows)]
use remote_control::RemoteControl;
#[cfg(windows)]
pub use remote_control::{ControlTarget, RemoteControlView};

#[derive(Deserialize)]
pub struct ChannelMembership {
    pub users: Vec<User>,
}

enum ShareCapture {
    Desktop(ScreenCapture),
    #[cfg(windows)]
    Camera(CameraCapture),
}

impl ShareCapture {
    fn source(&self) -> libwebrtc::video_source::native::NativeVideoSource {
        match self {
            Self::Desktop(capture) => capture.source.clone(),
            #[cfg(windows)]
            Self::Camera(capture) => capture.source.clone(),
        }
    }

    fn is_live(&self) -> bool {
        match self {
            Self::Desktop(capture) => capture.is_live(),
            #[cfg(windows)]
            Self::Camera(capture) => capture.is_live(),
        }
    }

    fn failed(&self) -> bool {
        match self {
            Self::Desktop(capture) => capture.failed(),
            #[cfg(windows)]
            Self::Camera(capture) => capture.failed(),
        }
    }
}

struct ScreenShare {
    capture: ShareCapture,
    quality: String,
    #[cfg(windows)]
    audio: Option<StreamAudioCapture>,
    #[cfg(windows)]
    resources: Option<ShareResources>,
}

#[cfg(windows)]
mod stream_cleanup;
#[cfg(windows)]
pub use stream_cleanup::StreamCleanupLease;
#[cfg(windows)]
use stream_cleanup::StreamCleanupOwner;

#[cfg(windows)]
struct ShareResources {
    cleanup: Arc<crate::audio_runtime::AudioCleanup>,
    retirement: Option<crate::audio_runtime::AudioCleanupTask>,
    owned_retirement: Option<crate::audio_runtime::AudioCleanupTask>,
    runtime: tokio::runtime::Handle,
}

#[cfg(windows)]
impl ShareResources {
    fn new(runtime: &SharedAudio<NativeAudio>, owner: &StreamCleanupOwner) -> Result<Self, MediaError> {
        Ok(Self {
            cleanup: Arc::new(crate::audio_runtime::AudioCleanup::default()),
            retirement: Some(runtime.cleanup_tracker().prepare_task().map_err(|_| MediaError::Backend)?),
            owned_retirement: Some(owner.cleanup.prepare_task().map_err(|_| MediaError::Backend)?),
            runtime: tokio::runtime::Handle::current(),
        })
    }
}

#[cfg(windows)]
impl Drop for ShareResources {
    fn drop(&mut self) {
        let cleanup = self.cleanup.clone();
        let runtime = self.runtime.clone();
        let sealed = cleanup.seal().is_ok();
        let _runtime = self.runtime.enter();
        if let Some(retirement) = self.retirement.take() {
            retirement.spawn_blocking_result_retained(self.owned_retirement.take().unwrap(), move || {
                let result = runtime.block_on(cleanup.wait());
                if sealed { result } else { Err(crate::audio_runtime::AudioCleanupError::Incomplete) }
            });
        }
    }
}

pub enum StreamOperation {
    Desktop { source: ScreenSource, quality: String, include_audio: bool, allow_control: bool },
    Camera { device: String },
    Stop,
    Focus { peer: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamCompletion {
    Started,
    Stopped,
    Focused,
}

pub struct VoiceSession {
    engine: MediaEngine,
    local_id: String,
    peers: BTreeSet<String>,
    channel_offers: BTreeSet<String>,
    pub channel: Option<String>,
    pub call_peer: Option<String>,
    relay_only: bool,
    capture: Option<ScreenShare>,
    #[cfg(windows)]
    retiring_share: Option<Arc<crate::audio_runtime::AudioCleanup>>,
    #[cfg(windows)]
    stream_cleanup: Arc<StreamCleanupOwner>,
    controls: Arc<AudioControls>,
    #[cfg(windows)]
    audio_runtime: Arc<SharedAudio<NativeAudio>>,
    #[cfg(windows)]
    audio: Option<VoiceLease<NativeAudio>>,
    playback: Option<AudioPlayback>,
    streams: StreamRoutes,
    #[cfg(windows)]
    remote: RemoteControl,
    ull_tx_stop: Option<tokio_util::sync::CancellationToken>,
    ull_tx_thread: Option<std::thread::JoinHandle<()>>,
}

impl VoiceSession {
    pub async fn new(
        hub: &HubConnection,
        user: &User,
        relay_only: bool,
        controls: Arc<AudioControls>,
        #[cfg(windows)] audio_runtime: Arc<SharedAudio<NativeAudio>>,
    ) -> Result<(Self, mpsc::Receiver<MediaEvent>), MediaError> {
        let local_id = user.id.clone();
        let (mut engine, events) = MediaEngine::new(local_id.clone());
        engine.bind_voice_audio_controls(controls.clone());
        let settings = hub
            .invoke("GetIceServers", vec![], Duration::from_secs(15))
            .await
            .map_err(|_| MediaError::Backend)?;
        let servers: Vec<IceServerSettings> =
            serde_json::from_value(settings["iceServers"].clone())
                .map_err(|_| MediaError::Backend)?;
        if relay_only
            && !servers.iter().any(|server| {
                server
                    .urls
                    .iter()
                    .any(|url| url.starts_with("turn:") || url.starts_with("turns:"))
            })
        {
            return Err(MediaError::Backend);
        }
        engine.configure_ice(servers, relay_only)?;
        Ok((
            Self {
                engine,
                local_id,
                peers: BTreeSet::new(),
                channel_offers: BTreeSet::new(),
                channel: None,
                call_peer: None,
                relay_only,
                capture: None,
                #[cfg(windows)]
                retiring_share: None,
                #[cfg(windows)]
                stream_cleanup: Arc::new(StreamCleanupOwner::default()),
                controls,
                #[cfg(windows)]
                audio_runtime,
                #[cfg(windows)]
                audio: None,
                playback: None,
                streams: StreamRoutes::default(),
                #[cfg(windows)]
                remote: RemoteControl::default(),
                ull_tx_stop: None,
                ull_tx_thread: None,
            },
            events,
        ))
    }

    pub async fn join(
        &mut self,
        hub: &HubConnection,
        channel: &str,
    ) -> Result<Vec<User>, MediaError> {
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Voice,
            "join_start",
            "channel_join",
        );
        tokio::select! {
            biased;
            _ = hub.disconnected() => {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Voice,
                    "join_err",
                    "hub_disconnected",
                );
                return Err(MediaError::Backend);
            }
            audio = tokio::time::timeout(Duration::from_secs(15), self.start_audio()) => {
                match audio {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Voice,
                            "join_err",
                            &format!("audio={error:?}"),
                        );
                        return Err(error);
                    }
                    Err(_) => {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Voice,
                            "join_err",
                            "audio_timeout",
                        );
                        return Err(MediaError::Microphone);
                    }
                }
            }
        }
        self.engine.set_muted(self.controls.effectively_muted());
        self.engine
            .set_deafened(self.controls.effectively_deafened());
        let switching = self
            .channel
            .as_deref()
            .is_some_and(|previous| previous != channel);
        if switching && self.capture.is_some() {
            #[cfg(windows)]
            let stopped = self.stream_operation(hub, StreamOperation::Stop).await;
            #[cfg(not(windows))]
            let stopped: Result<StreamCompletion, MediaError> = Err(MediaError::Backend);
            if stopped.is_err() {
                self.stop_share(hub).await;
            }
        }
        let value = match hub
            .invoke(
                "JoinChannel",
                vec![json!({"channelId":channel})],
                Duration::from_secs(20),
            )
            .await
        {
            Ok(value) => value,
            Err(error) => {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Voice,
                    "join_err",
                    &format!("invoke={error:?}"),
                );
                if matches!(error, HubError::Protocol) {
                    hub.close();
                } else if matches!(error, HubError::Timeout) && hub.is_connected() {
                    let _ = hub.send("LeaveChannel", Vec::new()).await;
                }
                return Err(MediaError::Backend);
            }
        };
        if value.is_null() {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Voice,
                "join_err",
                "channel_full",
            );
            return Err(MediaError::ChannelFull);
        }
        let Ok(membership) = serde_json::from_value::<ChannelMembership>(value) else {
            hub.close();
            return Err(MediaError::Backend);
        };
        if !membership.users.iter().any(|user| user.id == self.local_id) {
            hub.close();
            return Err(MediaError::Backend);
        }
        #[cfg(windows)]
        if self.audio.as_ref().is_some_and(|audio| !audio.activate()) {
            if hub.send("LeaveChannel", Vec::new()).await.is_err() {
                hub.close();
            }
            return Err(MediaError::Microphone);
        }
        if self.channel.as_deref().is_some_and(|previous| previous != channel) {
            #[cfg(windows)]
            self.revoke_remote_control();
            self.reset_stream_routes();
            self.clear_stream_focus_offline();
            self.engine.authorize_peers(Vec::<String>::new());
            self.peers.clear();
            self.channel_offers.clear();
            self.capture = None;
            let _ = self.engine.set_stream_audio(None);
            let _ = self.engine.set_video(None);
            if let Some(playback) = &mut self.playback { playback.clear(); }
            #[cfg(windows)]
            {
                self.retiring_share = None;
                self.stream_cleanup = Arc::new(StreamCleanupOwner::default());
            }
        }
        self.channel = Some(channel.to_owned());
        self.call_peer = None;
        let previous = self.peers.clone();
        self.peers = membership
            .users
            .iter()
            .filter(|user| user.id != self.local_id)
            .map(|user| user.id.clone())
            .collect();
        self.engine.authorize_peers(self.peers.iter().cloned());
        self.stream_members(&membership.users);
        self.channel_offers.retain(|id| self.peers.contains(id));
        self.channel_offers.extend(self.peers.difference(&previous).cloned());
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Voice,
            "join_ok",
            &format!("users={}", membership.users.len()),
        );
        Ok(membership.users)
    }

    pub async fn leave(&mut self, hub: &HubConnection) {
        let was_call = self.call_peer.take().is_some();
        let was_sharing = self.capture.is_some();
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Voice,
            "leave",
            &format!("call={was_call} sharing={was_sharing}"),
        );
        self.capture = None;
        self.stop_audio();
        self.engine.close();
        self.streams = StreamRoutes::default();
        self.peers.clear();
        self.channel_offers.clear();
        self.channel = None;
        if was_sharing {
            let _ = hub.send("StopStream", Vec::new()).await;
        }
        let _ = hub
            .invoke(
                if was_call { "EndCall" } else { "LeaveChannel" },
                vec![],
                Duration::from_secs(5),
            )
            .await;
    }

    pub async fn rejoin(&mut self, hub: &HubConnection) -> Result<Vec<User>, MediaError> {
        let channel = self.channel.clone().ok_or(MediaError::Backend)?;
        let settings = hub
            .invoke("GetIceServers", Vec::new(), Duration::from_secs(5))
            .await
            .map_err(|_| MediaError::Backend)?;
        let servers = serde_json::from_value(settings["iceServers"].clone())
            .map_err(|_| MediaError::Backend)?;
        self.engine.configure_ice(servers, self.relay_only)?;
        self.reset_stream_routes();
        self.peers.clear();
        self.channel_offers.clear();
        self.engine.authorize_peers(Vec::<String>::new());
        let result = self.join(hub, &channel).await;
        match &result {
            Ok(users) => crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Voice,
                "rejoin_ok",
                &format!("users={}", users.len()),
            ),
            Err(error) => crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Voice,
                "rejoin_err",
                &format!("{error:?}"),
            ),
        }
        result
    }

    pub async fn prepare_call(&mut self, peer: &str) -> Result<(), MediaError> {
        self.start_audio().await?;
        self.engine.set_muted(self.controls.effectively_muted());
        self.engine
            .set_deafened(self.controls.effectively_deafened());
        self.channel = None;
        self.call_peer = Some(peer.into());
        self.peers = [peer.to_owned()].into_iter().collect();
        self.channel_offers.clear();
        self.engine.authorize_peers(self.peers.iter().cloned());
        #[cfg(windows)]
        if let Some(audio) = &self.audio {
            if !audio.activate() {
                return Err(MediaError::Microphone);
            }
        }
        Ok(())
    }

    pub async fn connect_call(
        &mut self,
        hub: &HubConnection,
        peer: &str,
    ) -> Result<(), MediaError> {
        if self.call_peer.as_deref() != Some(peer) {
            return Err(MediaError::UnauthorizedPeer);
        }
        let offer = self.engine.offer(peer, false).await?;
        hub.send("SendWebRTCOffer", vec![json!(peer), json!(offer)])
            .await
            .map_err(|_| MediaError::Backend)
    }

    pub async fn renegotiate(&mut self, hub: &HubConnection, peer: &str) -> Result<(), MediaError> {
        if !self.peers.contains(peer) {
            return Ok(());
        }
        if let Some(offer) = self.engine.offer_when_stable(peer).await? {
            hub.send("SendWebRTCOffer", vec![json!(peer), json!(offer)])
                .await
                .map_err(|_| MediaError::Backend)?;
        }
        Ok(())
    }

    pub(crate) async fn offer_next_channel_peer(&mut self, hub: &HubConnection) {
        let Some(peer) = self.channel_offers.pop_first() else { return; };
        if self.channel.is_some() && !matches!(
            tokio::time::timeout(Duration::from_secs(3), self.renegotiate(hub, &peer)).await,
            Ok(Ok(()))
        ) {
            self.engine.disconnect_peer(&peer);
        }
    }

    pub async fn resume_call(
        &mut self,
        hub: &HubConnection,
        peer: &str,
        servers: Vec<IceServerSettings>,
    ) -> Result<(), MediaError> {
        if self.call_peer.as_deref() != Some(peer) || !self.peers.contains(peer) {
            return Err(MediaError::UnauthorizedPeer);
        }
        if self.relay_only
            && !servers.iter().any(|server| {
                server
                    .urls
                    .iter()
                    .any(|url| url.starts_with("turn:") || url.starts_with("turns:"))
            })
        {
            return Err(MediaError::Backend);
        }
        self.engine.configure_ice(servers, self.relay_only)?;
        self.reset_stream_routes();
        self.engine.disconnect_peer(peer);
        if let Some(playback) = self.playback.as_mut() {
            playback.retain_alive();
        }
        let offer = self.engine.offer(peer, true).await?;
        hub.send("SendWebRTCOffer", vec![json!(peer), json!(offer)])
            .await
            .map_err(|_| MediaError::Backend)
    }

    pub async fn start_share(
        &mut self,
        hub: &HubConnection,
        source: ScreenSource,
        quality: &str,
        include_audio: bool,
    ) -> Result<(), MediaError> {
        self.start_share_with_control(hub, source, quality, include_audio, false)
            .await
    }

    pub async fn start_share_with_control(
        &mut self,
        hub: &HubConnection,
        source: ScreenSource,
        quality: &str,
        include_audio: bool,
        allow_control: bool,
    ) -> Result<(), MediaError> {
        let (width, height, fps) = capture_format(quality)?;
        #[cfg(windows)]
        let audio_source = source.clone();
        #[cfg(windows)]
        let capture = ScreenCapture::start_with_audio_runtime(
            self.audio_runtime.as_ref(),
            source,
            width,
            height,
            fps,
            !allow_control,
        )
        .await?;
        #[cfg(not(windows))]
        let capture = tokio::task::spawn_blocking(move || {
            ScreenCapture::start(source, width, height, fps, !allow_control)
        })
        .await
        .map_err(|_| MediaError::Backend)??;
        #[cfg(windows)]
        let audio = if include_audio {
            StreamAudioCapture::start(&audio_source, self.audio_runtime.cleanup_tracker())
                .await
                .ok()
        } else {
            None
        };
        #[cfg(not(windows))]
        let _ = include_audio;
        self.announce_prepared_share_with_control(
            hub,
            ScreenShare {
                capture: ShareCapture::Desktop(capture),
                quality: quality.to_owned(),
                #[cfg(windows)]
                audio,
                #[cfg(windows)]
                resources: None,
            },
            allow_control,
        )
        .await
    }

    #[cfg(windows)]
    pub async fn start_camera_share(
        &mut self,
        hub: &HubConnection,
        device: String,
    ) -> Result<(), MediaError> {
        let capture = CameraCapture::start(device, self.audio_runtime.cleanup_tracker()).await?;
        self.announce_share(hub, ShareCapture::Camera(capture), "camera")
            .await
    }

    async fn announce_share(
        &mut self,
        hub: &HubConnection,
        capture: ShareCapture,
        quality: &str,
    ) -> Result<(), MediaError> {
        self.announce_prepared_share(
            hub,
            ScreenShare {
                capture,
                quality: quality.to_owned(),
                #[cfg(windows)]
                audio: None,
                #[cfg(windows)]
                resources: None,
            },
        )
        .await
    }

    async fn announce_prepared_share(
        &mut self,
        hub: &HubConnection,
        share: ScreenShare,
    ) -> Result<(), MediaError> {
        self.announce_prepared_share_with_control(hub, share, false)
            .await
    }

    async fn announce_prepared_share_with_control(
        &mut self,
        hub: &HubConnection,
        mut share: ScreenShare,
        allow_control: bool,
    ) -> Result<(), MediaError> {
        let started = hub
            .invoke(
                "StartStream",
                vec![json!(share.quality)],
                Duration::from_secs(10),
            )
            .await
            .map_err(|error| {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "start_stream_invoke_err",
                    &format!("quality={} rc={allow_control} err={error:?}", share.quality),
                );
                MediaError::Backend
            })?;
        if started != true {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Stream,
                "start_stream_invoke_err",
                &format!("quality={} rc={allow_control} rejected=true", share.quality),
            );
            return Err(MediaError::Backend);
        }
        #[cfg(windows)]
        self.reset_remote_control();
        if let Err(error) = self
            .engine
            .set_video_with_quality(share.capture.source(), &share.quality)
        {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Stream,
                "set_video_err",
                &format!("quality={} rc={allow_control} err={error:?}", share.quality),
            );
            let _ = self.engine.set_video(None);
            let _ = hub.send("StopStream", Vec::new()).await;
            return Err(error);
        }
        #[cfg(windows)]
        if self
            .engine
            .set_stream_audio(share.audio.as_ref().map(|audio| audio.source.clone()))
            .is_err()
        {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Audio,
                "stream_audio_attach_err",
                &format!("quality={}", share.quality),
            );
            let _ = self.engine.set_stream_audio(None);
            share.audio = None;
        }
        let rc_allowed = allow_control && share.quality != "camera";
        self.engine.set_remote_control_allowed(rc_allowed);
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Stream,
            "rc_allowed",
            &format!("allow={rc_allowed} quality={} peers={}", share.quality, self.peers.len()),
        );
        #[cfg(windows)]
        {
            self.remote.allowed = rc_allowed;
            self.remote.revoked = false;
        }
        self.capture = Some(share);
        let peer_count = self.peers.len();
        for peer in self.peers.clone() {
            if let Err(error) = self.renegotiate(hub, &peer).await {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "renegotiate_err",
                    &format!("rc={rc_allowed} peers={peer_count} err={error:?}"),
                );
                return Err(error);
            }
        }
        Ok(())
    }

    pub async fn restore_share(&self, hub: &HubConnection) -> Result<bool, MediaError> {
        let Some(share) = self.capture.as_ref().filter(|share| {
            share.capture.is_live()
                && self.engine.has_live_video()
                && (self.channel.is_some() || self.call_peer.is_some())
        }) else {
            return Ok(false);
        };
        let started = hub
            .invoke(
                "StartStream",
                vec![json!(share.quality)],
                Duration::from_secs(10),
            )
            .await
            .map_err(|_| MediaError::Backend)?;
        if started != true {
            return Err(MediaError::Backend);
        }
        Ok(share.capture.is_live() && self.engine.has_live_video())
    }

    #[cfg(windows)]
    pub async fn stream_operation(&mut self, hub: &HubConnection, operation: StreamOperation) -> Result<StreamCompletion, MediaError> {
        if let Some(cleanup) = &self.retiring_share {
            cleanup.wait().await.map_err(|_| MediaError::Backend)?;
            self.retiring_share = None;
        }
        match operation {
            StreamOperation::Stop => {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "op_start",
                    "kind=stop",
                );
                let cleanup = self.capture.as_ref().and_then(|share| share.resources.as_ref()).map(|resources| resources.cleanup.clone());
                if self.capture.is_some() && cleanup.is_none() { return Err(MediaError::Backend); }
                self.revoke_remote_control();
                self.stop_local_stream_route();
                let audio = self.engine.set_stream_audio(None);
                let video = self.engine.set_video(None);
                self.retiring_share = cleanup.clone();
                self.capture = None;
                let stopped = hub.invoke("StopStream", Vec::new(), Duration::from_secs(10)).await;
                if let Some(cleanup) = cleanup { cleanup.wait().await.map_err(|_| MediaError::Backend)?; }
                self.retiring_share = None;
                audio?;
                video?;
                let stopped = stopped.map_err(|_| MediaError::Backend)?;
                if !stopped.is_null() && stopped != true { return Err(MediaError::Backend); }
                for peer in self.peers.clone() { self.renegotiate(hub, &peer).await?; }
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "op_ok",
                    "completion=stopped",
                );
                Ok(StreamCompletion::Stopped)
            }
            StreamOperation::Focus { peer } => {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "op_start",
                    &format!("kind=focus has_peer={}", peer.is_some()),
                );
                if peer.as_ref().is_some_and(|peer| !self.peers.contains(peer)) { return Err(MediaError::UnauthorizedPeer); }
                self.set_stream_focus(hub, peer).await?;
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "op_ok",
                    "completion=focused",
                );
                Ok(StreamCompletion::Focused)
            }
            operation => {
                if self.capture.is_some() || (self.channel.is_none() && self.call_peer.is_none()) {
                    crate::flight_recorder::global().record(
                        crate::flight_recorder::DiagnosticEventKind::Stream,
                        "capture_prepare_err",
                        &format!("active={} in_voice={}", self.capture.is_some(), self.channel.is_some() || self.call_peer.is_some()),
                    );
                    return Err(MediaError::Backend);
                }
                match &operation {
                    StreamOperation::Desktop { quality, include_audio, allow_control, .. } => {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Stream,
                            "op_start",
                            &format!("kind=desktop quality={quality} audio={include_audio} rc={allow_control}"),
                        );
                    }
                    StreamOperation::Camera { .. } => {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Stream,
                            "op_start",
                            "kind=camera quality=camera audio=false rc=false",
                        );
                    }
                    _ => {}
                }
                let resources = ShareResources::new(self.audio_runtime.as_ref(), self.stream_cleanup.as_ref())?;
                let cleanup = resources.cleanup.clone();
                let prepared = async { Ok::<_, MediaError>(match operation {
                    StreamOperation::Desktop { source, quality, include_audio, allow_control } => {
                        let (width, height, fps) = capture_format(&quality)?;
                        let capture = ScreenCapture::start_with_cleanup(cleanup.clone(), source.clone(), width, height, fps, !allow_control).await?;
                        let audio = if include_audio { Some(StreamAudioCapture::start(&source, cleanup.clone()).await?) } else { None };
                        (ScreenShare { capture: ShareCapture::Desktop(capture), quality, audio, resources: Some(resources) }, allow_control)
                    }
                    StreamOperation::Camera { device } => {
                        if device.is_empty() || device.len() > 4096 || device.chars().any(char::is_control) { return Err(MediaError::Backend); }
                        let capture = CameraCapture::start(device, cleanup.clone()).await?;
                        (ScreenShare { capture: ShareCapture::Camera(capture), quality: "camera".into(), audio: None, resources: Some(resources) }, false)
                    }
                    _ => return Err(MediaError::Backend),
                }) }.await;
                let prepared = match prepared {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        crate::flight_recorder::global().record(
                            crate::flight_recorder::DiagnosticEventKind::Stream,
                            "capture_prepare_err",
                            &format!("{error:?}"),
                        );
                        self.retiring_share = Some(cleanup.clone());
                        cleanup.wait().await.map_err(|_| MediaError::Backend)?;
                        self.retiring_share = None;
                        return Err(error);
                    }
                };
                let required_audio = prepared.0.audio.is_some();
                let result = self.announce_prepared_share_with_control(hub, prepared.0, prepared.1).await;
                let result = if result.is_ok() && required_audio && !self.engine.has_live_stream_audio() { Err(MediaError::Backend) } else { result };
                if let Err(error) = result {
                    crate::flight_recorder::global().record(
                        crate::flight_recorder::DiagnosticEventKind::Stream,
                        "announce_err",
                        &format!("{error:?}"),
                    );
                    self.retiring_share = Some(cleanup.clone());
                    if self.capture.is_some() { self.stream_operation_stop_failed(hub).await; }
                    cleanup.wait().await.map_err(|_| MediaError::Backend)?;
                    self.retiring_share = None;
                    return Err(error);
                }
                if !self.capture.as_ref().is_some_and(|share| share.capture.is_live()) || !self.engine.has_live_video() {
                    crate::flight_recorder::global().record(
                        crate::flight_recorder::DiagnosticEventKind::Stream,
                        "not_live_err",
                        &format!("capture_live={} video_live={}", self.capture.as_ref().is_some_and(|share| share.capture.is_live()), self.engine.has_live_video()),
                    );
                    self.retiring_share = Some(cleanup.clone());
                    self.stream_operation_stop_failed(hub).await;
                    cleanup.wait().await.map_err(|_| MediaError::Backend)?;
                    self.retiring_share = None;
                    return Err(MediaError::Backend);
                }
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "op_ok",
                    "completion=started",
                );
                Ok(StreamCompletion::Started)
            }
        }
    }

    #[cfg(windows)]
    pub async fn stop_share_offline(&mut self) -> Result<StreamCompletion, MediaError> {
        if let Some(cleanup) = &self.retiring_share {
            cleanup.wait().await.map_err(|_| MediaError::Backend)?;
            self.retiring_share = None;
        }
        let cleanup = self
            .capture
            .as_ref()
            .and_then(|share| share.resources.as_ref())
            .map(|resources| resources.cleanup.clone());
        if self.capture.is_some() && cleanup.is_none() {
            return Err(MediaError::Backend);
        }
        self.revoke_remote_control();
        self.stop_local_stream_route();
        let audio = self.engine.set_stream_audio(None);
        let video = self.engine.set_video(None);
        self.retiring_share = cleanup.clone();
        self.capture = None;
        if let Some(cleanup) = cleanup {
            cleanup.wait().await.map_err(|_| MediaError::Backend)?;
        }
        self.retiring_share = None;
        audio?;
        video?;
        Ok(StreamCompletion::Stopped)
    }

    #[cfg(windows)]
    async fn stream_operation_stop_failed(&mut self, hub: &HubConnection) {
        self.revoke_remote_control();
        self.stop_local_stream_route();
        let _ = self.engine.set_stream_audio(None);
        let _ = self.engine.set_video(None);
        self.capture = None;
        let _ = hub.invoke("StopStream", Vec::new(), Duration::from_secs(10)).await;
    }

    pub async fn stop_share(&mut self, hub: &HubConnection) {
        #[cfg(windows)]
        self.revoke_remote_control();
        self.stop_local_stream_route();
        self.capture = None;
        let _ = self.engine.set_stream_audio(None);
        let _ = self.engine.set_video(None);
        let _ = hub.send("StopStream", Vec::new()).await;
        for peer in self.peers.clone() {
            let _ = self.renegotiate(hub, &peer).await;
        }
    }

    pub fn share_failed(&self) -> bool {
        self.capture
            .as_ref()
            .is_some_and(|share| share.capture.failed())
    }
    pub fn is_sharing(&self) -> bool {
        self.capture.is_some()
    }

    pub fn stream_owner(&self) -> &str {
        &self.local_id
    }

    #[cfg(windows)]
    pub fn stream_cleanup_lease(&self) -> StreamCleanupLease { self.stream_cleanup.lease() }

    #[cfg(all(test, windows))]
    pub(crate) fn retain_stream_fixture_cleanup(&mut self, cleanup: Arc<crate::audio_runtime::AudioCleanup>) {
        self.retiring_share = Some(cleanup);
    }

    #[cfg(all(test, windows))]
    pub(crate) fn retain_stream_fixture_capture(&mut self, source: libwebrtc::video_source::native::NativeVideoSource) -> Result<(), MediaError> {
        let resources = ShareResources::new(self.audio_runtime.as_ref(), self.stream_cleanup.as_ref())?;
        let (mut capture, _, _) = ScreenCapture::synthetic();
        capture.source = source;
        self.engine.set_video_with_quality(capture.source.clone(), "low")?;
        self.capture = Some(ScreenShare { capture: ShareCapture::Desktop(capture), quality: "low".into(), audio: None, resources: Some(resources) });
        Ok(())
    }

    pub fn local_stream_presentation(&self) -> Option<(libwebrtc::video_track::RtcVideoTrack, PeerLifetime)> {
        self.capture.as_ref().filter(|share| share.capture.is_live())?;
        self.engine.local_video_presentation()
    }

    pub fn check_share_audio(&mut self) {
        #[cfg(windows)]
        if let Some(share) = self.capture.as_mut().filter(|share| {
            share
                .audio
                .as_ref()
                .is_some_and(|audio| !audio.is_live() || !self.engine.has_live_stream_audio())
        }) {
            share.audio = None;
            self.engine.remove_sfu_audio();
            let _ = self.engine.set_stream_audio(None);
        }
    }

    pub fn focus_stream_audio(&self, peer: Option<String>) {
        #[cfg(windows)]
        if let Some(audio) = self.audio.as_ref().and_then(VoiceLease::device) {
            audio
                .mixer
                .focus(peer.filter(|peer| self.peers.contains(peer)));
        }
        #[cfg(not(windows))]
        let _ = peer;
    }

    pub fn clear_stream_focus_offline(&mut self) {
        self.streams.focus = None;
        self.focus_stream_audio(None);
    }

    pub fn has_peer(&self, peer: &str) -> bool {
        self.peers.contains(peer)
    }

    async fn start_audio(&mut self) -> Result<(), MediaError> {
        #[cfg(windows)]
        {
            if self.audio.is_some() {
                return Ok(());
            }
            let audio = self.audio_runtime.voice().await.map_err(|error| {
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Audio,
                    "start_audio_err",
                    &format!("{error:?}"),
                );
                error
            })?;
            let device = audio.device().ok_or(MediaError::Microphone)?;
            self.engine.attach_audio_source(device.source.clone())?;
            self.engine.attach_ull_mixer(device.mixer.clone());
            crate::files::set_ull_file_pacing(self.controls.ultra_low_latency());
            self.controls
                .ull_tx_active
                .store(self.controls.ultra_low_latency(), Ordering::Release);
            if self.ull_tx_thread.is_none() {
                let (tx, mut rx) = rtrb::RingBuffer::<f32>::new(4800);
                let stop = tokio_util::sync::CancellationToken::new();
                let worker_stop = stop.clone();
                let peers = self.engine.ull_tx_peers();
                let controls = self.controls.clone();
                let handle = std::thread::Builder::new()
                    .name("zabor-ull-tx".into())
                    .spawn(move || {
                        #[cfg(windows)]
                        let _mmcss = zabor_desktop_platform::mmcss::MmcssGuard::pro_audio();
                        let Some(encoder) = crate::media::ultra_voice::OpusUllEncoder::new(72_000)
                        else {
                            return;
                        };
                        let mut accum = [0.0_f32; 480];
                        let mut accum_len = 0usize;
                        let mut encoded_buf = [0u8; 512];
                        while !worker_stop.is_cancelled() {
                            let active = controls.ultra_low_latency();
                            controls.ull_tx_active.store(active, Ordering::Release);
                            crate::files::set_ull_file_pacing(active);
                            if !active {
                                while rx.pop().is_ok() {}
                                accum_len = 0;
                                controls
                                    .ull_tx_all_peers_ready
                                    .store(false, Ordering::Release);
                                controls.set_transport_mode(zabor_core::TransportMode::Rtp10ms);
                                controls
                                    .diagnostics_ull_tx_frame_samples
                                    .store(0, Ordering::Release);
                                controls
                                    .diagnostics_ull_tx_queue_samples
                                    .store(0, Ordering::Release);
                                controls
                                    .diagnostics_ull_tx_buffered_bytes
                                    .store(0, Ordering::Release);
                                std::thread::park_timeout(Duration::from_millis(10));
                                continue;
                            }
                            let mut pushed = false;
                            while accum_len < accum.len() {
                                match rx.pop() {
                                    Ok(sample) => {
                                        accum[accum_len] = sample;
                                        accum_len += 1;
                                        pushed = true;
                                    }
                                    Err(_) => break,
                                }
                            }
                            let queued_samples = (accum_len + rx.slots()).min(u32::MAX as usize) as u32;
                            controls
                                .diagnostics_ull_tx_queue_samples
                                .store(queued_samples, Ordering::Release);
                            let snapshot: Vec<_> = match peers.lock() {
                                Ok(mut list) => {
                                    list.retain(|h| h.lifetime.is_alive());
                                    list.clone()
                                }
                                Err(_) => Vec::new(),
                            };
                            let target_cadence = snapshot
                                .iter()
                                .map(|h| h.current_cadence())
                                .max_by_key(|c| c.samples_48k())
                                .unwrap_or(zabor_dsp::jitter::FrameCadence::Ms2_5);
                            let target_frame = target_cadence.samples_48k();
                            controls
                                .diagnostics_ull_tx_frame_samples
                                .store(target_frame as u32, Ordering::Release);
                            if accum_len >= target_frame {
                                let now = std::time::Instant::now();
                                let epoch =
                                    controls.capture_epoch.load(Ordering::Acquire) as u16;
                                let mut mode = zabor_core::TransportMode::Rtp10ms;
                                let mut max_buffered = 0u64;
                                let mut encode_us = 0u32;
                                let mut all_ready = !snapshot.is_empty();
                                let encoded_len = if snapshot.is_empty() {
                                    None
                                } else {
                                    let encode_started = std::time::Instant::now();
                                    let len = encoder.encode(
                                        &accum[..target_frame],
                                        target_cadence,
                                        &mut encoded_buf,
                                    );
                                    encode_us = encode_started
                                        .elapsed()
                                        .as_micros()
                                        .min(u128::from(u32::MAX)) as u32;
                                    len
                                };
                                for peer in &snapshot {
                                    let outcome = match encoded_len {
                                        Some(len) => peer.send_encoded(
                                            target_cadence,
                                            &encoded_buf[..len],
                                            epoch,
                                            now,
                                        ),
                                        None => crate::media::ultra_voice::UllSendOutcome {
                                            decision: crate::media::ultra_voice::CadenceDecision::Drop,
                                            buffered_bytes: 0,
                                        },
                                    };
                                    max_buffered = max_buffered.max(outcome.buffered_bytes);
                                    match outcome.decision {
                                        crate::media::ultra_voice::CadenceDecision::Send(_) => {
                                            controls
                                                .diagnostics_ull_tx_packets_sent
                                                .fetch_add(1, Ordering::Relaxed);
                                            if let Ok(ctrl) = peer.cadence.lock() {
                                                mode = ctrl.transport_mode();
                                            }
                                        }
                                        crate::media::ultra_voice::CadenceDecision::Drop => {
                                            all_ready = false;
                                            controls
                                                .diagnostics_ull_tx_packets_dropped
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                        crate::media::ultra_voice::CadenceDecision::FallbackToRtp => {
                                            all_ready = false;
                                        }
                                    }
                                }
                                controls
                                    .ull_tx_all_peers_ready
                                    .store(all_ready, Ordering::Release);
                                controls
                                    .diagnostics_ull_tx_buffered_bytes
                                    .store(max_buffered, Ordering::Release);
                                if encode_us > 0 {
                                    controls
                                        .diagnostics_ull_tx_encode_us
                                        .store(encode_us, Ordering::Release);
                                }
                                controls.set_transport_mode(mode);
                                let rem = accum_len - target_frame;
                                accum.copy_within(target_frame..accum_len, 0);
                                accum_len = rem;
                            } else if !pushed {
                                std::thread::park_timeout(Duration::from_millis(5));
                            }
                        }
                        controls
                            .ull_tx_all_peers_ready
                            .store(false, Ordering::Release);
                    })
                    .ok();
                if let Some(handle) = handle {
                    let thread = handle.thread().clone();
                    self.controls.install_ull_tx_producer(Some((tx, thread)));
                    self.ull_tx_stop = Some(stop);
                    self.ull_tx_thread = Some(handle);
                } else {
                    self.controls.install_ull_tx_producer(None);
                }
            }
            self.playback = Some(AudioPlayback::with_cleanup(
                device.mixer.clone(),
                self.audio_runtime.cleanup_tracker(),
            ));
            self.audio = Some(audio);
            Ok(())
        }
        #[cfg(not(windows))]
        Err(MediaError::Microphone)
    }

    fn stop_audio(&mut self) {
        crate::files::set_ull_file_pacing(false);
        self.controls.ull_tx_active.store(false, Ordering::Release);
        self.controls
            .ull_tx_all_peers_ready
            .store(false, Ordering::Release);
        if let Some(stop) = self.ull_tx_stop.take() {
            stop.cancel();
        }
        self.controls.install_ull_tx_producer(None);
        if let Some(handle) = self.ull_tx_thread.take() {
            let _ = handle.join();
        }
        #[cfg(windows)]
        self.reset_remote_control();
        #[cfg(windows)]
        if let Some(audio) = &self.audio {
            audio.clear_network_status();
        }
        #[cfg(not(windows))]
        {
            self.controls.speaking.store(false, Ordering::Release);
            self.controls
                .mic_db
                .store((-100.0_f32).to_bits(), Ordering::Release);
        }
        self.playback = None;
        #[cfg(windows)]
        {
            self.audio = None;
        }
    }

    pub(crate) fn original_peer(&self, peer: &str) -> Option<PeerLifetime> {
        self.engine
            .peer_lifetime(peer)
            .filter(|lifetime| self.has_original_peer(peer, lifetime))
    }

    #[cfg(windows)]
    pub(crate) fn set_stream_volume(&mut self, peer: &str, lifetime: &PeerLifetime, source_epoch: Option<u64>, volume: u16) -> Result<(), MediaError> {
        if self.original_peer(peer).is_none() || match source_epoch {
            Some(epoch) => self.streams.selected.get(peer) != Some(&Some(epoch)) || !self.engine.sfu_epoch_matches(peer, false, epoch, lifetime),
            None => !self.has_original_peer(peer, lifetime) || self.streams.selected.get(peer).is_some_and(Option::is_some),
        } { return Err(MediaError::UnauthorizedPeer); }
        self.playback.as_mut().ok_or(MediaError::Backend)?.set_stream_volume(peer, lifetime, volume)
    }

    pub(crate) async fn audio_evidence(
        &self,
        peer: &str,
        lifetime: &PeerLifetime,
    ) -> Result<crate::application::account::VoiceEvidence, MediaError> {
        if !self.has_original_peer(peer, lifetime) {
            return Err(MediaError::UnauthorizedPeer);
        }
        let rtp = self.engine.peer_audio_evidence(peer, lifetime).await?;
        if !self.has_original_peer(peer, lifetime) {
            return Err(MediaError::UnauthorizedPeer);
        }
        Ok(crate::application::account::VoiceEvidence {
            id: peer.into(),
            rtp,
            playback: self
                .playback
                .as_ref()
                .and_then(|playback| playback.voice_evidence(peer, lifetime)),
            shared_output: self.playback.as_ref().map(AudioPlayback::output_evidence),
            lifetime: lifetime.clone(),
        })
    }

    pub(crate) fn has_original_peer(&self, peer: &str, lifetime: &PeerLifetime) -> bool {
        self.peers.contains(peer)
            && self
                .engine
                .peer_lifetime(peer)
                .is_some_and(|original| original.is_same(lifetime) && lifetime.is_alive())
    }

    pub fn receive_audio(
        &mut self,
        peer: &str,
        track: RtcAudioTrack,
        lifetime: PeerLifetime,
        stream: bool,
    ) -> Result<(), MediaError> {
        if !self.peers.contains(peer) || (stream && self.stream_stopped(peer)) {
            return Err(MediaError::UnauthorizedPeer);
        }
        let p2p = self
            .engine
            .peer_lifetime(peer)
            .is_some_and(|original| original.is_same(&lifetime) && lifetime.is_alive());
        let sfu = stream
            && self
                .streams
                .selected
                .get(peer)
                .and_then(|epoch| *epoch)
                .is_some_and(|epoch| self.engine.sfu_epoch_matches(peer, false, epoch, &lifetime));
        if !p2p && !sfu {
            return Err(MediaError::UnauthorizedPeer);
        }
        if stream && p2p {
            self.streams
                .p2p_audio
                .insert(peer.into(), (track.clone(), lifetime.clone()));
            if self.streams.selected.get(peer).is_some_and(Option::is_some) {
                return Ok(());
            }
        }
        self.playback
            .as_mut()
            .ok_or(MediaError::Backend)?
            .attach(peer, track, lifetime, stream)
    }

    pub fn audio_failed(&mut self) -> bool {
        if let Some(playback) = &mut self.playback {
            playback.retain_alive();
        }
        let failed = self.controls.processor_failed.load(Ordering::Acquire);
        #[cfg(windows)]
        let failed = failed || self.audio.as_ref().is_some_and(VoiceLease::failed);
        if failed {
            crate::flight_recorder::global().record(
                crate::flight_recorder::DiagnosticEventKind::Audio,
                "audio_failed",
                "processor_or_lease_failed",
            );
        }
        failed
    }

    pub async fn mute(
        &mut self,
        hub: &HubConnection,
        muted: bool,
        deafened: bool,
    ) -> Result<(), MediaError> {
        self.engine.set_muted(self.controls.effectively_muted());
        self.engine
            .set_deafened(self.controls.effectively_deafened());
        hub.send(
            "UpdateUserState",
            vec![json!({"userId":self.local_id,"isMuted":muted,"isDeafened":deafened})],
        )
        .await
        .map_err(|_| MediaError::Backend)
    }

    pub async fn handle(
        &mut self,
        hub: &HubConnection,
        target: &str,
        args: &[Value],
    ) -> Result<(), MediaError> {
        self.handle_stream_signal(hub, target, args).await?;
        let peer = args.first().and_then(Value::as_str);
        let payload = args.get(1).and_then(Value::as_str);
        match target {
            "UserStateChanged" | "UserUpdated" => {
                if let Some(user) = args.first() {
                    if user["userId"]
                        .as_str()
                        .or_else(|| user["UserId"].as_str())
                        .or_else(|| user["id"].as_str())
                        == Some(self.local_id.as_str())
                    {
                        let server_muted = user["isServerMuted"]
                            .as_bool()
                            .or_else(|| user["IsServerMuted"].as_bool())
                            .unwrap_or_else(|| self.controls.server_state().0);
                        let server_deafened = user["isServerDeafened"]
                            .as_bool()
                            .or_else(|| user["IsServerDeafened"].as_bool())
                            .unwrap_or_else(|| self.controls.server_state().1);
                        self.controls
                            .set_server_state(server_muted, server_deafened);
                        self.engine.set_muted(self.controls.effectively_muted());
                        self.engine
                            .set_deafened(self.controls.effectively_deafened());
                    }
                }
            }
            "ChannelDeleted" if self.channel.is_some() && peer == self.channel.as_deref() => {
                self.capture = None;
                self.stop_audio();
                self.engine.close();
                self.peers.clear();
                self.channel_offers.clear();
                self.channel = None;
            }
            "ReceiveWebRTCOffer" | "ReceiveWebRTCAnswer" | "ReceiveIceCandidate" => {
                let (Some(peer), Some(payload)) = (peer, payload) else {
                    return Err(MediaError::InvalidSignal);
                };
                if payload.starts_with("zabor-chat:") {
                    return Ok(());
                }
                if !self.peers.contains(peer) {
                    return Ok(());
                }
                match target {
                    "ReceiveWebRTCOffer" => {
                        if let Some(answer) = self.engine.receive_offer(peer, payload).await? {
                            hub.send("SendWebRTCAnswer", vec![json!(peer), json!(answer)])
                                .await
                                .map_err(|_| MediaError::Backend)?;
                            self.channel_offers.remove(peer);
                        }
                    }
                    "ReceiveWebRTCAnswer" => self.engine.receive_answer(peer, payload).await?,
                    _ => self.engine.receive_ice(peer, payload).await?,
                }
            }
            "UserJoinedChannel" => {
                let user: User = serde_json::from_value(args.first().cloned().unwrap_or_default())
                    .map_err(|_| MediaError::InvalidSignal)?;
                if self.channel.is_some()
                    && args.get(1).and_then(Value::as_str) == self.channel.as_deref()
                    && !user.id.is_empty()
                    && user.id != self.local_id
                    && self.peers.insert(user.id.clone())
                {
                    self.engine.authorize_peers(self.peers.iter().cloned());
                    self.channel_offers.insert(user.id);
                }
            }
            "UserLeftChannel" | "UserLeft" | "UserDeleted" => {
                if let Some(peer) = peer {
                    if target != "UserLeftChannel"
                        || (self.channel.is_some()
                            && args.get(1).and_then(Value::as_str) == self.channel.as_deref())
                    {
                        self.peers.remove(peer);
                        self.channel_offers.remove(peer);
                        self.engine.authorize_peers(self.peers.iter().cloned());
                    }
                }
            }
            "SyncFullChannelState" => {
                if let Some(channel) = &self.channel {
                    let state: std::collections::BTreeMap<String, Vec<User>> =
                        serde_json::from_value(args.first().cloned().unwrap_or_default())
                            .map_err(|_| MediaError::InvalidSignal)?;
                    let peers: BTreeSet<String> = state
                        .get(channel)
                        .into_iter()
                        .flatten()
                        .filter(|user| !user.id.is_empty() && user.id != self.local_id)
                        .map(|user| user.id.clone())
                        .collect();
                    self.channel_offers.retain(|id| peers.contains(id));
                    self.channel_offers.extend(peers.difference(&self.peers).cloned());
                    self.peers = peers;
                    self.engine.authorize_peers(self.peers.iter().cloned());
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl Drop for VoiceSession {
    fn drop(&mut self) {
        self.stop_audio();
    }
}

#[cfg(all(test, windows))]
#[path = "voice/stream_tests.rs"]
mod stream_tests;

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::audio_settings::AudioSettings;
    use std::time::Instant;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn unstarted_voice_stop_and_drop_cannot_clear_fresh_owner_network_controls() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let shared = SharedAudio::new(controls.clone(), CancellationToken::new(), |_, _, _| {
            Box::pin(async { panic!("Voice cleanup fixture must not open physical audio") })
        });
        let monitor = shared.monitor(true);
        let generation = shared.demand.reserve().unwrap();
        assert!(shared.demand.activate(generation));
        controls.speaking.store(true, Ordering::Release);
        controls
            .mic_db
            .store((-17.0_f32).to_bits(), Ordering::Release);
        let epoch = controls.capture_epoch.load(Ordering::Acquire);
        let snapshot = shared.mic_test.snapshot(Instant::now());
        let (engine, _events) = MediaEngine::new_data_only("old-owner".into());
        let mut session = VoiceSession {
            engine,
            local_id: "old-owner".into(),
            peers: BTreeSet::new(),
            channel_offers: BTreeSet::new(),
            channel: None,
            call_peer: None,
            relay_only: false,
            capture: None,
            retiring_share: None,
            stream_cleanup: Arc::new(StreamCleanupOwner::default()),
            controls: controls.clone(),
            audio_runtime: shared.clone(),
            audio: None,
            playback: None,
            streams: StreamRoutes::default(),
            remote: RemoteControl::default(),
            ull_tx_stop: None,
            ull_tx_thread: None,
        };
        session.stop_audio();
        drop(session);
        assert_eq!(shared.demand.active(), generation);
        assert!(shared.demand.is_reserved(generation));
        assert_eq!(controls.capture_epoch.load(Ordering::Acquire), epoch);
        assert!(controls.speaking.load(Ordering::Acquire));
        assert_eq!(
            f32::from_bits(controls.mic_db.load(Ordering::Acquire)),
            -17.0
        );
        assert!(monitor.is_current());
        assert_eq!(shared.mic_test.snapshot(Instant::now()), snapshot);
        println!(
            "voice session cleanup audio_lease=false actual_stop_and_drop=true current_generation=true controls_unchanged=true monitor_unchanged=true physical_audio=false"
        );
    }
}
