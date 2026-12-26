use crate::desktop_bridge::Error;
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

struct State { pending: usize, failed: bool }

pub(super) struct Effects {
    state: Mutex<State>,
    changed: watch::Sender<bool>,
}

pub(super) struct Permit {
    effects: Arc<Effects>,
    completed: bool,
}

impl Effects {
    pub(super) fn new() -> Arc<Self> {
        let (changed, _) = watch::channel(false);
        Arc::new(Self { state: Mutex::new(State { pending: 0, failed: false }), changed })
    }
    pub(super) fn begin(self: &Arc<Self>) -> Result<Permit, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.failed { return Err(Error::Runtime); }
        state.pending = state.pending.checked_add(1).ok_or(Error::Runtime)?;
        Ok(Permit { effects: self.clone(), completed: false })
    }
    pub(super) async fn wait(&self) -> Result<(), Error> {
        let mut changed = self.changed.subscribe();
        loop {
            changed.borrow_and_update();
            {
                let state = self.state.lock().map_err(|_| Error::Runtime)?;
                if state.pending == 0 { return if state.failed { Err(Error::Runtime) } else { Ok(()) }; }
            }
            changed.changed().await.map_err(|_| Error::Runtime)?;
        }
    }
}

impl Permit {
    pub(super) fn complete(&mut self, error: Option<Error>) {
        if let Ok(mut state) = self.effects.state.lock() {
            state.failed |= error.is_some_and(|error| error != Error::Stale);
        }
        self.completed = true;
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Ok(mut state) = self.effects.state.lock() {
            state.failed |= !self.completed;
            match state.pending.checked_sub(1) { Some(pending) => state.pending = pending, None => state.failed = true }
        }
        self.effects.changed.send_modify(|changed| *changed = !*changed);
    }
}
