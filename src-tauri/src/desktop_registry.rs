use crate::account_bridge::{DesktopIdentity, DesktopOwner};
use crate::desktop_bridge::{Admission, Backend, Bridge, Error, Reply, SettingsOwner, Work};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(crate) type BackendFactory = dyn Fn(Arc<Lease>) -> Result<Arc<dyn Backend>, Error> + Send + Sync;

struct LeaseState {
    retiring: bool,
    drained: bool,
    pending: usize,
    failure: Option<Error>,
    acknowledgement: Option<Acknowledgement>,
    finished: bool,
}

struct Acknowledgement {
    key: (u32, u32),
    completion: Retirement,
}

type AcknowledgementLaunch = (Operation, watch::Sender<Option<Result<(), Error>>>);

pub(crate) struct Lease {
    owner: Arc<DesktopOwner>,
    state: Mutex<LeaseState>,
    changed: watch::Sender<bool>,
    retired: CancellationToken,
    runtime: Handle,
    completion: watch::Sender<Option<Result<(), Error>>>,
}

struct Operation {
    lease: Arc<Lease>,
    completed: bool,
}

impl Operation {
    fn complete(&mut self, error: Option<Error>) {
        if let Ok(mut state) = self.lease.state.lock() {
            if let Some(error) = error.filter(|error| *error != Error::Stale) {
                state.failure.get_or_insert(error);
            }
        }
        self.completed = true;
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if let Ok(mut state) = self.lease.state.lock() {
            if !self.completed { state.failure.get_or_insert(Error::Runtime); }
            match state.pending.checked_sub(1) {
                Some(pending) => state.pending = pending,
                None => { state.failure.get_or_insert(Error::Runtime); }
            }
        }
        self.lease.changed.send_modify(|changed| *changed = !*changed);
    }
}

impl Lease {
    fn new(owner: Arc<DesktopOwner>, runtime: Handle) -> Arc<Self> {
        let (changed, _) = watch::channel(false);
        let (completion, _) = watch::channel(None);
        Arc::new(Self {
            owner, runtime, changed, completion, retired: CancellationToken::new(),
            state: Mutex::new(LeaseState { retiring: false, drained: false, pending: 0, failure: None, acknowledgement: None, finished: false }),
        })
    }

    pub(crate) fn generation(&self) -> u32 { self.owner.generation() }

    pub(crate) fn current<T>(&self, edit: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        let state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.retiring || state.drained { return Err(Error::Stale); }
        if let Some(error) = state.failure { return Err(error); }
        self.owner.effect(edit)
    }

    pub(crate) fn cleanup<T>(self: &Arc<Self>, edit: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        let mut operation = {
            let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
            if state.drained { return Err(Error::Stale); }
            state.pending = state.pending.checked_add(1).ok_or(Error::Runtime)?;
            Operation { lease: self.clone(), completed: false }
        };
        let result = edit();
        operation.complete(result.as_ref().err().copied());
        result
    }

    pub(crate) fn terminal<T>(&self, edit: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.retiring || state.drained || state.finished || !self.owner.terminal_authority() { return Err(Error::Stale); }
        if let Some(error) = state.failure { return Err(error); }
        state.finished = true;
        edit()
    }

    pub(crate) fn retired(&self) -> CancellationToken { self.retired.clone() }

    #[cfg(all(test, debug_assertions))]
    pub(crate) async fn wait_for_retirement(&self) -> Result<(), Error> {
        observe(self.completion.subscribe()).await
    }

    fn revoke(&self) -> Result<(), Error> {
        let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
        state.retiring = true;
        self.retired.cancel();
        Ok(())
    }

    fn run<T: Clone + Send + Sync + 'static>(self: &Arc<Self>, cleanup: bool, make: impl FnOnce() -> Work<T> + Send + 'static) -> Work<T> {
        let lease = self.clone();
        Box::pin(async move {
            let operation = {
                let mut state = lease.state.lock().map_err(|_| Error::Runtime)?;
                if state.drained || state.retiring && !cleanup { return Err(Error::Stale); }
                state.pending = state.pending.checked_add(1).ok_or(Error::Runtime)?;
                Operation { lease: lease.clone(), completed: false }
            };
            let (completed, completion) = watch::channel(None);
            lease.runtime.spawn(async move {
                let mut operation = operation;
                let result = make().await;
                operation.complete(result.as_ref().err().copied());
                completed.send_replace(Some(result));
            });
            observe(completion).await
        })
    }

    pub(crate) fn notification(self: &Arc<Self>, edit: impl FnOnce() -> Result<(), Error> + Send + 'static) -> Work<()> {
        let lease = self.clone();
        self.run(false, move || Box::pin(async move { lease.current(edit) }))
    }

    fn acknowledge(self: &Arc<Self>, generation: u32, request: u32, backend: Arc<dyn Backend>) -> Work<()> {
        let lease = self.clone();
        Box::pin(async move {
            let (completion, launch) = {
                let mut state = lease.state.lock().map_err(|_| Error::Runtime)?;
                if state.retiring || state.drained || generation != lease.generation() || request == 0 { return Err(Error::Stale); }
                if let Some(error) = state.failure { return Err(error); }
                if let Some(acknowledgement) = &state.acknowledgement {
                    if acknowledgement.key == (generation, request) {
                        (acknowledgement.completion.clone(), None)
                    } else if settled(&acknowledgement.completion).is_none() {
                        return Err(Error::Busy);
                    } else {
                        lease.prepare_acknowledgement(&mut state, generation, request)?
                    }
                } else {
                    lease.prepare_acknowledgement(&mut state, generation, request)?
                }
            };
            if let Some((operation, completed)) = launch {
                lease.runtime.spawn(async move {
                    let mut operation = operation;
                    let result = backend.before_quit_ready(generation, request).await;
                    operation.complete(result.as_ref().err().copied());
                    completed.send_replace(Some(result));
                });
            }
            observe(completion).await
        })
    }

    fn prepare_acknowledgement(self: &Arc<Self>, state: &mut LeaseState, generation: u32, request: u32) -> Result<(Retirement, Option<AcknowledgementLaunch>), Error> {
        state.pending = state.pending.checked_add(1).ok_or(Error::Runtime)?;
        let (completed, completion) = watch::channel(None);
        state.acknowledgement = Some(Acknowledgement { key: (generation, request), completion: completion.clone() });
        Ok((completion, Some((Operation { lease: self.clone(), completed: false }, completed))))
    }

    async fn wait_for_drain(&self) -> Result<(), Error> {
        let mut changed = self.changed.subscribe();
        loop {
            changed.borrow_and_update();
            {
                let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
                if state.pending == 0 {
                    state.drained = true;
                    return state.failure.map_or(Ok(()), Err);
                }
            }
            changed.changed().await.map_err(|_| Error::Runtime)?;
        }
    }
}

struct ScopedBackend {
    lease: Arc<Lease>,
    backend: Arc<dyn Backend>,
}

impl Backend for ScopedBackend {
    fn autostart_command(&self, name: &'static str) -> Work<Option<String>> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.autostart_command(name))
    }
    fn replace_autostart(&self, name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.replace_autostart(name, expected, replacement))
    }
    fn rollback_autostart(&self, name: &'static str, expected: Option<String>, replacement: Option<String>) -> Work<bool> {
        let backend = self.backend.clone();
        self.lease.run(true, move || backend.rollback_autostart(name, expected, replacement))
    }
    fn tray_ready(&self) -> Work<bool> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.tray_ready())
    }
    fn hide(&self) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.hide())
    }
    fn restore(&self) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.restore())
    }
    fn before_quit(&self, generation: u32) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.before_quit(generation))
    }
    fn before_quit_ready(&self, generation: u32, request: u32) -> Work<()> {
        self.lease.acknowledge(generation, request, self.backend.clone())
    }
    fn renderer_ready(&self, generation: u32) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.renderer_ready(generation))
    }
    fn before_quit_failed(&self, generation: u32, request: u32) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.before_quit_failed(generation, request))
    }
    fn finish(&self) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.finish())
    }
    fn retire(&self) -> Work<()> {
        let backend = self.backend.clone();
        self.lease.run(true, move || backend.retire())
    }
    fn open_external(&self, url: String) -> Work<bool> {
        let backend = self.backend.clone();
        self.lease.run(false, move || backend.open_external(url))
    }
}

struct Binding {
    owner: Arc<DesktopOwner>,
    lease: Arc<Lease>,
    backend: Arc<ScopedBackend>,
    desktop: Arc<Bridge>,
}

impl Binding {
    fn seal(&self) -> Result<(), Error> {
        self.desktop.seal_for_retirement();
        self.lease.revoke()
    }

    async fn drain(&self) -> Result<(), Error> {
        let sealed = self.seal();
        let backend = self.backend.retire().await;
        let desktop = self.desktop.retire().await;
        let effects = self.lease.wait_for_drain().await;
        let result = desktop.and(sealed).and(backend).and(effects);
        self.lease.completion.send_replace(Some(result));
        result
    }
}

type BoundCompletion = watch::Receiver<Option<Result<Arc<Binding>, Error>>>;
type Retirement = watch::Receiver<Option<Result<(), Error>>>;
type BindLaunch = (Arc<Transition>, Option<Arc<Binding>>, watch::Sender<Option<Result<Arc<Binding>, Error>>>);

struct Transition {
    owner: Arc<DesktopOwner>,
    completion: BoundCompletion,
    lease: std::sync::OnceLock<Arc<Lease>>,
}

struct State {
    identity: Option<DesktopIdentity>,
    current: Option<Arc<Binding>>,
    transition: Option<Arc<Transition>>,
    retirement: Option<Retirement>,
    closed: bool,
    failure: Option<Error>,
    detachment: Option<(Arc<DesktopOwner>, Retirement)>,
}

pub(crate) struct Registry {
    executable: PathBuf,
    factory: Arc<BackendFactory>,
    state: Mutex<State>,
    runtime: Handle,
}

async fn observe<T: Clone>(mut completion: watch::Receiver<Option<Result<T, Error>>>) -> Result<T, Error> {
    loop {
        if let Some(result) = completion.borrow_and_update().clone() { return result; }
        completion.changed().await.map_err(|_| Error::Runtime)?;
    }
}

fn settled<T: Clone>(completion: &watch::Receiver<Option<Result<T, Error>>>) -> Option<Result<T, Error>> {
    completion.borrow().clone().or_else(|| completion.has_changed().is_err().then_some(Err(Error::Runtime)))
}

impl Registry {
    pub(crate) fn new(executable: &Path, factory: Arc<BackendFactory>) -> Result<Arc<Self>, Error> {
        crate::desktop_bridge::autostart_command(executable)?;
        Ok(Arc::new(Self {
            executable: executable.to_path_buf(), factory,
            runtime: Handle::try_current().map_err(|_| Error::Runtime)?,
            state: Mutex::new(State { identity: None, current: None, transition: None, retirement: None, closed: false, failure: None, detachment: None }),
        }))
    }

    pub(crate) async fn bind(self: &Arc<Self>, owner: Arc<DesktopOwner>) -> Result<Arc<Bridge>, Error> {
        let (completion, launch) = {
            let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
            if state.closed { return Err(Error::Closed); }
            if state.identity.as_ref().is_some_and(|identity| !identity.matches(&owner)) { return Err(Error::Owner); }
            if let Some(error) = state.failure { return Err(error); }
            if let Some((_, completion)) = &state.detachment {
                match settled(completion) {
                    None => return Err(Error::Busy),
                    Some(Err(error)) => return Err(error),
                    Some(Ok(())) => {}
                }
            }
            if let Some(transition) = &state.transition {
                match settled(&transition.completion) {
                    None => {
                        if !transition.owner.same_session(&owner) { return Err(Error::Busy); }
                        (transition.completion.clone(), None)
                    }
                    Some(Err(error)) if error != Error::Stale => {
                        state.failure = Some(error);
                        return Err(error);
                    }
                    _ => self.prepare(&mut state, owner)?,
                }
            } else {
                self.prepare(&mut state, owner)?
            }
        };
        if let Some((transition, previous, completed)) = launch {
            let registry = self.clone();
            self.runtime.spawn(async move {
                let result = registry.bind_owned(&transition, previous).await;
                if let Err(error) = result {
                    if error != Error::Stale {
                        if let Ok(mut state) = registry.state.lock() { state.failure.get_or_insert(error); }
                    }
                }
                completed.send_replace(Some(result));
            });
        }
        let binding = observe(completion).await?;
        let state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.closed || !state.current.as_ref().is_some_and(|current| Arc::ptr_eq(current, &binding)) { return Err(Error::Stale); }
        binding.owner.commit(&mut || true)?;
        Ok(binding.desktop.clone())
    }

    fn prepare(&self, state: &mut State, owner: Arc<DesktopOwner>) -> Result<(BoundCompletion, Option<BindLaunch>), Error> {
        if !owner.current() { return Err(Error::Stale); }
        if state.identity.is_none() { state.identity = Some(owner.identity()); }
        if let Some(current) = state.current.as_ref().filter(|current| current.owner.same_session(&owner)) {
            let (_, completion) = watch::channel(Some(Ok(current.clone())));
            return Ok((completion, None));
        }
        let previous = state.current.take();
        if let Some(previous) = &previous {
            if let Err(error) = previous.seal() {
                state.current = Some(previous.clone());
                state.failure.get_or_insert(error);
                return Err(error);
            }
        }
        let (completed, completion) = watch::channel(None);
        let transition = Arc::new(Transition { owner, completion: completion.clone(), lease: std::sync::OnceLock::new() });
        state.transition = Some(transition.clone());
        Ok((completion, Some((transition, previous, completed))))
    }

    async fn bind_owned(&self, transition: &Arc<Transition>, previous: Option<Arc<Binding>>) -> Result<Arc<Binding>, Error> {
        if let Some(previous) = previous { previous.drain().await?; }
        if !transition.owner.current() { return Err(Error::Stale); }
        let lease = Lease::new(transition.owner.clone(), self.runtime.clone());
        {
            let state = self.state.lock().map_err(|_| Error::Runtime)?;
            if state.closed || !state.transition.as_ref().is_some_and(|active| Arc::ptr_eq(active, transition)) { return Err(Error::Stale); }
            transition.lease.set(lease.clone()).map_err(|_| Error::Runtime)?;
        }
        let backend = Arc::new(ScopedBackend { backend: (self.factory)(lease.clone())?, lease: lease.clone() });
        let desktop = match Bridge::new(transition.owner.generation(), &self.executable, transition.owner.clone(), backend.clone()) {
            Ok(desktop) => desktop,
            Err(error) => {
                lease.revoke()?;
                let retired = backend.retire().await;
                let effects = lease.wait_for_drain().await;
                let result = retired.and(effects);
                lease.completion.send_replace(Some(result));
                result?;
                return Err(if transition.owner.current() { error } else { Error::Stale });
            }
        };
        let binding = Arc::new(Binding { owner: transition.owner.clone(), lease, backend, desktop });
        if let Err(error) = binding.desktop.recover().await {
            binding.drain().await?;
            return Err(error);
        }
        let admitted = match self.state.lock() {
            Ok(mut state) if !state.closed && state.transition.as_ref().is_some_and(|active| Arc::ptr_eq(active, transition)) => {
                binding.owner.commit(&mut || { state.current = Some(binding.clone()); true })
            }
            Ok(_) => Err(Error::Stale),
            Err(_) => Err(Error::Runtime),
        };
        if let Err(error) = admitted { binding.drain().await?; return Err(error); }
        Ok(binding)
    }

    pub(crate) async fn action(self: &Arc<Self>, generation: u32, request: serde_json::Value) -> Result<Reply, Error> {
        let binding = {
            let state = self.state.lock().map_err(|_| Error::Runtime)?;
            if state.closed { return Err(Error::Closed); }
            if let Some(error) = state.failure { return Err(error); }
            state.current.as_ref().filter(|binding| binding.owner.generation() == generation).cloned().ok_or(Error::Stale)?
        };
        let result = binding.desktop.action(generation, request).await?;
        let state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.closed || !state.current.as_ref().is_some_and(|current| Arc::ptr_eq(current, &binding)) { return Err(Error::Stale); }
        Ok(result)
    }

    pub(crate) fn owner(&self) -> Result<Option<Arc<DesktopOwner>>, Error> {
        let state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.closed { return Err(Error::Closed); }
        Ok(state.current.as_ref().map(|binding| binding.owner.clone()).or_else(|| state.transition.as_ref().map(|transition| transition.owner.clone())))
    }

    pub(crate) async fn unbind(self: &Arc<Self>, owner: Arc<DesktopOwner>) -> Result<(), Error> {
        let (completion, launch) = {
            let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
            if state.closed { return Err(Error::Closed); }
            if state.identity.as_ref().is_some_and(|identity| !identity.matches(&owner)) { return Err(Error::Owner); }
            let attached = state.current.as_ref().is_some_and(|binding| binding.owner.same_session(&owner))
                || state.transition.as_ref().is_some_and(|transition| transition.owner.same_session(&owner));
            let duplicate = state.detachment.as_ref().filter(|(previous, _)| previous.same_session(&owner) && !attached).map(|(_, completion)| completion.clone());
            if let Some(completion) = duplicate { (completion, None) } else {
                if state.detachment.as_ref().is_some_and(|(_, completion)| settled(completion).is_none()) { return Err(Error::Busy); }
                if state.current.as_ref().is_some_and(|binding| !binding.owner.same_session(&owner))
                    || state.transition.as_ref().is_some_and(|transition| !transition.owner.same_session(&owner))
                { return Err(Error::Stale); }
                let previous = state.current.take();
                let transition = state.transition.take();
                let sealed = previous.as_ref().map_or(Ok(()), |binding| binding.seal());
                let sealed = sealed.and(transition.as_ref().and_then(|transition| transition.lease.get()).map_or(Ok(()), |lease| lease.revoke()));
                let (completed, completion) = watch::channel(None);
                state.detachment = Some((owner, completion.clone()));
                (completion, Some((previous, transition, sealed, completed)))
            }
        };
        if let Some((previous, transition, sealed, completed)) = launch {
            let registry = self.clone();
            self.runtime.spawn(async move {
                let transition = match transition {
                    Some(transition) => match observe(transition.completion.clone()).await { Ok(_) | Err(Error::Stale) => Ok(()), Err(error) => Err(error) },
                    None => Ok(()),
                };
                let previous = match previous { Some(previous) => previous.drain().await, None => Ok(()) };
                let result = transition.and(previous).and(sealed);
                if let Err(error) = result {
                    if let Ok(mut state) = registry.state.lock() { state.failure.get_or_insert(error); }
                }
                completed.send_replace(Some(result));
            });
        }
        observe(completion).await
    }

    pub(crate) async fn retire(self: &Arc<Self>) -> Result<(), Error> {
        let (completion, launch) = {
            let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
            state.closed = true;
            if let Some(completion) = &state.retirement {
                (completion.clone(), None)
            } else {
                let previous = state.current.take();
                let sealed = previous.as_ref().map_or(Ok(()), |previous| previous.seal());
                let transition = state.transition.clone();
                let sealed = sealed.and(transition.as_ref().and_then(|transition| transition.lease.get()).map_or(Ok(()), |lease| lease.revoke()));
                let detachment = state.detachment.as_ref().map(|(_, completion)| completion.clone());
                let failure = state.failure;
                let (completed, completion) = watch::channel(None);
                state.retirement = Some(completion.clone());
                (completion, Some((previous, transition, detachment, failure, sealed, completed)))
            }
        };
        if let Some((previous, transition, detachment, failure, sealed, completed)) = launch {
            self.runtime.spawn(async move {
                let transition = match transition {
                    Some(transition) => match observe(transition.completion.clone()).await {
                        Ok(_) | Err(Error::Stale) => Ok(()),
                        Err(error) => Err(error),
                    },
                    None => Ok(()),
                };
                let previous = match previous { Some(previous) => previous.drain().await, None => Ok(()) };
                let detachment = match detachment { Some(completion) => observe(completion).await, None => Ok(()) };
                completed.send_replace(Some(failure.map_or(transition.and(previous).and(detachment).and(sealed), Err)));
            });
        }
        observe(completion).await
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        let state = match self.state.get_mut() { Ok(state) => state, Err(poisoned) => poisoned.into_inner() };
        state.closed = true;
        if let Some(binding) = state.current.take() {
            let sealed = binding.seal();
            self.runtime.spawn(async move {
                let result = binding.drain().await.and(sealed);
                binding.lease.completion.send_replace(Some(result));
            });
        }
    }
}
