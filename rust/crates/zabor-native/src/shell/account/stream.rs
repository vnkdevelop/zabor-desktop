use super::super::{FrameUpdate, HubConnection, UiEvent, VoiceSession, VoiceWork};
use super::{Error, Outcome, Reply};
use crate::audio_runtime::SharedAudio;
use crate::critical_intents::IntentTicket;
use crate::native_audio::NativeAudio;
use crate::video::{VideoReceiver, VideoSourceLease};
use crate::voice::{StreamCompletion, StreamOperation};
#[cfg(test)]
use crate::{
    audio_mix::AudioControls,
    audio_runtime::AudioCleanup,
    auth::User,
    media::MediaEvent,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
#[cfg(test)]
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamContext {
    Channel(String),
    Call(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamBinding {
    pub owner: String,
    pub context: StreamContext,
    pub ticket: IntentTicket,
    pub channel_epoch: u64,
}

impl StreamBinding {
    pub fn valid(&self) -> bool {
        let (StreamContext::Channel(id) | StreamContext::Call(id)) = &self.context;
        valid_id(&self.owner)
            && valid_id(id)
            && !matches!(&self.context, StreamContext::Call(id) if id == &self.owner)
    }

    fn matches(&self, session: &VoiceSession) -> bool {
        session.stream_owner() == self.owner
            && match &self.context {
                StreamContext::Channel(id) => {
                    session.channel.as_ref() == Some(id) && session.call_peer.is_none()
                }
                StreamContext::Call(id) => {
                    session.call_peer.as_ref() == Some(id) && session.channel.is_none()
                }
            }
    }

    fn permits(&self, peer: &str) -> bool {
        valid_id(peer)
            && (peer == self.owner
                || match &self.context {
                    StreamContext::Channel(_) => true,
                    StreamContext::Call(id) => peer == id,
                })
    }
}

#[derive(Clone)]
pub struct StreamSource {
    pub peer: String,
    pub generation: u64,
    pub lease: VideoSourceLease,
}

pub struct StreamSources {
    pub binding: StreamBinding,
    pub generation: u64,
    pub sharing: bool,
    pub sources: Vec<StreamSource>,
    pub cleanup: Option<crate::voice::StreamCleanupLease>,
}

pub struct StreamDemand {
    pub binding: StreamBinding,
    pub generation: u64,
    pub sources: Vec<StreamSource>,
    pub focus: Option<String>,
}

impl StreamDemand {
    pub fn valid(&self) -> bool {
        let mut peers = BTreeSet::new();
        self.binding.valid()
            && self.sources.len() <= 3
            && self.sources.iter().all(|source| {
                self.binding.permits(&source.peer)
                    && source.generation == self.generation
                    && source.lease.is_alive()
                    && peers.insert(&source.peer)
            })
            && self
                .focus
                .as_ref()
                .is_none_or(|peer| peer != &self.binding.owner && peers.contains(peer))
    }
}

pub struct StreamDemandResult {
    pub binding: StreamBinding,
    pub generation: u64,
    pub peers: Vec<String>,
    pub focus: Option<String>,
    pub retired_receivers_joined: bool,
}

pub struct StreamAction {
    pub binding: StreamBinding,
    pub operation: StreamOperation,
}

#[derive(Clone)]
pub struct StreamVolume {
    pub binding: StreamBinding,
    pub source: StreamSource,
    pub volume: u16,
}

impl StreamVolume {
    pub fn valid(&self) -> bool {
        self.binding.valid() && self.binding.permits(&self.source.peer)
            && self.source.peer != self.binding.owner && self.source.lease.is_alive() && self.volume <= 200
    }
}

impl StreamAction {
    pub fn valid(&self) -> bool {
        self.binding.valid()
            && match &self.operation {
                StreamOperation::Desktop { quality, .. } => {
                    matches!(quality.as_str(), "low" | "medium" | "high")
                }
                StreamOperation::Camera { device } => valid_id(device),
                StreamOperation::Stop => true,
                StreamOperation::Focus { peer } => peer.as_deref().is_none_or(valid_id),
            }
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamResult {
    pub binding: StreamBinding,
    pub completion: StreamCompletion,
    pub sharing: bool,
    pub cleanup_complete: bool,
}

pub(crate) struct Work<'a> {
    pub owner: Option<&'a str>,
    pub ready: bool,
    pub voice: &'a mut Option<VoiceSession>,
    pub voice_ticket: Option<IntentTicket>,
    pub ended_voice_ticket: Option<IntentTicket>,
    pub hub: Option<&'a HubConnection>,
    pub pending_stop_stream: &'a mut bool,
    pub channel_epoch: u64,
}

pub(crate) struct Presentation<'a> {
    pub videos: &'a mut BTreeMap<String, VideoReceiver>,
    pub generation: &'a AtomicU64,
    pub sink: &'a Arc<dyn Fn(FrameUpdate) + Send + Sync>,
    pub runtime: &'a SharedAudio<NativeAudio>,
    pub retirement: &'a mut Option<Retirement>,
}

pub(crate) struct Retirement {
    binding: StreamBinding,
    source: VideoSourceLease,
}

impl Presentation<'_> {
    async fn check_retirement(&self, work: &VoiceWork<'_>, binding: &StreamBinding) -> Result<(), Error> {
        let Some(retired) = self.retirement.as_ref() else { return Ok(()); };
        if retired.binding != *binding { return Err(Error::StreamUnavailable); }
        let _ = work.run(retired.source.wait_for_subscription_cleanup()).await.ok_or(Error::Cancelled)?;
        Err(Error::StreamUnavailable)
    }

    async fn synchronize(&mut self, work: &VoiceWork<'_>, binding: &StreamBinding, session: &VoiceSession) -> Result<(), Error> {
        self.check_retirement(work, binding).await?;
        let local = session.local_stream_presentation();
        if session.is_sharing() && local.is_none() { return Err(Error::StreamUnavailable); }
        if let Some(receiver) = self.videos.get(&binding.owner).filter(|receiver| receiver.is_alive()) {
            return if local.as_ref().is_some_and(|(_, lifetime)| receiver.lifetime().is_same(lifetime) && receiver.source_lease().source_epoch().is_none()) {
                Ok(())
            } else { Err(Error::StreamUnavailable) };
        }
        if let Some(receiver) = self.videos.get_mut(&binding.owner) { receiver.stop(); }
        if let Some(receiver) = self.videos.get(&binding.owner) {
            if work.run(receiver.wait_for_subscription_cleanup()).await.ok_or(Error::Cancelled)?.is_err() {
                *self.retirement = Some(Retirement { binding: binding.clone(), source: receiver.source_lease() });
                return Err(Error::StreamUnavailable);
            }
        }
        let retired = work.retire_videos(self.videos, Some(binding.ticket), |peer, receiver| peer == binding.owner && !receiver.is_alive()).ok_or(Error::Cancelled)?;
        drop(retired);
        let local = session.local_stream_presentation();
        if session.is_sharing() && local.is_none() { return Err(Error::StreamUnavailable); }
        let Some((track, lifetime)) = local else { return Ok(()); };
        if self.videos.len() >= 128 { return Err(Error::StreamUnavailable); }
        let generation = self.generation.load(Ordering::Acquire);
        let owner = binding.owner.clone();
        let ticket = binding.ticket;
        let sink = self.sink.clone();
        let mut receiver = VideoReceiver::with_audio_runtime(track, lifetime.clone(), Arc::new(move |delivery| {
            sink(FrameUpdate { peer: owner.clone(), ticket, generation, lease: delivery.lease, frame: delivery.frame, source_epoch: None });
        }), self.runtime);
        if cfg!(feature = "hybrid-standard") {
            receiver = receiver.with_i420();
        }
        let replaced = work.install_video(self.videos, Some(binding.ticket), &lifetime, (binding.owner.clone(), receiver), || {}).ok_or(Error::Cancelled)?;
        if replaced.is_some() { return Err(Error::StreamUnavailable); }
        Ok(())
    }
}

impl Work<'_> {
    pub(crate) fn volume(&mut self, work: &VoiceWork<'_>, action: StreamVolume, presentation: &Presentation<'_>, reply: &mut Option<Reply>) {
        let result = self.admit(&action.binding, action.valid()).and_then(|()| {
            if presentation.retirement.is_some() || action.source.generation != presentation.generation.load(Ordering::Acquire)
                || presentation.videos.get(&action.source.peer).is_none_or(|receiver| !action.source.lease.is_same(&receiver.source_lease())) {
                return Err(Error::StreamUnavailable);
            }
            let session = self.voice.as_mut().unwrap();
            let lifetime = session.original_peer(&action.source.peer).ok_or(Error::StreamUnavailable)?;
            let source_lifetime = action.source.lease.lifetime();
            work.commit_peer_resource(self.voice_ticket, &lifetime, || {
                if !action.source.lease.is_alive() { return Err(Error::StreamUnavailable); }
                let mut configure = || session.set_stream_volume(&action.source.peer, source_lifetime, action.source.lease.source_epoch(), action.volume).map_err(Error::Stream);
                if lifetime.is_same(source_lifetime) { configure() }
                else { source_lifetime.commit(configure).unwrap_or(Err(Error::StreamUnavailable)) }
            }).unwrap_or(Err(Error::Cancelled))
        });
        work.commit(|| { if let Some(reply) = reply { reply.finish(result.map(|()| Outcome::StreamVolume(action))); } });
    }

    fn admit(&self, binding: &StreamBinding, valid: bool) -> Result<(), Error> {
        if !valid || !self.ready {
            Err(Error::StreamUnavailable)
        } else {
            self.admit_bound(binding, true)?;
            if self.hub.is_none_or(|hub| !hub.is_connected()) {
                Err(Error::StreamUnavailable)
            } else {
                Ok(())
            }
        }
    }

    fn admit_bound(&self, binding: &StreamBinding, valid: bool) -> Result<(), Error> {
        if !valid {
            Err(Error::StreamUnavailable)
        } else if binding.channel_epoch != self.channel_epoch {
            Err(Error::SessionOwner)
        } else if self.owner != Some(binding.owner.as_str()) {
            Err(Error::SessionOwner)
        } else if self.voice_ticket != Some(binding.ticket) || self.voice.is_none() {
            Err(Error::StreamUnavailable)
        } else if !binding.matches(self.voice.as_ref().unwrap()) {
            Err(Error::SessionOwner)
        } else {
            Ok(())
        }
    }

    pub(crate) async fn sources(
        &self,
        work: &VoiceWork<'_>,
        binding: StreamBinding,
        presentation: &mut Presentation<'_>,
        reply: &mut Option<Reply>,
    ) {
        let result = async {
            self.admit(&binding, binding.valid())?;
            presentation.synchronize(work, &binding, self.voice.as_ref().unwrap()).await?;
            self.admit(&binding, binding.valid())?;
            let generation = presentation.generation.load(Ordering::Acquire);
            let sources: Vec<_> = presentation.videos
                .iter()
                .filter(|(peer, receiver)| binding.permits(peer) && receiver.is_alive())
                .take(129)
                .map(|(peer, receiver)| StreamSource {
                    peer: peer.clone(),
                    generation,
                    lease: receiver.source_lease(),
                })
                .collect();
            if sources.len() > 128 {
                return Err(Error::StreamUnavailable);
            }
            Ok(StreamSources {
                binding,
                generation,
                sharing: self.voice.as_ref().unwrap().is_sharing(),
                sources,
                cleanup: Some(self.voice.as_ref().unwrap().stream_cleanup_lease()),
            })
        }.await;
        work.commit(|| {
            if let Some(reply) = reply {
                reply.finish(result.map(Outcome::StreamSources));
            }
        });
    }

    pub(crate) async fn demand(
        &mut self,
        work: &VoiceWork<'_>,
        action: StreamDemand,
        presentation: &mut Presentation<'_>,
        desired: &mut Option<BTreeMap<String, VideoSourceLease>>,
        reply: &mut Option<Reply>,
    ) {
        if action.valid()
            && action.sources.is_empty()
            && action.focus.is_none()
            && action.binding.channel_epoch == self.channel_epoch
            && self.owner == Some(action.binding.owner.as_str())
            && self.voice_ticket.or(self.ended_voice_ticket) == Some(action.binding.ticket)
            && self.voice.is_none()
            && presentation.videos.is_empty()
            && presentation.retirement.is_none()
        {
            work.commit(|| {
                *desired = None;
                if let Some(reply) = reply {
                    reply.finish(Ok(Outcome::StreamDemand(StreamDemandResult {
                        binding: action.binding,
                        generation: action.generation,
                        peers: Vec::new(),
                        focus: None,
                        retired_receivers_joined: true,
                    })));
                }
            });
            return;
        }
        let online = self.ready && self.hub.is_some_and(HubConnection::is_connected);
        let offline_clear = !online && action.sources.is_empty() && action.focus.is_none();
        let admitted = match if offline_clear {
            self.admit_bound(&action.binding, action.valid())
        } else {
            self.admit(&action.binding, action.valid())
        } {
            Ok(()) => presentation.check_retirement(work, &action.binding).await,
            Err(error) => Err(error),
        };
        let videos = &mut *presentation.videos;
        let generation = presentation.generation;
        let admitted = admitted.and_then(|()| {
            if action.generation != generation.load(Ordering::Acquire)
                || action.sources.iter().any(|source| {
                    videos
                        .get(&source.peer)
                        .is_none_or(|receiver| !source.lease.is_same(&receiver.source_lease()))
                })
            {
                return Err(Error::StreamUnavailable);
            }
            Ok(())
        });
        if let Err(error) = admitted {
            work.commit(|| {
                if let Some(reply) = reply {
                    reply.finish(Err(error));
                }
            });
            return;
        }
        let peers: BTreeSet<_> = action
            .sources
            .iter()
            .map(|source| source.peer.clone())
            .collect();
        if work
            .commit_resource(self.voice_ticket, || {
                *desired = Some(action.sources.iter().map(|source| (source.peer.clone(), source.lease.clone())).collect());
                for (peer, receiver) in videos.iter_mut() {
                    if !peers.contains(peer) {
                        receiver.stop();
                    }
                }
            })
            .is_none()
        {
            return;
        }
        let Some(retired) = work
            .run(async {
                for (peer, receiver) in videos.iter() {
                    if !peers.contains(peer) {
                        receiver
                            .wait_for_subscription_cleanup()
                            .await
                            .map_err(|_| Error::StreamUnavailable)?;
                    }
                }
                Ok::<(), Error>(())
            })
            .await
        else {
            return;
        };
        let mut result = retired.and_then(|()| {
            if action.generation != generation.load(Ordering::Acquire)
                || action.sources.iter().any(|source| {
                    videos
                        .get(&source.peer)
                        .is_none_or(|receiver| !source.lease.is_same(&receiver.source_lease()))
                })
            {
                return Err(Error::StreamUnavailable);
            }
            work.commit_resource(self.voice_ticket, || {
                for source in &action.sources {
                    videos.get_mut(&source.peer).unwrap().start();
                }
                if videos
                    .iter()
                    .any(|(peer, receiver)| receiver.is_playing() != peers.contains(peer))
                {
                    Err(Error::StreamUnavailable)
                } else {
                    Ok(())
                }
            })
            .unwrap_or(Err(Error::Cancelled))
        });
        if result.is_ok() {
            let session = self.voice.as_mut().unwrap();
            if offline_clear {
                session.clear_stream_focus_offline();
                if action.generation != generation.load(Ordering::Acquire)
                    || videos.values().any(VideoReceiver::is_playing)
                {
                    result = Err(Error::StreamUnavailable);
                }
            } else {
                let Some(focused) = work
                    .run(session.stream_operation(
                        self.hub.unwrap(),
                        StreamOperation::Focus {
                            peer: action.focus.clone(),
                        },
                    ))
                    .await
                else {
                    return;
                };
                result = focused.map_err(Error::Stream).and_then(|completion| {
                    if completion != StreamCompletion::Focused
                        || action.generation != generation.load(Ordering::Acquire)
                        || action.sources.iter().any(|source| {
                            videos.get(&source.peer).is_none_or(|receiver| {
                                !source.lease.is_same(&receiver.source_lease())
                                    || !receiver.is_playing()
                            })
                        })
                    {
                        Err(Error::StreamUnavailable)
                    } else {
                        Ok(())
                    }
                });
            }
        }
        if result.is_err() {
            if work
                .commit_resource(self.voice_ticket, || {
                    *desired = Some(BTreeMap::new());
                    for receiver in videos.values_mut() {
                        receiver.stop();
                    }
                })
                .is_none()
            {
                return;
            }
            if work
                .run(async {
                    for receiver in videos.values() {
                        receiver
                            .wait_for_subscription_cleanup()
                            .await
                            .map_err(|_| Error::StreamUnavailable)?;
                    }
                    Ok::<(), Error>(())
                })
                .await
                .is_none()
            {
                return;
            }
        }
        work.commit(|| {
            if let Some(reply) = reply {
                reply.finish(result.map(|()| {
                    Outcome::StreamDemand(StreamDemandResult {
                        binding: action.binding,
                        generation: action.generation,
                        peers: peers.into_iter().collect(),
                        focus: action.focus,
                        retired_receivers_joined: true,
                    })
                }));
            }
        });
    }

    pub(crate) async fn run(
        &mut self,
        work: &VoiceWork<'_>,
        action: StreamAction,
        presentation: &mut Presentation<'_>,
        reply: &mut Option<Reply>,
    ) {
        if action.valid()
            && matches!(action.operation, StreamOperation::Stop)
            && action.binding.channel_epoch == self.channel_epoch
            && self.owner == Some(action.binding.owner.as_str())
            && self.voice_ticket.or(self.ended_voice_ticket) == Some(action.binding.ticket)
            && self.voice.is_none()
            && presentation.videos.is_empty()
            && presentation.retirement.is_none()
        {
            work.commit(|| {
                *self.pending_stop_stream = false;
                if let Some(reply) = reply {
                    reply.finish(Ok(Outcome::Stream(StreamResult {
                        binding: action.binding,
                        completion: StreamCompletion::Stopped,
                        sharing: false,
                        cleanup_complete: true,
                    })));
                }
            });
            return;
        }
        let online = self.ready && self.hub.is_some_and(HubConnection::is_connected);
        let offline_stop = !online && matches!(action.operation, StreamOperation::Stop);
        let admitted = self.admit(&action.binding, action.valid());
        let admitted = if offline_stop {
            self.admit_bound(&action.binding, action.valid())
        } else {
            admitted
        };
        if let Err(error) = admitted {
            work.commit(|| {
                if let Some(reply) = reply {
                    reply.finish(Err(error));
                }
            });
            return;
        }
        let expected = match &action.operation {
            StreamOperation::Stop => StreamCompletion::Stopped,
            StreamOperation::Focus { .. } => StreamCompletion::Focused,
            _ => StreamCompletion::Started,
        };
        if expected == StreamCompletion::Started {
            if let Err(error) = presentation.check_retirement(work, &action.binding).await {
                work.commit(|| { if let Some(reply) = reply { reply.finish(Err(error)); } });
                return;
            }
        }
        if work
            .commit_resource(self.voice_ticket, || {
                if expected != StreamCompletion::Focused {
                    *self.pending_stop_stream = true;
                }
            })
            .is_none()
        {
            return;
        }
        let session = self.voice.as_mut().unwrap();
        let Some(result) = (if offline_stop {
            work.run(session.stop_share_offline()).await
        } else {
            work.run(session.stream_operation(self.hub.unwrap(), action.operation)).await
        }) else {
            return;
        };
        let mut result = result.map_err(Error::Stream).and_then(|completion| {
            let sharing = session.is_sharing();
            if completion != expected
                || (completion == StreamCompletion::Started && !sharing)
                || (completion == StreamCompletion::Stopped && sharing)
            {
                return Err(Error::StreamUnavailable);
            }
            Ok(StreamResult {
                binding: action.binding.clone(),
                completion,
                sharing,
                cleanup_complete: completion == StreamCompletion::Stopped,
            })
        });
        if result.is_ok() && expected != StreamCompletion::Focused {
            if let Err(error) = presentation.synchronize(work, &action.binding, session).await {
                result = Err(error);
                if expected == StreamCompletion::Started {
                    let Some(stopped) = work.run(session.stream_operation(self.hub.unwrap(), StreamOperation::Stop)).await else { return; };
                    if stopped != Ok(StreamCompletion::Stopped) { result = Err(Error::StreamUnavailable); }
                }
            }
        }
        work.commit(|| {
            if let Ok(result) = &result {
                if result.completion == StreamCompletion::Stopped {
                    *self.pending_stop_stream = false;
                }
            }
            if let Some(reply) = reply {
                reply.finish(result.map(Outcome::Stream));
            }
        });
        if expected != StreamCompletion::Focused {
            work.publish(UiEvent::Sharing(session.is_sharing()));
        }
    }
}

#[cfg(test)]
pub struct Fixture {
    pub(crate) binding: StreamBinding,
    pub(crate) cleanup: Option<Arc<AudioCleanup>>,
    pub(crate) local: Option<libwebrtc::video_source::native::NativeVideoSource>,
    pub(crate) videos: Vec<(
        String,
        libwebrtc::video_track::RtcVideoTrack,
        crate::media::PeerLifetime,
        Option<u64>,
    )>,
    pub(crate) reply: oneshot::Sender<Result<(), Error>>,
}

#[cfg(test)]
impl Fixture {
    pub(crate) async fn session(
        &self,
        hub: &HubConnection,
        user: &User,
        controls: Arc<AudioControls>,
        runtime: Arc<SharedAudio<NativeAudio>>,
    ) -> Result<(VoiceSession, mpsc::Receiver<MediaEvent>), Error> {
        if !self.binding.valid() || self.binding.owner != user.id {
            return Err(Error::SessionOwner);
        }
        let (mut session, events) = VoiceSession::new(hub, user, false, controls, runtime.clone())
            .await
            .map_err(Error::Stream)?;
        match &self.binding.context {
            StreamContext::Channel(id) => session.channel = Some(id.clone()),
            StreamContext::Call(id) => session.call_peer = Some(id.clone()),
        }
        if let Some(source) = &self.local { session.retain_stream_fixture_capture(source.clone()).map_err(Error::Stream)?; }
        if let Some(cleanup) = &self.cleanup {
            let handle = tokio::runtime::Handle::current();
            let cleanup = cleanup.clone();
            let retained = cleanup.clone();
            runtime
                .cleanup_tracker()
                .prepare_task()
                .map_err(|_| Error::StreamUnavailable)?
                .spawn_blocking_result(move || handle.block_on(retained.wait()));
            session.retain_stream_fixture_cleanup(cleanup);
        }
        Ok((session, events))
    }
}
