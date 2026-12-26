use super::account::files::Binding;
use super::account::{ChatView, Error};
use crate::chat::{ChatEngine, DownloadTicket};
use crate::file_jobs::FileJob;
use std::sync::{Arc, Mutex};
use tokio::sync::{watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileCancellation {
    pub saved: bool,
    pub view: Box<ChatView>,
}

struct State {
    original: Option<DownloadTicket>,
    selection: Option<CancellationToken>,
    job: Option<FileJob>,
    pending: bool,
    processing: bool,
    retired: bool,
}

pub(super) struct Entry {
    pub(super) binding: Binding,
    id: String,
    state: Mutex<State>,
    result: watch::Sender<Option<Result<FileCancellation, Error>>>,
}

pub(super) struct Reservation {
    controls: Arc<Controls>,
    entry: Arc<Entry>,
    committed: bool,
}

pub(super) struct CancellationRequest {
    pub(super) result: watch::Receiver<Option<Result<FileCancellation, Error>>>,
    _permit: OwnedSemaphorePermit,
}

pub(super) struct Controls {
    entries: Mutex<Vec<Arc<Entry>>>,
    changed: Notify,
    observers: Arc<Semaphore>,
}

impl Default for Controls {
    fn default() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            changed: Notify::new(),
            observers: Arc::new(Semaphore::new(8)),
        }
    }
}

impl Reservation {
    pub(super) fn entry(&self) -> Arc<Entry> {
        self.entry.clone()
    }

    pub(super) fn selecting(&self) -> CancellationToken {
        let stop = CancellationToken::new();
        self.entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .selection = Some(stop.clone());
        stop
    }

    pub(super) fn begin_registration(&self) -> bool {
        let mut state = self
            .entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.pending || state.retired || state.processing || !self.entry.binding.current() {
            return false;
        }
        state.processing = true;
        true
    }

    pub(super) fn retain(mut self) {
        self.committed = true;
    }

    pub(super) fn commit(mut self, original: DownloadTicket) {
        let mut state = self
            .entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.pending || state.retired || !self.entry.binding.current() {
            original.cancel();
        }
        state.original = Some(original);
        state.selection.take();
        state.processing = false;
        self.committed = true;
        self.controls.changed.notify_one();
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed {
            self.controls
                .retire(&self.entry, Err(Error::FileUnavailable));
        }
    }
}

impl Entry {
    #[cfg(test)]
    pub(super) fn registering(&self) -> bool {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.processing && state.original.is_none()
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    fn same_session(&self, binding: &Binding) -> bool {
        Arc::ptr_eq(&self.binding.intents, &binding.intents)
            && self.binding.current()
            && binding.current()
            && self.binding.owner == binding.owner
            && self.binding.peer == binding.peer
    }

    pub(super) fn original(&self) -> Option<DownloadTicket> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .original
            .clone()
    }

    pub(super) fn pending(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pending
    }
}

impl Controls {
    pub(super) fn reserve(
        self: &Arc<Self>,
        binding: Binding,
        id: String,
    ) -> Result<Reservation, Error> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !binding.current() {
            return Err(Error::Cancelled);
        }
        if entries.len() >= 32
            || entries.iter().any(|entry| {
                entry.binding.owner == binding.owner
                    && entry.binding.peer == binding.peer
                    && entry.id == id
            })
        {
            return Err(Error::FileBusy);
        }
        let (result, _) = watch::channel(None);
        let entry = Arc::new(Entry {
            binding,
            id,
            state: Mutex::new(State {
                original: None,
                selection: None,
                job: None,
                pending: false,
                processing: false,
                retired: false,
            }),
            result,
        });
        entries.push(entry.clone());
        Ok(Reservation {
            controls: self.clone(),
            entry,
            committed: false,
        })
    }

    pub(super) fn request(
        &self,
        binding: &Binding,
        id: &str,
    ) -> Result<CancellationRequest, Error> {
        let permit = self
            .observers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::FileBusy)?;
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entry = entries
            .iter()
            .find(|entry| entry.same_session(binding) && entry.id == id)
            .ok_or(Error::FileUnavailable)?;
        if entries.iter().filter(|entry| entry.pending()).count() >= 8 && !entry.pending() {
            return Err(Error::FileBusy);
        }
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.retired || !entry.binding.current() {
            return Err(Error::Cancelled);
        }
        if state.original.is_none() && state.selection.is_none() {
            return Err(Error::FileBusy);
        }
        if let Some(selection) = &state.selection {
            selection.cancel();
        }
        if let Some(original) = &state.original {
            original.cancel();
        }
        if let Some(job) = &state.job {
            job.cancel();
        }
        state.pending = true;
        let result = entry.result.subscribe();
        self.changed.notify_one();
        Ok(CancellationRequest {
            result,
            _permit: permit,
        })
    }

    pub(super) async fn notified(&self) {
        self.changed.notified().await;
    }

    pub(super) fn processing(
        &self,
        binding: &Binding,
        original: &DownloadTicket,
    ) -> Option<Arc<Entry>> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let entry = entries
            .iter()
            .find(|entry| {
                entry.same_session(binding)
                    && entry
                        .original()
                        .is_some_and(|candidate| candidate.same(original))
            })?
            .clone();
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.retired || state.processing {
            return None;
        }
        state.processing = true;
        drop(state);
        Some(entry)
    }

    pub(super) fn entry(&self, binding: &Binding, original: &DownloadTicket) -> Option<Arc<Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .find(|entry| {
                entry.same_session(binding)
                    && entry
                        .original()
                        .is_some_and(|candidate| candidate.same(original))
            })
            .cloned()
    }

    pub(super) fn processed(&self, entry: &Arc<Entry>) {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !entries
            .iter()
            .any(|candidate| Arc::ptr_eq(candidate, entry))
        {
            return;
        }
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !state.retired {
            state.processing = false;
            self.changed.notify_one();
        }
    }

    pub(super) fn ready(&self) -> Option<Arc<Entry>> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries
            .iter()
            .find(|entry| {
                let state = entry
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                state.pending
                    && state.original.is_some()
                    && state.job.is_none()
                    && !state.processing
                    && !state.retired
                    && entry.binding.current()
            })
            .cloned()
    }

    pub(super) fn attach(&self, job: FileJob) {
        let Some(original) = job.incoming_original() else {
            return;
        };
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some(entry) = entries.iter().find(|entry| {
            entry
                .original()
                .is_some_and(|candidate| candidate.same(original))
        }) else {
            return;
        };
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.pending || state.retired || !entry.binding.current() {
            job.cancel();
        }
        state.job = Some(job);
    }

    pub(super) fn retire(&self, entry: &Arc<Entry>, result: Result<FileCancellation, Error>) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entries.retain(|candidate| !Arc::ptr_eq(candidate, entry));
        let mut state = entry
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if state.retired {
            return;
        }
        state.retired = true;
        if let Some(selection) = state.selection.take() {
            selection.cancel();
        }
        state.job.take();
        state.original.take();
        entry.result.send_replace(Some(result));
    }

    pub(super) fn prune(&self, engine: Option<&ChatEngine>) {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        for entry in entries {
            let stale = !entry.binding.current()
                || engine.is_some_and(|engine| {
                    engine.owner() != entry.binding.owner
                        || !engine.is_friend(&entry.binding.peer)
                        || (!entry.pending()
                            && entry.original().is_some_and(|original| !original.alive()))
                });
            if stale {
                self.retire(&entry, Err(Error::Cancelled));
            }
        }
    }

    pub(super) fn close(&self) {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        for entry in entries {
            self.retire(&entry, Err(Error::Cancelled));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::critical_intents::CriticalIntents;
    use crate::file_jobs::incoming_tests::Fixture;

    #[tokio::test]
    async fn original_capability_cancellation_rejects_equal_numeric_foreign_bindings_and_retains_bounded_intent_after_observer_drop(
    ) {
        let mut fixture = Fixture::new();
        let mut sibling = Fixture::new();
        let original = fixture.request();
        let other = sibling.request();
        let controls = Arc::new(Controls::default());
        let intents = Arc::new(CriticalIntents::default());
        let binding = Binding {
            ticket: intents.ticket(),
            intents,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        controls
            .reserve(binding.clone(), fixture.id.clone())
            .unwrap()
            .commit(original.clone());
        let foreign = Binding {
            intents: Arc::new(CriticalIntents::default()),
            ..binding.clone()
        };
        assert_eq!(foreign.ticket, binding.ticket);
        assert!(matches!(
            controls.request(&foreign, &fixture.id),
            Err(Error::FileUnavailable)
        ));
        assert!(original.alive());
        binding
            .intents
            .request(crate::critical_intents::CriticalAction::Leave);
        let after_leave = Binding {
            ticket: binding.intents.ticket(),
            ..binding.clone()
        };
        assert_ne!(after_leave.ticket, binding.ticket);
        let mut requests = Vec::new();
        for _ in 0..8 {
            requests.push(controls.request(&after_leave, &fixture.id).unwrap());
        }
        assert!(matches!(
            controls.request(&binding, &fixture.id),
            Err(Error::FileBusy)
        ));
        assert!(!original.alive());
        assert!(other.alive());
        assert!(requests
            .iter()
            .all(|request| request.result.borrow().is_none()));
        drop(requests);
        let entry = controls.ready().unwrap();
        assert!(entry.original().unwrap().same(&original));
        let request = controls.request(&binding, &fixture.id).unwrap();
        controls.retire(&entry, Err(Error::ChatStorage));
        assert!(matches!(
            request.result.borrow().as_ref(),
            Some(Err(Error::ChatStorage))
        ));
        assert!(controls.ready().is_none());
        fixture.jobs.finish().await.unwrap();
        sibling.jobs.finish().await.unwrap();
    }

    #[test]
    fn reservation_capacity_and_old_drop_never_retire_replacement_or_admit_unregistered_authority()
    {
        let controls = Arc::new(Controls::default());
        let intents = Arc::new(CriticalIntents::default());
        let binding = Binding {
            ticket: intents.ticket(),
            intents,
            owner: "owner".into(),
            peer: "peer".into(),
        };
        let mut reservations = Vec::new();
        for index in 0..32 {
            reservations.push(
                controls
                    .reserve(binding.clone(), format!("id-{index}"))
                    .unwrap(),
            );
        }
        assert!(matches!(
            controls.reserve(binding.clone(), "overflow".into()),
            Err(Error::FileBusy)
        ));
        assert!(matches!(
            controls.request(&binding, "id-0"),
            Err(Error::FileBusy)
        ));
        controls.close();
        let replacement = controls.reserve(binding.clone(), "id-0".into()).unwrap();
        drop(reservations);
        assert!(matches!(
            controls.reserve(binding, "id-0".into()),
            Err(Error::FileBusy)
        ));
        drop(replacement);
        assert!(controls.entries.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn selection_reservation_keeps_exact_capability_through_registration_and_rejects_retired_replacement(
    ) {
        let mut fixture = Fixture::new();
        let controls = Arc::new(Controls::default());
        let intents = Arc::new(CriticalIntents::default());
        let binding = Binding {
            ticket: intents.ticket(),
            intents,
            owner: "bob".into(),
            peer: "alice".into(),
        };
        let reservation = controls
            .reserve(binding.clone(), fixture.id.clone())
            .unwrap();
        let stop = reservation.selecting();
        let entry = reservation.entry();
        assert!(reservation.begin_registration());
        assert!(!reservation.begin_registration());
        let request = controls.request(&binding, &fixture.id).unwrap();
        assert!(stop.is_cancelled());
        assert!(request.result.borrow().is_none());
        assert!(controls.ready().is_none());
        let original = fixture.request();
        reservation.commit(original.clone());
        assert!(!original.alive());
        assert!(Arc::ptr_eq(&entry, &controls.ready().unwrap()));
        assert!(entry.original().unwrap().same(&original));
        controls.retire(&entry, Err(Error::Cancelled));
        let replacement = controls
            .reserve(binding.clone(), fixture.id.clone())
            .unwrap();
        let replacement_stop = replacement.selecting();
        controls.retire(&entry, Err(Error::ChatStorage));
        assert!(matches!(
            request.result.borrow().as_ref(),
            Some(Err(Error::Cancelled))
        ));
        assert!(!replacement_stop.is_cancelled());
        let replacement_request = controls.request(&binding, &fixture.id).unwrap();
        assert!(replacement_stop.is_cancelled());
        assert!(!replacement.begin_registration());
        assert!(replacement_request.result.borrow().is_none());
        drop(replacement);
        fixture.jobs.finish().await.unwrap();
    }
}
