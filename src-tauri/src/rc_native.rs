use crate::rc_contract::{self, Action, Context, Operation, Projection, Reference, Submission};
use crate::rc_guard::{opaque, Cleanup, Error, Guard, Phase};
use crate::rc_host::{Indicator, OwnedIndicatorWindow};
use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use zabor_input::desktop::CleanupState;
use zabor_native::application::rc_desktop::Update;
use zabor_native::application::{Application, ApplicationError, Command, FrameUpdate};
use zabor_native::critical_intents::IntentScope;
use zabor_native::remote_viewer::desktop::{CursorCompletion, HostBinding, ViewerBinding, ViewerDesktop};
use zabor_native::video::VideoFrameStamp;
use zabor_native::voice::ControlTarget;

pub struct DecodedFrame {
    pub peer: String,
    pub ticket: zabor_native::critical_intents::IntentTicket,
    pub generation: u64,
    pub stamp: VideoFrameStamp,
    pub source_epoch: Option<u64>,
    pub source: Option<Arc<zabor_native::remote_viewer::desktop::P2pFrameSource>>,
}

impl DecodedFrame {
    pub fn from_update(frame: &FrameUpdate) -> Self {
        Self { peer: frame.peer.clone(), ticket: frame.ticket, generation: frame.generation,
            stamp: frame.frame.stamp(&frame.lease), source_epoch: frame.source_epoch, source: frame.frame.p2p_source() }
    }

    pub fn current(&self, application: &Application) -> bool {
        !application.stop_token().is_cancelled() && application.intents().is_current(self.ticket, IntentScope::Voice)
            && self.generation == application.video_generation.load(Ordering::Acquire) && self.stamp.is_alive()
    }
}

pub trait ViewerSurface {
    fn window(&self) -> Option<u64>;
    fn layout(&self) -> Option<([f64; 4], f64)>;
    fn focused(&self) -> bool;
    fn modal(&self) -> bool;
    fn source_current(&self, source_handle: &str) -> bool;
    fn select(&mut self, reference: &Reference, target: &ControlTarget) -> Result<(), Error>;
    fn hints(&mut self, source_handle: &str, bounds: [f64; 4], blocked: bool) -> Result<(), Error>;
}

#[cfg(test)]
pub struct UnavailableSurface;

#[cfg(test)]
impl ViewerSurface for UnavailableSurface {
    fn window(&self) -> Option<u64> { None }
    fn layout(&self) -> Option<([f64; 4], f64)> { None }
    fn focused(&self) -> bool { false }
    fn modal(&self) -> bool { true }
    fn source_current(&self, _: &str) -> bool { false }
    fn select(&mut self, _: &Reference, _: &ControlTarget) -> Result<(), Error> { Err(Error::Unavailable) }
    fn hints(&mut self, _: &str, _: [f64; 4], _: bool) -> Result<(), Error> { Err(Error::Unavailable) }
}

struct Viewer {
    reference: Reference,
    target: ControlTarget,
    desktop: ViewerDesktop,
    guard: Guard,
    frame: Option<VideoFrameStamp>,
    completion: Option<CursorCompletion>,
    host_active: bool,
    confined: bool,
}

struct Host {
    reference: Reference,
    target: ControlTarget,
    indicator: Indicator,
    guard: Guard,
    view: zabor_native::voice::RemoteControlView,
}

pub struct Controller {
    application: Arc<Application>,
    context: Context,
    surface: Box<dyn ViewerSurface>,
    viewer: Option<Viewer>,
    host: Option<Host>,
    projection: Projection,
    failed: bool,
    closed: bool,
    affinity: PhantomData<Rc<()>>,
}

impl Controller {
    pub fn new(application: Arc<Application>, context: Context, surface: Box<dyn ViewerSurface>) -> Result<Self, Error> {
        if !context.valid() { return Err(Error::Invalid); }
        let projection = Projection { context: context.clone(), revision: 1, target: None, phase: "inactive",
            host_active: false, confined: false, cleanup: "restored", host: None };
        Ok(Self { application, context, surface, viewer: None, host: None, projection,
            failed: false, closed: false, affinity: PhantomData })
    }

    pub fn register_viewer(&mut self, binding: ViewerBinding, reference: Reference) -> Result<(), Error> {
        self.maintain();
        if self.failed || self.closed || self.viewer.is_some() || self.host.is_some()
            || !opaque(&reference.handle) || !opaque(&reference.source_handle)
            || reference.handle == reference.source_handle || reference.peer != binding.target.peer
            || binding.target.request().is_none() || binding.target.is_retired()
            || binding.target.input_ticket() != Some(binding.ticket)
            || !std::ptr::eq(binding.intents.as_ref(), self.application.intents())
            || !Arc::ptr_eq(&binding.generation, &self.application.video_generation)
            || !binding.intents.is_current(binding.ticket, IntentScope::Voice)
            || self.application.stop_token().is_cancelled()
            || !self.surface.focused() || self.surface.modal()
            || !self.surface.source_current(&reference.source_handle)
        { return Err(Error::Prerequisite); }
        let window = self.surface.window().filter(|window| *window != 0).ok_or(Error::Prerequisite)?;
        let (bounds, scale) = self.surface.layout().ok_or(Error::Prerequisite)?;
        let target = binding.target.clone();
        let mut desktop = ViewerDesktop::new(self.application.audio_runtime.as_ref(), binding, window)
            .map_err(|_| Error::Unavailable)?;
        if !desktop.relayout(bounds, scale) { return Err(Error::Prerequisite); }
        self.viewer = Some(Viewer { reference, target, desktop, guard: Guard::default(), frame: None,
            completion: None, host_active: false, confined: true });
        Ok(())
    }

    pub fn install_host(&mut self, binding: HostBinding, reference: Reference, window: Option<Box<dyn OwnedIndicatorWindow>>, view: zabor_native::voice::RemoteControlView) -> Result<(), Error> {
        if self.failed || self.closed || self.host.is_some() || self.viewer.is_some()
            || !opaque(&reference.handle) || !opaque(&reference.source_handle)
            || reference.handle == reference.source_handle || reference.peer != binding.target.peer
            || !std::ptr::eq(binding.intents.as_ref(), self.application.intents())
            || !binding.intents.is_current(binding.ticket, IntentScope::Voice)
        {
            binding.authorized.store(false, Ordering::Release);
            let _ = self.application.submit(Command::RevokeControlTarget(binding.target, false));
            return Err(Error::Prerequisite);
        }
        let Some(window) = window else {
            binding.authorized.store(false, Ordering::Release);
            let result = self.application.submit(Command::RevokeControlTarget(binding.target.clone(), false));
            if result.is_err() { binding.target.emergency_stop(); }
            return Err(Error::Prerequisite);
        };
        let target = binding.target.clone();
        match Indicator::attach_hidden(binding, window) {
            Ok(mut indicator) => {
                let target = indicator.target();
                if indicator.update(&view).is_err() {
                    if self.application.submit(Command::RevokeControlTarget(target.clone(), false)).is_err() { target.emergency_stop(); }
                    let mut guard = Guard::default();
                    guard.release();
                    guard.observe_surface(if indicator.failed() { Cleanup::Failed } else { Cleanup::Restored });
                    self.host = Some(Host { reference, target, indicator, guard, view });
                    return Err(Error::Prerequisite);
                }
                self.host = Some(Host { reference, target, indicator, guard: Guard::default(), view });
            }
            Err((indicator, _)) => {
                let indicator = *indicator;
                let mut guard = Guard::default();
                guard.release();
                guard.observe_surface(if indicator.failed() { Cleanup::Failed } else { Cleanup::Restored });
                self.failed |= indicator.failed();
                if self.application.submit(Command::RevokeControlTarget(target.clone(), false)).is_err() { target.emergency_stop(); }
                self.host = Some(Host { reference, target, indicator, guard, view });
                return Err(Error::Prerequisite);
            }
        }
        Ok(())
    }

    fn submission_error(error: ApplicationError) -> Error {
        match error {
            ApplicationError::Full => Error::QueueFull,
            ApplicationError::Stale => Error::Stale,
            _ => Error::Unavailable,
        }
    }

    pub fn select_surface(&mut self, reference: &Reference, target: &ControlTarget) -> Result<(), Error> {
        if self.closed || self.failed { return Err(Error::Stale); }
        self.surface.select(reference, target)
    }

    pub fn surface_hints(&mut self, source_handle: &str, bounds: [f64; 4], blocked: bool) -> Result<(), Error> {
        let result = self.surface.hints(source_handle, bounds, blocked);
        if result.is_err() || blocked { self.release_viewer(); }
        self.maintain();
        result
    }

    pub fn host_matches(&self, binding: &HostBinding) -> bool {
        self.host.as_ref().is_some_and(|host| host.indicator.same_binding(binding))
    }

    pub fn retirements(&self) -> Vec<ControlTarget> {
        self.viewer.iter().map(|viewer| viewer.target.clone())
            .chain(self.host.iter().map(|host| host.target.clone())).collect()
    }

    pub fn invalidate(&mut self, peer: Option<&str>) {
        if peer.is_none() || self.viewer.as_ref().is_some_and(|viewer| Some(viewer.target.peer.as_str()) == peer) {
            self.release_viewer();
        }
        if peer.is_none() || self.host.as_ref().is_some_and(|host| Some(host.target.peer.as_str()) == peer) { self.release_host(false); }
    }

    pub fn action(&mut self, action: Action) -> Result<Submission, Error> {
        if action.context != self.context || !action.context.valid()
            || !opaque(&action.handle) || !opaque(&action.source_handle) || action.sequence == 0
        { return Err(Error::Stale); }
        self.maintain();
        if matches!(action.operation, Operation::RevokeHost {}) {
            let host = self.host.as_mut().filter(|host| host.reference.handle == action.handle
                && host.reference.source_handle == action.source_handle).ok_or(Error::Stale)?;
            host.guard.sequence(action.sequence)?;
            self.release_host(true);
        } else {
            let viewer = self.viewer.as_mut().filter(|viewer| viewer.reference.handle == action.handle
                && viewer.reference.source_handle == action.source_handle).ok_or(Error::Stale)?;
            viewer.guard.sequence(action.sequence)?;
            match action.operation {
                Operation::Stop {} | Operation::Reset {} => self.release_viewer(),
                Operation::Start {} => {
                    if self.failed || self.closed || !viewer.desktop.is_alive() { return Err(Error::Prerequisite); }
                    viewer.guard.start()?;
                    if let Err(error) = self.application.submit(Command::ToggleControl(viewer.target.clone())) {
                        self.release_viewer();
                        return Err(Self::submission_error(error));
                    }
                }
                Operation::Confine { confined } => {
                    if !viewer.guard.input_allowed(true, false) { return Err(Error::Prerequisite); }
                    viewer.desktop.set_confined(confined);
                    viewer.confined = confined;
                }
                Operation::Input { input } => {
                    let packet = input.packet()?;
                    if !viewer.guard.input_allowed(packet.is_release(), viewer.host_active)
                        || !viewer.desktop.is_alive()
                    { return Err(Error::Prerequisite); }
                    let frame = viewer.frame.as_ref().filter(|frame| frame.is_alive()
                        && frame.decoded_at().elapsed() <= Duration::from_millis(750)).ok_or(Error::Prerequisite)?;
                    let target = viewer.target.clone().with_frame(frame.clone(), viewer.target.input_ticket().ok_or(Error::Stale)?);
                    if let Err(error) = self.application.submit(Command::ControlInput(target.clone(), packet)) {
                        if error == ApplicationError::Full && !matches!(packet, zabor_input::Packet::Move { .. }) {
                            target.emergency_stop();
                            self.release_viewer();
                        } else if error != ApplicationError::Full {
                            self.release_viewer();
                        }
                        return Err(Self::submission_error(error));
                    }
                }
                Operation::RevokeHost {} => return Err(Error::Invalid),
            }
        }
        Ok(Submission { context: self.context.clone(), handle: action.handle, source_handle: action.source_handle,
            sequence: action.sequence, kind: "submitted" })
    }

    pub fn observe(&mut self, update: &Update) {
        if let Some(viewer) = &mut self.viewer {
            if update.original.as_ref().is_some_and(|target| viewer.target.same_request(target)) {
                viewer.host_active = update.state.host_active;
                if viewer.guard.phase() == Phase::Releasing {
                    if update.state.viewer.is_empty() { viewer.guard.observe_worker_release(); }
                } else if matches!(viewer.guard.phase(), Phase::Requesting | Phase::Accepted | Phase::Ready) {
                    let request = viewer.target.request();
                    let current = update.targets.iter().find(|target| target.peer == viewer.target.peer
                        && target.lifetime.is_same(&viewer.target.lifetime) && target.channel.is_same(&viewer.target.channel));
                    if let Some(request) = request {
                        let accepted = viewer.desktop.update_control(&update.state, current,
                            self.surface.focused() && self.surface.source_current(&viewer.reference.source_handle),
                            self.surface.modal(), request.as_ref());
                        if accepted {
                            viewer.guard.acknowledge(viewer.frame.is_some());
                        }
                    }
                }
            }
        }
        if let Some(host) = &mut self.host {
            if host.guard.phase() == Phase::Releasing {
                if update.host.is_none() && update.state.controller.is_empty() { host.guard.observe_worker_release(); }
            } else if !update.host.as_ref().is_some_and(|binding| host.indicator.same_binding(binding))
                || host.indicator.update(&update.state).is_err()
            { self.release_host(false); }
            else { host.view = update.state.clone(); }
        }
        self.maintain();
    }

    pub fn activity(&mut self, target: &ControlTarget) {
        if let Some(viewer) = &self.viewer {
            if viewer.target.same_request(target) && viewer.guard.phase() == Phase::Ready {
                viewer.desktop.admitted_activity();
            }
        }
    }

    pub fn decoded(&mut self, frame: &DecodedFrame) -> Result<bool, Error> {
        self.maintain();
        let Some(viewer) = self.viewer.as_mut().filter(|viewer| viewer.target.peer == frame.peer) else { return Ok(false); };
        if !matches!(viewer.guard.phase(), Phase::Accepted | Phase::Ready) { return Ok(false); }
        let source = &frame.source;
        if frame.source_epoch.is_some() || source.is_none()
            || !frame.current(&self.application)
        {
            self.release_viewer();
            return Err(Error::Stale);
        }
        let stamp = frame.stamp.clone();
        let admitted = viewer.desktop.decoded_frame(stamp.clone(), frame.ticket, frame.generation,
            frame.source_epoch, source.as_ref().ok_or(Error::Prerequisite)?.as_ref()).map_err(|_| Error::Unavailable)?;
        if admitted {
            viewer.frame = Some(stamp);
            viewer.guard.acknowledge(true);
        } else if !viewer.desktop.is_alive() { self.release_viewer(); }
        Ok(admitted)
    }

    pub fn maintain(&mut self) {
        if self.application.stop_token().is_cancelled() { self.close(); }
        let retire = self.viewer.as_ref().is_some_and(|viewer|
            !matches!(viewer.guard.phase(), Phase::Releasing | Phase::Released | Phase::Failed)
            && (self.closed || !self.surface.focused() || self.surface.modal()
                || !self.surface.source_current(&viewer.reference.source_handle)
                || self.surface.window().is_none() || !viewer.desktop.is_alive()
                || viewer.frame.as_ref().is_some_and(|frame| frame.decoded_at().elapsed() > Duration::from_millis(750))));
        if retire { self.release_viewer(); }
        if let Some(viewer) = &mut self.viewer {
            if !matches!(viewer.guard.phase(), Phase::Releasing | Phase::Released | Phase::Failed)
                && self.surface.layout().is_none_or(|(bounds, scale)| !viewer.desktop.relayout(bounds, scale)) {
                self.release_viewer();
            }
        }
        if self.host.as_mut().is_some_and(|host| host.guard.phase() != Phase::Releasing
            && host.guard.phase() != Phase::Released && host.indicator.update(&host.view).is_err()) {
            self.release_host(false);
        }
        if let Some(viewer) = &mut self.viewer {
            if let Some(completion) = &viewer.completion {
                viewer.guard.observe_surface(match completion.cleanup() {
                    CleanupState::Pending => Cleanup::Pending,
                    CleanupState::Failed => Cleanup::Failed,
                    CleanupState::Restored | CleanupState::Superseded => Cleanup::Restored,
                });
            }
            self.failed |= viewer.guard.cleanup() == Cleanup::Failed;
        }
        if let Some(host) = &mut self.host {
            self.failed |= host.indicator.failed();
        }
    }

    pub fn release_viewer(&mut self) {
        if let Some(viewer) = &mut self.viewer {
            if viewer.guard.release() {
                viewer.desktop.release();
                viewer.target.send_stop();
                viewer.frame = None;
                viewer.completion = viewer.desktop.completion();
                if viewer.completion.is_none() { viewer.guard.observe_surface(Cleanup::Restored); }
                if self.application.submit(Command::ReleaseControlRequest(viewer.target.clone())).is_err() {
                    viewer.target.emergency_stop();
                }
            }
        }
    }

    pub fn release_host(&mut self, permanent: bool) {
        if let Some(host) = &mut self.host {
            if host.guard.release() {
                host.guard.observe_surface(if host.indicator.finish().is_ok() { Cleanup::Restored } else { Cleanup::Failed });
                self.failed |= host.indicator.failed();
                if self.application.submit(Command::RevokeControlTarget(host.target.clone(), permanent)).is_err() { host.target.emergency_stop(); }
            }
        }
    }

    pub fn close(&mut self) {
        self.closed = true;
        self.release_viewer();
        self.release_host(false);
    }

    pub fn original_owner_joined(&mut self, context: &Context, succeeded: bool) -> Result<(), Error> {
        if context != &self.context || !self.closed { return Err(Error::Stale); }
        if !succeeded { self.failed = true; }
        if let Some(viewer) = &mut self.viewer { viewer.guard.observe_worker_release(); }
        if let Some(host) = &mut self.host { host.guard.observe_worker_release(); }
        self.maintain();
        self.cleanup()
    }

    pub fn cleanup(&mut self) -> Result<(), Error> {
        self.maintain();
        if self.failed { return Err(Error::Cleanup); }
        if self.viewer.as_ref().is_some_and(|viewer| viewer.guard.cleanup() != Cleanup::Restored)
            || self.host.as_ref().is_some_and(|host| host.guard.cleanup() != Cleanup::Restored)
        { return Err(Error::Prerequisite); }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<(), Error> {
        self.maintain();
        if self.viewer.as_ref().is_some_and(|viewer| !viewer.guard.settled())
            || self.host.as_ref().is_some_and(|host| !host.guard.settled()) { return Err(Error::Prerequisite); }
        self.cleanup()
    }

    pub fn discard_released(&mut self) -> Result<(), Error> {
        self.cleanup()?;
        self.viewer = None;
        self.host = None;
        Ok(())
    }

    pub fn projection(&mut self) -> Projection {
        self.maintain();
        self.projection_revision();
        self.projection.clone()
    }

    pub fn projection_revision(&mut self) -> u32 {
        if self.projection.revision == u32::MAX { return u32::MAX; }
        let phase = if self.failed { Phase::Failed } else { self.viewer.as_ref().map_or(Phase::Inactive, |viewer| viewer.guard.phase()) };
        let cleanup = if self.failed { Cleanup::Failed } else if self.viewer.as_ref().is_some_and(|viewer| viewer.guard.cleanup() == Cleanup::Pending)
            || self.host.as_ref().is_some_and(|host| host.guard.cleanup() == Cleanup::Pending) { Cleanup::Pending } else { Cleanup::Restored };
        let target = self.viewer.as_ref().map(|viewer| &viewer.reference);
        let host = self.host.as_ref().filter(|host| host.guard.phase() == Phase::Inactive).map(|host| &host.reference);
        let host_active = self.viewer.as_ref().is_some_and(|viewer| viewer.host_active);
        let confined = self.viewer.as_ref().is_some_and(|viewer| viewer.confined && phase == Phase::Ready);
        let phase = rc_contract::phase(phase);
        let cleanup = rc_contract::cleanup(cleanup);
        if self.projection.target.as_ref() != target || self.projection.host.as_ref() != host
            || self.projection.phase != phase || self.projection.cleanup != cleanup
            || self.projection.host_active != host_active || self.projection.confined != confined {
            self.projection.revision += 1;
            self.projection.target = target.cloned();
            self.projection.host = host.cloned();
            self.projection.phase = phase;
            self.projection.cleanup = cleanup;
            self.projection.host_active = host_active;
            self.projection.confined = confined;
            if self.projection.revision == u32::MAX {
                self.failed = true;
                self.close();
                self.projection.phase = "failed";
                self.projection.cleanup = "failed";
                self.projection.confined = false;
                self.projection.host = None;
            }
        }
        self.projection.revision
    }
}

impl Drop for Controller {
    fn drop(&mut self) { self.close(); }
}
