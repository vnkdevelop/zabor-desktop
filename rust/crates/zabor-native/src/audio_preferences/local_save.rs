use super::{AudioPreferences, Profile, ProfileError};
use std::sync::{Arc, Weak};

#[derive(Clone)]
pub struct LocalSave {
    preferences: Weak<AudioPreferences>,
    profile: Weak<Profile>,
    serial: u64,
}

#[derive(Clone, Copy)]
pub(super) struct DesktopSave {
    serial: u64,
    previous: super::DesktopPreferences,
    requested: super::DesktopPreferences,
}

impl DesktopSave {
    pub(super) fn conflicts(self, desktop: super::DesktopPreferences) -> bool {
        self.requested.open_at_login != self.previous.open_at_login && desktop.open_at_login != self.requested.open_at_login
            || self.requested.minimize_to_tray != self.previous.minimize_to_tray && desktop.minimize_to_tray != self.requested.minimize_to_tray
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Completion {
    pub(super) saved: Option<u64>,
    pub(super) failed: bool,
    closed: bool,
}

pub(super) struct Writer {
    preferences: Arc<AudioPreferences>,
}

impl Writer {
    pub(super) fn start(preferences: Arc<AudioPreferences>, profile: &Arc<Profile>) -> Option<Self> {
        let completed = *preferences.local_completed.borrow();
        if completed.failed || completed.closed || preferences.local_writer.set(Arc::downgrade(profile)).is_err() {
            preferences.local_written(0, false);
            return None;
        }
        preferences.local_written(0, true);
        Some(Self { preferences })
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.preferences.local_finished();
    }
}

impl AudioPreferences {
    pub async fn durable_desktop(self: &Arc<Self>, profile: Arc<Profile>) -> Result<super::DesktopPreferences, ProfileError> {
        if !self.initial_desktop_valid { return Err(ProfileError::Storage); }
        let save = self.local_save(&profile).ok_or(ProfileError::Storage)?;
        self.wait_local(save).await?;
        let settings = tokio::task::spawn_blocking(move || profile.read_settings()).await.map_err(|_| ProfileError::Storage)??;
        let desktop = super::DesktopPreferences::checked(&settings).ok_or(ProfileError::Storage)?;
        let state = self.state.lock().map_err(|_| ProfileError::Storage)?;
        let completed = *self.local_completed.borrow();
        if completed.failed || completed.closed || state.local_desktop_save.is_some() || state.desktop != desktop {
            return Err(ProfileError::Storage);
        }
        Ok(desktop)
    }

    pub fn local_save(self: &Arc<Self>, profile: &Arc<Profile>) -> Option<LocalSave> {
        let state = self.state.lock().ok()?;
        let completed = *self.local_completed.borrow();
        if completed.failed || completed.closed || completed.saved.is_some_and(|saved| state.serial < saved)
            || self.local_writer.get().is_some_and(|original| !Weak::ptr_eq(original, &Arc::downgrade(profile)))
        {
            return None;
        }
        Some(LocalSave { preferences: Arc::downgrade(self), profile: Arc::downgrade(profile), serial: state.serial })
    }

    pub fn save_desktop(self: &Arc<Self>, profile: &Arc<Profile>, key: &str, value: bool) -> Option<LocalSave> {
        let mut state = self.state.lock().ok()?;
        let completed = *self.local_completed.borrow();
        if state.local_desktop_save.is_some() || completed.failed || completed.closed
            || completed.saved.is_some_and(|saved| state.serial < saved)
            || self.local_writer.get().is_some_and(|original| !Weak::ptr_eq(original, &Arc::downgrade(profile)))
        { return None; }
        let previous = state.desktop;
        let requested = previous.edited(key, value)?;
        if requested != previous {
            state.desktop = requested;
            self.notify(&mut state);
            state.local_desktop_save = Some(DesktopSave { serial: state.serial, previous, requested });
        }
        Some(LocalSave { preferences: Arc::downgrade(self), profile: Arc::downgrade(profile), serial: state.serial })
    }

    pub async fn wait_local(&self, save: LocalSave) -> Result<(), ProfileError> {
        if !std::ptr::eq(save.preferences.as_ptr(), self) {
            return Err(ProfileError::Storage);
        }
        let mut changed = self.local_completed.subscribe();
        loop {
            let completed = *changed.borrow_and_update();
            if completed.failed || save.profile.strong_count() == 0 {
                return Err(ProfileError::Storage);
            }
            if let Some(original) = self.local_writer.get() {
                if !Weak::ptr_eq(original, &save.profile) {
                    return Err(ProfileError::Storage);
                }
                if completed.saved.is_some_and(|saved| saved >= save.serial) {
                    return Ok(());
                }
            }
            if completed.closed {
                return Err(ProfileError::Storage);
            }
            changed.changed().await.map_err(|_| ProfileError::Storage)?;
        }
    }

    pub(super) fn local_written(&self, serial: u64, succeeded: bool) {
        let mut state = self.state.lock().ok();
        if let Some(state) = state.as_mut() {
            if let Some(save) = state.local_desktop_save.filter(|save| !succeeded || save.serial <= serial) {
                state.local_desktop_save = None;
                if !succeeded {
                    let previous = state.desktop;
                    if save.requested.open_at_login != save.previous.open_at_login && state.desktop.open_at_login == save.requested.open_at_login {
                        state.desktop.open_at_login = save.previous.open_at_login;
                    }
                    if save.requested.minimize_to_tray != save.previous.minimize_to_tray && state.desktop.minimize_to_tray == save.requested.minimize_to_tray {
                        state.desktop.minimize_to_tray = save.previous.minimize_to_tray;
                    }
                    if state.desktop != previous { self.notify(state); }
                }
            }
        }
        self.local_completed.send_modify(|completed| {
            if !succeeded || completed.saved.is_some_and(|saved| serial < saved) {
                completed.failed = true;
            } else {
                completed.saved = Some(serial);
            }
        });
    }

    pub(super) fn local_finished(&self) {
        self.local_completed.send_modify(|completed| completed.closed = true);
    }
}
