use std::marker::PhantomData;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use zabor_input::desktop::{host_pill_bounds, CleanupObservation, CleanupState, HostSurface, PassiveHostWindow};
use zabor_input::{InputError, Rect};
use zabor_native::critical_intents::IntentScope;
use zabor_native::remote_viewer::desktop::HostBinding;
use zabor_native::voice::RemoteControlView;

pub trait OwnedIndicatorWindow {
    fn hidden_handle(&self) -> Result<u64, InputError>;
    fn size(&self) -> Result<(i32, i32), InputError>;
    fn present_no_activate(&mut self, bounds: Rect) -> Result<(), InputError>;
    fn hide(&mut self) -> Result<(), InputError>;
    fn destroy(&mut self) -> Result<(), InputError>;
}

pub struct Indicator {
    binding: HostBinding,
    window: Box<dyn OwnedIndicatorWindow>,
    passive: Option<PassiveHostWindow>,
    surface: Option<HostSurface>,
    observation: CleanupObservation,
    retired: bool,
    failed: bool,
    finished: bool,
    affinity: PhantomData<Rc<()>>,
}

impl Indicator {
    pub fn attach_hidden(
        binding: HostBinding,
        window: Box<dyn OwnedIndicatorWindow>,
    ) -> Result<Self, (Box<Self>, InputError)> {
        let mut owner = Self {
            binding,
            window,
            passive: None,
            surface: None,
            observation: CleanupObservation::default(),
            retired: false,
            failed: false,
            finished: false,
            affinity: PhantomData,
        };
        let attached = (|| {
            let handle = owner.window.hidden_handle()?;
            if handle == 0 {
                return Err(InputError::Unavailable);
            }
            if !owner.authorized() {
                return Err(InputError::Unavailable);
            }
            owner.surface = Some(HostSurface::attach_hidden(
                handle,
                owner.binding.capture.clone(),
                owner.observation.clone(),
            )?);
            owner.passive = Some(PassiveHostWindow::attach_hidden(handle, owner.observation.clone())?);
            Ok(())
        })();
        if let Err(error) = attached {
            owner.binding.authorized.store(false, Ordering::Release);
            owner.failed |= error == InputError::Cleanup;
            let restored = owner.finish();
            let error = if restored.is_err() { InputError::Cleanup } else { error };
            return Err((Box::new(owner), error));
        }
        Ok(owner)
    }

    fn authorized(&self) -> bool {
        !self.retired
            && self.binding.consent
            && self.binding.authorized.load(Ordering::Acquire)
            && !self.binding.voice.is_cancelled()
            && self.binding.target.lifetime.is_alive()
            && self.binding.target.channel.is_alive()
            && self.binding.intents.is_current(self.binding.ticket, IntentScope::Voice)
            && self.binding.capture.snapshot().is_some()
    }

    pub fn same_binding(&self, binding: &HostBinding) -> bool {
        std::sync::Arc::ptr_eq(&self.binding.authorized, &binding.authorized)
            && std::sync::Arc::ptr_eq(&self.binding.capture, &binding.capture)
            && self.binding.ticket == binding.ticket
            && self.binding.target.lifetime.is_same(&binding.target.lifetime)
            && self.binding.target.channel.is_same(&binding.target.channel)
    }

    pub fn target(&self) -> zabor_native::voice::ControlTarget {
        self.binding.target.clone()
    }

    pub fn update(&mut self, view: &RemoteControlView) -> Result<(), InputError> {
        if !self.authorized() || view.revoked || view.controller != self.binding.target.peer {
            self.finish()?;
            return Err(InputError::Unavailable);
        }
        let result = (|| {
            let bounds = self.binding.capture.snapshot()
                .and_then(|capture| host_pill_bounds(capture, self.window.size().ok()?))
                .ok_or(InputError::Unavailable)?;
            self.passive.as_mut().ok_or(InputError::Unavailable)?.reassert()?;
            let allowed = self.authorized();
            self.surface.as_mut().ok_or(InputError::Unavailable)?.present(bounds, || allowed)?;
            self.window.present_no_activate(bounds)?;
            self.passive.as_mut().ok_or(InputError::Unavailable)?.reassert()?;
            self.passive.as_ref().ok_or(InputError::Unavailable)?.verify()?;
            let allowed = self.authorized();
            self.surface.as_mut().ok_or(InputError::Unavailable)?.present(bounds, || allowed)?;
            if !self.authorized() { return Err(InputError::Unavailable); }
            self.binding.presented.store(true, Ordering::Release);
            Ok(())
        })();
        if result.is_err() {
            self.finish()?;
        }
        result
    }

    pub fn finish(&mut self) -> Result<(), InputError> {
        if self.finished { return if self.failed { Err(InputError::Cleanup) } else { Ok(()) }; }
        self.retired = true;
        self.binding.presented.store(false, Ordering::Release);
        self.binding.authorized.store(false, Ordering::Release);
        let hidden = self.window.hide();
        let detached = self.passive.as_mut().map_or(Ok(()), PassiveHostWindow::finish);
        let restored = if detached.is_ok() {
            self.surface.as_mut().map_or(Ok(()), HostSurface::finish)
        } else {
            Err(InputError::Cleanup)
        };
        self.failed |= hidden.is_err() || detached.is_err() || restored.is_err()
            || self.observation.state() == CleanupState::Failed;
        if detached.is_ok() && restored.is_ok() {
            self.passive = None;
            self.surface = None;
            let destroyed = self.window.destroy();
            self.failed |= destroyed.is_err();
            self.finished = destroyed.is_ok();
        }
        if self.failed { Err(InputError::Cleanup) } else { Ok(()) }
    }

    pub fn failed(&self) -> bool {
        self.failed || self.observation.state() == CleanupState::Failed
    }
}

impl Drop for Indicator {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}
