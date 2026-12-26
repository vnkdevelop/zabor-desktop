use crate::stream_contract::{
    Context, Error, FrameRequest, Interest, InterestReceipt, Snapshot, Source,
    MAX_STREAMS,
};
#[cfg(test)]
use crate::stream_contract::CaptureAction;
use crate::stream_packet;
use std::collections::BTreeSet;
use std::sync::{atomic::Ordering, Arc, Mutex};
use std::time::Instant;
use zabor_native::application::{Application, FrameUpdate, UiEvent};
use zabor_native::application::account::{Error as ApplicationAccountError, Operation, Outcome, StreamAction, StreamBinding, StreamContext, StreamResult, StreamSource, StreamSources, StreamDemand};
use zabor_native::application::ApplicationError;
use zabor_native::critical_intents::{IntentScope, IntentTicket};
use zabor_native::media::PeerLifetime;
use zabor_native::video::{VideoFrameStamp, VideoSourceLease};

struct Slot {
    source: Source,
    lifetime: PeerLifetime,
    since: Instant,
    sequence: u32,
    latest: Option<FrameUpdate>,
    displayed: Option<VideoFrameStamp>,
    displayed_source: Option<Arc<zabor_native::remote_viewer::desktop::P2pFrameSource>>,
    native: Option<VideoSourceLease>,
}

struct State {
    closed: bool,
    revision: u32,
    source_generation: u32,
    sharing: bool,
    slots: [Option<Slot>; MAX_STREAMS],
    desired: Option<Interest>,
    desired_state_revision: u32,
    accepted: Option<InterestReceipt>,
    retiring: Vec<VideoSourceLease>,
    capture_cleanup: Option<zabor_native::voice::StreamCleanupLease>,
}

pub(crate) struct Retirement {
    pub receivers: Vec<VideoSourceLease>,
    pub capture: Option<zabor_native::voice::StreamCleanupLease>,
}

pub struct StreamBridge {
    application: Arc<Application>,
    ticket: IntentTicket,
    channel_epoch: u64,
    context: Context,
    #[cfg(test)]
    peers: BTreeSet<String>,
    state: Mutex<State>,
}

impl StreamBridge {
    pub(crate) fn volume_action(&self, request: &crate::stream_contract::VolumeRequest) -> Result<(Source, zabor_native::application::account::StreamVolume), Error> {
        if !request.valid() { return Err(Error::Invalid); }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &request.context)?;
        self.prune(&mut state)?;
        let slot = state.slots[usize::from(request.slot)].as_ref().ok_or(Error::Stale)?;
        if slot.source.source_generation != request.source_generation || slot.source.peer == self.context.owner { return Err(Error::Stale); }
        let lease = slot.native.as_ref().ok_or(Error::Stale)?;
        Ok((slot.source.clone(), zabor_native::application::account::StreamVolume {
            binding: self.binding(), source: StreamSource { peer: slot.source.peer.clone(),
                generation: self.application.video_generation.load(Ordering::Acquire), lease: lease.clone() }, volume: request.volume,
        }))
    }

    pub(crate) async fn volume(&self, request: &crate::stream_contract::VolumeRequest) -> Result<crate::stream_contract::VolumeReceipt, Error> {
        let (source, action) = self.volume_action(request)?;
        let expected = action.clone();
        let outcome = self.application.account_with_ticket(Operation::StreamVolume(action), std::time::Duration::from_secs(180), self.ticket).await.map_err(Self::account_error)?;
        let Outcome::StreamVolume(result) = outcome else { return Err(Error::Unavailable); };
        if result.binding != expected.binding || result.volume != expected.volume || result.source.peer != expected.source.peer
            || result.source.generation != expected.source.generation || !result.source.lease.is_same(&expected.source.lease) {
            return Err(Error::Stale);
        }
        let (current, _) = self.volume_action(request)?;
        if current != source { return Err(Error::Stale); }
        Ok(crate::stream_contract::VolumeReceipt { context: request.context.clone(), source, volume: request.volume, configured: true })
    }

    pub fn bind(
        application: Arc<Application>,
        ticket: IntentTicket,
        context: Context,
        peers: BTreeSet<String>,
    ) -> Result<Self, Error> {
        if !context.valid()
            || peers.len() > 128
            || peers.iter().any(|peer| !context.permits_peer(peer))
        {
            return Err(Error::Invalid);
        }
        if application.stop_token().is_cancelled()
            || !application.intents().is_current(ticket, IntentScope::Voice)
        {
            return Err(Error::Stale);
        }
        let channel_epoch = application.intents().channel_epoch();
        Ok(Self {
            application,
            ticket,
            channel_epoch,
            context,
            #[cfg(test)]
            peers,
            state: Mutex::new(State {
                closed: false,
                revision: 1,
                source_generation: 0,
                sharing: false,
                slots: std::array::from_fn(|_| None),
                desired: None,
                desired_state_revision: 0,
                accepted: None,
                retiring: Vec::new(),
                capture_cleanup: None,
            }),
        })
    }

    pub(crate) fn current(&self) -> bool {
        !self.application.stop_token().is_cancelled()
            && self.channel_epoch == self.application.intents().channel_epoch()
            && self
                .application
                .intents()
                .is_current(self.ticket, IntentScope::Voice)
    }

    pub(crate) fn context(&self) -> &Context { &self.context }
    pub(crate) fn ticket(&self) -> IntentTicket { self.ticket }

    pub(crate) fn seal_for_cleanup(&self) -> Result<Retirement, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.slots.iter().flatten().any(|slot| slot.native.is_none()) { return Err(Error::CleanupIncomplete); }
        Self::retire(&mut state);
        Ok(Retirement { receivers: std::mem::take(&mut state.retiring), capture: state.capture_cleanup.clone() })
    }

    pub(crate) async fn stop_native_capture(&self) -> Result<(), Error> {
        if !self.current() { return Err(Error::Stale); }
        let binding = self.binding();
        let result = self.application.account_with_ticket(Operation::Stream(StreamAction { binding: binding.clone(), operation: zabor_native::voice::StreamOperation::Stop }), std::time::Duration::from_secs(180), self.ticket).await.map_err(Self::account_error)?;
        let Outcome::Stream(result) = result else { return Err(Error::Unavailable); };
        if result.binding != binding || result.completion != zabor_native::voice::StreamCompletion::Stopped
            || result.sharing || !result.cleanup_complete || !self.current() { return Err(Error::Stale); }
        Ok(())
    }

    pub(crate) async fn clear_native_demand(&self) -> Result<(), Error> {
        if !self.current() { return Err(Error::Stale); }
        let binding = self.binding();
        let generation = self.application.video_generation.load(Ordering::Acquire);
        let action = StreamDemand { binding: binding.clone(), generation, sources: Vec::new(), focus: None };
        let result = self.application.account_with_ticket(Operation::StreamDemand(action), std::time::Duration::from_secs(180), self.ticket).await.map_err(Self::account_error)?;
        let Outcome::StreamDemand(result) = result else { return Err(Error::Unavailable); };
        if result.binding != binding || result.generation != generation || !result.peers.is_empty()
            || result.focus.is_some() || !result.retired_receivers_joined || !self.current()
        { return Err(Error::Stale); }
        Ok(())
    }

    fn binding(&self) -> StreamBinding {
        StreamBinding { owner: self.context.owner.clone(), context: match &self.context.voice {
            crate::stream_contract::VoiceContext::Channel { id } => StreamContext::Channel(id.clone()),
            crate::stream_contract::VoiceContext::Call { id } => StreamContext::Call(id.clone()),
        }, ticket: self.ticket, channel_epoch: self.channel_epoch }
    }

    fn account_error(error: ApplicationAccountError) -> Error {
        match error {
            ApplicationAccountError::Timeout => Error::Timeout,
            ApplicationAccountError::Busy | ApplicationAccountError::Application(ApplicationError::Full) => Error::Busy,
            ApplicationAccountError::Cancelled | ApplicationAccountError::SessionOwner | ApplicationAccountError::Application(ApplicationError::Stale | ApplicationError::Closed) => Error::Stale,
            _ => Error::Unavailable,
        }
    }

    pub async fn refresh_sources(&self, context: &Context) -> Result<Snapshot, Error> {
        self.snapshot(context)?;
        let binding = self.binding();
        let result = self.application.account_with_ticket(Operation::StreamSources(binding), std::time::Duration::from_secs(180), self.ticket).await.map_err(Self::account_error)?;
        let Outcome::StreamSources(result) = result else { return Err(Error::Unavailable); };
        let retired = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            self.check(&state, context)?;
            let mut retired = state.retiring.clone();
            for slot in state.slots.iter().flatten() {
                if let Some(native) = slot.native.as_ref().filter(|native| !result.sources.iter().any(|source| source.peer == slot.source.peer && native.is_same(&source.lease))) {
                    retired.push(native.clone());
                }
            }
            retired
        };
        for lease in retired {
            lease.wait_for_subscription_cleanup().await.map_err(|_| Error::CleanupIncomplete)?;
            if !self.current() { return Err(Error::Stale); }
        }
        self.synchronize_sources(result)?;
        self.snapshot(context)
    }

    pub(crate) fn synchronize_sources(&self, sources: StreamSources) -> Result<(), Error> {
        #[cfg(not(test))]
        if sources.cleanup.is_none() { return Err(Error::Stale); }
        if sources.binding != self.binding() || sources.generation != self.application.video_generation.load(Ordering::Acquire)
            || sources.sources.len() > 128 || sources.sources.iter().any(|source| source.generation != sources.generation || !source.lease.is_alive()
                || (source.peer != self.context.owner && !self.context.permits_peer(&source.peer))) { return Err(Error::Stale); }
        let mut peers = BTreeSet::new();
        if sources.sources.iter().any(|source| !peers.insert(&source.peer)) { return Err(Error::Invalid); }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &self.context)?;
        if state.capture_cleanup.as_ref().is_some_and(|original| sources.cleanup.as_ref().is_none_or(|fresh| !original.is_same(fresh))) { return Err(Error::Stale); }
        if state.capture_cleanup.is_none() { state.capture_cleanup = sources.cleanup; }
        for lease in &state.retiring {
            if !lease.subscription_cleanup_complete().map_err(|_| Error::CleanupIncomplete)? { return Err(Error::Busy); }
        }
        for slot in state.slots.iter().flatten() {
            if let Some(native) = slot.native.as_ref().filter(|native| !sources.sources.iter().any(|source| source.peer == slot.source.peer && native.is_same(&source.lease))) {
                if !native.subscription_cleanup_complete().map_err(|_| Error::CleanupIncomplete)? { return Err(Error::Busy); }
            }
        }
        state.retiring.clear();
        let mut changed = false;
        for slot in &mut state.slots {
            if slot.as_ref().is_some_and(|slot| !sources.sources.iter().any(|source| source.peer == slot.source.peer
                && slot.source.native_generation == source.generation.to_string()
                && slot.native.as_ref().is_some_and(|native| native.is_same(&source.lease)))) {
                *slot = None; changed = true;
            }
        }
        for native in &sources.sources {
            if state.slots.iter().flatten().any(|slot| slot.source.peer == native.peer) { continue; }
            let Some(index) = state.slots.iter().position(Option::is_none) else { continue; };
            let Some(generation) = state.source_generation.checked_add(1) else { Self::retire(&mut state); return Err(Error::Exhausted); };
            state.source_generation = generation;
            let source = Source { slot: index as u8, peer: native.peer.clone(), source_generation: generation, native_generation: native.generation.to_string(), source_epoch: native.lease.source_epoch().map(|epoch| epoch.to_string()) };
            state.slots[index] = Some(Slot { source, lifetime: native.lease.lifetime().clone(), since: Instant::now(), sequence: 0, latest: None, displayed: None, displayed_source: None, native: Some(native.lease.clone()) });
            changed = true;
        }
        if state.sharing != sources.sharing { state.sharing = sources.sharing; changed = true; }
        if changed {
            state.accepted = None;
            for slot in state.slots.iter_mut().flatten() { slot.latest = None; }
            Self::advance(&mut state)?;
        }
        Ok(())
    }

    pub async fn interest_operation(&self, interest: Interest) -> Result<InterestReceipt, Error> {
        self.prepare_interest(interest.clone())?;
        let action = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            self.check(&state, &interest.context)?;
            let generation = self.application.video_generation.load(Ordering::Acquire);
            let mut sources = Vec::new();
            let mut focus = None;
            for index in &interest.slots {
                let slot = state.slots[usize::from(*index)].as_ref().ok_or(Error::Stale)?;
                if slot.source.native_generation != generation.to_string() { return Err(Error::Stale); }
                sources.push(StreamSource { peer: slot.source.peer.clone(), generation, lease: slot.native.as_ref().ok_or(Error::Stale)?.clone() });
                if interest.focus == Some(*index) && slot.source.peer != self.context.owner { focus = Some(slot.source.peer.clone()); }
            }
            StreamDemand { binding: self.binding(), generation, sources, focus }
        };
        let binding = action.binding.clone();
        let generation = action.generation;
        let focus = action.focus.clone();
        let mut peers: Vec<_> = action.sources.iter().map(|source| source.peer.clone()).collect(); peers.sort();
        let result = self.application.account_with_ticket(Operation::StreamDemand(action), std::time::Duration::from_secs(180), self.ticket).await.map_err(Self::account_error)?;
        let Outcome::StreamDemand(result) = result else { return Err(Error::Unavailable); };
        if result.binding != binding || result.generation != generation || result.peers != peers || result.focus != focus || !result.retired_receivers_joined { return Err(Error::Stale); }
        self.acknowledge_interest(&interest)
    }

    pub async fn stream_operation(&self, context: &Context, operation: zabor_native::voice::StreamOperation) -> Result<StreamResult, Error> {
        self.snapshot(context)?;
        let binding = self.binding();
        let outcome = self.application.account_with_ticket(Operation::Stream(StreamAction { binding: binding.clone(), operation }), std::time::Duration::from_secs(180), self.ticket).await.map_err(|error| match error {
            ApplicationAccountError::Timeout => Error::Timeout,
            ApplicationAccountError::Busy | ApplicationAccountError::Application(ApplicationError::Full) => Error::Busy,
            ApplicationAccountError::Cancelled | ApplicationAccountError::SessionOwner | ApplicationAccountError::Application(ApplicationError::Stale | ApplicationError::Closed) => Error::Stale,
            _ => Error::Unavailable,
        })?;
        let Outcome::Stream(result) = outcome else { return Err(Error::Unavailable); };
        if result.binding != binding { return Err(Error::Stale); }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, context)?;
        if state.sharing != result.sharing {
            Self::advance(&mut state)?;
            state.sharing = result.sharing;
        }
        Ok(result)
    }

    fn check(&self, state: &State, context: &Context) -> Result<(), Error> {
        if state.closed || context != &self.context || !self.current() {
            Err(Error::Stale)
        } else {
            Ok(())
        }
    }

    fn advance(state: &mut State) -> Result<(), Error> {
        if let Some(next) = state.revision.checked_add(1) {
            state.revision = next;
            Ok(())
        } else {
            Self::retire(state);
            Err(Error::Exhausted)
        }
    }

    fn retire(state: &mut State) {
        state.closed = true;
        for slot in &mut state.slots {
            if let Some(native) = slot.take().and_then(|slot| slot.native) { state.retiring.push(native); }
        }
        state.desired = None;
        state.accepted = None;
        state.sharing = false;
    }

    fn prune(&self, state: &mut State) -> Result<(), Error> {
        let generation = self.application.video_generation.load(Ordering::Acquire);
        let mut changed = false;
        for slot in &mut state.slots {
            if slot.as_ref().is_some_and(|slot| {
                !slot.lifetime.is_alive()
                    || slot.source.native_generation != generation.to_string()
                    || slot.native.as_ref().is_some_and(|native| !native.is_alive())
            }) {
                if let Some(native) = slot.take().and_then(|slot| slot.native) { state.retiring.push(native); }
                changed = true;
            }
        }
        if changed {
            state.accepted = None;
            Self::advance(state)?;
        }
        Ok(())
    }

    pub fn snapshot(&self, context: &Context) -> Result<Snapshot, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, context)?;
        self.prune(&mut state)?;
        Ok(Snapshot {
            context: self.context.clone(),
            revision: state.revision,
            sharing: state.sharing,
            sources: state
                .slots
                .iter()
                .flatten()
                .map(|slot| slot.source.clone())
                .collect(),
        })
    }

    #[cfg(test)]
    pub fn bind_source(
        &self,
        peer: &str,
        lifetime: PeerLifetime,
        source_epoch: Option<u64>,
    ) -> Result<Source, Error> {
        if (peer != self.context.owner && !self.peers.contains(peer)) || !lifetime.is_alive() {
            return Err(Error::Stale);
        }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &self.context)?;
        self.prune(&mut state)?;
        let index = state
            .slots
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|slot| slot.source.peer == peer))
            .or_else(|| state.slots.iter().position(Option::is_none))
            .ok_or(Error::Busy)?;
        let Some(generation) = state.source_generation.checked_add(1) else {
            Self::retire(&mut state);
            return Err(Error::Exhausted);
        };
        Self::advance(&mut state)?;
        state.source_generation = generation;
        let source = Source {
            slot: index as u8,
            peer: peer.to_owned(),
            source_generation: generation,
            native_generation: self
                .application
                .video_generation
                .load(Ordering::Acquire)
                .to_string(),
            source_epoch: source_epoch.map(|epoch| epoch.to_string()),
        };
        state.slots[index] = Some(Slot {
            source: source.clone(),
            lifetime,
            since: Instant::now(),
            sequence: 0,
            latest: None,
            displayed: None,
            displayed_source: None,
            native: None,
        });
        state.accepted = None;
        Ok(source)
    }

    pub fn publish(&self, update: FrameUpdate) -> Result<bool, Error> {
        if update.ticket != self.ticket
            || !update.is_current(
                self.application.intents(),
                &self.application.video_generation,
                self.application.stop_token(),
            )
        {
            return Ok(false);
        }
        let Ok(mut state) = self.state.try_lock() else { return Ok(false); };
        self.check(&state, &self.context)?;
        let Some(index) = state.slots.iter().position(|slot| {
            slot.as_ref().is_some_and(|slot| {
                slot.source.peer == update.peer
                    && slot.native.as_ref().is_none_or(|native| update.lease.belongs_to(native))
                    && slot.source.native_generation == update.generation.to_string()
                    && slot.source.source_epoch
                        == update.source_epoch.map(|epoch| epoch.to_string())
                    && update
                        .frame
                        .stamp(&update.lease)
                        .is_current_since(&slot.lifetime, slot.since)
            })
        }) else {
            return Ok(false);
        };
        if !state
            .accepted
            .as_ref()
            .is_some_and(|interest| interest.slots.contains(&(index as u8)))
        {
            return Ok(false);
        }
        let slot = state.slots[index].as_mut().ok_or(Error::Stale)?;
        let Some(sequence) = slot.sequence.checked_add(1) else {
            Self::retire(&mut state);
            return Err(Error::Exhausted);
        };
        slot.sequence = sequence;
        let replaced = slot.latest.replace(update);
        drop(state);
        drop(replaced);
        Ok(true)
    }

    pub fn frame(&self, request: &FrameRequest) -> Result<Vec<u8>, Error> {
        if !request.context.valid()
            || usize::from(request.slot) >= MAX_STREAMS
            || request.source_generation == 0
        {
            return Err(Error::Invalid);
        }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &request.context)?;
        self.prune(&mut state)?;
        if !state
            .accepted
            .as_ref()
            .is_some_and(|interest| interest.slots.contains(&request.slot))
        {
            return Ok(Vec::new());
        }
        let slot = state
            .slots
            .get_mut(usize::from(request.slot))
            .and_then(Option::as_mut)
            .filter(|slot| slot.source.source_generation == request.source_generation)
            .ok_or(Error::Stale)?;
        let Some(update) = slot.latest.take() else {
            return Ok(Vec::new());
        };
        if !update.is_current(
            self.application.intents(),
            &self.application.video_generation,
            self.application.stop_token(),
        ) {
            return Err(Error::Stale);
        }
        slot.displayed = Some(update.frame.stamp(&update.lease));
        slot.displayed_source = update.frame.p2p_source();
        let source = slot.source.clone();
        let sequence = slot.sequence;
        drop(state);
        let bytes = stream_packet::encode(
            &self.context,
            &source,
            sequence,
            update.frame,
        )?;
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &request.context)?;
        if !state.slots[usize::from(request.slot)]
            .as_ref()
            .is_some_and(|slot| {
                slot.source.source_generation == request.source_generation
                    && slot.lifetime.is_alive()
                    && slot.source.native_generation
                        == self.application.video_generation.load(Ordering::Acquire).to_string()
                    && slot.displayed.as_ref().is_some_and(VideoFrameStamp::is_alive)
            })
        {
            return Err(Error::Stale);
        }
        drop(state);
        Ok(bytes)
    }

    pub fn displayed_p2p(&self, request: &FrameRequest) -> Result<(VideoFrameStamp, Arc<zabor_native::remote_viewer::desktop::P2pFrameSource>), Error> {
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &request.context)?;
        if !state.accepted.as_ref().is_some_and(|interest| interest.slots.contains(&request.slot)) { return Err(Error::Stale); }
        let slot = state.slots.get(usize::from(request.slot)).and_then(Option::as_ref)
            .filter(|slot| slot.source.source_generation == request.source_generation && slot.source.peer != self.context.owner
                && slot.source.source_epoch.is_none() && slot.source.native_generation == self.application.video_generation.load(Ordering::Acquire).to_string())
            .ok_or(Error::Stale)?;
        let stamp = slot.displayed.as_ref().filter(|stamp| stamp.is_current_since(&slot.lifetime, slot.since)
            && stamp.decoded_at().elapsed() <= std::time::Duration::from_millis(750)).ok_or(Error::Stale)?;
        let source = slot.displayed_source.as_ref().ok_or(Error::Stale)?;
        Ok((stamp.clone(), source.clone()))
    }

    pub(crate) fn control_source(&self, request: &FrameRequest) -> Result<(String, VideoSourceLease), Error> {
        self.displayed_p2p(request)?;
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &request.context)?;
        let slot = state.slots.get(usize::from(request.slot)).and_then(Option::as_ref)
            .filter(|slot| slot.source.source_generation == request.source_generation).ok_or(Error::Stale)?;
        let source = slot.native.as_ref().filter(|source| source.is_alive() && source.source_epoch().is_none()).ok_or(Error::Stale)?;
        Ok((slot.source.peer.clone(), source.clone()))
    }

    pub fn prepare_interest(&self, interest: Interest) -> Result<(), Error> {
        if !interest.valid() {
            return Err(Error::Invalid);
        }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &interest.context)?;
        self.prune(&mut state)?;
        if interest.state_revision != state.revision { return Err(Error::SourcesChanged); }
        if state
            .desired
            .as_ref()
            .is_some_and(|previous| interest.revision <= previous.revision)
            || interest.slots.iter().any(|slot| {
                state.slots[usize::from(*slot)].is_none()
            })
        {
            return Err(Error::Stale);
        }
        state.accepted = None;
        for slot in state.slots.iter_mut().flatten() {
            slot.latest = None;
        }
        state.desired_state_revision = state.revision;
        state.desired = Some(interest);
        Ok(())
    }

    pub fn acknowledge_interest(&self, interest: &Interest) -> Result<InterestReceipt, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &interest.context)?;
        if state.desired.as_ref() != Some(interest) {
            return Err(Error::Stale);
        }
        self.prune(&mut state)?;
        if state.desired_state_revision != state.revision { return Err(Error::SourcesChanged); }
        if interest
            .slots
            .iter()
            .any(|slot| state.slots[usize::from(*slot)].is_none())
        {
            return Err(Error::Stale);
        }
        let receipt = InterestReceipt {
            context: interest.context.clone(),
            revision: interest.revision,
            slots: interest.slots.clone(),
        };
        state.accepted = Some(receipt.clone());
        Ok(receipt)
    }

    #[cfg(test)]
    pub fn interest_without_core_hook(&self, interest: Interest) -> Result<InterestReceipt, Error> {
        self.prepare_interest(interest)?;
        Err(Error::DemandHookRequired)
    }

    pub(crate) fn hide(&self) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &self.context)?;
        state.accepted = None;
        for slot in state.slots.iter_mut().flatten() { slot.latest = None; }
        Ok(())
    }

    pub fn apply_event(&self, mut event: &UiEvent) -> Result<bool, Error> {
        let mut peer_lifetime = None;
        let mut voice_guard = false;
        loop {
            match event {
                UiEvent::Guarded(ticket, scope, inner) => {
                    if *ticket != self.ticket
                        || *scope != IntentScope::Voice
                        || !self.application.intents().is_current(*ticket, *scope)
                    {
                        return Ok(false);
                    }
                    voice_guard = true;
                    event = inner;
                }
                UiEvent::PeerGuarded(lifetime, inner) => {
                    if !lifetime.is_alive() {
                        return Ok(false);
                    }
                    peer_lifetime = Some(lifetime);
                    event = inner;
                }
                _ => break,
            }
        }
        if !voice_guard {
            return Ok(false);
        }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, &self.context)?;
        let changed = match event {
            UiEvent::Sharing(sharing) if state.sharing != *sharing => {
                state.sharing = *sharing;
                true
            }
            UiEvent::RemoveVideo(peer) => {
                let mut removed = false;
                let mut retired = Vec::new();
                for slot in &mut state.slots {
                    if slot.as_ref().is_some_and(|slot| {
                        &slot.source.peer == peer
                            && peer_lifetime
                                .is_none_or(|lifetime| lifetime.is_same(&slot.lifetime))
                        }) {
                        if let Some(native) = slot.take().and_then(|slot| slot.native) { retired.push(native); }
                        removed = true;
                    }
                }
                state.retiring.extend(retired);
                if removed {
                    state.accepted = None;
                }
                removed
            }
            _ => false,
        };
        if changed {
            Self::advance(&mut state)?;
        }
        Ok(changed)
    }

    #[cfg(test)]
    pub fn capture_without_core_hook(&self, action: &CaptureAction) -> Result<(), Error> {
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, action.context())?;
        Err(Error::CaptureHookRequired)
    }

    #[cfg(test)]
    pub fn close_without_core_hook(&self, context: &Context) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.check(&state, context)?;
        Self::retire(&mut state);
        Err(Error::CleanupHookRequired)
    }

    #[cfg(test)]
    pub fn retire_presentation(&self) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        Self::retire(&mut state);
        Ok(())
    }
}

#[cfg(test)]
#[path = "stream_native_tests.rs"]
mod native_tests;
