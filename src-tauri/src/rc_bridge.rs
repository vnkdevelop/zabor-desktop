use crate::rc_contract::{Action, Context, Operation, Projection, Reference, Submission};
use crate::rc_guard::Error;
use crate::rc_host::OwnedIndicatorWindow;
use crate::rc_native::{Controller, DecodedFrame, ViewerSurface};
use crate::rc_window::{NativeIndicatorWindow, NativeViewerWindow};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use zabor_native::application::rc_desktop::Update;
use zabor_native::application::{Application, FrameUpdate, UiEvent};
use zabor_native::critical_intents::{IntentScope, IntentTicket};
use zabor_native::remote_viewer::desktop::{HostBinding, ViewerBinding};
use zabor_native::voice::ControlTarget;

type Reply<T> = oneshot::Sender<Result<T, Error>>;
type Factory = Box<dyn FnOnce() -> Result<Box<dyn ViewerSurface>, Error> + Send>;
type IndicatorFactory = Box<dyn Fn(&str) -> Result<Box<dyn OwnedIndicatorWindow>, Error> + Send>;

enum Event {
    Control(Box<Update>, Option<String>),
    Activity(Box<ControlTarget>),
    Invalidate(Option<String>, Option<zabor_native::media::PeerLifetime>),
}

enum Message {
    Register(Box<ViewerBinding>, [f64; 4], Reply<Reference>),
    PrepareHost(Reply<()>),
    Action(Action, Reply<Submission>),
    Hints(String, [f64; 4], bool, Reply<()>),
    Snapshot(Reply<Projection>),
    Event(IntentTicket, Event),
    Wake,
    #[cfg(test)]
    Close(Reply<()>),
    Finish(Reply<()>),
    #[cfg(test)]
    Joined(bool, Reply<()>),
}

struct Shared {
    closing: AtomicBool,
    failed: AtomicBool,
    targets: Mutex<Vec<ControlTarget>>,
    latest: Mutex<Option<DecodedFrame>>,
    owner_joined: Mutex<Option<bool>>,
}

impl Shared {
    fn emergency(&self) {
        zabor_native::flight_recorder::global().record(
            zabor_native::flight_recorder::DiagnosticEventKind::RemoteControl,
            "rc_emergency_stop",
            "bridge_emergency",
        );
        self.failed.store(true, Ordering::Release);
        self.closing.store(true, Ordering::Release);
        if let Ok(targets) = self.targets.lock() {
            for target in targets.iter() { target.emergency_stop(); }
        }
        if let Ok(mut latest) = self.latest.lock() { *latest = None; }
    }
}

pub struct Bridge {
    sender: mpsc::SyncSender<Message>,
    shared: Arc<Shared>,
    application: Arc<Application>,
    context: Context,
    thread: Mutex<Option<JoinHandle<Result<(), Error>>>>,
}

fn host_clone(binding: &HostBinding) -> HostBinding {
    HostBinding { intents: binding.intents.clone(), ticket: binding.ticket, target: binding.target.clone(),
        capture: binding.capture.clone(), consent: binding.consent, voice: binding.voice.clone(), authorized: binding.authorized.clone(), presented: binding.presented.clone() }
}

fn reference(peer: String) -> Reference {
    Reference { handle: uuid::Uuid::new_v4().simple().to_string(), source_handle: uuid::Uuid::new_v4().simple().to_string(), peer }
}

fn indicator_name(name: Option<&str>) -> &str {
    name.map(str::trim)
        .filter(|name| !name.is_empty() && name.len() <= 4096 && !name.chars().any(char::is_control))
        .unwrap_or("viewer")
}

impl Bridge {
    pub async fn start(application: Arc<Application>, context: Context, native_window: u64, changes: watch::Sender<()>) -> Result<Self, Error> {
        Self::spawn(application, context,
            Box::new(move || NativeViewerWindow::attach(native_window).map(|window| Box::new(window) as Box<dyn ViewerSurface>)),
            Box::new(|name| NativeIndicatorWindow::hidden(name).map(|window| Box::new(window) as Box<dyn OwnedIndicatorWindow>).map_err(|_| Error::Unavailable)),
            Some(changes),
        ).await
    }

    async fn spawn(application: Arc<Application>, context: Context, factory: Factory, indicators: IndicatorFactory, changes: Option<watch::Sender<()>>) -> Result<Self, Error> {
        if !context.valid() || application.stop_token().is_cancelled() { return Err(Error::Stale); }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| Error::Unavailable)?;
        let (sender, receiver) = mpsc::sync_channel(32);
        let (ready, started) = oneshot::channel();
        let shared = Arc::new(Shared { closing: AtomicBool::new(false), failed: AtomicBool::new(false), targets: Mutex::new(Vec::new()), latest: Mutex::new(None), owner_joined: Mutex::new(None) });
        let state = shared.clone();
        let app = application.clone();
        let owner_context = context.clone();
        let thread = std::thread::Builder::new().name("zabor-hybrid-rc-owner".into()).spawn(move || {
            let _entered = runtime.enter();
            let surface = match factory() {
                Ok(surface) => surface,
                Err(error) => { let _ = ready.send(Err(error)); return Err(error); }
            };
            let mut controller = match Controller::new(app.clone(), owner_context.clone(), surface) {
                Ok(controller) => controller,
                Err(error) => { let _ = ready.send(Err(error)); return Err(error); }
            };
            if ready.send(Ok(())).is_err() { controller.close(); return Err(Error::Unavailable); }
            let mut finish: Option<Reply<()>> = None;
            let mut revision = 1;
            loop {
                if state.closing.load(Ordering::Acquire) { controller.close(); }
                if let Some(succeeded) = state.owner_joined.lock().ok().and_then(|mut joined| joined.take()) {
                    if controller.original_owner_joined(&owner_context, succeeded) == Err(Error::Cleanup) { state.failed.store(true, Ordering::Release); }
                }
                crate::rc_window::pump();
                controller.maintain();
                if let Ok(mut targets) = state.targets.lock() { *targets = controller.retirements(); }
                if finish.is_some() {
                    let restored = controller.finish();
                    let result = if restored != Err(Error::Prerequisite) && state.failed.load(Ordering::Acquire) { Err(Error::Cleanup) } else { restored };
                    if result != Err(Error::Prerequisite) {
                        if let Some(reply) = finish.take() { let _ = reply.send(result); }
                        return result;
                    }
                }
                if !state.closing.load(Ordering::Acquire) {
                    let latest = state.latest.lock().ok().and_then(|mut latest| latest.take());
                    if let Some(frame) = latest { let _ = controller.decoded(&frame); }
                }
                let current = controller.projection_revision();
                if current != revision {
                    revision = current;
                    if let Some(changes) = &changes { changes.send_replace(()); }
                }
                let message = match receiver.recv_timeout(Duration::from_millis(16)) {
                    Ok(message) => message,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        controller.close();
                        let joined = runtime.block_on(app.shutdown()).is_ok();
                        return controller.original_owner_joined(&owner_context, joined);
                    }
                };
                match message {
                    Message::Register(binding, bounds, reply) => {
                        let result = (|| {
                            if state.closing.load(Ordering::Acquire) { return Err(Error::Stale); }
                            controller.discard_released()?;
                            let reference = reference(binding.target.peer.clone());
                            controller.select_surface(&reference, &binding.target)?;
                            controller.surface_hints(&reference.source_handle, bounds, false)?;
                            controller.register_viewer(*binding, reference.clone())?;
                            *state.targets.lock().map_err(|_| Error::Cleanup)? = controller.retirements();
                            Ok(reference)
                        })();
                        let _ = reply.send(result);
                    }
                    Message::PrepareHost(reply) => {
                        let result = (|| {
                            if state.closing.load(Ordering::Acquire) { return Err(Error::Stale); }
                            controller.discard_released()?;
                            if controller.projection().target.is_some() || controller.projection().host.is_some() { return Err(Error::Prerequisite); }
                            indicators(&owner_context.owner).and_then(|mut window| {
                                window.hidden_handle().map_err(|_| Error::Prerequisite)?;
                                window.destroy().map_err(|_| Error::Cleanup)
                            })
                        })();
                        let _ = reply.send(result);
                    }
                    Message::Action(action, reply) => {
                        let result = if state.closing.load(Ordering::Acquire) && !matches!(action.operation, Operation::Stop {} | Operation::Reset {} | Operation::RevokeHost {}) {
                            Err(Error::Stale)
                        } else { controller.action(action) };
                        let _ = reply.send(result);
                    }
                    Message::Hints(source, bounds, blocked, reply) => { let _ = reply.send(controller.surface_hints(&source, bounds, blocked)); }
                    Message::Snapshot(reply) => { let _ = reply.send(Ok(controller.projection())); }
                    Message::Event(ticket, event) => {
                        if !app.intents().is_current(ticket, IntentScope::Voice) { continue; }
                        match event {
                            Event::Control(update, controller_name) => {
                                if let Some(binding) = update.host.as_ref().filter(|_| !state.closing.load(Ordering::Acquire)) {
                                    if !controller.host_matches(binding) {
                                        controller.release_host(false);
                                        if controller.discard_released().is_ok() {
                                            let reference = reference(binding.target.peer.clone());
                                            let window = indicators(indicator_name(controller_name.as_deref())).ok();
                                            let _ = controller.install_host(host_clone(binding), reference, window, update.state.clone());
                                        } else {
                                            binding.authorized.store(false, Ordering::Release);
                                            if app.submit(zabor_native::application::Command::RevokeControlTarget(binding.target.clone(), false)).is_err() { binding.target.emergency_stop(); }
                                        }
                                    }
                                }
                                controller.observe(&update);
                            }
                            Event::Activity(target) => controller.activity(&target),
                            Event::Invalidate(peer, lifetime) => {
                                if lifetime.as_ref().is_none_or(|lifetime| controller.retirements().iter().any(|target| lifetime.is_same(&target.lifetime))) {
                                    controller.invalidate(peer.as_deref());
                                }
                            }
                        }
                    }
                    Message::Wake => {}
                    #[cfg(test)]
                    Message::Close(reply) => { controller.close(); let _ = reply.send(Ok(())); }
                    Message::Finish(reply) => {
                        controller.close();
                        if finish.is_some() { let _ = reply.send(Err(Error::Stale)); } else { finish = Some(reply); }
                    }
                    #[cfg(test)]
                    Message::Joined(succeeded, reply) => {
                        controller.close();
                        let result = if state.failed.load(Ordering::Acquire) { Err(Error::Cleanup) }
                            else { controller.original_owner_joined(&owner_context, succeeded) };
                        let _ = reply.send(result);
                        return result;
                    }
                }
            }
        }).map_err(|_| Error::Unavailable)?;
        match started.await {
            Ok(Ok(())) => Ok(Self { sender, shared, application, context, thread: Mutex::new(Some(thread)) }),
            _ => { let _ = thread.join(); Err(Error::Unavailable) }
        }
    }

    fn send(&self, message: Message, droppable: bool) -> Result<(), Error> {
        self.sender.try_send(message).map_err(|error| {
            if !droppable { self.shared.emergency(); }
            match error { mpsc::TrySendError::Full(_) => Error::QueueFull, mpsc::TrySendError::Disconnected(_) => Error::Unavailable }
        })
    }

    pub async fn register_viewer(&self, binding: ViewerBinding, bounds: [f64; 4]) -> Result<Reference, Error> {
        if self.shared.closing.load(Ordering::Acquire) { return Err(Error::Stale); }
        let (reply, result) = oneshot::channel();
        self.send(Message::Register(Box::new(binding), bounds, reply), false)?;
        result.await.map_err(|_| Error::Unavailable)?
    }

    pub async fn prepare_host(&self) -> Result<(), Error> {
        if self.shared.closing.load(Ordering::Acquire) { return Err(Error::Stale); }
        let (reply, result) = oneshot::channel();
        self.send(Message::PrepareHost(reply), false)?;
        result.await.map_err(|_| Error::Unavailable)?
    }

    #[cfg(test)]
    pub(crate) async fn fixture(application: Arc<Application>, context: Context) -> Result<Self, Error> {
        Self::spawn(application, context, Box::new(|| Ok(Box::new(crate::rc_native::UnavailableSurface))),
            Box::new(|_| Err(Error::Unavailable)), None).await
    }

    #[cfg(test)]
    pub(crate) fn sealed(&self) -> bool { self.shared.closing.load(Ordering::Acquire) }

    pub async fn action(&self, action: Action) -> Result<Submission, Error> {
        if action.context != self.context { return Err(Error::Stale); }
        let droppable = matches!(action.operation, Operation::Input { input: crate::rc_contract::Input::Move { .. } });
        let (reply, result) = oneshot::channel();
        self.send(Message::Action(action, reply), droppable)?;
        result.await.map_err(|_| Error::Unavailable)?
    }

    pub async fn surface_hints(&self, context: &Context, source: String, bounds: [f64; 4], blocked: bool) -> Result<(), Error> {
        if context != &self.context { return Err(Error::Stale); }
        let (reply, result) = oneshot::channel();
        self.send(Message::Hints(source, bounds, blocked, reply), false)?;
        result.await.map_err(|_| Error::Unavailable)?
    }

    pub async fn snapshot(&self, context: &Context) -> Result<Projection, Error> {
        if context != &self.context { return Err(Error::Stale); }
        let (reply, result) = oneshot::channel();
        self.send(Message::Snapshot(reply), true)?;
        result.await.map_err(|_| Error::Unavailable)?
    }

    #[allow(dead_code)]
    pub fn observe(&self, event: &UiEvent) -> Result<bool, Error> {
        self.observe_named(event, None)
    }

    pub fn observe_named(&self, mut event: &UiEvent, controller_name: Option<&str>) -> Result<bool, Error> {
        let mut guarded = None;
        let mut peer = None;
        loop {
            match event {
                UiEvent::Guarded(ticket, scope, inner) => {
                    if *scope != IntentScope::Voice || !self.application.intents().is_current(*ticket, *scope) { return Ok(false); }
                    guarded = Some(*ticket);
                    event = inner;
                }
                UiEvent::PeerGuarded(lifetime, inner) => {
                    if !lifetime.is_alive() { return Ok(false); }
                    peer = Some(lifetime.clone());
                    event = inner;
                }
                _ => break,
            }
        }
        let Some(ticket) = guarded else { return Ok(false); };
        let event = match event {
            UiEvent::RemoteControl(update) => Event::Control(Box::new(Update { state: update.state.clone(), targets: update.targets.clone(),
                original: update.original.clone(), host: update.host.as_ref().map(host_clone) }), controller_name.map(str::to_owned)),
            UiEvent::ControlActivity(target) => Event::Activity(Box::new(target.clone())),
            UiEvent::RemoveVideo(id) => Event::Invalidate(Some(id.clone()), peer),
            UiEvent::VoiceEnded => Event::Invalidate(None, peer),
            _ => return Ok(false),
        };
        self.send(Message::Event(ticket, event), false)?;
        Ok(true)
    }

    pub fn decoded(&self, frame: &FrameUpdate) -> Result<(), Error> {
        if self.shared.closing.load(Ordering::Acquire) { return Err(Error::Stale); }
        if !frame.is_current(self.application.intents(), &self.application.video_generation, self.application.stop_token()) { return Err(Error::Stale); }
        let mut latest = self.shared.latest.lock().map_err(|_| Error::Unavailable)?;
        if latest.as_ref().is_none_or(|previous| previous.stamp.decoded_at() <= frame.frame.decoded_at()) { *latest = Some(DecodedFrame::from_update(frame)); }
        drop(latest);
        match self.sender.try_send(Message::Wake) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => { self.shared.emergency(); Err(Error::Unavailable) }
        }
    }

    pub fn seal(&self) {
        self.shared.closing.store(true, Ordering::Release);
        if let Ok(targets) = self.shared.targets.lock() { for target in targets.iter() { target.send_stop(); } }
    }

    #[cfg(test)]
    pub async fn close(&self) -> Result<(), Error> {
        self.seal();
        let (reply, result) = oneshot::channel();
        self.send(Message::Close(reply), false)?;
        result.await.map_err(|_| Error::Unavailable)?
    }

    pub fn notify_owner_joined(&self, succeeded: bool) -> Result<(), Error> {
        self.seal();
        *self.shared.owner_joined.lock().map_err(|_| Error::Cleanup)? = Some(succeeded);
        match self.sender.try_send(Message::Wake) {
            Ok(()) | Err(mpsc::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::TrySendError::Disconnected(_)) => Ok(()),
        }
    }

    pub async fn finish_view(&self) -> Result<(), Error> {
        self.seal();
        let (reply, result) = oneshot::channel();
        let sender = self.sender.clone();
        tokio::task::spawn_blocking(move || sender.send(Message::Finish(reply)).map_err(|_| Error::Cleanup)).await.map_err(|_| Error::Cleanup)??;
        let restored = result.await.unwrap_or(Err(Error::Cleanup));
        let thread = self.thread.lock().map_err(|_| Error::Cleanup)?.take().ok_or(Error::Stale)?;
        let joined = tokio::task::spawn_blocking(move || thread.join()).await.map_err(|_| Error::Cleanup)?.map_err(|_| Error::Cleanup)?;
        restored.and(joined)
    }

    #[cfg(test)]
    pub async fn original_owner_joined(&self, succeeded: bool) -> Result<(), Error> {
        if !self.shared.closing.load(Ordering::Acquire) { return Err(Error::Stale); }
        let (reply, result) = oneshot::channel();
        let sender = self.sender.clone();
        tokio::task::spawn_blocking(move || sender.send(Message::Joined(succeeded, reply)).map_err(|_| Error::Cleanup)).await.map_err(|_| Error::Cleanup)??;
        let restored = result.await.map_err(|_| Error::Cleanup)?;
        let thread = self.thread.lock().map_err(|_| Error::Cleanup)?.take().ok_or(Error::Stale)?;
        let joined = tokio::task::spawn_blocking(move || thread.join()).await.map_err(|_| Error::Cleanup)?.map_err(|_| Error::Cleanup)?;
        restored.and(joined)
    }
}

impl Drop for Bridge {
    fn drop(&mut self) { self.shared.closing.store(true, Ordering::Release); }
}

#[cfg(test)]
#[path = "rc_bridge_tests.rs"]
mod tests;
