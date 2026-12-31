use crate::audio_mix::AudioControls;
use libwebrtc::audio_source::native::NativeAudioSource;
use libwebrtc::audio_track::RtcAudioTrack;
use libwebrtc::data_channel::{DataChannel, DataChannelInit};
use libwebrtc::ice_candidate::IceCandidate;
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::peer_connection::{
    AnswerOptions, OfferOptions, PeerConnection, PeerConnectionState, SignalingState,
};
use libwebrtc::peer_connection_factory::{
    native::PeerConnectionFactoryExt, IceServer, IceTransportsType, PeerConnectionFactory,
    RtcConfiguration,
};
use libwebrtc::rtp_parameters::{
    DegradationPreference, Priority, RtpEncodingParameters, RtpParameters,
};
use libwebrtc::rtp_sender::RtpSender;
use libwebrtc::rtp_transceiver::{RtpTransceiverDirection, RtpTransceiverInit};
use libwebrtc::session_description::{SdpType, SessionDescription};
use libwebrtc::video_source::native::NativeVideoSource;
use libwebrtc::video_track::RtcVideoTrack;
use libwebrtc::MediaType;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex, Weak,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

static NEXT_OFFER_EPOCH: AtomicU64 = AtomicU64::new(1);

pub(crate) struct MediaWorkerState {
    failed: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

impl MediaWorkerState {
    pub(crate) fn new(failed: Arc<AtomicBool>, finished: Arc<AtomicBool>) -> Self {
        Self { failed, finished }
    }
}

impl Drop for MediaWorkerState {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.failed.store(true, Ordering::Release);
        }
        self.finished.store(true, Ordering::Release);
    }
}

pub mod adaptive;
pub mod audio_evidence;
mod sfu;
use adaptive::{AdaptiveVideo, VideoProfile, ViewerState};
pub use sfu::{DeliveryMode, StreamDelivery};
pub mod remote_control;
use remote_control::RemoteChannel;
pub use remote_control::{ChannelLease, RemoteControlEvent};
pub mod direct_udp;
pub mod ultra_voice;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("peer is outside the active media session")]
    UnauthorizedPeer,
    #[error("invalid media signaling message")]
    InvalidSignal,
    #[error("native media operation failed")]
    Backend,
    #[error("microphone is unavailable")]
    Microphone,
    #[error("channel is full")]
    ChannelFull,
}

#[derive(Clone)]
pub struct PeerLifetime(Arc<PeerState>);

struct PeerState {
    alive: AtomicBool,
    stop: CancellationToken,
    commit: Mutex<()>,
    stream_audio_mids: Mutex<BTreeSet<String>>,
}

impl PeerLifetime {
    fn new() -> Self {
        Self(Arc::new(PeerState {
            alive: AtomicBool::new(true),
            stop: CancellationToken::new(),
            commit: Mutex::new(()),
            stream_audio_mids: Mutex::new(BTreeSet::new()),
        }))
    }
    #[cfg(test)]
    pub(crate) fn test_alive() -> Self {
        Self::new()
    }
    pub fn is_alive(&self) -> bool {
        self.0.alive.load(Ordering::Acquire)
    }
    pub fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn commit<T>(&self, mut accepted: impl FnMut() -> T) -> Option<T> {
        let _gate = self.0.commit.lock().ok()?;
        self.is_alive().then(&mut accepted)
    }
    pub async fn cancelled(&self) {
        self.0.stop.cancelled().await;
    }
    fn invalidate(&self) {
        {
            let _gate = self
                .0
                .commit
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            self.0.alive.store(false, Ordering::Release);
        }
        self.0.stop.cancel();
    }
}

#[derive(Clone)]
pub enum MediaEvent {
    Ice {
        peer: String,
        payload: String,
        lifetime: PeerLifetime,
    },
    Connection {
        peer: String,
        state: PeerConnectionState,
        lifetime: PeerLifetime,
    },
    Track {
        peer: String,
        track: MediaStreamTrack,
        lifetime: PeerLifetime,
        stream: bool,
    },
    DataChannel {
        peer: String,
        channel: DataChannel,
        lifetime: PeerLifetime,
    },
    Renegotiate {
        peer: String,
        lifetime: PeerLifetime,
    },
    SfuConnection {
        peer: String,
        epoch: u64,
        publisher: bool,
        state: PeerConnectionState,
        lifetime: PeerLifetime,
    },
    SfuTrack {
        peer: String,
        epoch: u64,
        track: MediaStreamTrack,
        lifetime: PeerLifetime,
    },
    StreamVideoReady {
        peer: String,
        epoch: Option<u64>,
        track: RtcVideoTrack,
        lifetime: PeerLifetime,
        lease: crate::video::VideoFrameLease,
    },
    RemoteControl {
        peer: String,
        event: RemoteControlEvent,
        lifetime: PeerLifetime,
        channel: ChannelLease,
    },
}

impl MediaEvent {
    pub fn is_alive(&self) -> bool {
        self.lifetime().is_alive()
    }

    pub fn lifetime(&self) -> &PeerLifetime {
        match self {
            Self::Ice { lifetime, .. }
            | Self::Connection { lifetime, .. }
            | Self::Track { lifetime, .. }
            | Self::DataChannel { lifetime, .. }
            | Self::Renegotiate { lifetime, .. }
            | Self::SfuConnection { lifetime, .. }
            | Self::SfuTrack { lifetime, .. }
            | Self::RemoteControl { lifetime, .. }
            | Self::StreamVideoReady { lifetime, .. } => lifetime,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct IceServerSettings {
    pub urls: Vec<String>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub credential: String,
}

const DEFAULT_STUN_URLS: [&str; 3] = [
    "stun:stun.l.google.com:19302",
    "stun:stun1.l.google.com:19302",
    "stun:stun.cloudflare.com:3478",
];

fn stun_derived_from_turn(url: &str) -> Option<String> {
    let rest = url.strip_prefix("turn:")?;
    let (authority, query) = match rest.split_once('?') {
        Some((authority, query)) => (authority, Some(query)),
        None => (rest, None),
    };
    if authority.is_empty() {
        return None;
    }
    if let Some(query) = query {
        let transport = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("transport="))
            .unwrap_or("udp");
        if !transport.eq_ignore_ascii_case("udp") {
            return None;
        }
    }
    Some(format!("stun:{authority}"))
}

fn resolve_ice_servers(servers: Vec<IceServerSettings>, relay_only: bool) -> Vec<IceServer> {
    let mut resolved: Vec<IceServer> = servers
        .into_iter()
        .filter(|server| !server.urls.is_empty())
        .map(|server| IceServer {
            urls: server.urls,
            username: server.username,
            password: server.credential,
        })
        .collect();
    if relay_only {
        return resolved;
    }
    let mut known: BTreeSet<String> = resolved
        .iter()
        .flat_map(|server| server.urls.iter().cloned())
        .collect();
    let derived: Vec<String> = resolved
        .iter()
        .flat_map(|server| server.urls.iter())
        .filter_map(|url| stun_derived_from_turn(url))
        .collect();
    for url in DEFAULT_STUN_URLS
        .into_iter()
        .map(str::to_owned)
        .chain(derived)
    {
        if known.insert(url.clone()) {
            resolved.push(IceServer {
                urls: vec![url],
                username: String::new(),
                password: String::new(),
            });
        }
    }
    resolved
}

struct Peer {
    connection: PeerConnection,
    lifetime: PeerLifetime,
    epoch: u64,
    ignored_offer: bool,
    pending_ice: VecDeque<IceCandidate>,
    video_sender: Option<RtpSender>,
    video_defaults: Option<VideoSendDefaults>,
    stream_sender: Option<RtpSender>,
    needs_offer: bool,
    offer_sent_at: Option<std::time::Instant>,
    video_track_emitted: Arc<AtomicBool>,
    adaptive: AdaptiveVideo,
    remote_control: Option<RemoteChannel>,
    remote_retry_at: Option<std::time::Instant>,
    ultra_voice: Option<ultra_voice::UltraVoiceChannel>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VideoSendProfile {
    Low,
    Medium,
    High,
    Camera,
}

impl VideoSendProfile {
    fn parse(quality: &str) -> Result<Self, MediaError> {
        match quality {
            "low" => Ok(Self::Low),
            "medium" => Ok(Self::Medium),
            "high" => Ok(Self::High),
            "camera" => Ok(Self::Camera),
            _ => Err(MediaError::Backend),
        }
    }

    fn apply(self, parameters: &mut RtpParameters) {
        let (bitrate, fps) = match self {
            Self::Low => (2_500_000, 30.0),
            Self::Medium => (3_500_000, 60.0),
            Self::High => (6_000_000, 60.0),
            Self::Camera => return,
        };
        if parameters.encodings.is_empty() {
            parameters.encodings.push(RtpEncodingParameters::default());
        }
        parameters.set_degradation_preference(DegradationPreference::MaintainFramerate);
        parameters.encodings[0].max_bitrate = Some(bitrate);
        parameters.encodings[0].max_framerate = Some(fps);
        parameters.encodings[0].priority = Priority::High;
    }

    fn configure(self, sender: &RtpSender) -> Result<Option<VideoSendDefaults>, MediaError> {
        if self == Self::Camera {
            return Ok(None);
        }
        let mut parameters = sender.parameters();
        let defaults = VideoSendDefaults::capture(&parameters);
        self.apply(&mut parameters);
        sender
            .set_parameters(parameters)
            .map_err(|_| MediaError::Backend)?;
        Ok(Some(defaults))
    }
}

struct VideoSendDefaults {
    max_bitrate: Option<u64>,
    max_framerate: Option<f64>,
    priority: Priority,
    degradation: DegradationPreference,
    scale: Option<f64>,
}

impl VideoSendDefaults {
    fn capture(parameters: &RtpParameters) -> Self {
        let first = parameters.encodings.first();
        Self {
            max_bitrate: first.and_then(|encoding| encoding.max_bitrate),
            max_framerate: first.and_then(|encoding| encoding.max_framerate),
            priority: first.map_or(Priority::Low, |encoding| encoding.priority),
            degradation: parameters.degradation_preference().unwrap_or_default(),
            scale: first.and_then(|encoding| encoding.scale_resolution_down_by),
        }
    }

    fn apply(&self, parameters: &mut RtpParameters) {
        if let Some(first) = parameters.encodings.first_mut() {
            first.max_bitrate = self.max_bitrate;
            first.max_framerate = self.max_framerate;
            first.priority = self.priority;
            first.scale_resolution_down_by = self.scale;
        }
        parameters.set_degradation_preference(self.degradation);
    }

    fn restore(self, sender: &RtpSender) -> Result<(), MediaError> {
        let mut parameters = sender.parameters();
        self.apply(&mut parameters);
        sender
            .set_parameters(parameters)
            .map_err(|_| MediaError::Backend)
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.lifetime.invalidate();
        self.remote_control = None;
        self.ultra_voice = None;
        self.connection.on_ice_candidate(None);
        self.connection.on_connection_state_change(None);
        self.connection.on_track(None);
        self.connection.on_data_channel(None);
        self.connection.close();
    }
}

pub struct MediaEngine {
    local_id: String,
    factory: PeerConnectionFactory,
    peers: BTreeMap<String, Peer>,
    allowed: BTreeSet<String>,
    config: RtcConfiguration,
    voice_audio_controls: Option<Weak<AudioControls>>,
    udp_identity: Option<Arc<direct_udp::DirectUdpIdentity>>,
    ull_mixer: Arc<Mutex<Option<Arc<crate::audio_mix::AudioMixer>>>>,
    ull_tx_peers: Arc<Mutex<Vec<Arc<ultra_voice::UllTxPeerHandle>>>>,
    ull_tx_peers_rev: Arc<AtomicU64>,
    negotiated_ultra_voice: bool,
    events: mpsc::Sender<MediaEvent>,
    microphone: Option<RtcAudioTrack>,
    stream_audio: Option<RtcAudioTrack>,
    platform_audio: bool,
    data_only: bool,
    video: Option<RtcVideoTrack>,
    local_video_lifetime: Option<PeerLifetime>,
    video_profile: Option<VideoSendProfile>,
    remote_allowed: bool,
    viewers: BTreeMap<String, ViewerState>,
    controllers: BTreeSet<String>,
    sfu: sfu::SfuMedia,
}

impl MediaEngine {
    pub fn new(local_id: String) -> (Self, mpsc::Receiver<MediaEvent>) {
        let (events, receiver) = mpsc::channel(256);
        (
            Self {
                local_id,
                factory: PeerConnectionFactory::with_zero_playout_delay(),
                peers: BTreeMap::new(),
                allowed: BTreeSet::new(),
                config: RtcConfiguration::default(),
                voice_audio_controls: None,
                udp_identity: None,
                ull_mixer: Arc::new(Mutex::new(None)),
                ull_tx_peers: Arc::new(Mutex::new(Vec::new())),
                ull_tx_peers_rev: Arc::new(AtomicU64::new(1)),
                negotiated_ultra_voice: false,
                events,
                microphone: None,
                stream_audio: None,
                platform_audio: false,
                data_only: false,
                video: None,
                local_video_lifetime: None,
                video_profile: None,
                remote_allowed: false,
                viewers: BTreeMap::new(),
                controllers: BTreeSet::new(),
                sfu: sfu::SfuMedia::default(),
            },
            receiver,
        )
    }

    pub(crate) fn bind_voice_audio_controls(&mut self, controls: Arc<AudioControls>) {
        self.voice_audio_controls = Some(Arc::downgrade(&controls));
        self.negotiated_ultra_voice = self.ultra_voice();
    }

    pub(crate) fn set_udp_identity(&mut self, identity: Option<Arc<direct_udp::DirectUdpIdentity>>) {
        self.udp_identity = identity;
    }

    pub(crate) fn attach_ull_mixer(&mut self, mixer: Arc<crate::audio_mix::AudioMixer>) {
        if let Ok(mut guard) = self.ull_mixer.lock() {
            *guard = Some(mixer);
        }
    }

    pub(crate) fn ull_tx_peers(&self) -> Arc<Mutex<Vec<Arc<ultra_voice::UllTxPeerHandle>>>> {
        self.ull_tx_peers.clone()
    }

    pub(crate) fn ull_tx_peers_rev(&self) -> Arc<AtomicU64> {
        self.ull_tx_peers_rev.clone()
    }

    fn ultra_voice(&self) -> bool {
        !self.data_only && self.voice_audio_controls.as_ref().and_then(Weak::upgrade).is_some_and(|controls| controls.ultra_low_latency())
    }

    pub(crate) fn peers_for_audio_mode_change(&mut self) -> Vec<String> {
        let ultra = self.ultra_voice();
        if ultra == self.negotiated_ultra_voice { return Vec::new(); }
        self.negotiated_ultra_voice = ultra;
        self.peers.iter().filter(|(_, peer)| peer.connection.current_remote_description().is_some()
            || peer.connection.signaling_state() == SignalingState::HaveLocalOffer)
            .map(|(id, _)| id.clone()).collect()
    }

    pub fn configure_ice(
        &mut self,
        servers: Vec<IceServerSettings>,
        relay_only: bool,
    ) -> Result<(), MediaError> {
        self.config.ice_servers = resolve_ice_servers(servers, relay_only);
        self.config.ice_transport_type = if relay_only {
            IceTransportsType::Relay
        } else {
            IceTransportsType::All
        };
        for peer in self.peers.values() {
            peer.connection
                .set_configuration(self.config.clone())
                .map_err(|_| MediaError::Backend)?;
        }
        Ok(())
    }

    pub fn authorize_peers(&mut self, peers: impl IntoIterator<Item = String>) {
        self.allowed = peers
            .into_iter()
            .filter(|peer| peer != &self.local_id)
            .collect();
        self.peers.retain(|id, _| self.allowed.contains(id));
        self.ull_tx_peers_rev.fetch_add(1, Ordering::AcqRel);
        self.viewers.retain(|id, _| self.allowed.contains(id));
        self.controllers.retain(|id| self.allowed.contains(id));
        self.sfu
            .subscribers
            .retain(|id, _| self.allowed.contains(id));
        self.retain_sfu_viewers();
    }

    pub fn new_data_only(local_id: String) -> (Self, mpsc::Receiver<MediaEvent>) {
        let (mut engine, events) = Self::new(local_id);
        engine.data_only = true;
        (engine, events)
    }

    pub fn disconnect_peer(&mut self, peer: &str) {
        self.peers.remove(peer);
        self.ull_tx_peers_rev.fetch_add(1, Ordering::AcqRel);
        self.viewers.remove(peer);
        self.controllers.remove(peer);
        self.sfu.subscribers.remove(peer);
    }

    pub fn peer_lifetime(&self, peer: &str) -> Option<PeerLifetime> {
        self.peers.get(peer).map(|peer| peer.lifetime.clone())
    }

    pub(crate) fn peer_needs_ice_reset(&self, id: &str) -> bool {
        self.peers.get(id).is_some_and(|peer| {
            matches!(
                peer.connection.connection_state(),
                PeerConnectionState::Failed | PeerConnectionState::Closed
            )
        })
    }

    pub(crate) fn peer_is_connecting(&self, id: &str) -> bool {
        self.peers.get(id).is_some_and(|peer| {
            peer.lifetime.is_alive()
                && matches!(
                    peer.connection.connection_state(),
                    PeerConnectionState::New
                        | PeerConnectionState::Connecting
                        | PeerConnectionState::Connected
                )
        })
    }

    pub(crate) fn peer_has_local_offer(&self, id: &str) -> bool {
        self.peers.get(id).is_some_and(|peer| {
            peer.connection.signaling_state() == SignalingState::HaveLocalOffer
        })
    }

    pub(crate) async fn rollback_local_offer(&mut self, id: &str) -> Result<(), MediaError> {
        let peer = self.peer(id)?;
        if peer.connection.signaling_state() == SignalingState::HaveLocalOffer {
            let rollback = SessionDescription::parse("", SdpType::Rollback)
                .map_err(|_| MediaError::Backend)?;
            peer.connection
                .set_local_description(rollback)
                .await
                .map_err(|_| MediaError::Backend)?;
            peer.offer_sent_at = None;
        }
        Ok(())
    }

    pub(crate) fn peers_needing_renegotiation(&self) -> Vec<String> {
        self.peers
            .iter()
            .filter(|(_, peer)| {
                peer.needs_offer
                    && peer.lifetime.is_alive()
                    && (peer.connection.signaling_state() == SignalingState::Stable
                        || (peer.connection.signaling_state() == SignalingState::HaveLocalOffer
                            && peer
                                .offer_sent_at
                                .is_some_and(|sent| sent.elapsed() >= std::time::Duration::from_secs(6))))
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(crate) fn active_remote_video_track(&self, id: &str) -> Option<(RtcVideoTrack, PeerLifetime)> {
        let peer = self.peers.get(id)?;
        active_remote_video_track_for(peer)
    }

    pub fn negotiated_max_message_size(&self, peer: &str) -> Option<usize> {
        let description = self.peers.get(peer)?.connection.current_remote_description()?;
        let mut application = false;
        for line in description.to_string().lines() {
            let line = line.trim();
            if let Some(section) = line.strip_prefix("m=") {
                application = section.starts_with("application ");
                continue;
            }
            if !application {
                continue;
            }
            let Some(value) = line.strip_prefix("a=max-message-size:") else {
                continue;
            };
            let parsed = value.trim().parse::<usize>().ok()?;
            return (parsed > 0).then_some(parsed);
        }
        None
    }

    pub fn start_microphone(&mut self) -> Result<(), MediaError> {
        if self.microphone.is_some() {
            return Ok(());
        }
        if !self.factory.acquire_platform_adm() {
            return Err(MediaError::Microphone);
        }
        self.platform_audio = true;
        self.factory.set_adm_recording_enabled(true);
        self.factory.set_adm_playout_enabled(true);
        self.microphone = Some(self.factory.create_device_audio_track("zabor-microphone"));
        Ok(())
    }

    pub fn attach_audio_source(&mut self, source: NativeAudioSource) -> Result<(), MediaError> {
        if !self.peers.is_empty() || self.microphone.is_some() {
            return Err(MediaError::Backend);
        }
        self.microphone = Some(self.factory.create_audio_track("zabor-microphone", source));
        self.factory.set_adm_recording_enabled(false);
        self.factory.set_adm_playout_enabled(false);
        Ok(())
    }

    pub fn set_video(&mut self, source: Option<NativeVideoSource>) -> Result<(), MediaError> {
        self.set_video_profile(source, None)
    }

    pub fn set_video_with_quality(
        &mut self,
        source: NativeVideoSource,
        quality: &str,
    ) -> Result<(), MediaError> {
        let profile = VideoSendProfile::parse(quality)?;
        self.set_video_profile(Some(source), Some(profile))
    }

    pub(crate) fn has_live_video(&self) -> bool {
        self.video.as_ref().is_some_and(|track| {
            track.enabled() && track.state() == libwebrtc::media_stream_track::RtcTrackState::Live
        })
    }

    #[cfg(all(test, windows))]
    pub(crate) fn local_video(&self) -> Option<RtcVideoTrack> {
        self.video.clone()
    }

    pub fn local_video_presentation(&self) -> Option<(RtcVideoTrack, PeerLifetime)> {
        self.video.as_ref().zip(self.local_video_lifetime.as_ref())
            .filter(|(_, lifetime)| lifetime.is_alive() && self.has_live_video())
            .map(|(track, lifetime)| (track.clone(), lifetime.clone()))
    }

    fn set_video_profile(
        &mut self,
        source: Option<NativeVideoSource>,
        profile: Option<VideoSendProfile>,
    ) -> Result<(), MediaError> {
        if self.data_only {
            return Err(MediaError::Backend);
        }
        self.reset_sfu_publisher();
        self.remote_allowed = false;
        self.controllers.clear();
        if let Some(lifetime) = self.local_video_lifetime.take() { lifetime.invalidate(); }
        if let Some(video) = self.video.take() {
            video.set_enabled(false);
        }
        let mut failed = false;
        for peer in self.peers.values_mut() {
            peer.adaptive = AdaptiveVideo::default();
            if let Some(sender) = peer.video_sender.take() {
                if let Some(defaults) = peer.video_defaults.take() {
                    failed |= defaults.restore(&sender).is_err();
                }
                failed |= peer.connection.remove_track(sender).is_err();
            }
        }
        if let Some(source) = source {
            let video = self.factory.create_video_track("zabor-screen", source);
            for peer in self.peers.values_mut() {
                match peer
                    .connection
                    .add_track(video.clone().into(), &["zabor-screen"])
                {
                    Ok(sender) => {
                        if let Some(profile) = profile {
                            match profile.configure(&sender) {
                                Ok(defaults) => peer.video_defaults = defaults,
                                Err(_) => failed = true,
                            }
                        }
                        peer.video_sender = Some(sender);
                    }
                    Err(_) => failed = true,
                }
            }
            self.video = Some(video);
            self.local_video_lifetime = Some(PeerLifetime::new());
        }
        self.video_profile = self.video.as_ref().and(profile);
        if failed {
            Err(MediaError::Backend)
        } else {
            Ok(())
        }
    }

    pub fn set_muted(&self, muted: bool) {
        if let Some(track) = &self.microphone {
            track.set_enabled(!muted);
        }
    }
    pub(crate) fn set_stream_audio(
        &mut self,
        source: Option<NativeAudioSource>,
    ) -> Result<(), MediaError> {
        if self.data_only || (source.is_some() && self.microphone.is_none()) {
            return Err(MediaError::Backend);
        }
        let track = source.map(|source| {
            self.factory
                .create_audio_track("zabor-stream-audio", source)
        });
        if let Some(previous) = self.stream_audio.take() {
            previous.set_enabled(false);
        }
        let mut failed = false;
        for peer in self.peers.values_mut() {
            if let Some(sender) = &peer.stream_sender {
                if let Some(track) = &track {
                    if sender.track().is_some() {
                        failed |= sender.set_track(Some(track.clone().into())).is_err();
                    } else {
                        match peer
                            .connection
                            .add_track(track.clone().into(), &["zabor-screen"])
                        {
                            Ok(sender) => peer.stream_sender = Some(sender),
                            Err(_) => failed = true,
                        }
                    }
                } else if sender.track().is_some() {
                    failed |= peer.connection.remove_track(sender.clone()).is_err();
                }
            }
        }
        self.stream_audio = track;
        if failed {
            Err(MediaError::Backend)
        } else {
            Ok(())
        }
    }

    pub(crate) fn has_live_stream_audio(&self) -> bool {
        self.stream_audio.as_ref().is_some_and(|track| {
            track.enabled() && track.state() == libwebrtc::media_stream_track::RtcTrackState::Live
        })
    }

    #[cfg(test)]
    pub(crate) fn local_stream_audio(&self) -> Option<RtcAudioTrack> {
        self.stream_audio.clone()
    }
    pub fn set_deafened(&self, deafened: bool) {
        if self.platform_audio {
            self.factory.set_adm_playout_enabled(!deafened);
        }
    }

    pub fn recording_devices(&self) -> Vec<(String, String)> {
        (0..self.factory.recording_devices().max(0) as u16)
            .map(|index| {
                (
                    self.factory.recording_device_guid(index),
                    self.factory.recording_device_name(index),
                )
            })
            .collect()
    }

    pub fn playout_devices(&self) -> Vec<(String, String)> {
        (0..self.factory.playout_devices().max(0) as u16)
            .map(|index| {
                (
                    self.factory.playout_device_guid(index),
                    self.factory.playout_device_name(index),
                )
            })
            .collect()
    }

    pub fn select_input(&self, guid: &str) -> Result<(), MediaError> {
        if self.factory.set_recording_device_by_guid(guid) {
            Ok(())
        } else {
            Err(MediaError::Microphone)
        }
    }

    pub fn select_output(&self, guid: &str) -> Result<(), MediaError> {
        if self.factory.set_playout_device_by_guid(guid) {
            Ok(())
        } else {
            Err(MediaError::Backend)
        }
    }

    fn peer(&mut self, id: &str) -> Result<&mut Peer, MediaError> {
        if !self.allowed.contains(id) {
            return Err(MediaError::UnauthorizedPeer);
        }
        if !self.peers.contains_key(id) {
            let connection = self
                .factory
                .create_peer_connection(self.config.clone())
                .map_err(|_| MediaError::Backend)?;
            let lifetime = PeerLifetime::new();
            let live = lifetime.clone();
            let events = self.events.clone();
            let peer_id = id.to_owned();
            connection.on_ice_candidate(Some(Box::new(move |candidate| {
                if !live.is_alive() { return; }
                let payload = json!({"candidate":candidate.candidate(),"sdpMid":candidate.sdp_mid(),"sdpMLineIndex":candidate.sdp_mline_index()}).to_string();
                let _ = events.try_send(MediaEvent::Ice { peer: peer_id.clone(), payload, lifetime: live.clone() });
            })));
            let live = lifetime.clone();
            let events = self.events.clone();
            let peer_id = id.to_owned();
            connection.on_connection_state_change(Some(Box::new(move |state| {
                if !live.is_alive() {
                    return;
                }
                let _ = events.try_send(MediaEvent::Connection {
                    peer: peer_id.clone(),
                    state,
                    lifetime: live.clone(),
                });
            })));
            let live = lifetime.clone();
            let events = self.events.clone();
            let peer_id = id.to_owned();
            let video_track_emitted = Arc::new(AtomicBool::new(false));
            let emitted = video_track_emitted.clone();
            connection.on_track(Some(Box::new(move |event| {
                if !live.is_alive() {
                    return;
                }
                let is_video = matches!(event.track, MediaStreamTrack::Video(_));
                if is_video
                    && matches!(
                        event.transceiver.direction(),
                        RtpTransceiverDirection::Inactive
                            | RtpTransceiverDirection::SendOnly
                            | RtpTransceiverDirection::Stopped
                    )
                {
                    return;
                }
                if events
                    .try_send(MediaEvent::Track {
                        peer: peer_id.clone(),
                        stream: matches!(event.track, MediaStreamTrack::Audio(_))
                            && event.transceiver.mid().is_some_and(|mid| {
                                live.0
                                    .stream_audio_mids
                                    .lock()
                                    .is_ok_and(|mids| mids.contains(&mid))
                            }),
                        track: event.track,
                        lifetime: live.clone(),
                    })
                    .is_ok()
                    && is_video
                {
                    emitted.store(true, Ordering::Release);
                }
            })));
            let live = lifetime.clone();
            let events = self.events.clone();
            let peer_id = id.to_owned();
            connection.on_data_channel(Some(Box::new(move |channel| {
                if !live.is_alive() {
                    channel.close();
                    return;
                }
                let _ = events.try_send(MediaEvent::DataChannel {
                    peer: peer_id.clone(),
                    channel,
                    lifetime: live.clone(),
                });
            })));
            let init = RtpTransceiverInit {
                direction: RtpTransceiverDirection::RecvOnly,
                stream_ids: Vec::new(),
                send_encodings: Vec::new(),
            };
            let mut video_sender = None;
            let mut video_defaults = None;
            let mut stream_sender = None;
            if !self.data_only {
                if let Some(track) = &self.microphone {
                    connection
                        .add_track(track.clone().into(), &["zabor-voice"])
                        .map_err(|_| MediaError::Backend)?;
                } else {
                    connection
                        .add_transceiver_for_media(MediaType::Audio, init.clone())
                        .map_err(|_| MediaError::Backend)?;
                }
                if let Some(video) = &self.video {
                    let sender = connection
                        .add_track(video.clone().into(), &["zabor-screen"])
                        .map_err(|_| MediaError::Backend)?;
                    if let Some(profile) = self.video_profile {
                        match profile.configure(&sender) {
                            Ok(defaults) => video_defaults = defaults,
                            Err(error) => {
                                lifetime.invalidate();
                                let _ = connection.remove_track(sender);
                                connection.close();
                                return Err(error);
                            }
                        }
                    }
                    video_sender = Some(sender);
                } else {
                    connection
                        .add_transceiver_for_media(MediaType::Video, init)
                        .map_err(|_| MediaError::Backend)?;
                }
                let sender = connection
                    .add_transceiver_for_media(
                        MediaType::Audio,
                        RtpTransceiverInit {
                            direction: if self.stream_audio.is_some() {
                                RtpTransceiverDirection::SendRecv
                            } else {
                                RtpTransceiverDirection::RecvOnly
                            },
                            stream_ids: vec!["zabor-screen".into()],
                            send_encodings: vec![RtpEncodingParameters {
                                max_bitrate: Some(64_000),
                                priority: Priority::High,
                                ..Default::default()
                            }],
                        },
                    )
                    .map_err(|_| MediaError::Backend)?
                    .sender();
                if let Some(track) = &self.stream_audio {
                    sender
                        .set_track(Some(track.clone().into()))
                        .map_err(|_| MediaError::Backend)?;
                }
                stream_sender = Some(sender);
            }
            let remote_control = if self.data_only { None } else {
                RemoteChannel::new(&connection, id, &lifetime, self.events.clone()).ok()
            };
            let ultra_voice = if self.data_only {
                None
            } else {
                let relay_only = self.config.ice_transport_type == IceTransportsType::Relay;
                let stun_urls: Vec<String> = if relay_only {
                    Vec::new()
                } else {
                    self.config
                        .ice_servers
                        .iter()
                        .flat_map(|s| s.urls.iter())
                        .filter(|u| u.starts_with("stun:"))
                        .cloned()
                        .collect()
                };
                ultra_voice::UltraVoiceChannel::new(
                    &connection,
                    id,
                    &lifetime,
                    self.voice_audio_controls.as_ref().and_then(Weak::upgrade),
                    self.ull_mixer.clone(),
                    relay_only,
                    stun_urls,
                    self.udp_identity.clone(),
                )
                .ok()
            };
            if let Some(ch) = &ultra_voice {
                if let Ok(mut list) = self.ull_tx_peers.lock() {
                    list.retain(|h| h.lifetime.is_alive());
                    list.push(ch.tx_handle(&lifetime));
                }
                self.ull_tx_peers_rev.fetch_add(1, Ordering::AcqRel);
            }
            self.peers.insert(
                id.to_owned(),
                Peer {
                    connection,
                    lifetime,
                    epoch: 0,
                    ignored_offer: false,
                    pending_ice: VecDeque::new(),
                    video_sender,
                    video_defaults,
                    stream_sender,
                    needs_offer: false,
                    offer_sent_at: None,
                    video_track_emitted,
                    adaptive: AdaptiveVideo::default(),
                    remote_control,
                    remote_retry_at: None,
                    ultra_voice,
                },
            );
        }
        self.peers.get_mut(id).ok_or(MediaError::Backend)
    }

    pub fn create_data_channel(
        &mut self,
        id: &str,
        label: &str,
        init: DataChannelInit,
    ) -> Result<DataChannel, MediaError> {
        self.peer(id)?
            .connection
            .create_data_channel(label, init)
            .map_err(|_| MediaError::Backend)
    }

    pub async fn offer(&mut self, id: &str, ice_restart: bool) -> Result<String, MediaError> {
        let allowed = self.remote_allowed && self.has_live_video();
        let ultra_voice = self.ultra_voice();
        let peer = self.peer(id)?;
        if peer.connection.signaling_state() != SignalingState::Stable {
            return Err(MediaError::Backend);
        }
        let mut epoch = NEXT_OFFER_EPOCH.load(Ordering::Acquire);
        peer.epoch = loop {
            let next = epoch
                .checked_add(1)
                .filter(|next| *next <= 9_007_199_254_740_991)
                .ok_or(MediaError::Backend)?;
            match NEXT_OFFER_EPOCH.compare_exchange_weak(
                epoch,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break epoch,
                Err(current) => epoch = current,
            }
        };
        let offer = peer
            .connection
            .create_offer(OfferOptions {
                ice_restart,
                offer_to_receive_audio: None,
                offer_to_receive_video: None,
            })
            .await
            .map_err(|_| MediaError::Backend)?;
        let offer = local_voice_description(offer, SdpType::Offer, ultra_voice)?;
        peer.connection
            .set_local_description(offer.clone())
            .await
            .map_err(|_| MediaError::Backend)?;
        peer.offer_sent_at = Some(std::time::Instant::now());
        Ok(json!({"type":"offer","sdp":offer.to_string(),"epoch":peer.epoch,"allowRemoteControl":allowed,"remoteControlProtocol":2}).to_string())
    }

    pub async fn offer_when_stable(&mut self, id: &str) -> Result<Option<String>, MediaError> {
        let peer = self.peer(id)?;
        let state = peer.connection.signaling_state();
        if state != SignalingState::Stable {
            if state == SignalingState::HaveLocalOffer
                && peer
                    .offer_sent_at
                    .is_some_and(|sent| sent.elapsed() >= std::time::Duration::from_secs(6))
            {
                let rollback = SessionDescription::parse("", SdpType::Rollback)
                    .map_err(|_| MediaError::Backend)?;
                peer.connection
                    .set_local_description(rollback)
                    .await
                    .map_err(|_| MediaError::Backend)?;
                peer.offer_sent_at = None;
                crate::flight_recorder::global().record(
                    crate::flight_recorder::DiagnosticEventKind::Stream,
                    "offer_rollback_stale",
                    "have_local_offer_timeout",
                );
            } else {
                peer.needs_offer = true;
                return Ok(None);
            }
        }
        peer.needs_offer = false;
        self.offer(id, false).await.map(Some)
    }

    pub async fn receive_offer(
        &mut self,
        id: &str,
        payload: &str,
    ) -> Result<Option<String>, MediaError> {
        let value = parse_signal(payload)?;
        let polite = self.local_id.as_str() > id;
        let allowed = self.remote_allowed && self.has_live_video();
        let ultra_voice = self.ultra_voice();
        let data_only = self.data_only;
        let events = self.events.clone();
        let peer = self.peer(id)?;
        if peer.connection.signaling_state() != SignalingState::Stable {
            if !polite {
                peer.ignored_offer = true;
                return Ok(None);
            }
            let rollback = SessionDescription::parse("", SdpType::Rollback)
                .map_err(|_| MediaError::Backend)?;
            peer.connection
                .set_local_description(rollback)
                .await
                .map_err(|_| MediaError::Backend)?;
            peer.offer_sent_at = None;
        }
        peer.ignored_offer = false;
        let sdp = value["sdp"].as_str().ok_or(MediaError::InvalidSignal)?;
        let description = remote_voice_description(sdp, SdpType::Offer, ultra_voice)?;
        if let Ok(mut mids) = peer.lifetime.0.stream_audio_mids.lock() {
            *mids = stream_audio_mids(sdp);
        } else {
            return Err(MediaError::Backend);
        }
        peer.video_track_emitted.store(false, Ordering::Release);
        peer.connection
            .set_remote_description(description)
            .await
            .map_err(|_| MediaError::Backend)?;
        peer.offer_sent_at = None;
        flush_candidates(peer).await?;
        if let Some(channel) = peer.remote_control.as_mut() {
            channel.metadata(&value);
        }
        let answer = peer
            .connection
            .create_answer(AnswerOptions::default())
            .await
            .map_err(|_| MediaError::Backend)?;
        let answer = local_voice_description(answer, SdpType::Answer, ultra_voice)?;
        peer.connection
            .set_local_description(answer.clone())
            .await
            .map_err(|_| MediaError::Backend)?;
        if !data_only && !peer.video_track_emitted.load(Ordering::Acquire) {
            if let Some((track, lifetime)) = active_remote_video_track_for(peer) {
                let _ = events.try_send(MediaEvent::Track {
                    peer: id.into(),
                    stream: false,
                    track: MediaStreamTrack::Video(track),
                    lifetime,
                });
            }
        }
        if peer.needs_offer {
            peer.needs_offer = false;
            let lifetime = peer.lifetime.clone();
            let _ = events.try_send(MediaEvent::Renegotiate {
                peer: id.into(),
                lifetime,
            });
        }
        Ok(Some(json!({"type":"answer","sdp":answer.to_string(),"epoch":value.get("epoch"),"allowRemoteControl":allowed,"remoteControlProtocol":2}).to_string()))
    }

    pub async fn receive_answer(&mut self, id: &str, payload: &str) -> Result<(), MediaError> {
        let value = parse_signal(payload)?;
        let ultra_voice = self.ultra_voice();
        let data_only = self.data_only;
        let events = self.events.clone();
        let peer = self.peer(id)?;
        if value["epoch"]
            .as_u64()
            .is_some_and(|epoch| epoch != peer.epoch)
            || peer.connection.signaling_state() != SignalingState::HaveLocalOffer
        {
            return Ok(());
        }
        let sdp = value["sdp"].as_str().ok_or(MediaError::InvalidSignal)?;
        let description = remote_voice_description(sdp, SdpType::Answer, ultra_voice)?;
        if let Ok(mut mids) = peer.lifetime.0.stream_audio_mids.lock() {
            *mids = stream_audio_mids(sdp);
        } else {
            return Err(MediaError::Backend);
        }
        peer.video_track_emitted.store(false, Ordering::Release);
        peer.connection
            .set_remote_description(description)
            .await
            .map_err(|_| MediaError::Backend)?;
        peer.offer_sent_at = None;
        flush_candidates(peer).await?;
        peer.ignored_offer = false;
        if let Some(channel) = peer.remote_control.as_mut() {
            channel.metadata(&value);
        }
        if !data_only && !peer.video_track_emitted.load(Ordering::Acquire) {
            if let Some((track, lifetime)) = active_remote_video_track_for(peer) {
                let _ = events.try_send(MediaEvent::Track {
                    peer: id.into(),
                    stream: false,
                    track: MediaStreamTrack::Video(track),
                    lifetime,
                });
            }
        }
        if peer.needs_offer {
            peer.needs_offer = false;
            let lifetime = peer.lifetime.clone();
            let _ = events.try_send(MediaEvent::Renegotiate {
                peer: id.into(),
                lifetime,
            });
        }
        Ok(())
    }

    pub async fn receive_ice(&mut self, id: &str, payload: &str) -> Result<(), MediaError> {
        let value = parse_signal(payload)?;
        let candidate = value["candidate"]
            .as_str()
            .ok_or(MediaError::InvalidSignal)?;
        if candidate.is_empty() {
            return Ok(());
        }
        let index = value["sdpMLineIndex"]
            .as_i64()
            .filter(|index| (0..64).contains(index))
            .ok_or(MediaError::InvalidSignal)?;
        let candidate = IceCandidate::parse(
            value["sdpMid"].as_str().unwrap_or(""),
            index as i32,
            candidate,
        )
        .map_err(|_| MediaError::InvalidSignal)?;
        let peer = self.peer(id)?;
        if peer.connection.current_remote_description().is_none() {
            if peer.pending_ice.len() >= 64 {
                return Err(MediaError::InvalidSignal);
            }
            peer.pending_ice.push_back(candidate);
            Ok(())
        } else {
            let result = peer.connection.add_ice_candidate(candidate).await;
            if result.is_ok() || peer.ignored_offer {
                Ok(())
            } else {
                Err(MediaError::Backend)
            }
        }
    }

    pub fn close(&mut self) {
        self.sfu = sfu::SfuMedia::default();
        if let Some(lifetime) = self.local_video_lifetime.take() { lifetime.invalidate(); }
        self.viewers.clear();
        self.peers.clear();
        if let Ok(mut list) = self.ull_tx_peers.lock() {
            list.clear();
        }
        self.ull_tx_peers_rev.fetch_add(1, Ordering::AcqRel);
        self.allowed.clear();
        if let Some(track) = self.microphone.take() {
            track.set_enabled(false);
        }
        if let Some(video) = self.video.take() {
            video.set_enabled(false);
        }
        if let Some(audio) = self.stream_audio.take() {
            audio.set_enabled(false);
        }
        self.video_profile = None;
        if self.platform_audio {
            self.factory.set_adm_recording_enabled(false);
            self.factory.stop_recording();
            self.factory.set_adm_playout_enabled(false);
            self.factory.stop_playout();
            self.factory.release_platform_adm();
            self.platform_audio = false;
        }
    }
}

impl Drop for MediaEngine {
    fn drop(&mut self) {
        self.close();
    }
}

fn active_remote_video_track_for(peer: &Peer) -> Option<(RtcVideoTrack, PeerLifetime)> {
    if !peer.lifetime.is_alive() {
        return None;
    }
    for transceiver in peer.connection.transceivers().into_iter().rev() {
        if !matches!(
            transceiver.current_direction(),
            Some(RtpTransceiverDirection::RecvOnly | RtpTransceiverDirection::SendRecv)
        ) {
            continue;
        }
        if let Some(MediaStreamTrack::Video(track)) = transceiver.receiver().track() {
            if track.state() == libwebrtc::media_stream_track::RtcTrackState::Live {
                return Some((track, peer.lifetime.clone()));
            }
        }
    }
    None
}

async fn flush_candidates(peer: &mut Peer) -> Result<(), MediaError> {
    while let Some(candidate) = peer.pending_ice.pop_front() {
        if peer.connection.add_ice_candidate(candidate).await.is_err() && !peer.ignored_offer {
            return Err(MediaError::Backend);
        }
    }
    Ok(())
}

fn voice_opus_profile(sdp: &str, ultra: bool) -> Option<String> {
    let start = sdp.match_indices("\nm=audio ").next()?.0 + 1;
    let tail = &sdp[start..];
    let end = tail.find("\nm=").map_or(sdp.len(), |offset| start + offset + 1);
    let section = &sdp[start..end];
    let media = section.lines().next()?;
    let mut fields = media.split_ascii_whitespace();
    if fields.nth(1)?.split('/').next() == Some("0") { return None; }
    let payloads = fields.skip(1);
    let opus = section.lines().find_map(|line| {
        let (payload, codec) = line.strip_prefix("a=rtpmap:")?.split_once(' ')?;
        codec.eq_ignore_ascii_case("opus/48000/2").then_some(payload)
    })?;
    if !payloads.into_iter().any(|payload| payload == opus) { return None; }
    let fmtp_prefix = format!("a=fmtp:{opus} ");
    let opus_params = section.lines().find_map(|line| line.strip_prefix(&fmtp_prefix));
    let short_packets = ultra
        && !section.lines().any(|line| {
            line.strip_prefix("a=maxptime:")
                .and_then(|value| value.parse::<u32>().ok())
                .is_some_and(|value| value < 10)
        })
        && !opus_params.is_some_and(|params| {
            params.split(';').any(|param| {
                param.trim().strip_prefix("minptime=")
                    .and_then(|value| value.parse::<u32>().ok())
                    .is_some_and(|value| value > 10)
            })
        });
    let mut output = String::with_capacity(sdp.len() + 64);
    output.push_str(&sdp[..start]);
    for line in section.lines() {
        if short_packets && (line.starts_with("a=ptime:") || line.starts_with("a=maxptime:")) {
            continue;
        }
        if let Some(params) = line.strip_prefix(&fmtp_prefix) {
            output.push_str(&fmtp_prefix);
            let mut bitrate = 96_000;
            let mut has_maxplayback = false;
            let mut has_maxcapture = false;
            let mut has_dtx = false;
            for param in params.split(';').map(str::trim).filter(|param| !param.is_empty()) {
                if let Some(value) = param.strip_prefix("maxaveragebitrate=") {
                    if let Ok(value) = value.parse::<u32>() {
                        bitrate = bitrate.min(value);
                    }
                } else {
                    if param.starts_with("maxplaybackrate=") {
                        has_maxplayback = true;
                    } else if param.starts_with("sprop-maxcapturerate=") {
                        has_maxcapture = true;
                    } else if param.starts_with("usedtx=") {
                        has_dtx = true;
                    }
                    output.push_str(param);
                    output.push(';');
                }
            }
            if !has_maxplayback {
                output.push_str("maxplaybackrate=48000;");
            }
            if !has_maxcapture {
                output.push_str("sprop-maxcapturerate=48000;");
            }
            if !has_dtx {
                output.push_str("usedtx=0;");
            }
            output.push_str("maxaveragebitrate=");
            output.push_str(&bitrate.to_string());
        } else {
            output.push_str(line);
        }
        output.push_str("\r\n");
    }
    if opus_params.is_none() {
        output.push_str(&fmtp_prefix);
        output.push_str("maxplaybackrate=48000;sprop-maxcapturerate=48000;usedtx=0;maxaveragebitrate=96000\r\n");
    }
    if short_packets {
        output.push_str("a=ptime:10\r\na=maxptime:10\r\n");
    }
    output.push_str(&sdp[end..]);
    Some(output)
}

fn local_voice_description(original: SessionDescription, kind: SdpType, ultra: bool) -> Result<SessionDescription, MediaError> {
    if let Some(sdp) = voice_opus_profile(&original.to_string(), ultra) {
        return SessionDescription::parse(&sdp, kind).map_err(|_| MediaError::Backend);
    }
    Ok(original)
}

fn remote_voice_description(sdp: &str, kind: SdpType, ultra: bool) -> Result<SessionDescription, MediaError> {
    let original = SessionDescription::parse(sdp, kind).map_err(|_| MediaError::InvalidSignal)?;
    local_voice_description(original, kind, ultra)
}

fn stream_audio_mids(sdp: &str) -> BTreeSet<String> {
    let mut audio_count = 0;
    let mut stream = false;
    let mut mids = BTreeSet::new();
    for line in sdp.lines().map(str::trim) {
        if line.starts_with("m=") {
            stream = line.starts_with("m=audio ") && {
                audio_count += 1;
                audio_count > 1
            };
        } else if stream {
            if let Some(mid) = line.strip_prefix("a=mid:") {
                mids.insert(mid.to_owned());
            }
        }
    }
    mids
}

#[cfg(test)]
mod stream_audio_tests;

fn parse_signal(payload: &str) -> Result<Value, MediaError> {
    if payload.len() > 256 * 1024 {
        return Err(MediaError::InvalidSignal);
    }
    let value: Value = serde_json::from_str(payload).map_err(|_| MediaError::InvalidSignal)?;
    if !value.is_object() || value.get("chat").is_some() {
        return Err(MediaError::InvalidSignal);
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    #[test]
    fn voice_opus_settings_respect_peer_limits_and_leave_stream_audio_untouched() {
        let voice = "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 minptime=10;useinbandfec=1\r\n";
        let stream = "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=fmtp:111 stereo=1;maxaveragebitrate=128000\r\na=ptime:20\r\n";
        let sdp = format!("v=0\r\n{voice}{stream}");
        let normal = voice_opus_profile(&sdp, false).unwrap();
        assert!(normal.contains("minptime=10;useinbandfec=1;maxplaybackrate=48000;sprop-maxcapturerate=48000;usedtx=0;maxaveragebitrate=96000\r\n"));
        assert!(normal.ends_with(stream));
        assert!(!normal.contains("a=ptime:10"));
        let ultra = voice_opus_profile(&sdp, true).unwrap();
        assert!(ultra.contains("a=ptime:10\r\na=maxptime:10\r\n"));
        assert!(ultra.ends_with(stream));
        let restricted = sdp.replace("minptime=10;useinbandfec=1", "minptime=20;maxaveragebitrate=24000");
        let restricted = voice_opus_profile(&restricted, true).unwrap();
        assert!(restricted.contains("minptime=20;maxplaybackrate=48000;sprop-maxcapturerate=48000;usedtx=0;maxaveragebitrate=24000\r\n"));
        assert!(!restricted.contains("a=ptime:10"));
    }

    #[test]
    fn ice_defaults_and_turn_derived_stun_are_added_only_outside_relay_only() {
        let turn = vec![
            IceServerSettings {
                urls: vec!["turn:turn.example:3478?transport=udp".into()],
                username: "u".into(),
                credential: "c".into(),
            },
            IceServerSettings {
                urls: vec!["turn:turn.example:5349?transport=tcp".into()],
                username: "u".into(),
                credential: "c".into(),
            },
        ];
        let direct = resolve_ice_servers(turn.clone(), false);
        let urls: Vec<&str> = direct
            .iter()
            .flat_map(|server| server.urls.iter().map(String::as_str))
            .collect();
        for url in DEFAULT_STUN_URLS {
            assert!(urls.contains(&url));
        }
        assert!(urls.contains(&"stun:turn.example:3478"));
        assert!(!urls.contains(&"stun:turn.example:5349"));
        assert!(direct.iter().any(|server| {
            server
                .urls
                .iter()
                .any(|url| url == "turn:turn.example:3478?transport=udp")
                && server.username == "u"
                && server.password == "c"
        }));
        let relay = resolve_ice_servers(turn, true);
        let relay_urls: Vec<&str> = relay
            .iter()
            .flat_map(|server| server.urls.iter().map(String::as_str))
            .collect();
        assert_eq!(
            relay_urls
                .iter()
                .filter(|url| url.starts_with("stun:"))
                .count(),
            0
        );
        assert_eq!(relay_urls.len(), 2);
        let (mut engine, _) = MediaEngine::new_data_only("relay-test".into());
        engine.configure_ice(Vec::new(), false).unwrap();
        assert!(engine
            .config
            .ice_servers
            .iter()
            .any(|server| server
                .urls
                .iter()
                .any(|url| url == "stun:stun.cloudflare.com:3478")));
    }

    #[test]
    fn native_worker_health_retires_on_return_and_panic_without_waiter_or_capture_drop() {
        for panics in [false, true] {
            let failed = Arc::new(AtomicBool::new(false));
            let finished = Arc::new(AtomicBool::new(false));
            let worker_failed = failed.clone();
            let worker_finished = finished.clone();
            let result = std::thread::spawn(move || {
                let _state = MediaWorkerState::new(worker_failed, worker_finished);
                if panics {
                    panic!("Expected native media owner panic");
                }
            })
            .join();
            assert_eq!(result.is_err(), panics);
            assert!(finished.load(Ordering::Acquire));
            assert_eq!(failed.load(Ordering::Acquire), panics);
        }
    }

    #[test]
    fn video_send_profile_rejects_unknown_quality_without_implicit_defaults() {
        for (quality, profile) in [
            ("low", VideoSendProfile::Low),
            ("medium", VideoSendProfile::Medium),
            ("high", VideoSendProfile::High),
            ("camera", VideoSendProfile::Camera),
        ] {
            assert_eq!(VideoSendProfile::parse(quality).unwrap(), profile);
        }
        for quality in ["", "HIGH", "automatic", "1920x1080", "low "] {
            assert!(VideoSendProfile::parse(quality).is_err());
        }
    }

    #[test]
    fn desktop_video_profiles_match_reference_start_limits_and_preserve_rtp_identity() {
        for (profile, bitrate, fps) in [
            (VideoSendProfile::Low, 2_500_000, 30.0),
            (VideoSendProfile::Medium, 3_500_000, 60.0),
            (VideoSendProfile::High, 6_000_000, 60.0),
        ] {
            let encoding = RtpEncodingParameters {
                active: false,
                rid: "original".into(),
                has_ssrc: true,
                ssrc: 42,
                scale_resolution_down_by: Some(2.0),
                scalability_mode: Some("L1T2".into()),
                ..Default::default()
            };
            let untouched = RtpEncodingParameters {
                rid: "second".into(),
                max_bitrate: Some(123_456),
                ..Default::default()
            };
            let mut parameters = RtpParameters::default();
            parameters.encodings = vec![encoding, untouched.clone()];
            parameters.rtcp.cname = "original-rtcp".into();
            profile.apply(&mut parameters);
            assert_eq!(parameters.encodings.len(), 2);
            let first = &parameters.encodings[0];
            assert_eq!(first.max_bitrate, Some(bitrate));
            assert_eq!(first.max_framerate, Some(fps));
            assert_eq!(first.priority, Priority::High);
            assert!(!first.active);
            assert_eq!(first.rid, "original");
            assert!(first.has_ssrc);
            assert_eq!(first.ssrc, 42);
            assert_eq!(first.scale_resolution_down_by, Some(2.0));
            assert_eq!(first.scalability_mode.as_deref(), Some("L1T2"));
            assert_eq!(parameters.rtcp.cname, "original-rtcp");
            assert_eq!(
                format!("{:?}", parameters.encodings[1]),
                format!("{untouched:?}")
            );
            assert_eq!(
                parameters.degradation_preference(),
                Some(DegradationPreference::MaintainFramerate)
            );
            let mut empty = RtpParameters::default();
            profile.apply(&mut empty);
            assert_eq!(empty.encodings.len(), 1);
            assert_eq!(empty.encodings[0].max_bitrate, Some(bitrate));
            assert_eq!(empty.encodings[0].max_framerate, Some(fps));
        }
    }

    #[test]
    fn camera_video_profile_does_not_apply_desktop_encoding_limits() {
        for populated in [false, true] {
            let mut parameters = RtpParameters::default();
            if populated {
                parameters.encodings.push(RtpEncodingParameters {
                    max_bitrate: Some(123_456),
                    max_framerate: Some(15.0),
                    priority: Priority::Medium,
                    ..Default::default()
                });
                parameters.set_degradation_preference(DegradationPreference::Balanced);
            }
            let original = format!("{parameters:?}");
            VideoSendProfile::Camera.apply(&mut parameters);
            assert_eq!(format!("{parameters:?}"), original);
        }
    }

    #[test]
    fn video_profile_restores_original_limits_without_replacing_rtp_encoding_identity() {
        for populated in [false, true] {
            let mut parameters = RtpParameters::default();
            if populated {
                parameters.encodings.push(RtpEncodingParameters {
                    max_bitrate: Some(123_456),
                    max_framerate: Some(15.0),
                    priority: Priority::Medium,
                    rid: "original".into(),
                    has_ssrc: true,
                    ssrc: 42,
                    ..Default::default()
                });
                parameters.set_degradation_preference(DegradationPreference::MaintainResolution);
            }
            let defaults = VideoSendDefaults::capture(&parameters);
            VideoSendProfile::High.apply(&mut parameters);
            parameters.encodings[0].ssrc = 43;
            defaults.apply(&mut parameters);
            let first = &parameters.encodings[0];
            assert_eq!(first.max_bitrate, populated.then_some(123_456));
            assert_eq!(first.max_framerate, populated.then_some(15.0));
            assert_eq!(
                first.priority,
                if populated {
                    Priority::Medium
                } else {
                    Priority::Low
                }
            );
            assert_eq!(first.ssrc, 43);
            assert_eq!(first.rid, if populated { "original" } else { "" });
            assert_eq!(
                parameters.degradation_preference(),
                Some(if populated {
                    DegradationPreference::MaintainResolution
                } else {
                    DegradationPreference::Balanced
                })
            );
        }
    }

    #[tokio::test]
    async fn native_video_senders_keep_quality_across_late_peers_and_source_replacement() {
        use libwebrtc::video_source::VideoResolution;
        for preexisting_peer in [false, true] {
            for (quality, bitrate, fps) in [
                ("low", Some(2_500_000), Some(30.0)),
                ("medium", Some(3_500_000), Some(60.0)),
                ("high", Some(6_000_000), Some(60.0)),
                ("camera", None, None),
            ] {
                let (mut engine, _) = MediaEngine::new("alice".into());
                engine.authorize_peers(["bob".into(), "carol".into()]);
                if preexisting_peer {
                    engine.peer("bob").unwrap();
                }
                let source = NativeVideoSource::new(
                    VideoResolution {
                        width: 160,
                        height: 96,
                    },
                    quality != "camera",
                );
                engine
                    .set_video_with_quality(source.clone(), quality)
                    .unwrap();
                engine.peer("bob").unwrap();
                engine.peer("carol").unwrap();
                let lifetime = engine.peer_lifetime("bob").unwrap();
                for id in ["bob", "carol"] {
                    let parameters = engine.peers[id].video_sender.as_ref().unwrap().parameters();
                    assert_eq!(parameters.encodings[0].max_bitrate, bitrate);
                    assert_eq!(parameters.encodings[0].max_framerate, fps);
                    if quality != "camera" {
                        assert_eq!(parameters.encodings[0].priority, Priority::High);
                        assert_eq!(
                            parameters.degradation_preference(),
                            Some(DegradationPreference::MaintainFramerate)
                        );
                    }
                }
                let original = engine.video.as_ref().unwrap().clone();
                assert!(engine
                    .set_video_with_quality(source.clone(), "invalid")
                    .is_err());
                assert!(original.enabled());
                assert!(engine.peer_lifetime("bob").unwrap().is_same(&lifetime));
                engine
                    .set_video_with_quality(source.clone(), "high")
                    .unwrap();
                assert!(!original.enabled());
                assert!(lifetime.is_alive());
                assert!(engine.peer_lifetime("bob").unwrap().is_same(&lifetime));
                for peer in engine.peers.values() {
                    let parameters = peer.video_sender.as_ref().unwrap().parameters();
                    assert_eq!(parameters.encodings[0].max_bitrate, Some(6_000_000));
                    assert_eq!(parameters.encodings[0].max_framerate, Some(60.0));
                }
                engine
                    .set_video_with_quality(source.clone(), "camera")
                    .unwrap();
                for peer in engine.peers.values() {
                    let parameters = peer.video_sender.as_ref().unwrap().parameters();
                    assert!(parameters.encodings[0].max_bitrate.is_none());
                    assert!(parameters.encodings[0].max_framerate.is_none());
                    assert_eq!(parameters.encodings[0].priority, Priority::Low);
                }
                engine
                    .set_video_with_quality(source.clone(), "low")
                    .unwrap();
                engine.set_video(None).unwrap();
                assert!(engine.video_profile.is_none());
                assert!(engine
                    .peers
                    .values()
                    .all(|peer| peer.video_sender.is_none()));
                engine.set_video(Some(source)).unwrap();
                assert!(engine.video_profile.is_none());
                for peer in engine.peers.values() {
                    let parameters = peer.video_sender.as_ref().unwrap().parameters();
                    assert!(parameters.encodings[0].max_bitrate.is_none());
                    assert!(parameters.encodings[0].max_framerate.is_none());
                }
                engine.close();
                assert!(engine.video_profile.is_none());
                assert!(!lifetime.is_alive());
            }
        }
    }

    #[tokio::test]
    async fn relay_privacy_native_ice_gathering_never_emits_host_candidates_without_turn() {
        for relay in [false, true] {
            let (mut engine, mut events) = MediaEngine::new_data_only("relay-privacy-owned-fixture".into());
            engine.configure_ice(Vec::new(), relay).unwrap();
            assert_eq!(engine.config.ice_transport_type, if relay { IceTransportsType::Relay } else { IceTransportsType::All });
            engine.authorize_peers(["relay-privacy-peer".into()]);
            let channel = engine.create_data_channel("relay-privacy-peer", "relay-privacy-candidate-fixture", DataChannelInit::default()).unwrap();
            engine.offer("relay-privacy-peer", false).await.unwrap();
            let lifetime = engine.peer_lifetime("relay-privacy-peer").unwrap();
            let host = tokio::time::timeout(std::time::Duration::from_millis(1500), async {
                while let Some(event) = events.recv().await {
                    if let MediaEvent::Ice { payload, .. } = event {
                        let value: Value = serde_json::from_str(&payload).unwrap();
                        if value["candidate"].as_str().unwrap().contains(" typ host") { return true; }
                    }
                }
                false
            }).await.unwrap_or(false);
            engine.close();
            drop(channel);
            assert!(!lifetime.is_alive());
            assert_eq!(host, !relay);
        }
    }

    #[test]
    fn peer_commit_linearizes_invalidation_and_rejects_every_later_callback() {
        let lifetime = PeerLifetime::new();
        assert!(lifetime.is_same(&lifetime.clone()));
        assert!(!lifetime.is_same(&PeerLifetime::new()));
        let (entered, waiting) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let (started, starting) = std::sync::mpsc::channel();
        let (done, finished) = std::sync::mpsc::channel();
        let committed = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let lifetime = &lifetime;
            let committed = &committed;
            let commit = scope.spawn(move || {
                lifetime.commit(|| {
                    entered.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(3)).unwrap();
                    assert!(lifetime.is_alive());
                    committed.store(1, Ordering::Release);
                    42
                })
            });
            waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            let invalidate = scope.spawn(move || {
                started.send(()).unwrap();
                lifetime.invalidate();
                assert_eq!(committed.load(Ordering::Acquire), 1);
                done.send(()).unwrap();
            });
            starting.recv_timeout(Duration::from_secs(1)).unwrap();
            assert!(finished.recv_timeout(Duration::from_millis(30)).is_err());
            release.send(()).unwrap();
            assert_eq!(commit.join().unwrap(), Some(42));
            finished.recv_timeout(Duration::from_secs(1)).unwrap();
            invalidate.join().unwrap();
        });
        assert!(!lifetime.is_alive());
        assert!(lifetime
            .commit(|| panic!("Invalidated peer commit ran"))
            .is_none());
        assert!(lifetime.0.stop.is_cancelled());
        println!("peer acceptance invalidation strict_linearization=true original_identity=true physical_audio=false");
    }

    #[test]
    fn peer_commit_capture_drop_is_outside_gate_and_poison_never_reopens_admission() {
        struct Probe {
            lifetime: PeerLifetime,
            drops: Arc<AtomicUsize>,
        }
        impl Drop for Probe {
            fn drop(&mut self) {
                let _ = self.lifetime.commit(|| 43);
                self.drops.fetch_add(1, Ordering::AcqRel);
            }
        }
        for mode in ["live", "invalid", "panic", "poison"] {
            let lifetime = PeerLifetime::new();
            if mode == "invalid" {
                lifetime.invalidate();
            }
            if mode == "poison" {
                assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || lifetime.commit(|| panic!("Expected peer gate poison"))
                ))
                .is_err());
            }
            let drops = Arc::new(AtomicUsize::new(0));
            let probe = Probe {
                lifetime: lifetime.clone(),
                drops: drops.clone(),
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                lifetime.commit(move || {
                    let _ = &probe;
                    assert_ne!(mode, "panic", "Expected peer commit callback unwind");
                    42
                })
            }));
            assert_eq!(result.is_err(), mode == "panic");
            if let Ok(result) = result {
                assert_eq!(result, (mode == "live").then_some(42));
            }
            assert_eq!(drops.load(Ordering::Acquire), 1);
            if matches!(mode, "poison" | "panic") {
                assert!(lifetime.is_alive());
                assert!(lifetime
                    .commit(|| panic!("Poisoned peer admission reopened"))
                    .is_none());
            }
            lifetime.invalidate();
            assert!(!lifetime.is_alive());
            assert!(lifetime.0.stop.is_cancelled());
            assert!(lifetime
                .commit(|| panic!("Invalidation reopened peer admission"))
                .is_none());
            println!("peer acceptance capture={mode} drop_gate_reentry=true poison_fail_closed=true physical_audio=false");
        }
    }

    #[test]
    fn peer_invalidation_cancels_after_gate_release_even_with_poisoned_admission() {
        use std::future::Future;
        use std::task::{Context, Poll, Wake, Waker};
        struct Observer {
            lifetime: PeerLifetime,
            wakes: AtomicUsize,
        }
        impl Wake for Observer {
            fn wake(self: Arc<Self>) {
                self.wake_by_ref();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                let _gate = match self.lifetime.0.commit.try_lock() {
                    Ok(gate) => gate,
                    Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        panic!("Peer cancellation ran under acceptance gate")
                    }
                };
                assert!(!self.lifetime.is_alive());
                self.wakes.fetch_add(1, Ordering::AcqRel);
            }
        }
        for poison in [false, true] {
            let lifetime = PeerLifetime::new();
            if poison {
                assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || lifetime.commit(|| panic!("Expected peer admission poison"))
                ))
                .is_err());
            }
            let observer = Arc::new(Observer {
                lifetime: lifetime.clone(),
                wakes: AtomicUsize::new(0),
            });
            let waker = Waker::from(observer.clone());
            let mut context = Context::from_waker(&waker);
            let mut cancelled = Box::pin(lifetime.cancelled());
            assert_eq!(cancelled.as_mut().poll(&mut context), Poll::Pending);
            lifetime.invalidate();
            assert_eq!(observer.wakes.load(Ordering::Acquire), 1);
            assert_eq!(cancelled.as_mut().poll(&mut context), Poll::Ready(()));
            lifetime.invalidate();
            assert_eq!(observer.wakes.load(Ordering::Acquire), 1);
            println!("peer acceptance cancellation poison={poison} wake_after_gate_release=true idempotent=true physical_audio=false");
        }
    }

    #[tokio::test]
    async fn stale_have_local_offer_rolls_back_and_allows_renegotiation() {
        let (mut engine, _events) = MediaEngine::new("alice".into());
        engine.authorize_peers(["bob".into()]);
        let _offer = engine.offer("bob", false).await.unwrap();
        assert_eq!(engine.peers["bob"].connection.signaling_state(), SignalingState::HaveLocalOffer);
        assert!(engine.offer_when_stable("bob").await.unwrap().is_none());
        assert!(engine.peers["bob"].needs_offer);
        assert!(engine.peers_needing_renegotiation().is_empty());
        engine.peers.get_mut("bob").unwrap().offer_sent_at =
            Some(std::time::Instant::now() - Duration::from_secs(7));
        assert_eq!(engine.peers_needing_renegotiation(), vec!["bob".to_owned()]);
        let fresh = engine.offer_when_stable("bob").await.unwrap();
        assert!(fresh.is_some());
        assert!(!engine.peers["bob"].needs_offer);
        assert_eq!(engine.peers["bob"].connection.signaling_state(), SignalingState::HaveLocalOffer);
        engine.close();
    }
}
