use crate::stream_bridge::StreamBridge;
use crate::stream_contract::{CaptureAction, Context, Error, FrameRequest, Interest, InterestReceipt, PickerKind, PickerSnapshot, Snapshot, VoiceContext};
use crate::stream_dispatch::CaptureReceipt;
use crate::stream_picker::StreamPicker;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::{watch, Semaphore};
use zabor_native::application::{Application, FrameUpdate, UiEvent};
use zabor_native::critical_intents::IntentTicket;
use zabor_native::critical_intents::IntentScope;

pub(crate) trait StreamOwner: Send + Sync {
    fn application(&self) -> Arc<Application>;
    fn binding(&self, generation: u32, owner: &str) -> Result<Option<(VoiceContext, IntentTicket)>, Error>;
    fn capture_window(&self) -> Option<u64> { None }
    fn control_source(&self, _request: &FrameRequest) -> Result<(String, zabor_native::video::VideoSourceLease), Error> { Err(Error::Stale) }
    #[cfg(debug_assertions)]
    fn picker_fixture_source(&self) -> Option<zabor_native::screen::ScreenSource> { None }

    fn validate(&self, context: &Context, ticket: IntentTicket) -> Result<(), Error> {
        if !context.valid()
            || self.binding(context.account_generation, &context.owner)? != Some((context.voice.clone(), ticket))
        {
            return Err(Error::Stale);
        }
        Ok(())
    }
}

struct ViewCleanup {
    context: Context,
    completion: watch::Receiver<Option<Result<(), Error>>>,
}

impl ViewCleanup {
    async fn wait(&self) -> Result<(), Error> {
        let mut completion = self.completion.clone();
        tokio::time::timeout(Duration::from_secs(180), async {
            loop {
                if let Some(result) = *completion.borrow_and_update() {
                    return result;
                }
                completion.changed().await.map_err(|_| Error::CleanupIncomplete)?;
            }
        }).await.map_err(|_| Error::Timeout)?
    }
}

struct State {
    generation: u32,
    closed: bool,
    active: Option<Arc<StreamBridge>>,
    cleanup: Option<Arc<ViewCleanup>>,
    picker: Option<Arc<StreamPicker>>,
    capture: Option<Arc<CaptureWork>>,
    metadata: Option<Arc<MetadataWork>>,
    interest: Option<Arc<InterestWork>>,
    volume: Option<Arc<VolumeWork>>,
    visible: bool,
    visibility: Option<Arc<VisibilityWork>>,
}

#[derive(Clone, PartialEq, Eq)]
enum MetadataKey { Account(u32, String), View(Context) }

struct Completion<T> {
    value: watch::Receiver<Option<Result<T, Error>>>,
}

impl<T: Clone> Completion<T> {
    async fn wait(&self) -> Result<T, Error> {
        let mut value = self.value.clone();
        tokio::time::timeout(Duration::from_secs(180), async {
            loop {
                if let Some(result) = value.borrow_and_update().clone() { return result; }
                value.changed().await.map_err(|_| Error::CleanupIncomplete)?;
            }
        }).await.map_err(|_| Error::Timeout)?
    }

    fn pending(&self) -> bool { self.value.borrow().is_none() }
}

struct MetadataWork { key: MetadataKey, completion: Completion<Option<Snapshot>> }
struct InterestWork { interest: Interest, completion: Completion<InterestReceipt> }
struct VolumeWork { request: crate::stream_contract::VolumeRequest, completion: Completion<crate::stream_contract::VolumeReceipt> }

impl VolumeWork {
    async fn join(&self) -> Result<crate::stream_contract::VolumeReceipt, Error> {
        let mut value = self.completion.value.clone();
        loop {
            if let Some(result) = value.borrow_and_update().clone() { return result; }
            value.changed().await.map_err(|_| Error::CleanupIncomplete)?;
        }
    }
}
struct VisibilityWork { context: Context, completion: Completion<()> }

struct CaptureWork {
    context: Context,
    stopping: bool,
    completion: watch::Receiver<Option<Result<CaptureReceipt, Error>>>,
}

impl CaptureWork {
    async fn wait(&self) -> Result<CaptureReceipt, Error> {
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| Error::CleanupIncomplete)?;
        }
    }
}

pub(crate) struct StreamRegistry {
    owner: OnceLock<Weak<dyn StreamOwner>>,
    runtime: tokio::runtime::Handle,
    state: Mutex<State>,
    lane: Arc<Semaphore>,
    revision: AtomicU32,
    notification_failed: AtomicBool,
}

impl StreamRegistry {
    pub(crate) fn new() -> Self {
        Self {
            owner: OnceLock::new(),
            runtime: tokio::runtime::Handle::current(),
            state: Mutex::new(State { generation: 0, closed: false, active: None, cleanup: None, picker: None, capture: None, metadata: None, interest: None, volume: None, visible: true, visibility: None }),
            lane: Arc::new(Semaphore::new(1)),
            revision: AtomicU32::new(1),
            notification_failed: AtomicBool::new(false),
        }
    }

    pub(crate) fn bind(&self, owner: &Arc<dyn StreamOwner>) -> Result<(), Error> {
        self.owner.set(Arc::downgrade(owner)).map_err(|_| Error::Stale)
    }

    fn owner(&self) -> Result<Arc<dyn StreamOwner>, Error> {
        if self.notification_failed.load(Ordering::Acquire) { return Err(Error::Exhausted); }
        self.owner.get().and_then(Weak::upgrade).ok_or(Error::Stale)
    }

    fn active(&self, context: &Context) -> Result<Arc<StreamBridge>, Error> {
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.closed { return Err(Error::Stale); }
        state.active.as_ref().filter(|bridge| bridge.context() == context).cloned().ok_or(Error::Stale)
    }

    fn validate(&self, owner: &dyn StreamOwner, bridge: &Arc<StreamBridge>) -> Result<(), Error> {
        owner.validate(bridge.context(), bridge.ticket())?;
        if !Arc::ptr_eq(&self.active(bridge.context())?, bridge) { return Err(Error::Stale); }
        Ok(())
    }

    fn begin_close(&self, context: &Context, shutdown: bool) -> Result<Arc<ViewCleanup>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        state.closed |= shutdown;
        if let Some(cleanup) = state.cleanup.as_ref().filter(|cleanup| &cleanup.context == context) {
            return Ok(cleanup.clone());
        }
        let bridge = state.active.as_ref().filter(|bridge| bridge.context() == context).cloned().ok_or(Error::Stale)?;
        let leases = bridge.seal_for_cleanup()?;
        let picker = state.picker.take().map(|picker| picker.retire()).transpose();
        let capture = state.capture.take();
        let visibility = state.visibility.take().filter(|work| &work.context == context);
        let volume = state.volume.take().filter(|work| &work.request.context == context);
        state.active = None;
        let (completed, completion) = watch::channel(None);
        let cleanup = Arc::new(ViewCleanup { context: context.clone(), completion });
        state.cleanup = Some(cleanup.clone());
        let lane = self.lane.clone();
        self.runtime.spawn(async move {
            if let Some(capture) = &capture { let _ = capture.wait().await; }
            if let Some(volume) = &volume { let _ = volume.join().await; }
            let visibility = match visibility { Some(work) => work.completion.wait().await, None => Ok(()) };
            let _lane = match lane.acquire_owned().await { Ok(lane) => lane, Err(_) => { completed.send_replace(Some(Err(Error::CleanupIncomplete))); return; } };
            let stopped = if bridge.current() && capture.as_ref().is_some_and(|capture| !capture.stopping || capture.completion.borrow().as_ref().is_none_or(|result| result.is_err())) {
                bridge.stop_native_capture().await
            } else { Ok(()) };
            let demand = bridge.clear_native_demand().await;
            let mut retired = Ok(());
            retired = match picker { Ok(Some(picker)) => picker.wait().await, Ok(None) => retired, Err(error) => Err(error) };
            if let Some(capture) = &leases.capture {
                let result = if demand == Err(Error::Stale) { capture.wait_for_retirement().await } else { capture.wait_for_cleanup().await };
                if result.is_err() { retired = Err(Error::CleanupIncomplete); }
            }
            for lease in &leases.receivers {
                let result = if demand == Err(Error::Stale) {
                    lease.wait_for_retirement().await
                } else {
                    lease.wait_for_subscription_cleanup().await
                };
                if result.is_err() { retired = Err(Error::CleanupIncomplete); }
            }
            let result = match demand {
                Err(Error::Stale) if !bridge.current() && leases.receivers.iter().all(|lease| !lease.is_alive()) && leases.capture.as_ref().is_none_or(|capture| !capture.is_alive()) => {
                    if visibility == Err(Error::Stale) { retired } else { visibility.and(retired) }
                }
                result => visibility.and(stopped).and(result).and(retired),
            };
            completed.send_replace(Some(result));
        });
        Ok(cleanup)
    }

    async fn settle_previous(&self) -> Result<(), Error> {
        let (active, cleanup) = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            (state.active.as_ref().map(|bridge| bridge.context().clone()), state.cleanup.clone())
        };
        if let Some(context) = active {
            self.begin_close(&context, false)?.wait().await?;
        } else if let Some(cleanup) = cleanup {
            cleanup.wait().await?;
        }
        Ok(())
    }

    pub(crate) async fn snapshot(self: &Arc<Self>, generation: u32, identity: &str) -> Result<Option<Snapshot>, Error> {
        let owner = self.owner()?;
        let binding = owner.binding(generation, identity)?;
        let key = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            state.active.as_ref().filter(|bridge| bridge.current() && bridge.context().account_generation == generation && bridge.context().owner == identity
                && binding.as_ref().is_some_and(|(voice, ticket)| &bridge.context().voice == voice && bridge.ticket() == *ticket))
                .map(|bridge| MetadataKey::View(bridge.context().clone())).unwrap_or_else(|| MetadataKey::Account(generation, identity.to_owned()))
        };
        self.metadata(key).await
    }

    async fn metadata(self: &Arc<Self>, key: MetadataKey) -> Result<Option<Snapshot>, Error> {
        let (work, completed) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed { return Err(Error::Stale); }
            if let Some(work) = state.metadata.as_ref().filter(|work| work.completion.pending()) {
                if work.key != key { return Err(Error::Busy); }
                (work.clone(), None)
            } else {
                let (completed, value) = watch::channel(None);
                let work = Arc::new(MetadataWork { key: key.clone(), completion: Completion { value } });
                state.metadata = Some(work.clone());
                (work, Some(completed))
            }
        };
        if let Some(completed) = completed {
            let registry = self.clone();
            self.runtime.spawn(async move {
                let result = match key {
                    MetadataKey::Account(generation, identity) => registry.snapshot_owned(generation, &identity).await,
                    MetadataKey::View(context) => registry.refresh_owned(&context).await.map(Some),
                };
                completed.send_replace(Some(result));
            });
        }
        work.completion.wait().await
    }

    async fn snapshot_owned(&self, generation: u32, identity: &str) -> Result<Option<Snapshot>, Error> {
        let _lane = self.lane.acquire().await.map_err(|_| Error::Unavailable)?;
        let owner = self.owner()?;
        let binding = owner.binding(generation, identity)?;
        let Some((voice, ticket)) = binding else {
            drop(_lane);
            self.settle_previous().await?;
            if owner.binding(generation, identity)?.is_some() { return Err(Error::Stale); }
            return Ok(None);
        };
        let active = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed { return Err(Error::Stale); }
            state.active.as_ref().filter(|bridge| {
                let context = bridge.context();
                bridge.current() && context.account_generation == generation && context.owner == identity
                    && context.voice == voice && bridge.ticket() == ticket
            }).cloned()
        };
        if let Some(bridge) = active {
            self.validate(owner.as_ref(), &bridge)?;
            let snapshot = bridge.refresh_sources(bridge.context()).await?;
            self.validate(owner.as_ref(), &bridge)?;
            return Ok(Some(snapshot));
        }
        drop(_lane);
        self.settle_previous().await?;
        let _lane = self.lane.acquire().await.map_err(|_| Error::Unavailable)?;
        if owner.binding(generation, identity)? != Some((voice.clone(), ticket)) { return Err(Error::Stale); }
        let context = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed || state.active.is_some() { return Err(Error::Stale); }
            state.generation = state.generation.checked_add(1).ok_or(Error::Exhausted)?;
            Context { account_generation: generation, view_generation: state.generation, owner: identity.to_owned(), voice }
        };
        let bridge = Arc::new(StreamBridge::bind(owner.application(), ticket, context.clone(), Default::default())?);
        bridge.clear_native_demand().await?;
        owner.validate(&context, ticket)?;
        let snapshot = bridge.refresh_sources(&context).await?;
        owner.validate(&context, ticket)?;
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.closed || state.active.is_some() || state.generation != context.view_generation { return Err(Error::Stale); }
        state.active = Some(bridge);
        Ok(Some(snapshot))
    }

    pub(crate) async fn refresh(self: &Arc<Self>, context: &Context) -> Result<Snapshot, Error> {
        let owner = self.owner()?;
        self.validate(owner.as_ref(), &self.active(context)?)?;
        self.metadata(MetadataKey::View(context.clone())).await?.ok_or(Error::Stale)
    }

    async fn refresh_owned(&self, context: &Context) -> Result<Snapshot, Error> {
        let _lane = self.lane.acquire().await.map_err(|_| Error::Unavailable)?;
        let owner = self.owner()?;
        let bridge = self.active(context)?;
        self.validate(owner.as_ref(), &bridge)?;
        let snapshot = bridge.refresh_sources(context).await?;
        self.validate(owner.as_ref(), &bridge)?;
        Ok(snapshot)
    }

    fn picker(&self, owner: &dyn StreamOwner, bridge: &Arc<StreamBridge>) -> Result<Arc<StreamPicker>, Error> {
        self.validate(owner, bridge)?;
        let window = owner.capture_window().ok_or(Error::Unavailable)?;
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.closed || !state.active.as_ref().is_some_and(|active| Arc::ptr_eq(active, bridge)) { return Err(Error::Stale); }
        if let Some(picker) = &state.picker { return Ok(picker.clone()); }
        #[cfg(debug_assertions)]
        let picker = match owner.picker_fixture_source() {
            Some(source) => StreamPicker::owned_fixture(owner.application(), bridge.ticket(), bridge.context().clone(), window, source)?,
            None => StreamPicker::new(owner.application(), bridge.ticket(), bridge.context().clone(), window)?,
        };
        #[cfg(not(debug_assertions))]
        let picker = StreamPicker::new(owner.application(), bridge.ticket(), bridge.context().clone(), window)?;
        state.picker = Some(picker.clone());
        Ok(picker)
    }

    pub(crate) async fn picker_list(&self, context: &Context, kind: PickerKind) -> Result<PickerSnapshot, Error> {
        let owner = self.owner()?;
        let bridge = self.active(context)?;
        let picker = self.picker(owner.as_ref(), &bridge)?;
        let snapshot = picker.list(context, kind).await?;
        self.validate(owner.as_ref(), &bridge)?;
        if owner.capture_window().is_none() { return Err(Error::Stale); }
        Ok(snapshot)
    }

    pub(crate) fn picker_frame(&self, context: &Context, source: &str, after: u32) -> Result<Vec<u8>, Error> {
        let owner = self.owner()?;
        let bridge = self.active(context)?;
        let picker = self.picker(owner.as_ref(), &bridge)?;
        let bytes = picker.preview_frame(context, source, after)?;
        self.validate(owner.as_ref(), &bridge)?;
        if owner.capture_window().is_none() { return Err(Error::Stale); }
        Ok(bytes)
    }

    pub(crate) async fn picker_pause(&self, context: &Context) -> Result<(), Error> {
        let owner = self.owner()?;
        let bridge = self.active(context)?;
        self.validate(owner.as_ref(), &bridge)?;
        let picker = self.state.lock().map_err(|_| Error::Unavailable)?.picker.clone();
        if let Some(picker) = picker { picker.pause(context).await?; }
        self.validate(owner.as_ref(), &bridge)
    }

    pub(crate) async fn capture(self: &Arc<Self>, action: CaptureAction) -> Result<CaptureReceipt, Error> {
        let owner = self.owner()?;
        let bridge = self.active(action.context())?;
        self.validate(owner.as_ref(), &bridge)?;
        let picker = if matches!(&action, CaptureAction::Start { .. }) { Some(self.picker(owner.as_ref(), &bridge)?) } else { None };
        let stopping = matches!(&action, CaptureAction::Stop { .. });
        let (work, previous, completed) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed || !state.active.as_ref().is_some_and(|active| Arc::ptr_eq(active, &bridge)) { return Err(Error::Stale); }
            if let Some(previous) = &state.capture {
                if previous.context != *action.context() { return Err(Error::Stale); }
                if !stopping && !previous.stopping && !previous.completion.borrow().as_ref().is_some_and(|result| result.is_err()) { return Err(Error::Busy); }
            }
            if let Some(previous) = state.capture.as_ref().filter(|previous| stopping && previous.stopping) {
                (previous.clone(), None, None)
            } else {
                let previous = state.capture.clone();
                let (completed, completion) = watch::channel(None);
                let work = Arc::new(CaptureWork { context: action.context().clone(), stopping, completion });
                state.capture = Some(work.clone());
                (work, previous, Some(completed))
            }
        };
        let Some(completed) = completed else { return work.wait().await; };
        let registry = self.clone();
        self.runtime.spawn(async move {
            let result = async {
                if let Some(previous) = previous {
                    let result = previous.wait().await;
                    if !stopping && previous.stopping { result?; }
                }
                let _lane = registry.lane.clone().acquire_owned().await.map_err(|_| Error::Unavailable)?;
                registry.validate(owner.as_ref(), &bridge)?;
                let receipt = match picker {
                    Some(picker) => crate::stream_dispatch::capture(&bridge, &picker, &action).await?,
                    None => crate::stream_dispatch::stop(&bridge, action.context()).await?,
                };
                registry.validate(owner.as_ref(), &bridge)?;
                Ok(receipt)
            }.await;
            completed.send_replace(Some(result));
        });
        work.wait().await
    }

    pub(crate) async fn interest(self: &Arc<Self>, interest: Interest) -> Result<InterestReceipt, Error> {
        if !interest.valid() { return Err(Error::Invalid); }
        let owner = self.owner()?;
        self.validate(owner.as_ref(), &self.active(&interest.context)?)?;
        let (work, completed) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed { return Err(Error::Stale); }
            if let Some(work) = state.interest.as_ref().filter(|work| work.completion.pending()) {
                if work.interest != interest { return Err(Error::Busy); }
                (work.clone(), None)
            } else {
                let (completed, value) = watch::channel(None);
                let work = Arc::new(InterestWork { interest: interest.clone(), completion: Completion { value } });
                state.interest = Some(work.clone());
                (work, Some(completed))
            }
        };
        if let Some(completed) = completed {
            let registry = self.clone();
            self.runtime.spawn(async move { completed.send_replace(Some(registry.interest_owned(interest).await)); });
        }
        work.completion.wait().await
    }

    pub(crate) async fn volume(self: &Arc<Self>, request: crate::stream_contract::VolumeRequest) -> Result<crate::stream_contract::VolumeReceipt, Error> {
        let owner = self.owner()?;
        let bridge = self.active(&request.context)?;
        self.validate(owner.as_ref(), &bridge)?;
        bridge.volume_action(&request)?;
        let (work, completed) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed || !state.active.as_ref().is_some_and(|active| Arc::ptr_eq(active, &bridge)) { return Err(Error::Stale); }
            if let Some(work) = state.volume.as_ref().filter(|work| work.completion.pending()) {
                if work.request != request { return Err(Error::Busy); }
                (work.clone(), None)
            } else {
                let (completed, value) = watch::channel(None);
                let work = Arc::new(VolumeWork { request: request.clone(), completion: Completion { value } });
                state.volume = Some(work.clone());
                (work, Some(completed))
            }
        };
        if let Some(completed) = completed {
            let registry = self.clone();
            self.runtime.spawn(async move {
                let result = async {
                    let _lane = registry.lane.acquire().await.map_err(|_| Error::Unavailable)?;
                    let owner = registry.owner()?;
                    let active = registry.active(&request.context)?;
                    if !Arc::ptr_eq(&active, &bridge) { return Err(Error::Stale); }
                    registry.validate(owner.as_ref(), &bridge)?;
                    let receipt = bridge.volume(&request).await?;
                    registry.validate(owner.as_ref(), &bridge)?;
                    Ok(receipt)
                }.await;
                completed.send_replace(Some(result));
            });
        }
        work.completion.wait().await
    }

    async fn interest_owned(&self, interest: Interest) -> Result<InterestReceipt, Error> {
        let visibility = self.state.lock().map_err(|_| Error::Unavailable)?.visibility.clone();
        if let Some(visibility) = visibility { visibility.completion.wait().await?; }
        let _lane = self.lane.acquire().await.map_err(|_| Error::Unavailable)?;
        let owner = self.owner()?;
        let bridge = self.active(&interest.context)?;
        self.validate(owner.as_ref(), &bridge)?;
        if interest.visible && !self.state.lock().map_err(|_| Error::Unavailable)?.visible { return Err(Error::HostHidden); }
        let receipt = crate::stream_dispatch::interest(&bridge, interest).await?;
        self.validate(owner.as_ref(), &bridge)?;
        if !self.state.lock().map_err(|_| Error::Unavailable)?.visible && !receipt.slots.is_empty() { return Err(Error::HostHidden); }
        Ok(receipt)
    }

    pub(crate) fn frame(&self, request: &FrameRequest) -> Result<Vec<u8>, Error> {
        let owner = self.owner()?;
        let bridge = self.active(&request.context)?;
        self.validate(owner.as_ref(), &bridge)?;
        let bytes = bridge.frame(request)?;
        self.validate(owner.as_ref(), &bridge)?;
        if !self.state.lock().map_err(|_| Error::Unavailable)?.visible { return Ok(Vec::new()); }
        Ok(bytes)
    }

    pub(crate) fn publish(&self, frame: FrameUpdate) {
        let bridge = self.state.try_lock().ok().and_then(|state| {
            (!state.closed).then(|| state.active.clone()).flatten()
        });
        if let Some(bridge) = bridge {
            let _ = bridge.publish(frame);
        }
    }

    pub(crate) fn control_source(&self, request: &FrameRequest) -> Result<(String, zabor_native::video::VideoSourceLease), Error> {
        let owner = self.owner()?;
        let bridge = self.active(&request.context)?;
        self.validate(owner.as_ref(), &bridge)?;
        if !self.state.lock().map_err(|_| Error::Unavailable)?.visible { return Err(Error::HostHidden); }
        let source = bridge.control_source(request)?;
        self.validate(owner.as_ref(), &bridge)?;
        Ok(source)
    }

    pub(crate) fn event(&self, event: &UiEvent) {
        let mut inner = event;
        let mut guarded = false;
        let mut valid = true;
        let mut depth = 0;
        while depth < 5 {
            depth += 1;
            match inner {
                UiEvent::Guarded(ticket, scope, event) => {
                    valid &= self.owner().is_ok_and(|owner| owner.application().intents().is_current(*ticket, *scope));
                    guarded |= *scope == IntentScope::Voice;
                    inner = event;
                }
                UiEvent::PeerGuarded(lifetime, event) => { valid &= lifetime.is_alive(); inner = event; }
                _ => break,
            }
        }
        if depth > 4 { valid = false; }
        if guarded && valid && matches!(inner, UiEvent::StreamSourcesChanged | UiEvent::RemoveVideo(_) | UiEvent::Sharing(_) | UiEvent::Voice(_, _) | UiEvent::VoiceEnded | UiEvent::Calling(_)) {
            let mut revision = self.revision.load(Ordering::Acquire);
            loop {
                let Some(next) = revision.checked_add(1) else { self.notification_failed.store(true, Ordering::Release); break; };
                match self.revision.compare_exchange(revision, next, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => break,
                    Err(current) => revision = current,
                }
            }
        }
        let bridge = self.state.try_lock().ok().and_then(|state| state.active.clone());
        if let Some(bridge) = bridge {
            let _ = bridge.apply_event(event);
        }
    }

    pub(crate) fn revision(&self) -> Result<u32, Error> {
        if self.notification_failed.load(Ordering::Acquire) { return Err(Error::Exhausted); }
        Ok(self.revision.load(Ordering::Acquire))
    }

    pub(crate) fn set_visible(self: &Arc<Self>, visible: bool) {
        let prepared: Result<_, Error> = (|| {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            state.visible = visible;
            let Some(bridge) = state.active.as_ref().filter(|_| !visible && !state.closed).cloned() else { return Ok(None); };
            bridge.hide()?;
            if state.visibility.as_ref().is_some_and(|work| work.context == *bridge.context() && work.completion.pending()) { return Ok(None); }
            let (completed, value) = watch::channel(None);
            let work = Arc::new(VisibilityWork { context: bridge.context().clone(), completion: Completion { value } });
            state.visibility = Some(work);
            Ok(Some((bridge, completed)))
        })();
        let Ok(Some((bridge, completed))) = prepared else { return; };
        let registry = self.clone();
        self.runtime.spawn(async move {
            let result = async {
                let _lane = registry.lane.acquire().await.map_err(|_| Error::Unavailable)?;
                registry.validate(registry.owner()?.as_ref(), &bridge)?;
                bridge.clear_native_demand().await
            }.await;
            completed.send_replace(Some(result));
        });
    }

    pub(crate) async fn close(&self, context: &Context) -> Result<(), Error> {
        if !context.valid() { return Err(Error::Invalid); }
        self.begin_close(context, false)?.wait().await
    }

    pub(crate) fn retire(&self) -> Result<(), Error> {
        let context = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            state.closed = true;
            state.active.as_ref().map(|bridge| bridge.context().clone())
        };
        if let Some(context) = context { self.begin_close(&context, true)?; }
        Ok(())
    }

    pub(crate) async fn wait_for_cleanup(&self) -> Result<(), Error> {
        let cleanup = self.state.lock().map_err(|_| Error::Unavailable)?.cleanup.clone();
        if let Some(cleanup) = cleanup { cleanup.wait().await?; }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_contract::MAX_STREAMS;
    use libwebrtc::data_channel::DataChannelInit;
    use libwebrtc::peer_connection_factory::{native::PeerConnectionFactoryExt, PeerConnectionFactory};
    use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
    use libwebrtc::video_source::{native::NativeVideoSource, VideoResolution};
    use tokio::sync::mpsc;
    use zabor_native::application::account::{StreamBinding, StreamContext, StreamSource, StreamSources};
    use zabor_native::critical_intents::{CriticalAction, IntentScope};
    use zabor_native::media::{MediaEngine, PeerLifetime};
    use zabor_native::video::{VideoDelivery, VideoReceiver};

    struct Owner {
        application: Arc<Application>,
        ticket: IntentTicket,
    }

    impl StreamOwner for Owner {
        fn application(&self) -> Arc<Application> { self.application.clone() }
        fn binding(&self, generation: u32, owner: &str) -> Result<Option<(VoiceContext, IntentTicket)>, Error> {
            if generation != 7 || owner != "owner" || !self.application.intents().is_current(self.ticket, IntentScope::Voice) {
                return Err(Error::Stale);
            }
            Ok(Some((VoiceContext::Channel { id: "channel".into() }, self.ticket)))
        }
    }

    fn context() -> Context {
        Context { account_generation: 7, view_generation: 1, owner: "owner".into(), voice: VoiceContext::Channel { id: "channel".into() } }
    }

    fn application() -> Arc<Application> {
        Arc::new(Application::start("https://stream-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| panic!("unconnected worker must not produce fixture media"))).unwrap())
    }

    fn registry(application: &Arc<Application>) -> (Arc<StreamRegistry>, Arc<Owner>) {
        let registry = Arc::new(StreamRegistry::new());
        let owner = Arc::new(Owner { application: application.clone(), ticket: application.intents().ticket() });
        let binding: Arc<dyn StreamOwner> = owner.clone();
        registry.bind(&binding).unwrap();
        (registry, owner)
    }

    fn lifetime(engine: &mut MediaEngine, peer: &str) -> PeerLifetime {
        engine.create_data_channel(peer, "registered-source-fixture", DataChannelInit::default()).unwrap();
        engine.peer_lifetime(peer).unwrap()
    }

    struct NativeSource {
        _factory: PeerConnectionFactory,
        source: NativeVideoSource,
        receiver: VideoReceiver,
        frames: mpsc::Receiver<VideoDelivery>,
    }

    impl NativeSource {
        fn new(application: &Application, lifetime: PeerLifetime) -> Self {
            let factory = PeerConnectionFactory::default();
            let source = NativeVideoSource::new(VideoResolution { width: 16, height: 8 }, true);
            let track = factory.create_video_track("registered-receiver-fixture", source.clone());
            let (sender, frames) = mpsc::channel(4);
            let receiver = VideoReceiver::with_audio_runtime(track, lifetime, Arc::new(move |frame| { sender.try_send(frame).unwrap(); }), application.audio_runtime.as_ref());
            Self { _factory: factory, source, receiver, frames }
        }

        async fn frame(&mut self, owner: &Owner, peer: &str) -> FrameUpdate {
            self.receiver.start();
            self.source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(16, 8)));
            let delivery = tokio::time::timeout(Duration::from_secs(2), self.frames.recv()).await.unwrap().unwrap();
            FrameUpdate { peer: peer.into(), ticket: owner.ticket, generation: owner.application.video_generation.load(std::sync::atomic::Ordering::Acquire), lease: delivery.lease, frame: delivery.frame, source_epoch: None }
        }

        async fn stop(&mut self) {
            self.receiver.stop();
            self.receiver.wait_for_subscription_cleanup().await.unwrap();
        }
    }

    fn sources(owner: &Owner, values: Vec<(&str, &VideoReceiver)>) -> StreamSources {
        let generation = owner.application.video_generation.load(std::sync::atomic::Ordering::Acquire);
        StreamSources {
            binding: StreamBinding { owner: "owner".into(), context: StreamContext::Channel("channel".into()), ticket: owner.ticket, channel_epoch: owner.application.intents().channel_epoch() },
            generation, sharing: false,
            sources: values.into_iter().map(|(peer, receiver)| StreamSource { peer: peer.into(), generation, lease: receiver.source_lease() }).collect(),
            cleanup: None,
        }
    }

    fn install(registry: &StreamRegistry, owner: &Owner, values: Vec<(&str, &VideoReceiver)>) -> Arc<StreamBridge> {
        let bridge = Arc::new(StreamBridge::bind(owner.application.clone(), owner.ticket, context(), Default::default()).unwrap());
        bridge.synchronize_sources(sources(owner, values)).unwrap();
        registry.state.lock().unwrap().active = Some(bridge.clone());
        bridge
    }

    fn accept_fixture(bridge: &StreamBridge, slots: Vec<u8>) {
        let interest = Interest { context: context(), revision: 1, state_revision: bridge.snapshot(&context()).unwrap().revision, visible: !slots.is_empty(), slots, focus: None };
        bridge.prepare_interest(interest.clone()).unwrap();
        bridge.acknowledge_interest(&interest).unwrap();
    }

    #[tokio::test]
    async fn registry_owner_is_bound_once_and_weak_and_unregistered_frames_never_open_a_view() {
        let app = application();
        let (registry, owner) = registry(&app);
        let binding: Arc<dyn StreamOwner> = owner.clone();
        assert_eq!(registry.bind(&binding), Err(Error::Stale));
        drop(binding);
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into()]);
        let mut native = NativeSource::new(&app, lifetime(&mut engine, "peer"));
        registry.publish(native.frame(&owner, "peer").await);
        assert!(registry.state.lock().unwrap().active.is_none());
        assert_eq!(registry.frame(&FrameRequest { context: context(), slot: 0, source_generation: 1 }), Err(Error::Stale));
        native.stop().await;
        drop(owner);
        assert!(registry.owner().is_err());
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn mailbox_fixture_authority_cannot_substitute_for_original_worker_admission_and_generations_do_not_reuse() {
        let app = application();
        let (registry, _owner) = registry(&app);
        assert_eq!(registry.snapshot(8, "owner").await, Err(Error::Stale));
        assert_eq!(registry.snapshot(7, "foreign").await, Err(Error::Stale));
        assert_eq!(registry.snapshot(7, "owner").await, Err(Error::Unavailable));
        assert_eq!(registry.state.lock().unwrap().generation, 1);
        assert_eq!(registry.snapshot(7, "owner").await, Err(Error::Unavailable));
        assert_eq!(registry.state.lock().unwrap().generation, 2);
        assert!(registry.state.lock().unwrap().active.is_none());
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn exact_registered_receiver_routes_binary_frames_and_rejects_same_peer_replacement_before_registration() {
        let app = application();
        let (registry, owner) = registry(&app);
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into(), "unknown".into()]);
        let peer_lifetime = lifetime(&mut engine, "peer");
        let mut original = NativeSource::new(&app, peer_lifetime.clone());
        let mut replacement = NativeSource::new(&app, peer_lifetime);
        let mut unknown = NativeSource::new(&app, lifetime(&mut engine, "unknown"));
        let bridge = install(&registry, &owner, vec![("peer", &original.receiver)]);
        accept_fixture(&bridge, vec![0]);
        let request = FrameRequest { context: context(), slot: 0, source_generation: 1 };
        registry.publish(replacement.frame(&owner, "peer").await);
        registry.publish(unknown.frame(&owner, "unknown").await);
        assert!(registry.frame(&request).unwrap().is_empty());
        registry.publish(original.frame(&owner, "peer").await);
        let bytes = registry.frame(&request).unwrap();
        assert_eq!(bytes.len(), 64 + 16 * 8 * 4);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);
        assert!(registry.frame(&request).unwrap().is_empty());
        assert_eq!(bridge.synchronize_sources(sources(&owner, vec![("peer", &replacement.receiver)])), Err(Error::Busy));
        original.stop().await;
        bridge.synchronize_sources(sources(&owner, vec![("peer", &replacement.receiver)])).unwrap();
        assert!(bridge.snapshot(&context()).unwrap().sources[0].source_generation > 1);
        assert!(registry.frame(&request).unwrap().is_empty());
        replacement.stop().await; unknown.stop().await;
        app.intents().request(CriticalAction::Leave);
        registry.retire().unwrap();
        engine.close();
        drop(original); drop(replacement); drop(unknown);
        registry.wait_for_cleanup().await.unwrap();
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn remote_control_selection_requires_the_exact_displayed_current_p2p_receiver_and_live_interest() {
        let app = application();
        let (registry, owner) = registry(&app);
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into()]);
        let mut native = NativeSource::new(&app, lifetime(&mut engine, "peer"));
        let bridge = install(&registry, &owner, vec![("peer", &native.receiver)]);
        accept_fixture(&bridge, vec![0]);
        let request = FrameRequest { context: context(), slot: 0, source_generation: 1 };
        assert!(registry.control_source(&request).is_err());
        registry.publish(native.frame(&owner, "peer").await);
        assert!(registry.control_source(&request).is_err());
        assert!(!registry.frame(&request).unwrap().is_empty());
        let (peer, source) = registry.control_source(&request).unwrap();
        assert_eq!(peer, "peer"); assert!(source.is_same(&native.receiver.source_lease()));
        let mut stale = request.clone(); stale.source_generation += 1;
        assert!(registry.control_source(&stale).is_err());
        let interest = Interest { context: context(), revision: 2, state_revision: bridge.snapshot(&context()).unwrap().revision,
            visible: false, slots: Vec::new(), focus: None };
        bridge.prepare_interest(interest.clone()).unwrap(); bridge.acknowledge_interest(&interest).unwrap();
        assert!(registry.control_source(&request).is_err());
        drop(source);
        native.stop().await;
        drop(native);
        app.intents().request(CriticalAction::Leave);
        registry.retire().unwrap(); registry.wait_for_cleanup().await.unwrap();
        engine.close(); app.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn native_snapshot_capacity_and_foreign_views_and_zero_interest_are_enforced_before_frame_delivery() {
        let app = application();
        let (registry, owner) = registry(&app);
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers((0..4).map(|index| format!("peer-{index}")));
        let mut native: Vec<_> = (0..4).map(|index| NativeSource::new(&app, lifetime(&mut engine, &format!("peer-{index}")))).collect();
        let bridge = install(&registry, &owner, native.iter().enumerate().map(|(index, source)| (if index == 0 { "peer-0" } else if index == 1 { "peer-1" } else if index == 2 { "peer-2" } else { "peer-3" }, &source.receiver)).collect());
        assert_eq!(bridge.snapshot(&context()).unwrap().sources.len(), MAX_STREAMS);
        accept_fixture(&bridge, vec![]);
        registry.publish(native[0].frame(&owner, "peer-0").await);
        assert!(registry.frame(&FrameRequest { context: context(), slot: 0, source_generation: 1 }).unwrap().is_empty());
        let mut foreign = context(); foreign.view_generation += 1;
        assert_eq!(registry.frame(&FrameRequest { context: foreign.clone(), slot: 0, source_generation: 1 }), Err(Error::Stale));
        assert_eq!(registry.refresh(&foreign).await, Err(Error::Stale));
        assert_eq!(registry.close(&foreign).await, Err(Error::Stale));
        assert_eq!(registry.interest(Interest { context: context(), revision: 2, state_revision: 1, visible: false, slots: vec![0], focus: None }).await, Err(Error::Invalid));
        for source in &mut native { source.stop().await; }
        app.intents().request(CriticalAction::Leave);
        drop(native);
        assert_eq!(registry.close(&context()).await, Ok(()));
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn failed_native_close_remains_failed_and_cannot_admit_a_replacement_view() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        assert_eq!(registry.close(&context()).await, Err(Error::Unavailable));
        assert_eq!(registry.close(&context()).await, Err(Error::Unavailable));
        assert_eq!(registry.snapshot(7, "owner").await, Err(Error::Unavailable));
        assert_eq!(registry.state.lock().unwrap().generation, 0);
        assert!(registry.state.lock().unwrap().active.is_none());
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn picker_and_capture_require_an_original_registered_view_and_a_validated_native_window_without_opening_devices() {
        let app = application();
        let (registry, owner) = registry(&app);
        let request = FrameRequest { context: context(), slot: 0, source_generation: 1 };
        assert!(StreamOwner::control_source(owner.as_ref(), &request).is_err());
        assert_eq!(registry.picker_list(&context(), PickerKind::Camera).await.unwrap_err(), Error::Stale);
        assert_eq!(registry.picker_frame(&context(), "camera:spoofed", 0), Err(Error::Stale));
        assert_eq!(registry.picker_pause(&context()).await, Err(Error::Stale));
        let bridge = install(&registry, &owner, vec![]);
        assert_eq!(registry.picker_list(&context(), PickerKind::Camera).await.unwrap_err(), Error::Unavailable);
        assert_eq!(registry.picker_frame(&context(), "camera:spoofed", 0), Err(Error::Unavailable));
        assert_eq!(registry.picker_pause(&context()).await, Ok(()));
        assert!(matches!(registry.capture(CaptureAction::Start { context: context(), source: "camera:spoofed".into(), quality: crate::stream_contract::Quality::Camera, include_audio: false, allow_remote_control: false }).await, Err(Error::Unavailable)));
        assert!(bridge.snapshot(&context()).unwrap().sources.is_empty());
        assert!(registry.state.lock().unwrap().capture.is_none());
        app.intents().request(CriticalAction::Leave);
        assert_eq!(registry.picker_pause(&context()).await, Err(Error::Stale));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn dropped_capture_waiter_keeps_one_original_stop_and_repeated_stop_keeps_the_native_rejection() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        let lane = registry.lane.try_acquire().unwrap();
        {
            let request = registry.capture(CaptureAction::Stop { context: context() }); tokio::pin!(request);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut request).await.is_err());
        }
        let original = registry.state.lock().unwrap().capture.clone().unwrap();
        {
            let request = registry.capture(CaptureAction::Stop { context: context() }); tokio::pin!(request);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut request).await.is_err());
        }
        assert!(Arc::ptr_eq(&original, registry.state.lock().unwrap().capture.as_ref().unwrap()));
        drop(lane);
        assert!(matches!(original.wait().await, Err(Error::Unavailable)));
        assert!(matches!(registry.capture(CaptureAction::Stop { context: context() }).await, Err(Error::Unavailable)));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn the_last_completed_close_receipt_survives_view_replacement_without_stopping_the_new_view() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        app.leave_voice().await.unwrap();
        registry.close(&context()).await.unwrap();
        let current = Context { view_generation: 2, ..context() };
        let bridge = Arc::new(StreamBridge::bind(app.clone(), app.intents().ticket(), current.clone(), Default::default()).unwrap());
        registry.state.lock().unwrap().active = Some(bridge.clone());
        registry.close(&context()).await.unwrap();
        assert!(Arc::ptr_eq(&registry.active(&current).unwrap(), &bridge));
        assert!(bridge.snapshot(&current).is_ok());
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn retained_metadata_joins_one_exact_query_behind_capture_lane_and_dropped_waiters_do_not_release_admission() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        let lane = registry.lane.try_acquire().unwrap();
        let original_context = context();
        {
            let query = registry.refresh(&original_context); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err());
        }
        let original = registry.state.lock().unwrap().metadata.clone().unwrap();
        {
            let query = registry.snapshot(7, "owner"); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err());
        }
        assert!(Arc::ptr_eq(&original, registry.state.lock().unwrap().metadata.as_ref().unwrap()));
        assert_eq!(registry.metadata(MetadataKey::Account(7, "owner".into())).await, Err(Error::Busy));
        drop(lane);
        assert_eq!(original.completion.wait().await, Err(Error::Unavailable));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn retained_interest_waits_for_the_shared_original_worker_lane_and_rejects_a_second_distinct_pending_demand() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        let lane = registry.lane.try_acquire().unwrap();
        let interest = Interest { context: context(), revision: 1, state_revision: 1, visible: false, slots: vec![], focus: None };
        {
            let query = registry.interest(interest.clone()); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err());
        }
        let original = registry.state.lock().unwrap().interest.clone().unwrap();
        assert_eq!(registry.interest(Interest { revision: 2, ..interest.clone() }).await, Err(Error::Busy));
        {
            let query = registry.interest(interest); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err());
        }
        assert!(Arc::ptr_eq(&original, registry.state.lock().unwrap().interest.as_ref().unwrap()));
        drop(lane);
        assert_eq!(original.completion.wait().await, Err(Error::Unavailable));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn stream_volume_requires_exact_source_and_retains_one_original_work_after_waiter_drop() {
        let app = application(); let (registry, owner) = registry(&app);
        let (mut engine, _) = MediaEngine::new_data_only("owner".into()); engine.authorize_peers(["peer".into()]);
        let mut native = NativeSource::new(&app, lifetime(&mut engine, "peer"));
        let bridge = install(&registry, &owner, vec![("peer", &native.receiver)]);
        let request = crate::stream_contract::VolumeRequest { context: context(), slot: 0, source_generation: 1, volume: 50 };
        for value in [serde_json::json!({"context":context(),"slot":0,"sourceGeneration":1,"volume":50,"extra":true}),
            serde_json::json!({"context":context(),"slot":0,"sourceGeneration":1,"volume":-1}),
            serde_json::json!({"context":context(),"slot":0,"sourceGeneration":1,"volume":0.5}),
            serde_json::json!({"context":context(),"slot":0,"sourceGeneration":1,"volume":"50"})] {
            assert!(serde_json::from_value::<crate::stream_contract::VolumeRequest>(value).is_err());
        }
        assert_eq!(bridge.volume_action(&crate::stream_contract::VolumeRequest { source_generation: 2, ..request.clone() }).err(), Some(Error::Stale));
        assert_eq!(bridge.volume_action(&crate::stream_contract::VolumeRequest { volume: 201, ..request.clone() }).err(), Some(Error::Invalid));
        let lane = registry.lane.try_acquire().unwrap();
        { let query = registry.volume(request.clone()); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err()); }
        let original = registry.state.lock().unwrap().volume.clone().unwrap();
        assert_eq!(registry.volume(crate::stream_contract::VolumeRequest { volume: 100, ..request.clone() }).await.err(), Some(Error::Busy));
        { let query = registry.volume(request.clone()); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err()); }
        assert!(Arc::ptr_eq(&original, registry.state.lock().unwrap().volume.as_ref().unwrap()));
        drop(lane);
        assert_eq!(original.completion.wait().await.err(), Some(Error::Unavailable));
        native.stop().await; engine.close(); assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn close_joins_retained_stream_volume_and_replacement_cannot_satisfy_an_old_source_request() {
        let app = application(); let (registry, owner) = registry(&app);
        let (mut engine, _) = MediaEngine::new_data_only("owner".into()); engine.authorize_peers(["peer".into()]);
        let peer = lifetime(&mut engine, "peer");
        let mut native = NativeSource::new(&app, peer.clone());
        let mut replacement = NativeSource::new(&app, peer);
        let bridge = install(&registry, &owner, vec![("peer", &native.receiver)]);
        let request = crate::stream_contract::VolumeRequest { context: context(), slot: 0, source_generation: 1, volume: 50 };
        let lane = registry.lane.try_acquire().unwrap();
        { let query = registry.volume(request.clone()); tokio::pin!(query);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut query).await.is_err()); }
        let original = registry.state.lock().unwrap().volume.clone().unwrap();
        native.stop().await;
        bridge.synchronize_sources(sources(&owner, vec![("peer", &replacement.receiver)])).unwrap();
        assert_eq!(bridge.volume_action(&request).err(), Some(Error::Stale));
        let cleanup = registry.begin_close(&context(), false).unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(40), cleanup.wait()).await.is_err());
        drop(lane);
        assert_eq!(original.completion.wait().await.err(), Some(Error::Stale));
        assert_eq!(cleanup.wait().await, Err(Error::Unavailable));
        replacement.stop().await; engine.close(); assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn native_hidden_demand_is_retained_and_duplicate_hides_do_not_create_another_native_operation_or_fake_a_receipt() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        let lane = registry.lane.try_acquire().unwrap();
        registry.set_visible(false);
        let original = registry.state.lock().unwrap().visibility.clone().unwrap();
        registry.set_visible(true);
        registry.set_visible(false);
        assert!(Arc::ptr_eq(&original, registry.state.lock().unwrap().visibility.as_ref().unwrap()));
        assert!(tokio::time::timeout(Duration::from_millis(40), original.completion.wait()).await.is_err());
        assert!(!registry.state.lock().unwrap().visible);
        drop(lane);
        assert_eq!(original.completion.wait().await, Err(Error::Unavailable));
        assert_eq!(registry.close(&context()).await, Err(Error::Unavailable));
        assert_eq!(registry.close(&context()).await, Err(Error::Unavailable));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn native_window_thread_hide_uses_the_owned_runtime_without_a_thread_local_reactor() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        let lane = registry.lane.try_acquire().unwrap();
        let window_registry = registry.clone();
        assert!(std::thread::spawn(move || {
            assert!(tokio::runtime::Handle::try_current().is_err());
            window_registry.set_visible(false);
        }).join().is_ok());
        let visibility = registry.state.lock().unwrap().visibility.clone().unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(40), visibility.completion.wait()).await.is_err());
        assert!(!registry.state.lock().unwrap().visible);
        drop(lane);
        assert_eq!(visibility.completion.wait().await, Err(Error::Unavailable));
        assert_eq!(registry.close(&context()).await, Err(Error::Unavailable));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn native_window_thread_retirement_retains_cleanup_on_the_owned_runtime_without_a_thread_local_reactor() {
        let app = application();
        let (registry, owner) = registry(&app);
        install(&registry, &owner, vec![]);
        let lane = registry.lane.try_acquire().unwrap();
        let window_registry = registry.clone();
        assert!(std::thread::spawn(move || {
            assert!(tokio::runtime::Handle::try_current().is_err());
            window_registry.retire()
        }).join().is_ok_and(|result| result.is_ok()));
        assert!(registry.state.lock().unwrap().closed);
        assert!(registry.state.lock().unwrap().active.is_none());
        assert!(tokio::time::timeout(Duration::from_millis(40), registry.wait_for_cleanup()).await.is_err());
        drop(lane);
        assert_eq!(registry.wait_for_cleanup().await, Err(Error::Unavailable));
        assert_eq!(registry.wait_for_cleanup().await, Err(Error::Unavailable));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn native_source_notifications_are_guarded_latest_revision_only_and_cannot_register_sources_or_restart_a_decoder() {
        let app = application();
        let (registry, _owner) = registry(&app);
        let ticket = app.intents().ticket();
        registry.event(&UiEvent::StreamSourcesChanged);
        registry.event(&UiEvent::Guarded(ticket, IntentScope::Session, Box::new(UiEvent::StreamSourcesChanged)));
        assert_eq!(registry.revision().unwrap(), 1);
        for _ in 0..100 { registry.event(&UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::StreamSourcesChanged))); }
        assert_eq!(registry.revision().unwrap(), 101);
        assert!(registry.state.lock().unwrap().active.is_none());
        app.intents().request(CriticalAction::Leave);
        registry.event(&UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::StreamSourcesChanged)));
        assert_eq!(registry.revision().unwrap(), 101);
        let next = application();
        let (fresh, _fresh_owner) = self::registry(&next);
        fresh.revision.store(u32::MAX, Ordering::Release);
        fresh.event(&UiEvent::Guarded(next.intents().ticket(), IntentScope::Voice, Box::new(UiEvent::StreamSourcesChanged)));
        assert_eq!(fresh.revision(), Err(Error::Exhausted));
        assert!(matches!(fresh.owner(), Err(Error::Exhausted)));
        assert_eq!(next.shutdown().await, Ok(()));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn old_renderer_state_revision_cannot_select_a_replacement_receiver_through_the_same_numeric_slot() {
        let app = application();
        let (registry, owner) = registry(&app);
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into()]);
        let peer = lifetime(&mut engine, "peer");
        let mut original = NativeSource::new(&app, peer.clone());
        let mut replacement = NativeSource::new(&app, peer);
        let bridge = install(&registry, &owner, vec![("peer", &original.receiver)]);
        let old = Interest { context: context(), revision: 1, state_revision: bridge.snapshot(&context()).unwrap().revision, visible: true, slots: vec![0], focus: None };
        original.stop().await;
        bridge.synchronize_sources(sources(&owner, vec![("peer", &replacement.receiver)])).unwrap();
        assert_eq!(bridge.prepare_interest(old.clone()), Err(Error::SourcesChanged));
        assert!(bridge.prepare_interest(Interest { state_revision: bridge.snapshot(&context()).unwrap().revision, ..old }).is_ok());
        replacement.stop().await;
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn dropped_close_waiter_retains_exact_held_callback_retirement_without_waiting_for_live_sibling() {
        let app = application();
        let (registry, owner) = registry(&app);
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into(), "sibling".into()]);
        let factory = PeerConnectionFactory::default();
        let source = NativeVideoSource::new(VideoResolution { width: 16, height: 8 }, true);
        let track = factory.create_video_track("held-registry-retirement-fixture", source.clone());
        let (entered, started) = tokio::sync::oneshot::channel();
        let entered = Mutex::new(Some(entered));
        let (release, held) = std::sync::mpsc::channel();
        let held = Mutex::new(held);
        let mut receiver = VideoReceiver::with_audio_runtime(track, lifetime(&mut engine, "peer"), Arc::new(move |_| {
            if let Some(entered) = entered.lock().unwrap().take() {
                entered.send(()).unwrap();
                held.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap();
            }
        }), app.audio_runtime.as_ref());
        let bridge = install(&registry, &owner, vec![("peer", &receiver)]);
        accept_fixture(&bridge, vec![0]);
        let mut sibling = NativeSource::new(&app, lifetime(&mut engine, "sibling"));
        sibling.receiver.start();
        receiver.start();
        source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(16, 8)));
        tokio::time::timeout(Duration::from_secs(2), started).await.unwrap().unwrap();
        app.intents().request(CriticalAction::Leave);
        drop(receiver);
        let original = context();
        {
            let request = registry.close(&original); tokio::pin!(request);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut request).await.is_err());
        }
        assert!(registry.state.lock().unwrap().active.is_none());
        release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), registry.close(&original)).await.unwrap().unwrap();
        assert!(sibling.receiver.is_playing());
        assert_eq!(registry.close(&original).await, Ok(()));
        sibling.stop().await;
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }
}
