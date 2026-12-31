use crate::chat::OutboundPacket;
use crate::hub::HubConnection;
use crate::media::{IceServerSettings, MediaEngine, MediaError, MediaEvent, PeerLifetime};
use libwebrtc::data_channel::{DataChannel, DataChannelInit, DataChannelState};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Weak,
};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

mod inbox;

pub enum ChatTransportEvent {
    Text(String, String),
    Binary(String, Vec<u8>),
    Ready(String),
    FilesReady(String),
    FilesIncompatible(String),
    Unavailable(String),
    Ice(String, String),
}

struct TransportMessage {
    event: ChatTransportEvent,
    lifetime: PeerLifetime,
    active: Arc<AtomicBool>,
}

struct ChannelBinding {
    channel: DataChannel,
    active: Arc<AtomicBool>,
    lifetime: PeerLifetime,
    failed: Arc<AtomicBool>,
    state_revision: Arc<AtomicU64>,
    credits: Option<Arc<crate::files::flow::Credits>>,
    incompatible: Arc<AtomicBool>,
    incompatibility_reported: bool,
}

pub(crate) struct ControlQuery {
    channel: DataChannel,
    active: Arc<AtomicBool>,
    lifetime: PeerLifetime,
    failed: Arc<AtomicBool>,
    state_revision: Arc<AtomicU64>,
    stop: CancellationToken,
}

pub(crate) struct ControlObservation {
    active: Weak<AtomicBool>,
    lifetime: PeerLifetime,
    state_revision: Weak<AtomicU64>,
    revision: u64,
    open: bool,
}

fn advance_state_revision(revision: &AtomicU64) {
    let mut current = revision.load(Ordering::Acquire);
    while let Some(next) = current.checked_add(1) {
        match revision.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return,
            Err(updated) => current = updated,
        }
    }
}

impl ControlQuery {
    pub(crate) fn inspect(self) -> Option<ControlObservation> {
        let revision = self.state_revision.load(Ordering::Acquire);
        let current = || {
            !self.stop.is_cancelled()
                && self.active.load(Ordering::Acquire)
                && self.lifetime.is_alive()
                && !self.failed.load(Ordering::Acquire)
                && revision < u64::MAX
                && self.state_revision.load(Ordering::Acquire) == revision
        };
        if !current() {
            return None;
        }
        let state = self.channel.state();
        current().then(|| ControlObservation {
            active: Arc::downgrade(&self.active),
            lifetime: self.lifetime.clone(),
            state_revision: Arc::downgrade(&self.state_revision),
            revision,
            open: state == DataChannelState::Open,
        })
    }
}

impl ChannelBinding {
    fn is_open(&self) -> bool {
        self.active.load(Ordering::Acquire)
            && self.lifetime.is_alive()
            && self.channel.state() == DataChannelState::Open
    }
}

impl Drop for ChannelBinding {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Some(credits) = &self.credits { credits.close(); }
        self.channel.on_message(None);
        self.channel.on_state_change(None);
        self.channel.close();
    }
}

pub struct ChatTransport {
    owner: String,
    relay_only: bool,
    engine: MediaEngine,
    media: mpsc::Receiver<MediaEvent>,
    events: Arc<inbox::EventInbox>,
    sender: Arc<inbox::EventInbox>,
    control: BTreeMap<String, ChannelBinding>,
    files: BTreeMap<String, ChannelBinding>,
    connecting: BTreeMap<String, Instant>,
    files_connecting: BTreeMap<String, Instant>,
    stop: CancellationToken,
    changed: Arc<Notify>,
    #[cfg(debug_assertions)]
    file_trace: Option<Arc<crate::file_trace::FileTrace>>,
}

impl ChatTransport {
    pub fn new(
        owner: String,
        friends: impl IntoIterator<Item = String>,
        ice: Vec<IceServerSettings>,
        relay: bool,
    ) -> Result<Self, MediaError> {
        Self::with_stop(owner, friends, ice, relay, CancellationToken::new())
    }

    pub fn with_stop(
        owner: String,
        friends: impl IntoIterator<Item = String>,
        ice: Vec<IceServerSettings>,
        relay: bool,
        stop: CancellationToken,
    ) -> Result<Self, MediaError> {
        if stop.is_cancelled() {
            return Err(MediaError::Backend);
        }
        let (mut engine, media) = MediaEngine::new_data_only(owner.clone());
        engine.authorize_peers(friends);
        engine.configure_ice(ice, relay)?;
        let events = Arc::new(inbox::EventInbox::default());
        let sender = events.clone();
        Ok(Self {
            owner,
            relay_only: relay,
            engine,
            media,
            events,
            sender,
            control: BTreeMap::new(),
            files: BTreeMap::new(),
            connecting: BTreeMap::new(),
            files_connecting: BTreeMap::new(),
            stop,
            changed: Arc::new(Notify::new()),
            #[cfg(debug_assertions)]
            file_trace: None,
        })
    }

    #[cfg(debug_assertions)]
    pub(crate) fn with_file_trace(mut self, trace: Arc<crate::file_trace::FileTrace>) -> Self {
        self.file_trace = Some(trace);
        self
    }

    #[cfg(debug_assertions)]
    pub(crate) fn file_span(
        &self,
        phase: crate::file_trace::Phase,
    ) -> Option<crate::file_trace::Span> {
        self.file_trace.as_ref().map(|trace| trace.enter(phase))
    }

    pub async fn connect(&mut self, hub: &HubConnection, peer: &str) -> Result<(), MediaError> {
        if self.stop.is_cancelled() {
            return Err(MediaError::Backend);
        }
        if self.control.get(peer).is_some_and(ChannelBinding::is_open)
            || self
                .connecting
                .get(peer)
                .is_some_and(|started| started.elapsed() < Duration::from_secs(15))
            || (self.control.contains_key(peer)
                && self.engine.peer_is_connecting(peer)
                && self
                    .connecting
                    .get(peer)
                    .is_some_and(|started| started.elapsed() < Duration::from_secs(20)))
        {
            return Ok(());
        }
        crate::flight_recorder::global().record(
            crate::flight_recorder::DiagnosticEventKind::Chat,
            "chat_p2p_reconnect",
            "connect",
        );
        self.disconnect_peer(peer);
        self.connecting.insert(peer.into(), Instant::now());
        let result = async {
            self.engine.disconnect_peer(peer);
            let control = self.engine.create_data_channel(
                peer,
                "zabor-chat-v1",
                DataChannelInit::default(),
            )?;
            let files = self.engine.create_data_channel(
                peer,
                "zabor-chat-files-v1",
                DataChannelInit::default(),
            )?;
            let lifetime = self.engine.peer_lifetime(peer).ok_or(MediaError::Backend)?;
            self.attach(peer.into(), control, lifetime.clone());
            self.attach(peer.into(), files, lifetime);
            let offer = self.engine.offer(peer, false).await?;
            hub.send(
                "SendWebRTCOffer",
                vec![json!(peer), json!(format!("zabor-chat:{offer}"))],
            )
            .await
            .map_err(|_| MediaError::Backend)
        }
        .await;
        if result.is_err() {
            self.connecting.remove(peer);
        }
        result
    }

    pub async fn handle_signal(
        &mut self,
        hub: &HubConnection,
        target: &str,
        peer: &str,
        payload: &str,
    ) -> Result<(), MediaError> {
        if self.stop.is_cancelled() {
            return Err(MediaError::Backend);
        }
        let payload = payload
            .strip_prefix("zabor-chat:")
            .ok_or(MediaError::InvalidSignal)?;
        match target {
            "ReceiveWebRTCOffer" => {
                if self.engine.peer_needs_ice_reset(peer) {
                    self.disconnect_peer(peer);
                }
                if let Some(answer) = self.engine.receive_offer(peer, payload).await? {
                    self.connecting.insert(peer.into(), Instant::now());
                    hub.send(
                        "SendWebRTCAnswer",
                        vec![json!(peer), json!(format!("zabor-chat:{answer}"))],
                    )
                    .await
                    .map_err(|_| MediaError::Backend)?;
                }
            }
            "ReceiveWebRTCAnswer" => self.engine.receive_answer(peer, payload).await?,
            "ReceiveIceCandidate" => self.engine.receive_ice(peer, payload).await?,
            _ => return Err(MediaError::InvalidSignal),
        }
        Ok(())
    }

    pub fn send_control(&self, packet: &OutboundPacket) -> bool {
        !self.stop.is_cancelled()
            && self.control.get(&packet.peer).is_some_and(|binding| {
                binding.is_open()
                    && binding.channel.buffered_amount() < 1024 * 1024
                    && binding
                        .channel
                        .send(
                            packet
                                .direct
                                .as_deref()
                                .unwrap_or(&packet.payload)
                                .as_bytes(),
                            false,
                        )
                        .is_ok()
            })
    }

    pub fn file_channel(&self, peer: &str) -> Option<DataChannel> {
        if self.stop.is_cancelled() {
            return None;
        }
        self.files
            .get(peer)
            .filter(|binding| binding.is_open() && !binding.incompatible.load(Ordering::Acquire))
            .map(|binding| binding.channel.clone())
    }

    pub(crate) fn file_sender(&self, peer: &str) -> Option<crate::files::flow::SendChannel> {
        if self.stop.is_cancelled() { return None; }
        let binding = self.files.get(peer).filter(|binding| binding.is_open() && !binding.failed.load(Ordering::Acquire) && !binding.incompatible.load(Ordering::Acquire))?;
        Some(crate::files::flow::SendChannel {
            channel: binding.channel.clone(),
            credits: binding.credits.as_ref()?.clone(),
            max_message_size: self.engine.negotiated_max_message_size(peer),
        })
    }

    pub(crate) fn file_consumption(&self, peer: &str, frame: &[u8]) -> Option<crate::files::flow::Consumed> {
        let binding = self.files.get(peer).filter(|binding| binding.is_open() && !binding.incompatible.load(Ordering::Acquire))?;
        binding.credits.as_ref()?.consumption(binding.channel.clone(), frame)
    }

    pub fn configure_ice(
        &mut self,
        ice: Vec<IceServerSettings>,
        relay: bool,
    ) -> Result<(), MediaError> {
        self.relay_only = relay;
        self.engine.configure_ice(ice, relay)
    }

    pub fn relay_only(&self) -> bool {
        self.relay_only
    }

    pub fn files_open(&self, peer: &str) -> bool {
        !self.stop.is_cancelled()
            && self.files.get(peer).is_some_and(|binding| {
                binding.is_open()
                    && !binding.failed.load(Ordering::Acquire)
                    && !binding.incompatible.load(Ordering::Acquire)
            })
    }

    pub fn control_open(&self, peer: &str) -> bool {
        !self.stop.is_cancelled() && self.control.get(peer).is_some_and(ChannelBinding::is_open)
    }

    pub(crate) fn control_query(&self, peer: &str) -> Option<ControlQuery> {
        self.control.get(peer).map(|binding| ControlQuery {
            channel: binding.channel.clone(),
            active: binding.active.clone(),
            lifetime: binding.lifetime.clone(),
            failed: binding.failed.clone(),
            state_revision: binding.state_revision.clone(),
            stop: self.stop.clone(),
        })
    }

    pub(crate) fn observed_control(
        &self,
        peer: &str,
        observed: &ControlObservation,
    ) -> Option<bool> {
        let binding = self.control.get(peer)?;
        (!self.stop.is_cancelled()
            && binding.active.load(Ordering::Acquire)
            && binding.lifetime.is_alive()
            && !binding.failed.load(Ordering::Acquire)
            && binding.lifetime.is_same(&observed.lifetime)
            && observed.active.ptr_eq(&Arc::downgrade(&binding.active))
            && observed
                .state_revision
                .ptr_eq(&Arc::downgrade(&binding.state_revision))
            && observed.revision < u64::MAX
            && binding.state_revision.load(Ordering::Acquire) == observed.revision)
            .then_some(observed.open)
    }

    pub async fn reconnect_files(&mut self, hub: &HubConnection, peer: &str) -> Result<(), MediaError> {
        if self.stop.is_cancelled() {
            return Err(MediaError::Backend);
        }
        if !self.control_open(peer) {
            return self.connect(hub, peer).await;
        }
        if self.files_open(peer)
            || self
                .files_connecting
                .get(peer)
                .is_some_and(|started| started.elapsed() < Duration::from_secs(10))
        {
            return Ok(());
        }
        let lifetime = match self.engine.peer_lifetime(peer) {
            Some(lifetime) if lifetime.is_alive() => lifetime,
            _ => return self.connect(hub, peer).await,
        };
        self.files_connecting.insert(peer.into(), Instant::now());
        let result = async {
            let files = self.engine.create_data_channel(
                peer,
                "zabor-chat-files-v1",
                DataChannelInit::default(),
            )?;
            self.attach(peer.into(), files, lifetime);
            if let Some(offer) = self.engine.offer_when_stable(peer).await? {
                hub.send(
                    "SendWebRTCOffer",
                    vec![json!(peer), json!(format!("zabor-chat:{offer}"))],
                )
                .await
                .map_err(|_| MediaError::Backend)?;
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            self.files_connecting.remove(peer);
        }
        result
    }

    pub fn disconnect_peer(&mut self, peer: &str) {
        self.control.remove(peer);
        self.files.remove(peer);
        self.connecting.remove(peer);
        self.files_connecting.remove(peer);
        self.engine.disconnect_peer(peer);
    }

    pub fn set_friends(&mut self, friends: &[String]) {
        self.engine.authorize_peers(friends.iter().cloned());
        for channels in [&mut self.control, &mut self.files] {
            channels.retain(|peer, _| friends.contains(peer));
        }
        self.connecting.retain(|peer, _| friends.contains(peer));
        self.files_connecting.retain(|peer, _| friends.contains(peer));
    }

    fn handle_media_event(&mut self, event: MediaEvent) -> Option<ChatTransportEvent> {
        if self.stop.is_cancelled() || !event.is_alive() {
            return None;
        }
        match event {
            MediaEvent::Ice { peer, payload, .. } => Some(ChatTransportEvent::Ice(
                peer,
                format!("zabor-chat:{payload}"),
            )),
            MediaEvent::DataChannel {
                peer,
                channel,
                lifetime,
            } => {
                self.attach(peer, channel, lifetime);
                None
            }
            MediaEvent::Connection {
                peer,
                state:
                    libwebrtc::peer_connection::PeerConnectionState::Closed
                    | libwebrtc::peer_connection::PeerConnectionState::Failed,
                ..
            } => {
                self.disconnect_peer(&peer);
                Some(ChatTransportEvent::Unavailable(peer))
            }
            _ => None,
        }
    }

    pub async fn next_event(&mut self) -> Option<ChatTransportEvent> {
        self.next_event_with_files(&BTreeSet::new()).await
    }

    pub(crate) async fn next_event_with_files(
        &mut self,
        blocked: &BTreeSet<String>,
    ) -> Option<ChatTransportEvent> {
        loop {
            if self.stop.is_cancelled() {
                return None;
            }
            if let Ok(event) = self.media.try_recv() {
                if let Some(event) = self.handle_media_event(event) {
                    return Some(event);
                }
                continue;
            }
            if let Some((peer, binding)) = self.files.iter_mut().find(|(_, binding)| binding.incompatible.load(Ordering::Acquire) && !binding.incompatibility_reported) {
                binding.incompatibility_reported = true;
                return Some(ChatTransportEvent::FilesIncompatible(peer.clone()));
            }
            let failed_control = self
                .control
                .iter()
                .find(|(_, binding)| binding.failed.load(Ordering::Acquire))
                .map(|(peer, _)| peer.clone());
            if let Some(peer) = failed_control {
                self.disconnect_peer(&peer);
                return Some(ChatTransportEvent::Unavailable(peer));
            }
            let failed_file = self
                .files
                .iter()
                .find(|(_, binding)| binding.failed.load(Ordering::Acquire))
                .map(|(peer, _)| peer.clone());
            if let Some(peer) = failed_file {
                if self.control_open(&peer) {
                    self.files.remove(&peer);
                    continue;
                }
                self.disconnect_peer(&peer);
                return Some(ChatTransportEvent::Unavailable(peer));
            }
            tokio::select! {
                _ = self.stop.cancelled() => return None,
                _ = self.changed.notified() => {},
                event = self.events.next(blocked) => {
                    let event = event?;
                    if !self.stop.is_cancelled() && event.lifetime.is_alive() && event.active.load(Ordering::Acquire) {
                        match &event.event {
                            ChatTransportEvent::Ready(peer) => { self.connecting.remove(peer); }
                            ChatTransportEvent::FilesReady(peer) => { self.files_connecting.remove(peer); }
                            ChatTransportEvent::Unavailable(peer) => self.disconnect_peer(peer),
                            _ => {}
                        }
                        return Some(event.event);
                    }
                },
                event = self.media.recv() => {
                    if let Some(event) = self.handle_media_event(event?) {
                        return Some(event);
                    }
                },
            }
        }
    }

    fn attach(&mut self, peer: String, channel: DataChannel, lifetime: PeerLifetime) {
        if self.stop.is_cancelled()
            || !self
                .engine
                .peer_lifetime(&peer)
                .is_some_and(|current| current.is_alive() && current.is_same(&lifetime))
        {
            channel.close();
            return;
        }
        let file = channel.label() == "zabor-chat-files-v1";
        if !file && channel.label() != "zabor-chat-v1" {
            channel.close();
            return;
        }
        let current = if file {
            self.files.get(&peer)
        } else {
            self.control.get(&peer)
        };
        if let Some(current) = current.filter(|current| current.lifetime.is_same(&lifetime)) {
            let replaceable_file = file
                && (current.failed.load(Ordering::Acquire)
                    || matches!(
                        current.channel.state(),
                        DataChannelState::Closed | DataChannelState::Closing
                    ));
            if !replaceable_file {
                let previous = current.channel.id();
                let incoming = channel.id();
                if previous >= 0 && previous == incoming {
                    return;
                }
                if previous < 0 || incoming < 0 || previous < incoming {
                    channel.close();
                    return;
                }
            }
        }
        let sender = self.sender.clone();
        let id = peer.clone();
        let active = Arc::new(AtomicBool::new(true));
        let failed = Arc::new(AtomicBool::new(false));
        let state_revision = Arc::new(AtomicU64::new(0));
        let incompatible = Arc::new(AtomicBool::new(false));
        let credits = file.then(|| crate::files::flow::Credits::new(self.owner.clone(), peer.clone(), lifetime.clone(), active.clone(), failed.clone(), &self.stop, self.changed.clone()));
        let callback_credits = credits.clone();
        let callback_incompatible = incompatible.clone();
        let changed = self.changed.clone();
        let callback_failed = failed.clone();
        let live = lifetime.clone();
        let callback_active = active.clone();
        let stop = self.stop.clone();
        channel.on_message(Some(Box::new(move |buffer| {
            if stop.is_cancelled()
                || !live.is_alive()
                || !callback_active.load(Ordering::Acquire)
                || callback_failed.load(Ordering::Acquire)
                || callback_incompatible.load(Ordering::Acquire)
                || buffer.data.len() > 256 * 1024
                || buffer.binary != file
            {
                return;
            }
            if callback_credits.as_ref().is_some_and(|credits| credits.receive(buffer.data)) { return; }
            if let Some(credits) = &callback_credits {
                if !credits.accepts(buffer.data) {
                    callback_incompatible.store(true, Ordering::Release);
                    credits.close();
                    changed.notify_one();
                    return;
                }
            }
            let event = if buffer.binary {
                ChatTransportEvent::Binary(id.clone(), buffer.data.to_vec())
            } else {
                let Ok(text) = std::str::from_utf8(buffer.data) else {
                    return;
                };
                ChatTransportEvent::Text(id.clone(), text.into())
            };
            if sender.try_send(TransportMessage {
                event,
                lifetime: live.clone(),
                active: callback_active.clone(),
            }).is_err() {
                callback_failed.store(true, Ordering::Release);
                changed.notify_one();
                if let Some(credits) = &callback_credits { credits.close(); }
            }
        })));
        let sender = self.sender.clone();
        let id = peer.clone();
        let live = lifetime.clone();
        let callback_active = active.clone();
        let callback_failed = failed.clone();
        let stop = self.stop.clone();
        let callback_revision = state_revision.clone();
        let callback_credits = credits.clone();
        let changed = self.changed.clone();
        channel.on_state_change(Some(Box::new(move |state| {
            if stop.is_cancelled() || !live.is_alive() || !callback_active.load(Ordering::Acquire) {
                return;
            }
            advance_state_revision(&callback_revision);
            let event = match state {
                DataChannelState::Open => {
                    if file {
                        ChatTransportEvent::FilesReady(id.clone())
                    } else {
                        ChatTransportEvent::Ready(id.clone())
                    }
                }
                DataChannelState::Closed => {
                    if let Some(credits) = &callback_credits { credits.close(); }
                    callback_failed.store(true, Ordering::Release);
                    changed.notify_one();
                    if file {
                        return;
                    }
                    ChatTransportEvent::Unavailable(id.clone())
                }
                _ => return,
            };
            let _ = sender.try_send(TransportMessage {
                event,
                lifetime: live.clone(),
                active: callback_active.clone(),
            });
        })));
        if channel.state() == DataChannelState::Open {
            let _ = self.sender.try_send(TransportMessage {
                event: if file {
                    ChatTransportEvent::FilesReady(peer.clone())
                } else {
                    ChatTransportEvent::Ready(peer.clone())
                },
                lifetime: lifetime.clone(),
                active: active.clone(),
            });
        }
        let binding = ChannelBinding {
            channel,
            active,
            lifetime,
            failed,
            credits,
            incompatible,
            incompatibility_reported: false,
            state_revision,
        };
        if file {
            self.files.insert(peer, binding);
        } else {
            self.control.insert(peer, binding);
        }
    }
}

impl Drop for ChatTransport {
    fn drop(&mut self) {
        self.events.close();
        self.control.clear();
        self.files.clear();
        self.engine.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    fn query_fixture() -> ChatTransport {
        let mut transport =
            ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
        let channel = transport
            .engine
            .create_data_channel(
                "bob",
                "zabor-chat-v1",
                DataChannelInit {
                    negotiated: true,
                    id: 9,
                    ..Default::default()
                },
            )
            .unwrap();
        transport.attach(
            "bob".into(),
            channel,
            transport.engine.peer_lifetime("bob").unwrap(),
        );
        transport
    }

    async fn connected_file_pair() -> (ChatTransport, ChatTransport) {
        timeout(Duration::from_secs(15), async {
            let mut alice = ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
            let mut bob = ChatTransport::new("bob".into(), ["alice".into()], vec![], false).unwrap();
            for label in ["zabor-chat-v1", "zabor-chat-files-v1"] {
                let channel = alice.engine.create_data_channel("bob", label, DataChannelInit::default()).unwrap();
                alice.attach("bob".into(), channel, alice.engine.peer_lifetime("bob").unwrap());
            }
            let offer = alice.engine.offer("bob", false).await.unwrap();
            let answer = bob.engine.receive_offer("alice", &offer).await.unwrap().unwrap();
            alice.engine.receive_answer("bob", &answer).await.unwrap();
            let mut ready = [false; 4];
            while !ready.iter().all(|ready| *ready) {
                let (side, event) = tokio::select! {
                    event = alice.next_event() => (0, event.unwrap()),
                    event = bob.next_event() => (1, event.unwrap()),
                };
                match event {
                    ChatTransportEvent::Ice(_, payload) => {
                        let target = if side == 0 { &mut bob } else { &mut alice };
                        target.engine.receive_ice(if side == 0 { "alice" } else { "bob" }, payload.strip_prefix("zabor-chat:").unwrap()).await.unwrap();
                    },
                    ChatTransportEvent::Ready(_) => ready[side * 2] = true,
                    ChatTransportEvent::FilesReady(_) => ready[side * 2 + 1] = true,
                    _ => panic!("unexpected channel admission event"),
                }
            }
            (alice, bob)
        }).await.unwrap()
    }

    async fn file_data_event(transport: &mut ChatTransport, blocked: &BTreeSet<String>) -> Option<ChatTransportEvent> {
        loop {
            match transport.next_event_with_files(blocked).await? {
                ChatTransportEvent::Ready(_) | ChatTransportEvent::FilesReady(_) => {},
                event => return Some(event),
            }
        }
    }

    #[tokio::test]
    async fn unsupported_file_flood_is_refused_before_inbox_admission_and_keeps_original_control_alive() {
        let (alice, mut bob) = connected_file_pair().await;
        let header = crate::files::ChunkHeader { version: 1, sender_id: "alice".into(), target_id: "bob".into(), message_id: "message".into(), transfer_id: "transfer".into(), kind: "file-begin".into(), offset: None };
        let frame = crate::files::encode_frame(&header, &[]).unwrap();
        let channel = alice.file_channel("bob").unwrap();
        for _ in 0..65 { channel.send(&frame, true).unwrap(); }
        let blocked = BTreeSet::from(["alice".to_owned()]);
        assert!(matches!(timeout(Duration::from_secs(2), file_data_event(&mut bob, &blocked)).await.unwrap(), Some(ChatTransportEvent::FilesIncompatible(peer)) if peer == "alice"));
        assert!(bob.file_sender("alice").is_none());
        assert!(!bob.files["alice"].failed.load(Ordering::Acquire));
        assert!(timeout(Duration::from_millis(30), file_data_event(&mut bob, &blocked)).await.is_err());
        alice.control["bob"].channel.send(b"after-explicit-refusal", false).unwrap();
        assert!(matches!(timeout(Duration::from_secs(2), file_data_event(&mut bob, &blocked)).await.unwrap(), Some(ChatTransportEvent::Text(peer, text)) if peer == "alice" && text == "after-explicit-refusal"));
        assert!(bob.control_open("alice"));
    }

    #[tokio::test]
    async fn exact_native_consumption_receipt_bypasses_blocked_binary_dequeue_without_an_early_credit() {
        let (alice, mut bob) = connected_file_pair().await;
        let header = crate::files::ChunkHeader { version: 1, sender_id: "alice".into(), target_id: "bob".into(), message_id: "message".into(), transfer_id: "transfer".into(), kind: "file-begin".into(), offset: None };
        let sender = alice.file_sender("bob").unwrap();
        let permit = sender.credits.begin(&header, 0).unwrap();
        let mut waiting = permit.expect(&header, 0).unwrap();
        sender.channel.send(&permit.encode(&header, &[]).unwrap(), true).unwrap();
        let frame = match timeout(Duration::from_secs(2), file_data_event(&mut bob, &BTreeSet::new())).await.unwrap().unwrap() {
            ChatTransportEvent::Binary(peer, frame) if peer == "alice" => frame,
            _ => panic!("expected the original native file frame"),
        };
        assert_eq!(waiting.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty));
        let consumption = bob.file_consumption("alice", &frame).unwrap();
        consumption.send().unwrap();
        assert!(timeout(Duration::from_secs(2), permit.wait(waiting, &CancellationToken::new())).await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn held_binary_selection_preserves_one_original_sixty_four_event_bound_and_fifo_while_servicing_text(
    ) {
        let mut transport = query_fixture();
        let lifetime = transport.engine.peer_lifetime("bob").unwrap();
        let active = Arc::new(AtomicBool::new(true));
        for index in 0..60 {
            assert!(transport
                .sender
                .try_send(TransportMessage {
                    event: ChatTransportEvent::Binary("bob".into(), vec![index]),
                    lifetime: lifetime.clone(),
                    active: active.clone()
                })
                .is_ok());
        }
        for index in 0..4 {
            assert!(transport
                .sender
                .try_send(TransportMessage {
                    event: ChatTransportEvent::Text("bob".into(), index.to_string()),
                    lifetime: lifetime.clone(),
                    active: active.clone()
                })
                .is_ok());
        }
        assert!(matches!(
            transport.sender.try_send(TransportMessage {
                event: ChatTransportEvent::Text("bob".into(), "overflow".into()),
                lifetime: lifetime.clone(),
                active: active.clone()
            }),
            Err(mpsc::error::TrySendError::Full(_))
        ));
        let blocked = BTreeSet::from(["bob".into()]);
        for index in 0..4 {
            assert!(
                matches!(timeout(Duration::from_secs(1), transport.next_event_with_files(&blocked)).await, Ok(Some(ChatTransportEvent::Text(peer, text))) if peer == "bob" && text == index.to_string())
            );
        }
        assert!(timeout(
            Duration::from_millis(20),
            transport.next_event_with_files(&blocked)
        )
        .await
        .is_err());
        assert!(transport
            .sender
            .try_send(TransportMessage {
                event: ChatTransportEvent::Text("bob".into(), "after-cancelled-wait".into()),
                lifetime,
                active
            })
            .is_ok());
        assert!(
            matches!(timeout(Duration::from_secs(1), transport.next_event_with_files(&blocked)).await, Ok(Some(ChatTransportEvent::Text(_, text))) if text == "after-cancelled-wait")
        );
        for index in 0..60 {
            assert!(
                matches!(timeout(Duration::from_secs(1), transport.next_event()).await, Ok(Some(ChatTransportEvent::Binary(peer, bytes))) if peer == "bob" && bytes == [index])
            );
        }
    }

    #[test]
    fn original_native_control_receipt_is_weak_and_rejects_foreign_revision_or_failed_binding() {
        let transport = query_fixture();
        let binding = &transport.control["bob"];
        let active_owners = Arc::strong_count(&binding.active);
        let revision_owners = Arc::strong_count(&binding.state_revision);
        let observed = transport.control_query("bob").unwrap().inspect().unwrap();
        assert_eq!(Arc::strong_count(&binding.active), active_owners);
        assert_eq!(Arc::strong_count(&binding.state_revision), revision_owners);
        assert_eq!(
            transport.observed_control("bob", &observed),
            Some(transport.control_open("bob"))
        );
        let foreign = query_fixture();
        assert_eq!(foreign.observed_control("bob", &observed), None);
        assert_eq!(transport.observed_control("stranger", &observed), None);
        advance_state_revision(&binding.state_revision);
        assert_eq!(transport.observed_control("bob", &observed), None);
        let fresh = transport.control_query("bob").unwrap().inspect().unwrap();
        assert!(transport.observed_control("bob", &fresh).is_some());
        binding.failed.store(true, Ordering::Release);
        assert_eq!(transport.observed_control("bob", &fresh), None);
        assert!(transport.control_query("bob").unwrap().inspect().is_none());
    }

    #[test]
    fn original_control_query_and_receipt_cannot_cross_lower_binding_or_friend_retirement() {
        for replacing in [false, true] {
            let mut transport = query_fixture();
            let query = transport.control_query("bob").unwrap();
            let observed = transport.control_query("bob").unwrap().inspect().unwrap();
            if replacing {
                let channel = transport
                    .engine
                    .create_data_channel(
                        "bob",
                        "zabor-chat-v1",
                        DataChannelInit {
                            negotiated: true,
                            id: 2,
                            ..Default::default()
                        },
                    )
                    .unwrap();
                transport.attach(
                    "bob".into(),
                    channel,
                    transport.engine.peer_lifetime("bob").unwrap(),
                );
                assert_eq!(transport.control["bob"].channel.id(), 2);
                let fresh = transport.control_query("bob").unwrap().inspect().unwrap();
                assert!(transport.observed_control("bob", &fresh).is_some());
                transport.control["bob"]
                    .state_revision
                    .store(u64::MAX, Ordering::Release);
                advance_state_revision(&transport.control["bob"].state_revision);
                assert_eq!(
                    transport.control["bob"]
                        .state_revision
                        .load(Ordering::Acquire),
                    u64::MAX
                );
                assert_eq!(transport.observed_control("bob", &fresh), None);
                assert!(transport.control_query("bob").unwrap().inspect().is_none());
            } else {
                transport.set_friends(&[]);
                assert!(transport.control_query("bob").is_none());
            }
            assert!(query.inspect().is_none());
            assert_eq!(transport.observed_control("bob", &observed), None);
        }
    }

    #[tokio::test]
    async fn original_native_closed_callback_invalidates_receipt_without_a_cached_open_state() {
        let transport = query_fixture();
        let observed = transport.control_query("bob").unwrap().inspect().unwrap();
        let binding = &transport.control["bob"];
        let revision = binding.state_revision.load(Ordering::Acquire);
        binding.channel.close();
        timeout(Duration::from_secs(2), async {
            while binding.state_revision.load(Ordering::Acquire) == revision {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(transport.observed_control("bob", &observed), None);
        assert!(transport.control_query("bob").unwrap().inspect().is_none());
    }

    #[tokio::test]
    async fn queued_original_lower_channel_replaces_failed_higher_binding_before_peer_unavailable()
    {
        for (label, base) in [("zabor-chat-v1", 0), ("zabor-chat-files-v1", 10)] {
            let mut transport =
                ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
            let high = transport
                .engine
                .create_data_channel(
                    "bob",
                    label,
                    DataChannelInit {
                        negotiated: true,
                        id: 9 + base,
                        ..Default::default()
                    },
                )
                .unwrap();
            let lifetime = transport.engine.peer_lifetime("bob").unwrap();
            transport.attach("bob".into(), high, lifetime.clone());
            let current = if base == 0 {
                &transport.control["bob"]
            } else {
                &transport.files["bob"]
            };
            let retired = current.active.clone();
            current.failed.store(true, Ordering::Release);
            transport
                .sender
                .try_send(TransportMessage {
                    event: ChatTransportEvent::Unavailable("bob".into()),
                    lifetime: lifetime.clone(),
                    active: retired.clone(),
                })
                .unwrap_or_else(|_| panic!("owned-original-unavailable-queue-required"));
            let low = transport
                .engine
                .create_data_channel(
                    "bob",
                    label,
                    DataChannelInit {
                        negotiated: true,
                        id: 2 + base,
                        ..Default::default()
                    },
                )
                .unwrap();
            let (sender, media) = mpsc::channel(8);
            transport.media = media;
            sender
                .try_send(MediaEvent::DataChannel {
                    peer: "bob".into(),
                    channel: low,
                    lifetime: lifetime.clone(),
                })
                .unwrap_or_else(|_| panic!("owned-original-channel-queue-required"));
            assert!(timeout(Duration::from_millis(50), transport.next_event())
                .await
                .is_err());
            let current = if base == 0 {
                &transport.control["bob"]
            } else {
                &transport.files["bob"]
            };
            assert_eq!(current.channel.id(), 2 + base);
            assert!(!current.failed.load(Ordering::Acquire));
            assert!(current.lifetime.is_alive() && current.lifetime.is_same(&lifetime));
            assert!(!retired.load(Ordering::Acquire));
            current.failed.store(true, Ordering::Release);
            assert!(
                matches!(timeout(Duration::from_secs(1), transport.next_event()).await.unwrap(), Some(ChatTransportEvent::Unavailable(peer)) if peer == "bob")
            );
            assert!(!lifetime.is_alive());
        }
    }

    #[tokio::test]
    async fn crossed_original_offers_keep_control_and_file_channels_on_the_same_assigned_sctp_pair()
    {
        let mut alice = ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
        let mut bob = ChatTransport::new("bob".into(), ["alice".into()], vec![], false).unwrap();
        for (transport, peer) in [(&mut alice, "bob"), (&mut bob, "alice")] {
            for label in ["zabor-chat-v1", "zabor-chat-files-v1"] {
                let channel = transport
                    .engine
                    .create_data_channel(peer, label, DataChannelInit::default())
                    .unwrap();
                let lifetime = transport.engine.peer_lifetime(peer).unwrap();
                transport.attach(peer.into(), channel, lifetime);
            }
        }
        let alice_offer = alice.engine.offer("bob", false).await.unwrap();
        let bob_offer = bob.engine.offer("alice", false).await.unwrap();
        assert!(alice
            .engine
            .receive_offer("bob", &bob_offer)
            .await
            .unwrap()
            .is_none());
        let answer = bob
            .engine
            .receive_offer("alice", &alice_offer)
            .await
            .unwrap()
            .unwrap();
        alice.engine.receive_answer("bob", &answer).await.unwrap();
        let result = timeout(Duration::from_secs(30), async {
            let mut ready = [false; 4];
            loop {
                let matched = [
                    (alice.control.get("bob"), bob.control.get("alice")),
                    (alice.files.get("bob"), bob.files.get("alice")),
                ].into_iter().all(|(first, second)| matches!((first, second), (Some(first), Some(second)) if first.is_open() && second.is_open() && first.channel.id() >= 0 && first.channel.id() == second.channel.id()));
                if ready.iter().all(|ready| *ready) && matched {
                    break;
                }
                let (side, event) = tokio::select! {
                    event = alice.next_event() => (0, event),
                    event = bob.next_event() => (1, event),
                };
                match (side, event) {
                    (0, Some(ChatTransportEvent::Ice(_, payload))) => bob
                        .engine
                        .receive_ice("alice", payload.strip_prefix("zabor-chat:").unwrap())
                        .await
                        .unwrap(),
                    (1, Some(ChatTransportEvent::Ice(_, payload))) => alice
                        .engine
                        .receive_ice("bob", payload.strip_prefix("zabor-chat:").unwrap())
                        .await
                        .unwrap(),
                    (side, Some(ChatTransportEvent::Ready(_))) => ready[side * 2] = true,
                    (side, Some(ChatTransportEvent::FilesReady(_))) => ready[side * 2 + 1] = true,
                    (_, Some(ChatTransportEvent::Unavailable(_)) | None) => return Err(()),
                    _ => {}
                }
            }
            Ok(())
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            let channels = |transport: &ChatTransport| {
                transport
                    .control
                    .values()
                    .chain(transport.files.values())
                    .map(|binding| {
                        json!({
                            "sid": binding.channel.id(),
                            "file": binding.channel.label() == "zabor-chat-files-v1",
                            "open": binding.is_open(),
                            "failed": binding.failed.load(Ordering::Acquire),
                            "alive": binding.lifetime.is_alive(),
                        })
                    })
                    .take(4)
                    .collect::<Vec<_>>()
            };
            eprintln!(
                "{}",
                json!({"event": "owned-crossed-channel-failure", "deadline": result.is_err(), "sides": [channels(&alice), channels(&bob)]})
            );
        }
        assert!(
            matches!(result, Ok(Ok(()))),
            "owned-crossed-channel-pair-required"
        );
        for (first, second) in [
            (&alice.control["bob"], &bob.control["alice"]),
            (&alice.files["bob"], &bob.files["alice"]),
        ] {
            assert!(first.is_open() && second.is_open());
            assert!(first.channel.id() >= 0);
            assert_eq!(first.channel.id(), second.channel.id());
        }
    }

    #[tokio::test]
    async fn duplicate_chat_channels_select_same_original_lowest_sctp_id_and_reject_foreign_lifetime(
    ) {
        let mut transport =
            ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
        for (label, base) in [("zabor-chat-v1", 0), ("zabor-chat-files-v1", 10)] {
            let high = transport
                .engine
                .create_data_channel(
                    "bob",
                    label,
                    DataChannelInit {
                        negotiated: true,
                        id: 9 + base,
                        ..Default::default()
                    },
                )
                .unwrap();
            let lifetime = transport.engine.peer_lifetime("bob").unwrap();
            transport.attach("bob".into(), high, lifetime.clone());
            let low = transport
                .engine
                .create_data_channel(
                    "bob",
                    label,
                    DataChannelInit {
                        negotiated: true,
                        id: 2 + base,
                        ..Default::default()
                    },
                )
                .unwrap();
            transport.attach("bob".into(), low, lifetime.clone());
            let ignored = transport
                .engine
                .create_data_channel(
                    "bob",
                    label,
                    DataChannelInit {
                        negotiated: true,
                        id: 7 + base,
                        ..Default::default()
                    },
                )
                .unwrap();
            transport.attach("bob".into(), ignored, lifetime.clone());
            let binding = if label == "zabor-chat-v1" {
                transport.control.get("bob")
            } else {
                transport.files.get("bob")
            }
            .unwrap();
            assert_eq!(binding.channel.id(), 2 + base);
            assert!(binding.lifetime.is_same(&lifetime) && binding.lifetime.is_alive());
            let active = binding.active.clone();
            let same = binding.channel.clone();
            transport.attach("bob".into(), same.clone(), lifetime.clone());
            assert!(!matches!(
                same.state(),
                DataChannelState::Closing | DataChannelState::Closed
            ));
            let mut foreign =
                ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
            let channel = foreign
                .engine
                .create_data_channel(
                    "bob",
                    label,
                    DataChannelInit {
                        negotiated: true,
                        id: 0,
                        ..Default::default()
                    },
                )
                .unwrap();
            transport.attach(
                "bob".into(),
                channel,
                foreign.engine.peer_lifetime("bob").unwrap(),
            );
            assert!(active.load(Ordering::Acquire));
        }
    }

    #[tokio::test]
    async fn revoked_owner_blocks_queued_transport_events_and_drop_closes_peer_lifetimes() {
        use crate::critical_intents::{CriticalAction, CriticalIntents};

        let intents = CriticalIntents::default();
        let stop = intents.session_token(intents.ticket());
        let mut transport =
            ChatTransport::with_stop("alice".into(), ["bob".into()], vec![], false, stop.clone())
                .unwrap();
        for label in ["zabor-chat-v1", "zabor-chat-files-v1"] {
            let channel = transport
                .engine
                .create_data_channel("bob", label, DataChannelInit::default())
                .unwrap();
            transport.attach(
                "bob".into(),
                channel,
                transport.engine.peer_lifetime("bob").unwrap(),
            );
        }
        let binding = transport.control.get("bob").unwrap();
        let lifetime = binding.lifetime.clone();
        let active = binding.active.clone();
        transport
            .sender
            .try_send(TransportMessage {
                event: ChatTransportEvent::Text("bob".into(), "old-owner".into()),
                lifetime: lifetime.clone(),
                active: active.clone(),
            })
            .unwrap_or_else(|_| panic!("Fixture queue failed"));
        intents.request(CriticalAction::Leave);
        assert!(!stop.is_cancelled());
        assert!(lifetime.is_alive());
        intents.request(CriticalAction::Logout);
        assert!(stop.is_cancelled());
        assert!(timeout(Duration::from_secs(2), transport.next_event())
            .await
            .unwrap()
            .is_none());
        assert!(!transport.send_control(&OutboundPacket {
            peer: "bob".into(),
            payload: "old-owner".into(),
            direct: None
        }));
        assert!(transport.file_channel("bob").is_none());
        drop(transport);
        assert!(!active.load(Ordering::Acquire));
        assert!(!lifetime.is_alive());
    }

    #[tokio::test]
    async fn direct_chat_delivers_and_discards_queued_packets_after_friend_revocation() {
        timeout(Duration::from_secs(15), async {
            let mut alice = ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
            let mut bob = ChatTransport::new("bob".into(), ["alice".into()], vec![], false).unwrap();
            let channel = alice.engine.create_data_channel("bob", "zabor-chat-v1", DataChannelInit::default()).unwrap();
            let lifetime = alice.engine.peer_lifetime("bob").unwrap();
            alice.attach("bob".into(), channel, lifetime);
            let offer = alice.engine.offer("bob", false).await.unwrap();
            let answer = bob.engine.receive_offer("alice", &offer).await.unwrap().unwrap();
            alice.engine.receive_answer("bob", &answer).await.unwrap();
            let mut ready = (false, false);
            while !ready.0 || !ready.1 {
                tokio::select! {
                    event = alice.next_event() => match event.unwrap() {
                        ChatTransportEvent::Ice(_, payload) => bob.engine.receive_ice("alice", payload.strip_prefix("zabor-chat:").unwrap()).await.unwrap(),
                        ChatTransportEvent::Ready(_) => ready.0 = true,
                        _ => {},
                    },
                    event = bob.next_event() => match event.unwrap() {
                        ChatTransportEvent::Ice(_, payload) => alice.engine.receive_ice("bob", payload.strip_prefix("zabor-chat:").unwrap()).await.unwrap(),
                        ChatTransportEvent::Ready(_) => ready.1 = true,
                        _ => {},
                    },
                }
            }
            let packet = OutboundPacket { peer: "bob".into(), payload: "fallback".into(), direct: Some("direct-fixture".into()) };
            assert!(alice.send_control(&packet));
            loop {
                if let ChatTransportEvent::Text(peer, text) = bob.next_event().await.unwrap() {
                    assert_eq!((peer.as_str(), text.as_str()), ("alice", "direct-fixture"));
                    break;
                }
            }
            assert!(alice.send_control(&packet));
            let queued = loop {
                let message = bob.events.recv().await.unwrap();
                if matches!(message.event, ChatTransportEvent::Text(_, _)) { break message; }
            };
            assert!(queued.lifetime.is_alive());
            assert!(queued.active.load(Ordering::Acquire));
            let lifetime = queued.lifetime.clone();
            let active = queued.active.clone();
            assert!(bob.sender.try_send(queued).is_ok());
            bob.set_friends(&[]);
            assert!(!lifetime.is_alive());
            assert!(!active.load(Ordering::Acquire));
            assert!(timeout(Duration::from_millis(50), bob.next_event()).await.is_err());
            assert!(!bob.send_control(&OutboundPacket { peer: "alice".into(), payload: "revoked".into(), direct: None }));
        }).await.unwrap();
    }

    #[tokio::test]
    async fn file_workflow_stages_signals_transfers_verifies_and_atomically_saves_over_sctp() {
        use crate::chat::ChatEngine;
        use crate::chat_crypto::ChatIdentity;
        use crate::chat_store::{ChatStore, EPOCH_TEST_MS};
        use crate::file_jobs::{FileEvent, FileJobs};

        timeout(Duration::from_secs(30), async {
            let root = tempfile::tempdir().unwrap();
            let source = root.path().join("original file.bin");
            let target = root.path().join("saved file.bin");
            let bytes: Vec<u8> = (0..2 * 1024 * 1024).map(|index| (index % 251) as u8).collect();
            std::fs::write(&source, &bytes).unwrap();
            std::fs::write(&target, b"old destination").unwrap();
            let mut a = ChatEngine::new("alice".into(), ChatIdentity::generate(), ChatStore::open(&root.path().join("alice.sqlite")).unwrap());
            let mut b = ChatEngine::new("bob".into(), ChatIdentity::generate(), ChatStore::open(&root.path().join("bob.sqlite")).unwrap());
            a.set_friends(["bob".into()]); b.set_friends(["alice".into()]);
            a.set_file_root(&root.path().join("alice")).unwrap(); b.set_file_root(&root.path().join("bob")).unwrap();
            let mut jobs_a = FileJobs::new(&root.path().join("alice"));
            let mut jobs_b = FileJobs::new(&root.path().join("bob"));
            let mut alice = ChatTransport::new("alice".into(), ["bob".into()], vec![], false).unwrap();
            let mut bob = ChatTransport::new("bob".into(), ["alice".into()], vec![], false).unwrap();
            for label in ["zabor-chat-v1", "zabor-chat-files-v1"] {
                let channel = alice.engine.create_data_channel("bob", label, DataChannelInit::default()).unwrap();
                alice.attach("bob".into(), channel, alice.engine.peer_lifetime("bob").unwrap());
            }
            let offer = alice.engine.offer("bob", false).await.unwrap();
            let answer = bob.engine.receive_offer("alice", &offer).await.unwrap().unwrap();
            alice.engine.receive_answer("bob", &answer).await.unwrap();
            let mut ready = [false; 4];
            let mut staged = false;
            let mut requested = false;
            let now = EPOCH_TEST_MS * 3;
            enum Event { Alice(ChatTransportEvent), Bob(ChatTransportEvent), JobAlice(FileEvent), JobBob(FileEvent) }
            loop {
                for packet in jobs_a.pump(&mut a, Some(&alice), now) { assert!(alice.send_control(&packet)); }
                for packet in jobs_b.pump(&mut b, Some(&bob), now) { assert!(bob.send_control(&packet)); }
                if ready.iter().all(|ready| *ready) && !staged {
                    jobs_a.stage("bob".into(), source.clone()).unwrap(); staged = true;
                }
                if !requested {
                    if let Some(message) = b.messages("alice", now).unwrap().first() {
                        let packet = b.request_file("alice", &message.id, now).unwrap();
                        jobs_b.set_target("alice", &message.id, target.clone());
                        assert!(bob.send_control(&packet)); requested = true;
                    }
                }
                let event = tokio::select! {
                    event = alice.next_event() => Event::Alice(event.unwrap()),
                    event = bob.next_event() => Event::Bob(event.unwrap()),
                    event = async { if jobs_a.has_jobs() { jobs_a.next_event().await } else { std::future::pending().await } } => Event::JobAlice(event.unwrap()),
                    event = async { if jobs_b.has_jobs() { jobs_b.next_event().await } else { std::future::pending().await } } => Event::JobBob(event.unwrap()),
                };
                match event {
                    Event::Alice(ChatTransportEvent::Ice(_, payload)) => bob.engine.receive_ice("alice", payload.strip_prefix("zabor-chat:").unwrap()).await.unwrap(),
                    Event::Bob(ChatTransportEvent::Ice(_, payload)) => alice.engine.receive_ice("bob", payload.strip_prefix("zabor-chat:").unwrap()).await.unwrap(),
                    Event::Alice(ChatTransportEvent::Ready(_)) => { ready[0] = true; assert!(alice.send_control(&a.open("bob").unwrap())); },
                    Event::Bob(ChatTransportEvent::Ready(_)) => { ready[1] = true; assert!(bob.send_control(&b.open("alice").unwrap())); },
                    Event::Alice(ChatTransportEvent::FilesReady(_)) => ready[2] = true,
                    Event::Bob(ChatTransportEvent::FilesReady(_)) => ready[3] = true,
                    Event::Alice(ChatTransportEvent::Text(peer, text)) => { for packet in a.receive_direct(&peer, &text, now).unwrap() { assert!(alice.send_control(&packet)); } },
                    Event::Bob(ChatTransportEvent::Text(peer, text)) => { for packet in b.receive_direct(&peer, &text, now).unwrap() { assert!(bob.send_control(&packet)); } },
                    Event::Bob(ChatTransportEvent::Binary(peer, bytes)) => {
                        let consumption = bob.file_consumption(&peer, &bytes).unwrap();
                        let (id, _, complete) = b.receive_file(&peer, &bytes, now).unwrap();
                        consumption.send().unwrap();
                        if complete { jobs_b.finish_incoming(&b, &peer, &id, now).unwrap(); }
                    },
                    Event::JobAlice(FileEvent::Staged { peer, file }) => {
                        let file = file.unwrap();
                        let packets = a.send_file(&peer, file.info().clone(), now).unwrap(); file.commit();
                        for packet in packets { assert!(alice.send_control(&packet)); }
                    },
                    Event::JobAlice(FileEvent::Sent { success, .. }) => assert!(success),
                    Event::JobBob(FileEvent::Saved { peer, id, stored_name, path }) => {
                        let path = path.unwrap();
                        b.saved_file(&peer, &id, &stored_name, &path, now).unwrap();
                        assert_eq!(std::fs::read(&path).unwrap(), bytes);
                        assert_eq!(std::fs::read(&source).unwrap(), bytes);
                        assert_eq!(b.messages("alice", now).unwrap()[0].file.as_ref().unwrap()["transferState"], "available");
                        assert_eq!(std::fs::read_dir(root.path().join("bob")).unwrap().count(), 1);
                        break;
                    },
                    _ => panic!("unexpected file workflow event"),
                }
            }
        }).await.unwrap();
    }

    #[tokio::test]
    async fn file_channel_failure_preserves_open_control_channel() {
        let (alice, mut bob) = connected_file_pair().await;
        assert!(bob.control_open("alice"));
        assert!(bob.files_open("alice"));
        let file_failed = bob.files["alice"].failed.clone();
        file_failed.store(true, Ordering::Release);
        bob.changed.notify_one();
        alice.control["bob"].channel.send(b"control-survives", false).unwrap();
        let event = timeout(Duration::from_secs(2), bob.next_event()).await.unwrap();
        assert!(matches!(event, Some(ChatTransportEvent::Text(peer, text)) if peer == "alice" && text == "control-survives"));
        assert!(bob.control_open("alice"));
        assert!(!bob.files.contains_key("alice"));
    }
}
