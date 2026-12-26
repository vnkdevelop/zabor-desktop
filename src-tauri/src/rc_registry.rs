use crate::rc_bridge::Bridge;
use crate::rc_contract::{Action, Context, Projection, Reference, Submission};
use crate::rc_guard::Error;
use crate::stream_registry::StreamOwner;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use tokio::sync::{watch, Semaphore};
use zabor_native::application::{FrameUpdate, UiEvent};
use zabor_native::critical_intents::{IntentScope, IntentTicket};
use zabor_native::remote_viewer::desktop::{ViewerBinding, ViewerRequest};
use zabor_native::voice::ControlTarget;

struct Active {
    bridge: Arc<Bridge>,
    context: Context,
    voice: crate::stream_contract::VoiceContext,
    ticket: IntentTicket,
    source: Mutex<Option<SelectedSource>>,
}

struct SelectedSource {
    request: crate::stream_contract::FrameRequest,
    lease: zabor_native::video::VideoSourceLease,
}

struct Cleanup {
    active: Arc<Active>,
    completion: watch::Receiver<Option<Result<(), Error>>>,
}

impl Cleanup {
    async fn wait(&self) -> Result<(), Error> {
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = *completion.borrow_and_update() { return result; }
            completion.changed().await.map_err(|_| Error::Cleanup)?;
        }
    }
}

struct State {
    generation: u32,
    visible: bool,
    visibility_epoch: u64,
    closed: bool,
    active: Option<Arc<Active>>,
    cleanup: Option<Arc<Cleanup>>,
    targets: Option<(IntentTicket, Vec<ControlTarget>)>,
    names: BTreeMap<String, String>,
    snapshot: Option<Arc<SnapshotWork>>,
    selection: Option<Arc<SelectionWork>>,
}

struct SelectionWork {
    context: Context,
    request: crate::stream_contract::FrameRequest,
    bounds: [f64; 4],
    visibility_epoch: u64,
    completion: watch::Receiver<Option<Result<Reference, Error>>>,
}

impl SelectionWork {
    async fn wait(&self) -> Result<Reference, Error> {
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| Error::Cleanup)?;
        }
    }
}

struct SnapshotWork {
    generation: u32,
    owner: String,
    completion: watch::Receiver<Option<Result<Option<Projection>, Error>>>,
}

impl SnapshotWork {
    async fn wait(&self) -> Result<Option<Projection>, Error> {
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| Error::Cleanup)?;
        }
    }
}

pub(crate) struct Registry {
    owner: OnceLock<Weak<dyn StreamOwner>>,
    state: Mutex<State>,
    lane: Semaphore,
    runtime: tokio::runtime::Handle,
    changes: watch::Sender<()>,
    reported: Mutex<watch::Receiver<()>>,
}

impl Registry {
    pub(crate) fn new() -> Self {
        let (changes, reported) = watch::channel(());
        Self { owner: OnceLock::new(), state: Mutex::new(State { generation: 0, visible: true, visibility_epoch: 0, closed: false, active: None, cleanup: None, targets: None, names: BTreeMap::new(), snapshot: None, selection: None }),
            lane: Semaphore::new(1), runtime: tokio::runtime::Handle::current(), changes, reported: Mutex::new(reported) }
    }

    pub(crate) fn unreported_changes(&self) -> Result<watch::Receiver<()>, Error> {
        Ok(self.reported.lock().map_err(|_| Error::Unavailable)?.clone())
    }

    pub(crate) fn take_changes(&self) -> Result<bool, Error> {
        let mut reported = self.reported.lock().map_err(|_| Error::Unavailable)?;
        let changed = reported.borrow_and_update().has_changed();
        Ok(changed)
    }

    pub(crate) fn bind(&self, owner: &Arc<dyn StreamOwner>) -> Result<(), Error> {
        self.owner.set(Arc::downgrade(owner)).map_err(|_| Error::Stale)
    }

    fn owner(&self) -> Result<Arc<dyn StreamOwner>, Error> {
        self.owner.get().and_then(Weak::upgrade).ok_or(Error::Stale)
    }

    fn active(&self, context: &Context) -> Result<Arc<Active>, Error> {
        if !context.valid() { return Err(Error::Invalid); }
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.closed { return Err(Error::Stale); }
        state.active.as_ref().filter(|active| &active.context == context).cloned().ok_or(Error::Stale)
    }

    fn validate(&self, active: &Arc<Active>) -> Result<(), Error> {
        let owner = self.owner()?;
        if !owner.binding(active.context.account_generation, &active.context.owner).is_ok_and(|binding| binding == Some((active.voice.clone(), active.ticket)))
            || !Arc::ptr_eq(&self.active(&active.context)?, active) {
            self.begin_close(&active.context)?;
            return Err(Error::Stale);
        }
        let source_current = {
            let source = active.source.lock().map_err(|_| Error::Unavailable)?;
            source.as_ref().is_none_or(|source| owner.control_source(&source.request).is_ok_and(|(_, current)| source.lease.is_same(&current)))
        };
        if !source_current { self.begin_close(&active.context)?; return Err(Error::Stale); }
        Ok(())
    }

    fn begin_close(&self, context: &Context) -> Result<Arc<Cleanup>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.begin_close_locked(&mut state, context)
    }

    fn begin_close_locked(&self, state: &mut State, context: &Context) -> Result<Arc<Cleanup>, Error> {
        if let Some(cleanup) = state.cleanup.as_ref().filter(|cleanup| &cleanup.active.context == context) { return Ok(cleanup.clone()); }
        let active = state.active.as_ref().filter(|active| &active.context == context).cloned().ok_or(Error::Stale)?;
        active.bridge.seal();
        state.active = None;
        let (completed, completion) = watch::channel(None);
        let cleanup = Arc::new(Cleanup { active: active.clone(), completion });
        state.cleanup = Some(cleanup.clone());
        self.changes.send_replace(());
        self.runtime.spawn(async move { completed.send_replace(Some(active.bridge.finish_view().await)); });
        Ok(cleanup)
    }

    pub(crate) async fn snapshot(self: &Arc<Self>, generation: u32, identity: &str) -> Result<Option<Projection>, Error> {
        if generation == 0 || !crate::stream_contract::valid_id(identity) { return Err(Error::Invalid); }
        let (work, completed) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed { return Err(Error::Stale); }
            if let Some(work) = state.snapshot.as_ref().filter(|work| work.completion.borrow().is_none()) {
                if work.generation != generation || work.owner != identity { return Err(Error::QueueFull); }
                (work.clone(), None)
            } else {
                let (completed, completion) = watch::channel(None);
                let work = Arc::new(SnapshotWork { generation, owner: identity.to_owned(), completion });
                state.snapshot = Some(work.clone());
                (work, Some(completed))
            }
        };
        if let Some(completed) = completed {
            let registry = self.clone();
            let identity = identity.to_owned();
            self.runtime.spawn(async move { completed.send_replace(Some(registry.snapshot_owned(generation, &identity).await)); });
        }
        work.wait().await
    }

    async fn snapshot_owned(&self, generation: u32, identity: &str) -> Result<Option<Projection>, Error> {
        let _lane = self.lane.acquire().await.map_err(|_| Error::Unavailable)?;
        let owner = self.owner()?;
        let binding = owner.binding(generation, identity).map_err(|_| Error::Stale)?;
        let (active, cleanup) = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed { return Err(Error::Stale); }
            (state.active.clone(), state.cleanup.clone())
        };
        if let Some(active) = active {
            if active.context.account_generation == generation && active.context.owner == identity
                && binding == Some((active.voice.clone(), active.ticket)) {
                self.validate(&active)?;
                let projection = active.bridge.snapshot(&active.context).await?;
                self.validate(&active)?;
                return Ok(Some(projection));
            }
            self.begin_close(&active.context)?.wait().await?;
        } else if let Some(cleanup) = cleanup { cleanup.wait().await?; }
        let Some((voice, ticket)) = binding else { return Ok(None); };
        if owner.binding(generation, identity).map_err(|_| Error::Stale)? != Some((voice.clone(), ticket)) { return Err(Error::Stale); }
        let window = owner.capture_window().ok_or(Error::Prerequisite)?;
        let context = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed || !state.visible { return Err(Error::Stale); }
            state.generation = state.generation.checked_add(1).ok_or(Error::Cleanup)?;
            Context { account_generation: generation, view_generation: state.generation, owner: identity.to_owned() }
        };
        let bridge = Arc::new(Bridge::start(owner.application(), context.clone(), window, self.changes.clone()).await?);
        let active = Arc::new(Active { bridge, context, voice, ticket, source: Mutex::new(None) });
        let accepted = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed || !state.visible || state.active.is_some() { false }
            else { state.active = Some(active.clone()); true }
        };
        if !accepted { active.bridge.finish_view().await?; return Err(Error::Stale); }
        if self.validate(&active).is_err() { self.begin_close(&active.context)?; return Err(Error::Stale); }
        let projection = active.bridge.snapshot(&active.context).await?;
        self.validate(&active)?;
        Ok(Some(projection))
    }

    pub(crate) async fn prepare_host(self: &Arc<Self>, generation: u32, identity: &str) -> Result<(), Error> {
        if !self.state.lock().map_err(|_| Error::Unavailable)?.visible { return Err(Error::Stale); }
        let projection = self.snapshot(generation, identity).await?.ok_or(Error::Prerequisite)?;
        let active = self.active(&projection.context)?;
        self.validate(&active)?;
        active.bridge.prepare_host().await?;
        self.validate(&active)?;
        if !self.state.lock().map_err(|_| Error::Unavailable)?.visible { return Err(Error::Stale); }
        Ok(())
    }

    pub(crate) async fn projection(&self, context: &Context) -> Result<Projection, Error> {
        let active = self.active(context)?;
        self.validate(&active)?;
        let projection = active.bridge.snapshot(context).await?;
        self.validate(&active)?;
        Ok(projection)
    }

    pub(crate) async fn select(self: &Arc<Self>, context: &Context, request: &crate::stream_contract::FrameRequest,
        source: zabor_native::video::VideoSourceLease, peer: &str, bounds: [f64; 4]) -> Result<Reference, Error> {
        if !context.valid() || !request.context.valid() || !bounds.iter().all(|value| value.is_finite()) || bounds[2] <= 0.0 || bounds[3] <= 0.0 { return Err(Error::Invalid); }
        let (work, completed) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.closed || !state.visible { return Err(Error::Stale); }
            if let Some(work) = state.selection.as_ref().filter(|work| work.completion.borrow().is_none()) {
                if &work.context != context || work.request.context != request.context || work.request.slot != request.slot
                    || work.request.source_generation != request.source_generation || work.bounds != bounds
                    || work.visibility_epoch != state.visibility_epoch { return Err(Error::QueueFull); }
                (work.clone(), None)
            } else {
                let (completed, completion) = watch::channel(None);
                let work = Arc::new(SelectionWork { context: context.clone(), request: request.clone(), bounds, visibility_epoch: state.visibility_epoch, completion });
                state.selection = Some(work.clone());
                (work, Some(completed))
            }
        };
        if let Some(completed) = completed {
            let registry = self.clone();
            let work = work.clone();
            let peer = peer.to_owned();
            self.runtime.spawn(async move { completed.send_replace(Some(registry.select_owned(&work, source, &peer).await)); });
        }
        work.wait().await
    }

    async fn select_owned(&self, work: &SelectionWork, source: zabor_native::video::VideoSourceLease, peer: &str) -> Result<Reference, Error> {
        let _lane = self.lane.acquire().await.map_err(|_| Error::Unavailable)?;
        let context = &work.context;
        let request = &work.request;
        let active = self.active(context)?;
        self.validate(&active)?;
        let projection = active.bridge.snapshot(context).await?;
        if projection.target.is_some() || projection.host.is_some() { return Err(Error::Prerequisite); }
        if request.context.account_generation != context.account_generation || request.context.owner != context.owner
            || request.context.voice != active.voice || !source.is_alive() || source.source_epoch().is_some() { return Err(Error::Stale); }
        let target = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.visibility_epoch != work.visibility_epoch || state.closed { return Err(Error::Stale); }
            let (_, targets) = state.targets.as_ref().filter(|(ticket, _)| *ticket == active.ticket).ok_or(Error::Prerequisite)?;
            targets.iter().find(|target| target.peer == peer && target.lifetime.is_same(source.lifetime()) && !target.is_retired()).cloned().ok_or(Error::Prerequisite)?
        };
        let application = self.owner()?.application();
        let intents = application.shared_intents();
        let voice = intents.voice_token(active.ticket);
        let viewer_request = Arc::new(ViewerRequest::default());
        let target = target.with_request(viewer_request.clone(), active.ticket, voice.clone());
        let binding = ViewerBinding { intents, ticket: active.ticket, target, generation: application.video_generation.clone(), voice, request: (*viewer_request).clone() };
        let reference = active.bridge.register_viewer(binding, work.bounds).await?;
        {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            if state.visibility_epoch != work.visibility_epoch || state.closed {
                self.begin_close_locked(&mut state, context)?;
                return Err(Error::Stale);
            }
            *active.source.lock().map_err(|_| Error::Unavailable)? = Some(SelectedSource { request: request.clone(), lease: source.clone() });
        }
        if self.validate(&active).is_err() || !source.is_alive() { self.begin_close(context)?; return Err(Error::Stale); }
        Ok(reference)
    }

    pub(crate) async fn action(&self, action: Action) -> Result<Submission, Error> {
        let active = self.active(&action.context)?;
        self.validate(&active)?;
        let result = active.bridge.action(action).await?;
        self.validate(&active)?;
        Ok(result)
    }

    pub(crate) async fn hints(&self, context: &Context, source: String, bounds: [f64; 4], blocked: bool) -> Result<(), Error> {
        let active = self.active(context)?;
        self.validate(&active)?;
        active.bridge.surface_hints(context, source, bounds, blocked).await?;
        self.validate(&active)
    }

    pub(crate) fn event(&self, event: &UiEvent) {
        let Ok(owner) = self.owner() else { return; };
        let application = owner.application();
        let mut inner = event;
        let mut ticket = None;
        let mut depth = 0;
        loop {
            depth += 1;
            if depth > 5 { return; }
            match inner {
                UiEvent::Guarded(original, scope, event) => {
                    if *scope != IntentScope::Voice || !application.intents().is_current(*original, *scope) { return; }
                    ticket = Some(*original); inner = event;
                }
                UiEvent::PeerGuarded(lifetime, event) => { if !lifetime.is_alive() { return; } inner = event; }
                _ => break,
            }
        }
        let Some(ticket) = ticket else { return; };
        if let UiEvent::Voice(_, users) = inner {
            if let Ok(mut state) = self.state.lock() {
                for user in users {
                    if !user.id.is_empty() && !user.display_name.trim().is_empty() {
                        state.names.insert(user.id.clone(), user.display_name.clone());
                    }
                }
            }
        }
        let active = {
            let Ok(mut state) = self.state.lock() else { application.stop_token().cancel(); return; };
            let controller_name = if let UiEvent::RemoteControl(update) = inner {
                if update.targets.len() > 128 { application.stop_token().cancel(); return; }
                let name = state.names.get(&update.state.controller).cloned();
                if !state.closed { state.targets = Some((ticket, update.targets.clone())); }
                name
            } else {
                None
            };
            (state.active.clone().or_else(|| state.cleanup.as_ref().filter(|cleanup| cleanup.completion.borrow().is_none()).map(|cleanup| cleanup.active.clone())), controller_name)
        };
        let (active, controller_name) = active;
        if let Some(active) = active {
            if active.ticket == ticket && active.bridge.observe_named(event, controller_name.as_deref()).is_err() { active.bridge.seal(); }
            if !application.intents().is_current(active.ticket, IntentScope::Voice) { let _ = self.begin_close(&active.context); }
        }
    }

    pub(crate) fn decoded(&self, frame: &FrameUpdate) {
        let active = self.state.lock().ok().and_then(|state| state.active.clone());
        if let Some(active) = active {
            let source = active.source.lock().ok().and_then(|source| source.as_ref().map(|source| source.lease.clone()));
            if let Some(source) = source {
                if !source.is_alive() { let _ = self.begin_close(&active.context); }
                else if frame.ticket == active.ticket && frame.lease.belongs_to(&source) { let _ = active.bridge.decoded(frame); }
            }
        }
    }

    pub(crate) async fn close(&self, context: &Context) -> Result<(), Error> {
        if !context.valid() { return Err(Error::Invalid); }
        self.begin_close(context)?.wait().await
    }

    pub(crate) fn retire(&self) -> Result<(), Error> {
        let context = {
            let mut state = self.state.lock().map_err(|_| Error::Cleanup)?;
            state.closed = true;
            state.targets = None;
            state.names.clear();
            state.active.as_ref().map(|active| active.context.clone())
        };
        if let Some(context) = context { self.begin_close(&context)?; }
        Ok(())
    }

    pub(crate) fn owner_joined(&self, succeeded: bool) -> Result<(), Error> {
        let active = {
            let state = self.state.lock().map_err(|_| Error::Cleanup)?;
            state.active.clone().or_else(|| state.cleanup.as_ref().filter(|cleanup| cleanup.completion.borrow().is_none()).map(|cleanup| cleanup.active.clone()))
        };
        if let Some(active) = active { active.bridge.notify_owner_joined(succeeded)?; }
        Ok(())
    }

    pub(crate) fn voice_joined(&self, ticket: IntentTicket) -> Result<(), Error> {
        let active = {
            let state = self.state.lock().map_err(|_| Error::Cleanup)?;
            state.cleanup.as_ref().filter(|cleanup| cleanup.active.ticket == ticket && cleanup.completion.borrow().is_none())
                .map(|cleanup| cleanup.active.clone())
        };
        if let Some(active) = active { active.bridge.notify_owner_joined(true)?; }
        Ok(())
    }

    pub(crate) async fn wait_for_cleanup(&self) -> Result<(), Error> {
        let selection = self.state.lock().map_err(|_| Error::Cleanup)?.selection.clone();
        if let Some(selection) = selection { let _ = selection.wait().await; }
        let snapshot = self.state.lock().map_err(|_| Error::Cleanup)?.snapshot.clone();
        if let Some(snapshot) = snapshot { let _ = snapshot.wait().await; }
        let cleanup = self.state.lock().map_err(|_| Error::Cleanup)?.cleanup.clone();
        if let Some(cleanup) = cleanup { cleanup.wait().await?; }
        Ok(())
    }

    pub(crate) fn hide(&self) {
        let context = self.state.lock().ok().and_then(|state| state.active.as_ref().map(|active| active.context.clone()));
        if let Some(context) = context { let _ = self.begin_close(&context); }
    }

    pub(crate) fn set_visible(&self, visible: bool) {
        let Ok(mut state) = self.state.lock() else { return; };
        if state.visible == visible { return; }
        state.visible = visible;
        state.visibility_epoch = state.visibility_epoch.wrapping_add(1);
        if !visible {
            let viewer = state.active.as_ref().filter(|active| active.source.lock().map_or(true, |source| source.is_some())).map(|active| active.context.clone());
            if let Some(context) = viewer { let _ = self.begin_close_locked(&mut state, &context); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zabor_native::application::Application;

    struct Owner { application: Arc<Application> }

    impl StreamOwner for Owner {
        fn application(&self) -> Arc<Application> { self.application.clone() }
        fn binding(&self, generation: u32, owner: &str) -> Result<Option<(crate::stream_contract::VoiceContext, IntentTicket)>, crate::stream_contract::Error> {
            if generation != 7 || owner != "owner" || self.application.stop_token().is_cancelled() { return Err(crate::stream_contract::Error::Stale); }
            Ok(Some((crate::stream_contract::VoiceContext::Channel { id: "channel".into() }, self.application.intents().ticket())))
        }
    }

    fn application() -> Arc<Application> {
        Arc::new(Application::start("https://rc-session-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| panic!("idle RC fixture cannot produce media"))).unwrap())
    }

    fn context() -> Context { Context { account_generation: 7, view_generation: 1, owner: "owner".into() } }

    async fn fixture() -> (Arc<Registry>, Arc<Owner>, Arc<Active>) {
        let application = application();
        let registry = Arc::new(Registry::new());
        let owner = Arc::new(Owner { application: application.clone() });
        let binding: Arc<dyn StreamOwner> = owner.clone();
        registry.bind(&binding).unwrap();
        let active = Arc::new(Active { bridge: Arc::new(Bridge::fixture(application.clone(), context()).await.unwrap()), context: context(),
            voice: crate::stream_contract::VoiceContext::Channel { id: "channel".into() }, ticket: application.intents().ticket(), source: Mutex::new(None) });
        registry.state.lock().unwrap().active = Some(active.clone());
        (registry, owner, active)
    }

    #[tokio::test]
    async fn registry_binds_once_and_does_not_turn_numeric_context_into_native_window_authority() {
        let registry = Arc::new(Registry::new());
        assert_eq!(registry.snapshot(7, "owner").await.unwrap_err(), Error::Stale);
        let application = application();
        let owner = Arc::new(Owner { application: application.clone() });
        let binding: Arc<dyn StreamOwner> = owner.clone();
        registry.bind(&binding).unwrap();
        assert_eq!(registry.bind(&binding), Err(Error::Stale));
        assert_eq!(registry.snapshot(7, "owner").await.unwrap_err(), Error::Prerequisite);
        assert_eq!(registry.snapshot(8, "owner").await.unwrap_err(), Error::Stale);
        assert!(registry.state.lock().unwrap().active.is_none());
        registry.retire().unwrap(); registry.wait_for_cleanup().await.unwrap();
        application.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn current_session_projection_is_qualified_and_idle_view_close_joins_without_account_shutdown() {
        let (registry, owner, _) = fixture().await;
        assert_eq!(registry.projection(&context()).await.unwrap().phase, "inactive");
        let mut foreign = context(); foreign.account_generation += 1;
        assert_eq!(registry.projection(&foreign).await.unwrap_err(), Error::Stale);
        assert_eq!(registry.close(&foreign).await, Err(Error::Stale));
        let context = context();
        let (first, second) = tokio::join!(registry.close(&context), registry.close(&context));
        first.unwrap(); second.unwrap();
        assert!(!owner.application.stop_token().is_cancelled());
        registry.retire().unwrap(); registry.owner_joined(true).unwrap(); registry.wait_for_cleanup().await.unwrap();
        owner.application.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn hiding_keeps_the_native_bridge_available_for_host_events_until_voice_retirement() {
        let (registry, owner, active) = fixture().await;
        registry.set_visible(false);
        assert!(!active.bridge.sealed());
        assert_eq!(registry.snapshot(7, "owner").await.unwrap().unwrap().context, active.context);
        assert_eq!(registry.prepare_host(7, "owner").await, Err(Error::Stale));
        registry.set_visible(true);
        assert_eq!(registry.projection(&active.context).await.unwrap().context, active.context);
        registry.hide();
        assert!(active.bridge.sealed());
        registry.wait_for_cleanup().await.unwrap();
        owner.application.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn original_event_targets_are_retained_only_under_current_voice_guards_and_cleared_on_retirement() {
        let (registry, owner, _) = fixture().await;
        let update = || UiEvent::RemoteControl(Box::new(zabor_native::application::rc_desktop::Update {
            state: Default::default(), targets: Vec::new(), original: None, host: None,
        }));
        registry.event(&update());
        assert!(registry.state.lock().unwrap().targets.is_none());
        let ticket = owner.application.intents().ticket();
        registry.event(&UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(update())));
        assert_eq!(registry.state.lock().unwrap().targets.as_ref().unwrap().0, ticket);
        registry.retire().unwrap(); registry.wait_for_cleanup().await.unwrap();
        assert!(registry.state.lock().unwrap().targets.is_none());
        assert!(!owner.application.stop_token().is_cancelled());
        owner.application.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn dropped_snapshot_waiter_retains_one_original_query_and_retirement_joins_it() {
        let (registry, owner, _) = fixture().await;
        let lane = registry.lane.acquire().await.unwrap();
        let (completed, completion) = watch::channel(None);
        registry.state.lock().unwrap().snapshot = Some(Arc::new(SnapshotWork { generation: 7, owner: "owner".into(), completion }));
        let mut request = Box::pin(registry.snapshot(7, "owner"));
        tokio::select! { result = &mut request => { let _ = result; panic!("retained query must wait"); }, _ = tokio::task::yield_now() => {} }
        drop(request);
        assert_eq!(registry.snapshot(8, "owner").await.unwrap_err(), Error::QueueFull);
        registry.retire().unwrap();
        let mut cleanup = Box::pin(registry.wait_for_cleanup());
        tokio::select! { result = &mut cleanup => { let _ = result; panic!("retirement must join retained query"); }, _ = tokio::task::yield_now() => {} }
        completed.send_replace(Some(Err(Error::Stale)));
        drop(lane);
        cleanup.await.unwrap();
        assert!(!owner.application.stop_token().is_cancelled());
        owner.application.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn old_voice_completion_never_seals_or_joins_the_current_live_view() {
        let (registry, owner, active) = fixture().await;
        registry.voice_joined(active.ticket).unwrap();
        assert_eq!(registry.projection(&context()).await.unwrap().phase, "inactive");
        assert!(!active.bridge.sealed());
        registry.close(&context()).await.unwrap();
        registry.voice_joined(active.ticket).unwrap();
        owner.application.shutdown().await.unwrap();
    }
}
