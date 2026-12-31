use super::chat::{ChatResult, ChatView, MAX_MESSAGES};
use super::Error;
use crate::chat::{ChatError, DownloadTicket, OutboundPacket};
use crate::critical_intents::{CriticalIntents, IntentScope, IntentTicket};
use crate::file_grants::{Destination, Source};
use crate::file_jobs::{FileCompletion, FileEvent, FileJob, FileJobs};
use crate::files::StagedFile;
use base64::Engine as _;
use serde::Deserialize;
use std::future::Future;
use std::io::Read;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
pub use zabor_desktop_platform::file_dialog::Owner as FileDialogOwner;

pub(in crate::shell) const PREVIEW_LIMIT: u64 = 10 * 1024 * 1024;
const PASTED_IMAGE_LIMIT: usize = 16 * 1024 * 1024;
const PASTED_IMAGE_BASE64_LIMIT: usize = 22_369_624;

fn is_preview_image_name(name: &str) -> bool {
    matches!(
        name.rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp")
    )
}

fn has_supported_image_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"BM")
}

pub struct SourceSelection {
    binding: Binding,
    sources: Vec<Source>,
}

pub struct DroppedSelection {
    binding: Binding,
    paths: Vec<PathBuf>,
}

pub struct TargetSelection {
    binding: Binding,
    id: String,
    target: Destination,
}

#[derive(Clone)]
pub(in crate::shell) struct Binding {
    pub(in crate::shell) intents: Arc<CriticalIntents>,
    pub(in crate::shell) ticket: IntentTicket,
    pub(in crate::shell) owner: String,
    pub(in crate::shell) peer: String,
}

impl Binding {
    pub(in crate::shell) fn current(&self) -> bool {
        self.intents.is_current(self.ticket, IntentScope::Session)
    }
    pub(in crate::shell) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.intents, &other.intents)
            && self.ticket == other.ticket
            && self.owner == other.owner
            && self.peer == other.peer
            && self.current()
    }
}

impl SourceSelection {
    pub(in crate::shell) fn from_native_paths(
        binding: Binding,
        paths: Vec<PathBuf>,
    ) -> Result<Self, Error> {
        if !binding.current() || paths.is_empty() || paths.len() > 20 {
            return Err(Error::FileUnavailable);
        }
        let sources = paths
            .into_iter()
            .map(|path| Source::from_native_selection(&path).map_err(|_| Error::FileUnavailable))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { binding, sources })
    }
}

impl TargetSelection {
    pub(in crate::shell) fn from_native_path(
        binding: Binding,
        id: String,
        path: PathBuf,
    ) -> Result<Self, Error> {
        if !binding.current() || !identifier(&id) || id.len() > 512 {
            return Err(Error::FileUnavailable);
        }
        let target =
            Destination::from_native_selection(&path).map_err(|_| Error::FileUnavailable)?;
        Ok(Self {
            binding,
            id,
            target,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum FileAction {
    PickAndSend {
        peer: String,
    },
    Save {
        peer: String,
        id: String,
    },
    Request {
        peer: String,
        id: String,
    },
    Cache {
        peer: String,
        id: String,
    },
    SendPastedImage {
        peer: String,
        name: String,
        #[serde(rename = "dataBase64")]
        data_base64: String,
    },
    Reveal {
        peer: String,
        id: String,
    },
    Clear {
        peer: String,
        id: String,
    },
    Preview {
        peer: String,
        id: String,
    },
    #[serde(skip)]
    StageGranted {
        selection: SourceSelection,
    },
    #[serde(skip)]
    StageDropped {
        selection: DroppedSelection,
    },
    #[serde(skip)]
    SaveGranted {
        selection: TargetSelection,
    },
    #[serde(skip)]
    RequestGranted {
        selection: TargetSelection,
    },
}

fn identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && !value.chars().any(char::is_control)
}

impl FileAction {
    pub fn from_window_drop(
        application: &crate::shell::Application,
        ticket: IntentTicket,
        owner: String,
        peer: String,
        paths: Vec<PathBuf>,
    ) -> Result<Self, Error> {
        let binding = Binding { intents: application.shared_intents(), ticket, owner, peer };
        if !binding.current() || !identifier(&binding.peer) || paths.is_empty() || paths.len() > 20 {
            return Err(Error::FileUnavailable);
        }
        Ok(Self::StageDropped { selection: DroppedSelection { binding, paths } })
    }

    pub fn peer(&self) -> &str {
        match self {
            Self::PickAndSend { peer }
            | Self::Save { peer, .. }
            | Self::Request { peer, .. }
            | Self::Cache { peer, .. }
            | Self::SendPastedImage { peer, .. }
            | Self::Reveal { peer, .. }
            | Self::Clear { peer, .. }
            | Self::Preview { peer, .. } => peer,
            Self::StageGranted { selection } => &selection.binding.peer,
            Self::StageDropped { selection } => &selection.binding.peer,
            Self::SaveGranted { selection } | Self::RequestGranted { selection } => {
                &selection.binding.peer
            }
        }
    }
    pub fn valid(&self) -> bool {
        identifier(self.peer())
            && match self {
                Self::Save { id, .. }
                | Self::Request { id, .. }
                | Self::Cache { id, .. }
                | Self::Reveal { id, .. }
                | Self::Clear { id, .. }
                | Self::Preview { id, .. } => identifier(id) && id.len() <= 512,
                Self::SendPastedImage {
                    name, data_base64, ..
                } => {
                    identifier(name)
                        && !name.contains(['/', '\\'])
                        && is_preview_image_name(name)
                        && !data_base64.is_empty()
                        && data_base64.len() <= PASTED_IMAGE_BASE64_LIMIT
                }
                _ => true,
            }
    }
}

enum Pending {
    Staged(Vec<FileJob>, Vec<StagedFile>, bool),
    Saved(Binding, String, String, Destination, FileJob),
    Revealed(String, FileJob),
    Requested(TargetSelection),
    Cache(String),
    Clear(String),
    Preview(String),
    Cancelled,
}

fn prepare(
    engine: &mut crate::chat::ChatEngine,
    jobs: &mut FileJobs,
    action: FileAction,
    binding: &Binding,
    observer: &CancellationToken,
) -> Result<Pending, Error> {
    if !binding.current()
        || observer.is_cancelled()
        || !action.valid()
        || action.peer() != binding.peer
    {
        return Err(Error::Cancelled);
    }
    if engine.owner() != binding.owner || !engine.is_friend(&binding.peer) {
        return Err(Error::FileUnavailable);
    }
    if engine.key_changed(&binding.peer)
        && matches!(
            &action,
            FileAction::PickAndSend { .. }
                | FileAction::StageDropped { .. }
                | FileAction::StageGranted { .. }
                | FileAction::SendPastedImage { .. }
                | FileAction::Request { .. }
                | FileAction::RequestGranted { .. }
                | FileAction::Cache { .. }
        )
    {
        return Err(Error::ChatIdentity);
    }
    let history = engine
        .messages_bounded(&binding.peer, super::super::now_ms(), MAX_MESSAGES)
        .map_err(Error::from)?;
    let view =
        ChatView::from_messages(&binding.owner, &binding.peer, history).map_err(Error::from)?;
    match action {
        FileAction::StageGranted { selection } => {
            if !selection.binding.same(binding)
                || view.messages.len().saturating_add(selection.sources.len()) > MAX_MESSAGES
                || !jobs.can_stage(selection.sources.len())
            {
                return Err(Error::FileUnavailable);
            }
            let mut admitted = Vec::with_capacity(selection.sources.len());
            for source in selection.sources {
                match jobs.stage_granted(binding.peer.clone(), source) {
                    Ok(job) => admitted.push(job),
                    Err(_) => {
                        for job in admitted {
                            job.cancel();
                        }
                        return Err(Error::FileUnavailable);
                    }
                }
            }
            Ok(Pending::Staged(admitted, Vec::new(), true))
        }
        FileAction::SaveGranted { selection } => {
            if !selection.binding.same(binding) {
                return Err(Error::FileUnavailable);
            }
            let (source, info) = engine
                .cached_file(&binding.peer, &selection.id, super::super::now_ms())
                .map_err(Error::from)?;
            let stored = info.stored_name.clone();
            let path = selection.target.clone();
            let job = jobs
                .save_granted(
                    binding.peer.clone(),
                    selection.id.clone(),
                    source,
                    info,
                    selection.target,
                )
                .map_err(|_| Error::FileUnavailable)?;
            Ok(Pending::Saved(
                selection.binding,
                selection.id,
                stored,
                path,
                job,
            ))
        }
        FileAction::Reveal { id, .. } => {
            let path = engine
                .saved_path(&binding.peer, &id, super::super::now_ms())
                .map_err(Error::from)?
                .ok_or(Error::FileUnavailable)?;
            let pinned = match Source::from_native_selection(&path) {
                Ok(pinned) => pinned,
                Err(_) => {
                    engine
                        .forget_saved_path(&binding.peer, &id, super::super::now_ms())
                        .map_err(Error::from)?;
                    return Err(Error::FileUnavailable);
                }
            };
            let job = jobs
                .reveal_granted(binding.peer.clone(), id.clone(), path, pinned)
                .map_err(|_| Error::FileUnavailable)?;
            Ok(Pending::Revealed(id, job))
        }
        FileAction::RequestGranted { selection } => {
            if !selection.binding.same(binding)
                || !view.messages.iter().any(|message| {
                    message.id == selection.id
                        && message.sender_id == binding.peer
                        && message.file.as_ref().is_some_and(|file| {
                            !file.source_available
                                && matches!(file.transfer_state.as_str(), "missing" | "failed")
                        })
                })
            {
                return Err(Error::FileUnavailable);
            }
            Ok(Pending::Requested(selection))
        }
        FileAction::Cache { id, .. } => {
            if !view.messages.iter().any(|message| {
                message.id == id
                    && message.sender_id == binding.peer
                    && message.file.as_ref().is_some_and(|file| {
                        !file.source_available
                            && file.stored_name.is_none()
                            && matches!(file.transfer_state.as_str(), "missing" | "failed")
                            && file.size <= PREVIEW_LIMIT
                            && is_preview_image_name(&file.name)
                    })
            }) {
                return Err(Error::FileUnavailable);
            }
            Ok(Pending::Cache(id))
        }
        FileAction::SendPastedImage {
            name, data_base64, ..
        } => {
            if view.messages.len().saturating_add(1) > MAX_MESSAGES || !jobs.can_stage(1) {
                return Err(Error::FileUnavailable);
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&data_base64)
                .map_err(|_| Error::FileUnavailable)?;
            if bytes.is_empty()
                || bytes.len() > PASTED_IMAGE_LIMIT
                || !has_supported_image_signature(&bytes)
            {
                return Err(Error::FileUnavailable);
            }
            let job = jobs
                .stage_bytes(binding.peer.clone(), name, bytes)
                .map_err(|_| Error::FileUnavailable)?;
            Ok(Pending::Staged(vec![job], Vec::new(), true))
        }
        FileAction::Clear { id, .. } => {
            jobs.cancel(&binding.peer, &id);
            Ok(Pending::Clear(id))
        }
        FileAction::Preview { id, .. } => Ok(Pending::Preview(id)),
        _ => Err(Error::FileUnavailable),
    }
}

enum Finished {
    Staged(Vec<StagedFile>, bool),
    Saved(Binding, String, String, Destination, Option<FileEvent>),
    Revealed(String, Option<FileEvent>),
    Requested(TargetSelection),
    Cache(String),
    Incoming(FileCompletion),
    CancelIncoming(DownloadTicket),
    CancelSelection,
    Clear(String),
    Preview(String),
    Cancelled,
}

type Selection = Pin<Box<dyn Future<Output = Result<Option<FileAction>, Error>> + Send>>;

fn selecting(
    io: &super::super::chat_io::ChatIo,
    operation: impl FnOnce() -> Result<Option<FileAction>, Error> + Send + 'static,
) -> State {
    let (receiver, join) = io.dispatch_tracked(operation);
    selection_result(receiver, join)
}

fn selection_result(
    receiver: tokio::sync::oneshot::Receiver<Result<Option<FileAction>, Error>>,
    join: super::super::chat_io::ChatJoin,
) -> State {
    State::Selecting(Box::pin(async move {
        let result = receiver.await.map_err(|_| Error::FileUnavailable);
        join.wait().await.map_err(|_| Error::ChatStorage)?;
        result?
    }))
}

enum State {
    Selecting(Selection),
    Running(Pending),
    Complete(Result<Finished, Error>),
}

pub(in crate::shell) struct Work {
    binding: Binding,
    observer: CancellationToken,
    reservation: Option<super::super::file_control::Reservation>,
    state: State,
    peer_online: bool,
}

impl Work {
    pub(in crate::shell) fn with_peer_online(mut self, peer_online: bool) -> Self {
        self.peer_online = peer_online;
        self
    }

    pub(in crate::shell) fn start(
        io: &super::super::chat_io::ChatIo,
        engine: &mut crate::chat::ChatEngine,
        jobs: &mut FileJobs,
        action: FileAction,
        binding: Binding,
        observer: CancellationToken,
    ) -> Result<Self, Error> {
        if !binding.current()
            || observer.is_cancelled()
            || !action.valid()
            || action.peer() != binding.peer
        {
            return Err(Error::Cancelled);
        }
        if engine.owner() != binding.owner || !engine.is_friend(&binding.peer) {
            return Err(Error::FileUnavailable);
        }
        if engine.key_changed(&binding.peer)
            && matches!(
                &action,
                FileAction::PickAndSend { .. }
                    | FileAction::StageDropped { .. }
                    | FileAction::StageGranted { .. }
                    | FileAction::SendPastedImage { .. }
                    | FileAction::Request { .. }
                    | FileAction::RequestGranted { .. }
                    | FileAction::Cache { .. }
            )
        {
            return Err(Error::ChatIdentity);
        }
        let mut reservation = None;
        let state = match action {
            FileAction::PickAndSend { .. } => {
                let messages = engine
                    .messages_bounded(&binding.peer, super::super::now_ms(), MAX_MESSAGES)
                    .map_err(Error::from)?;
                ChatView::from_messages(&binding.owner, &binding.peer, messages)
                    .map_err(Error::from)?;
                if !jobs.can_stage(1) {
                    return Err(Error::FileBusy);
                }
                let selected = binding.clone();
                let stop = observer.clone();
                let dialogs = io.dialogs.get().cloned().ok_or(Error::FileUnavailable)?;
                let picker = io.reserve_picker().ok_or(Error::FileBusy)?;
                selecting(io, move || {
                    let _picker = picker;
                    if !selected.current() || stop.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let cancelled_binding = selected.clone();
                    let cancelled_stop = stop.clone();
                    let paths = dialogs
                        .pick_files(Arc::new(move || {
                            !cancelled_binding.current() || cancelled_stop.is_cancelled()
                        }))
                        .map_err(|_| Error::FileUnavailable)?;
                    if !dialogs.current() {
                        return Err(Error::FileUnavailable);
                    }
                    let Some(paths) = paths else {
                        return Ok(None);
                    };
                    if !selected.current() || stop.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    SourceSelection::from_native_paths(selected, paths)
                        .map(|selection| Some(FileAction::StageGranted { selection }))
                })
            }
            FileAction::StageDropped { selection } => {
                if !selection.binding.same(&binding) || !jobs.can_stage(selection.paths.len()) {
                    return Err(Error::FileUnavailable);
                }
                let stop = observer.clone();
                selecting(io, move || {
                    if stop.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    SourceSelection::from_native_paths(selection.binding, selection.paths)
                        .map(|selection| Some(FileAction::StageGranted { selection }))
                })
            }
            action @ (FileAction::Save { .. } | FileAction::Request { .. }) => {
                let (id, request) = match action {
                    FileAction::Save { id, .. } => (id, false),
                    FileAction::Request { id, .. } => (id, true),
                    _ => unreachable!(),
                };
                let name = if request {
                    let messages = engine
                        .messages_bounded(&binding.peer, super::super::now_ms(), MAX_MESSAGES)
                        .map_err(Error::from)?;
                    let view = ChatView::from_messages(&binding.owner, &binding.peer, messages)
                        .map_err(Error::from)?;
                    view.messages
                        .into_iter()
                        .find(|message| message.id == id && message.sender_id == binding.peer)
                        .and_then(|message| message.file)
                        .filter(|file| {
                            !file.source_available
                                && matches!(file.transfer_state.as_str(), "missing" | "failed")
                        })
                        .ok_or(Error::FileUnavailable)?
                        .name
                } else {
                    engine
                        .cached_file(&binding.peer, &id, super::super::now_ms())
                        .map_err(Error::from)?
                        .1
                        .name
                };
                if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
                    return Err(Error::FileUnavailable);
                }
                let selected = binding.clone();
                let stop = observer.clone();
                let dialogs = io.dialogs.get().cloned().ok_or(Error::FileUnavailable)?;
                let picker = io.reserve_picker().ok_or(Error::FileBusy)?;
                let selection_stop = if request {
                    let reserved = io.controls.reserve(binding.clone(), id.clone())?;
                    let token = reserved.selecting();
                    reservation = Some(reserved);
                    token
                } else {
                    CancellationToken::new()
                };
                selecting(io, move || {
                    let _picker = picker;
                    if !selected.current() || stop.is_cancelled() || selection_stop.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let cancelled_binding = selected.clone();
                    let cancelled_stop = stop.clone();
                    let cancelled_selection = selection_stop.clone();
                    let path = dialogs
                        .save_file(
                            &name,
                            Arc::new(move || {
                                !cancelled_binding.current()
                                    || cancelled_stop.is_cancelled()
                                    || cancelled_selection.is_cancelled()
                            }),
                        )
                        .map_err(|_| Error::FileUnavailable)?;
                    if !dialogs.current() {
                        return Err(Error::FileUnavailable);
                    }
                    let Some(path) = path else {
                        return Ok(None);
                    };
                    if !selected.current() || stop.is_cancelled() || selection_stop.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    TargetSelection::from_native_path(selected, id, path).map(|selection| {
                        Some(if request {
                            FileAction::RequestGranted { selection }
                        } else {
                            FileAction::SaveGranted { selection }
                        })
                    })
                })
            }
            action => {
                let pending = prepare(engine, jobs, action, &binding, &observer)?;
                match &pending {
                    Pending::Requested(selection) => {
                        let reserved = io.controls.reserve(binding.clone(), selection.id.clone())?;
                        reserved.selecting();
                        reservation = Some(reserved);
                    }
                    Pending::Cache(id) => {
                        let reserved = io.controls.reserve(binding.clone(), id.clone())?;
                        reserved.selecting();
                        reservation = Some(reserved);
                    }
                    _ => {}
                }
                Self::state(pending)
            }
        };
        Ok(Self {
            binding,
            observer,
            reservation,
            state,
            peer_online: true,
        })
    }

    fn state(pending: Pending) -> State {
        match pending {
            Pending::Clear(id) => State::Complete(Ok(Finished::Clear(id))),
            Pending::Preview(id) => State::Complete(Ok(Finished::Preview(id))),
            Pending::Requested(selection) => State::Complete(Ok(Finished::Requested(selection))),
            Pending::Cache(id) => State::Complete(Ok(Finished::Cache(id))),
            Pending::Cancelled => State::Complete(Ok(Finished::Cancelled)),
            pending => State::Running(pending),
        }
    }

    pub(in crate::shell) fn binding(&self) -> &Binding {
        &self.binding
    }

    pub(in crate::shell) fn incoming(binding: Binding, completion: FileCompletion) -> Self {
        let state = if completion.incoming_peer() == Some(binding.peer.as_str()) {
            State::Complete(Ok(Finished::Incoming(completion)))
        } else {
            State::Complete(Err(Error::FileUnavailable))
        };
        Self {
            binding,
            observer: CancellationToken::new(),
            reservation: None,
            state,
            peer_online: true,
        }
    }

    pub(in crate::shell) fn cancel(entry: &super::super::file_control::Entry) -> Option<Self> {
        Some(Self {
            binding: entry.binding.clone(),
            observer: CancellationToken::new(),
            reservation: None,
            state: State::Complete(Ok(Finished::CancelIncoming(entry.original()?))),
            peer_online: true,
        })
    }

    pub(in crate::shell) fn original(&self) -> Option<DownloadTicket> {
        match &self.state {
            State::Complete(Ok(Finished::Incoming(completion))) => {
                completion.incoming_original().cloned()
            }
            State::Complete(Ok(Finished::CancelIncoming(original))) => Some(original.clone()),
            _ => None,
        }
    }

    pub(in crate::shell) fn current(&self) -> bool {
        self.binding.current()
    }

    pub(in crate::shell) fn registering(&self) -> bool {
        matches!(
            self.state,
            State::Complete(Ok(Finished::Requested(_) | Finished::Cache(_)))
        )
    }

    pub(in crate::shell) fn control(
        &self,
        io: &super::super::chat_io::ChatIo,
    ) -> Option<Arc<super::super::file_control::Entry>> {
        self.reservation
            .as_ref()
            .map(|reservation| reservation.entry())
            .or_else(|| {
                self.original()
                    .and_then(|original| io.controls.entry(&self.binding, &original))
            })
    }

    pub(in crate::shell) fn ready(&self) -> bool {
        matches!(self.state, State::Complete(_))
    }

    pub(in crate::shell) async fn next_choice(&mut self) -> Result<Option<FileAction>, Error> {
        match &mut self.state {
            State::Selecting(selection) => selection.as_mut().await,
            _ => std::future::pending().await,
        }
    }

    pub(in crate::shell) fn choose(
        &mut self,
        engine: &mut crate::chat::ChatEngine,
        jobs: &mut FileJobs,
        choice: Result<Option<FileAction>, Error>,
        observer_present: bool,
    ) {
        self.state = if !self.current() {
            State::Complete(Err(Error::Cancelled))
        } else if self
            .reservation
            .as_ref()
            .is_some_and(|reservation| reservation.entry().pending())
        {
            match choice {
                Ok(_) | Err(Error::Cancelled) => State::Complete(Ok(Finished::CancelSelection)),
                Err(error) => State::Complete(Err(error)),
            }
        } else if !observer_present || self.observer.is_cancelled() {
            State::Complete(Err(Error::Cancelled))
        } else {
            match choice {
                Ok(Some(action)) => {
                    match prepare(engine, jobs, action, &self.binding, &self.observer) {
                        Ok(pending) => Self::state(pending),
                        Err(error) => State::Complete(Err(error)),
                    }
                }
                Ok(None) => Self::state(Pending::Cancelled),
                Err(error) => State::Complete(Err(error)),
            }
        };
    }

    pub(in crate::shell) fn accept(&mut self, completion: &mut FileCompletion) -> bool {
        let finished = match &mut self.state {
            State::Running(Pending::Staged(jobs, staged, success)) => {
                let Some(index) = jobs.iter().position(|job| job.matches(completion)) else {
                    return false;
                };
                jobs.remove(index);
                match completion.event.take() {
                    Some(FileEvent::Staged {
                        peer,
                        file: Ok(file),
                    }) if peer == self.binding.peer => staged.push(file),
                    _ => *success = false,
                }
                if jobs.is_empty() {
                    Some(Finished::Staged(std::mem::take(staged), *success))
                } else {
                    None
                }
            }
            State::Running(Pending::Saved(binding, id, stored, path, job))
                if job.matches(completion) =>
            {
                Some(Finished::Saved(
                    binding.clone(),
                    id.clone(),
                    stored.clone(),
                    path.clone(),
                    completion.event.take(),
                ))
            }
            State::Running(Pending::Revealed(id, job)) if job.matches(completion) => {
                Some(Finished::Revealed(id.clone(), completion.event.take()))
            }
            _ => return false,
        };
        if let Some(finished) = finished {
            self.state = State::Complete(Ok(finished));
        }
        true
    }

    pub(in crate::shell) fn complete(
        mut self,
        io: &super::super::chat_io::ChatIo,
        mut resources: super::super::file_io::OwnedFiles,
    ) -> impl std::future::Future<Output = Result<super::super::chat_io::ChatCompletion, ChatError>>
           + Send
           + 'static {
        let original = self.original();
        if let Some(original) = &original {
            io.controls.processing(&self.binding, original);
        }
        let state = std::mem::replace(&mut self.state, State::Complete(Err(Error::Cancelled)));
        let binding = self.binding.clone();
        let controls = io.controls.clone();
        let mut reservation = self.reservation.take();
        let peer_online = self.peer_online;
        let (receiver, join) = io.dispatch_tracked(move || {
            let result = match state {
                State::Complete(Ok(finished)) => finish(
                    &mut resources,
                    finished,
                    &binding,
                    &controls,
                    &mut reservation,
                    peer_online,
                ),
                State::Complete(Err(error)) => Err(error),
                _ => Err(Error::FileUnavailable),
            };
            (
                super::super::chat_io::ChatCompletion { resources, result },
                reservation,
            )
        });
        async move {
            let result = receiver.await.map_err(|_| ChatError::Storage);
            join.wait().await?;
            let (mut completed, reservation) = result?;
            if let Some(reservation) = reservation {
                reservation.retain();
            }
            if let Some(original) = original {
                if completed
                    .resources
                    .jobs
                    .as_mut()
                    .is_some_and(|jobs| jobs.release_granted(&original).is_err())
                {
                    completed.result = Err(Error::FileUnavailable);
                }
            }
            Ok(completed)
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        match &self.state {
            State::Selecting(_) => self.observer.cancel(),
            State::Running(Pending::Staged(jobs, _, _)) => {
                for job in jobs {
                    job.cancel();
                }
            }
            State::Running(Pending::Saved(_, _, _, _, job) | Pending::Revealed(_, job)) => {
                job.cancel()
            }
            _ => {}
        }
    }
}

fn finish(
    resources: &mut super::super::file_io::OwnedFiles,
    finished: Finished,
    binding: &Binding,
    controls: &Arc<super::super::file_control::Controls>,
    reservation: &mut Option<super::super::file_control::Reservation>,
    peer_online: bool,
) -> Result<(ChatResult, Vec<OutboundPacket>), Error> {
    if !binding.current() {
        return Err(Error::Cancelled);
    }
    let engine = resources.engine.as_mut().ok_or(Error::FileUnavailable)?;
    if engine.owner() != binding.owner || !engine.is_friend(&binding.peer) {
        return Err(Error::FileUnavailable);
    }
    let mut packets = Vec::new();
    match finished {
        Finished::Staged(files, true) => {
            if engine.key_changed(&binding.peer) {
                return Err(Error::ChatIdentity);
            }
            for file in files {
                packets.extend(
                    engine
                        .send_file_for_delivery(
                            &binding.peer,
                            file.info().clone(),
                            super::super::now_ms(),
                            peer_online,
                        )
                        .map_err(Error::from)?,
                );
                file.commit();
            }
        }
        Finished::Staged(_, false) => return Err(Error::FileUnavailable),
        Finished::Saved(
            selected_binding,
            selected_id,
            stored,
            selected_path,
            Some(FileEvent::Saved {
                peer,
                id,
                stored_name,
                path: Ok(path),
            }),
        ) if selected_binding.same(binding)
            && peer == binding.peer
            && id == selected_id
            && stored_name == stored
            && path == selected_path.path() =>
        {
            engine
                .saved_file(&peer, &id, &stored, &path, super::super::now_ms())
                .map_err(Error::from)?;
        }
        Finished::Revealed(
            id,
            Some(FileEvent::Revealed {
                peer,
                id: original,
                success: true,
            }),
        ) if peer == binding.peer && id == original => {}
        Finished::Revealed(id, _) => {
            engine
                .forget_saved_path(&binding.peer, &id, super::super::now_ms())
                .map_err(Error::from)?;
            return Err(Error::FileUnavailable);
        }
        Finished::Clear(id) => {
            packets = engine
                .clear_file(&binding.peer, &id, super::super::now_ms())
                .map_err(Error::from)?;
        }
        Finished::Preview(id) => {
            let (file, info) = engine
                .cached_file(&binding.peer, &id, super::super::now_ms())
                .map_err(Error::from)?;
            let data_url = image_preview_data_url(file, &info)?;
            return Ok((ChatResult::FilePreview { data_url }, packets));
        }
        Finished::Requested(selection) if selection.binding.same(binding) => {
            let reserved = reservation.as_ref().ok_or(Error::FileUnavailable)?;
            if reserved.begin_registration() {
                let (packet, original) = resources
                    .jobs
                    .as_mut()
                    .ok_or(Error::FileUnavailable)?
                    .request_granted(
                        engine,
                        &binding.peer,
                        &selection.id,
                        selection.target,
                        super::super::now_ms(),
                    )
                    .map_err(Error::from)?;
                reservation
                    .take()
                    .ok_or(Error::FileUnavailable)?
                    .commit(original);
                packets.push(packet);
            }
        }
        Finished::Cache(id) => {
            let reserved = reservation.as_ref().ok_or(Error::FileUnavailable)?;
            if reserved.begin_registration() {
                let messages = engine
                    .messages_bounded(&binding.peer, super::super::now_ms(), MAX_MESSAGES)
                    .map_err(Error::from)?;
                let view = ChatView::from_messages(&binding.owner, &binding.peer, messages)
                    .map_err(Error::from)?;
                let eligible = view.messages.iter().any(|message| {
                    message.id == id
                        && message.sender_id == binding.peer
                        && message.file.as_ref().is_some_and(|file| {
                            !file.source_available
                                && file.stored_name.is_none()
                                && matches!(file.transfer_state.as_str(), "missing" | "failed")
                                && file.size <= PREVIEW_LIMIT
                                && is_preview_image_name(&file.name)
                        })
                });
                if eligible {
                    let (packet, original) = engine
                        .request_file_tracked(&binding.peer, &id, super::super::now_ms())
                        .map_err(Error::from)?;
                    reservation
                        .take()
                        .ok_or(Error::FileUnavailable)?
                        .commit(original);
                    packets.push(packet);
                }
            }
        }
        Finished::Incoming(completion)
            if completion.incoming_peer() == Some(binding.peer.as_str()) =>
        {
            let original = completion
                .incoming_original()
                .ok_or(Error::FileUnavailable)?;
            if controls
                .entry(binding, original)
                .is_some_and(|entry| entry.pending())
            {
                resources
                    .jobs
                    .as_mut()
                    .ok_or(Error::FileUnavailable)?
                    .cancel_granted(original);
                if let Some(packet) = engine
                    .cancel_file_tracked(original, super::super::now_ms())
                    .map_err(Error::from)?
                {
                    packets.push(packet);
                }
                drop(completion);
            } else {
                completion
                    .finish_granted_incoming(engine, super::super::now_ms())
                    .map_err(|_| Error::FileUnavailable)?;
            }
        }
        Finished::CancelIncoming(original) => {
            resources
                .jobs
                .as_mut()
                .ok_or(Error::FileUnavailable)?
                .cancel_granted(&original);
            if let Some(packet) = engine
                .cancel_file_tracked(&original, super::super::now_ms())
                .map_err(Error::from)?
            {
                packets.push(packet);
            }
        }
        Finished::CancelSelection => {}
        Finished::Cancelled => return Ok((ChatResult::FileCancelled, packets)),
        _ => return Err(Error::FileUnavailable),
    }
    let messages = engine
        .messages_bounded(&binding.peer, super::super::now_ms(), MAX_MESSAGES)
        .map_err(Error::from)?;
    let view = ChatView::from_messages(&binding.owner, &binding.peer, messages)
        .map_err(Error::from)?
        .bind_progress(engine);
    Ok((ChatResult::View(Box::new(view)), packets))
}

fn image_preview_data_url(file: std::fs::File, info: &crate::files::FileInfo) -> Result<String, Error> {
    let extension = info
        .name
        .rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let mime = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => return Err(Error::FileUnavailable),
    };
    if info.size == 0 || info.size > PREVIEW_LIMIT {
        return Err(Error::FileUnavailable);
    }
    let mut data = Vec::with_capacity(info.size as usize);
    file.take(PREVIEW_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(|_| Error::FileUnavailable)?;
    if data.len() as u64 != info.size {
        return Err(Error::FileUnavailable);
    }
    Ok(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    ))
}

#[cfg(test)]
pub(in crate::shell) async fn run(
    io: Arc<super::super::chat_io::ChatIo>,
    mut resources: super::super::file_io::OwnedFiles,
    action: FileAction,
    binding: Binding,
    observer: CancellationToken,
) -> Result<super::super::chat_io::ChatCompletion, ChatError> {
    let started = match (resources.engine.as_mut(), resources.jobs.as_mut()) {
        (Some(engine), Some(jobs)) => Work::start(&io, engine, jobs, action, binding, observer),
        _ => Err(Error::FileUnavailable),
    };
    let mut work = match started {
        Ok(work) => work,
        Err(error) => {
            return Ok(super::super::chat_io::ChatCompletion {
                resources,
                result: Err(error),
            })
        }
    };
    while !work.ready() {
        let Some(mut completion) = resources.jobs.as_mut().unwrap().next_completion().await else {
            return Ok(super::super::chat_io::ChatCompletion {
                resources,
                result: Err(Error::FileUnavailable),
            });
        };
        work.accept(&mut completion);
    }
    work.complete(&io, resources).await
}

#[cfg(test)]
#[path = "file_tests.rs"]
mod tests;
