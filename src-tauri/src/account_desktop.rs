use super::{Bridge, Session};
use crate::desktop_bridge::{Admission, Error, PreferenceChange, SettingsOwner, Work};
use std::sync::{Arc, Weak};
use zabor_native::audio_preferences::AudioPreferences;
use zabor_native::profile::Profile;

#[derive(Clone)]
pub struct DesktopOwner {
    bridge: Weak<Bridge>,
    session: Arc<Session>,
    profile: Arc<Profile>,
}

pub(crate) struct DesktopIdentity {
    bridge: Weak<Bridge>,
    profile: Weak<Profile>,
}

impl DesktopIdentity {
    pub(crate) fn matches(&self, owner: &DesktopOwner) -> bool {
        Weak::ptr_eq(&self.bridge, &owner.bridge) && Weak::ptr_eq(&self.profile, &Arc::downgrade(&owner.profile))
    }
}

impl DesktopOwner {
    pub fn generation(&self) -> u32 { self.session.generation }

    pub(crate) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.session, &other.session) && Arc::ptr_eq(&self.profile, &other.profile)
    }

    pub(crate) fn identity(&self) -> DesktopIdentity {
        DesktopIdentity { bridge: self.bridge.clone(), profile: Arc::downgrade(&self.profile) }
    }

    pub(crate) fn terminal_authority(&self) -> bool {
        self.session.cleanup.get().is_some_and(|cleanup| {
            cleanup.process_closed && cleanup.completion.borrow().as_ref().is_some_and(Result::is_ok)
        })
    }

    pub(crate) fn effect<T>(&self, edit: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
        let bridge = self.bridge.upgrade().ok_or(Error::Stale)?;
        let mut permit = {
            let state = bridge.state.lock().map_err(|_| Error::Runtime)?;
            if state.closed || !state.current.as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.session))
                || self.session.application.stop_token().is_cancelled() || self.session.mailbox.failed()
            { return Err(Error::Stale); }
            self.session.desktop_effects.begin()?
        };
        let result = edit();
        permit.complete(result.as_ref().err().copied());
        result
    }
}

impl Admission for DesktopOwner {
    fn commit(&self, edit: &mut dyn FnMut() -> bool) -> Result<(), Error> {
        let bridge = self.bridge.upgrade().ok_or(Error::Stale)?;
        let state = bridge.state.lock().map_err(|_| Error::Runtime)?;
        if state.closed || !state.current.as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.session))
            || self.session.application.stop_token().is_cancelled() || self.session.mailbox.failed()
        { return Err(Error::Stale); }
        if edit() { Ok(()) } else { Err(Error::Storage) }
    }
}

impl SettingsOwner for DesktopOwner {
    fn preferences(&self) -> &Arc<AudioPreferences> { &self.session.application.audio_preferences }
    fn profile(&self) -> &Arc<Profile> { &self.profile }
    fn current(&self) -> bool { self.commit(&mut || true).is_ok() }

    fn persist_durable(&self, change: PreferenceChange) -> Work<()> {
        crate::desktop_bridge::persist_admitted_desktop(
            self.session.application.clone(), self.profile.clone(), change, Arc::new(self.clone()),
        )
    }

    fn shutdown(&self) -> Work<()> {
        let owner = self.clone();
        Box::pin(async move {
            let (cleanup, authorized) = if let Some(bridge) = owner.bridge.upgrade() {
                let mut state = bridge.state.lock().map_err(|_| Error::Runtime)?;
                if state.current.as_ref().is_some_and(|current| Arc::ptr_eq(current, &owner.session)) {
                    let cleanup = Bridge::retire_state(&mut state, true, false).map_err(|_| Error::Runtime)?.ok_or(Error::Runtime)?;
                    (cleanup, true)
                } else {
                    let cleanup = owner.session.cleanup.get().cloned().ok_or(Error::Stale)?;
                    let authorized = cleanup.process_closed;
                    (cleanup, authorized)
                }
            } else {
                (owner.session.begin_cleanup(false, false), false)
            };
            cleanup.wait().await.map_err(|_| Error::Runtime)?;
            if authorized { Ok(()) } else { Err(Error::Stale) }
        })
    }
}

impl Bridge {
    pub(crate) fn desktop_generation(&self) -> Result<Option<u32>, Error> {
        let state = self.state.lock().map_err(|_| Error::Runtime)?;
        if state.closed { return Err(Error::Closed); }
        Ok(state.current.as_ref().filter(|session| !session.application.stop_token().is_cancelled() && !session.mailbox.failed()).map(|session| session.generation))
    }

    pub(crate) async fn shutdown_desktop_window(&self, expected: Option<&DesktopOwner>) -> Result<(), Error> {
        let cleanup = {
            let mut state = self.state.lock().map_err(|_| Error::Runtime)?;
            if self.persistent_owner.is_none() || state.current.as_ref().is_some_and(|session| {
                match expected {
                    Some(owner) => !Arc::ptr_eq(session, &owner.session),
                    None => !session.application.stop_token().is_cancelled() && !session.mailbox.failed(),
                }
            }) { return Err(Error::Stale); }
            Self::retire_state(&mut state, true, false).map_err(|_| Error::Runtime)?
        };
        if let Some(cleanup) = cleanup { cleanup.wait().await.map_err(|_| Error::Runtime)?; }
        Ok(())
    }

    pub fn desktop_owner(self: &Arc<Self>) -> Result<Arc<DesktopOwner>, Error> {
        let session = self.current().map_err(|_| Error::Stale)?;
        let persistent = self.persistent_owner.as_ref().ok_or(Error::Owner)?;
        let profile = persistent.profile();
        if session._persistent_owner.as_ref().is_none_or(|original| !Arc::ptr_eq(&original.profile(), &profile)) {
            return Err(Error::Owner);
        }
        let owner = Arc::new(DesktopOwner { bridge: Arc::downgrade(self), session, profile });
        owner.commit(&mut || true)?;
        Ok(owner)
    }
}
