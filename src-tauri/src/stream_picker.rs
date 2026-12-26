use crate::stream_contract::{Context, Error, PickerKind, PickerSnapshot, PickerSource, MAX_PICKER_SOURCES};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use zabor_native::application::Application;
use zabor_native::camera::CameraCapture;
use zabor_native::critical_intents::{IntentScope, IntentTicket};
use zabor_native::picker::{PickerImage, PickerQuery};
use zabor_native::screen::{ScreenCapture, ScreenSource, SourceKind};

pub enum CaptureSource { Desktop(ScreenSource), Camera(String) }

struct Entry {
    presentation: PickerSource,
    source: CaptureSource,
    preview: Option<PickerImage>,
}

struct State {
    revision: u32,
    query: Option<PickerQuery>,
    entries: Vec<Entry>,
    pending: bool,
    closed: bool,
    listed_at: Instant,
    cleanup: Option<Arc<Cleanup>>,
}

pub(crate) struct Cleanup {
    completion: watch::Receiver<Option<Result<(), Error>>>,
}

impl Cleanup {
    pub(crate) async fn wait(&self) -> Result<(), Error> {
        let mut completion = self.completion.clone();
        loop {
            if let Some(result) = *completion.borrow_and_update() { return result; }
            completion.changed().await.map_err(|_| Error::CleanupIncomplete)?;
        }
    }
}

pub struct StreamPicker {
    application: Arc<Application>,
    ticket: IntentTicket,
    context: Context,
    own_window: u64,
    #[cfg(debug_assertions)]
    fixture_source: Option<ScreenSource>,
    state: Mutex<State>,
}

impl StreamPicker {
    pub fn new(application: Arc<Application>, ticket: IntentTicket, context: Context, own_window: u64) -> Result<Arc<Self>, Error> {
        if !context.valid() || own_window == 0 { return Err(Error::Invalid); }
        if application.stop_token().is_cancelled() || !application.intents().is_current(ticket, IntentScope::Voice) { return Err(Error::Stale); }
        Ok(Arc::new(Self { application, ticket, context, own_window,
            #[cfg(debug_assertions)]
            fixture_source: None,
            state: Mutex::new(State {
            revision: 0, query: None, entries: Vec::new(), pending: false, closed: false, listed_at: Instant::now(), cleanup: None,
        }) }))
    }

    #[cfg(debug_assertions)]
    pub(crate) fn owned_fixture(application: Arc<Application>, ticket: IntentTicket, context: Context, own_window: u64, source: ScreenSource) -> Result<Arc<Self>, Error> {
        let token = source.title.strip_prefix("zabor-hybrid-capture-").ok_or(Error::Invalid)?;
        if !matches!(source.kind, SourceKind::Window) || source.id == 0 || !source.is_allowed(own_window)
            || token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) { return Err(Error::Invalid); }
        let mut picker = Self::new(application, ticket, context, own_window)?;
        Arc::get_mut(&mut picker).ok_or(Error::Unavailable)?.fixture_source = Some(source);
        Ok(picker)
    }

    pub(crate) fn permits_capture_audio(&self) -> bool {
        #[cfg(debug_assertions)]
        if self.fixture_source.is_some() { return false; }
        true
    }

    fn current(&self, state: &State, context: &Context) -> Result<(), Error> {
        if state.closed || context != &self.context || self.application.stop_token().is_cancelled()
            || !self.application.intents().is_current(self.ticket, IntentScope::Voice) { Err(Error::Stale) } else { Ok(()) }
    }

    pub async fn list(self: &Arc<Self>, context: &Context, kind: PickerKind) -> Result<PickerSnapshot, Error> {
        let (revision, previous, query) = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            self.current(&state, context)?;
            if state.pending { return Err(Error::Busy); }
            let revision = state.revision.checked_add(1).ok_or(Error::Exhausted)?;
            let query = PickerQuery::new(self.application.stop_token().clone());
            let previous = Self::retire_query(&mut state);
            state.query = Some(query.clone());
            state.revision = revision;
            state.pending = true;
            state.entries.clear();
            (revision, previous, query)
        };
        let (completed, completion) = watch::channel(None);
        let picker = self.clone();
        let context = context.clone();
        tokio::spawn(async move {
            let result = picker.list_owned(&context, kind, revision, previous, query).await;
            completed.send_replace(Some(result));
        });
        let mut completion = completion;
        loop {
            if let Some(result) = completion.borrow_and_update().clone() { return result; }
            completion.changed().await.map_err(|_| Error::Unavailable)?;
        }
    }

    async fn list_owned(self: &Arc<Self>, context: &Context, kind: PickerKind, revision: u32, previous: Option<Arc<Cleanup>>, query: PickerQuery) -> Result<PickerSnapshot, Error> {
        let result = async {
            if let Some(previous) = previous { previous.wait().await?; }
            {
                let state = self.state.lock().map_err(|_| Error::Unavailable)?;
                self.current(&state, context)?;
                if state.revision != revision || query.is_cancelled() { return Err(Error::Stale); }
            }
            let inventory = self.clone();
            let previews = self.clone();
            #[cfg(debug_assertions)]
            if let Some(source) = &self.fixture_source {
                if kind != PickerKind::Window { return self.snapshot(context); }
                let sources = ScreenCapture::selected_window_with_audio_runtime(self.application.audio_runtime.as_ref(), self.own_window, source.clone(), query.clone(),
                    move |sources| { inventory.desktop_inventory(revision, kind, sources); },
                    move |key, image| { previews.preview(revision, &key, image); }).await.map_err(|_| Error::Unavailable)?;
                self.desktop_inventory(revision, kind, sources);
                return self.snapshot(context);
            }
            match kind {
                PickerKind::Screen | PickerKind::Window => {
                    let sources = ScreenCapture::sources_with_audio_runtime(self.application.audio_runtime.as_ref(), self.own_window,
                        if kind == PickerKind::Screen { SourceKind::Screen } else { SourceKind::Window }, query.clone(),
                        move |sources| { inventory.desktop_inventory(revision, kind, sources); },
                        move |key, image| { previews.preview(revision, &key, image); }).await.map_err(|_| Error::Unavailable)?;
                    self.desktop_inventory(revision, kind, sources);
                }
                PickerKind::Camera => {
                    let sources = CameraCapture::picker_with_audio_runtime(self.application.audio_runtime.as_ref(), query.clone(),
                        move |sources| { inventory.camera_inventory(revision, sources.into_iter().map(|source| (source.id, source.name)).collect()); },
                        move |key, image| { previews.preview(revision, &key, image); }).await.map_err(|_| Error::Unavailable)?;
                    self.camera_inventory(revision, sources.into_iter().map(|source| (source.id, source.name)).collect());
                }
            }
            self.snapshot(context)
        }.await;
        if result.is_err() { query.cancel(); }
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.revision == revision {
            state.pending = false;
            if result.is_err() { state.entries.clear(); Self::retire_query(&mut state); }
            if matches!(result, Err(Error::CleanupIncomplete)) { state.closed = true; }
        }
        result
    }

    fn install(&self, revision: u32, sources: Vec<(String, String, PickerKind, CaptureSource)>) {
        let Ok(mut state) = self.state.lock() else { return; };
        if self.current(&state, &self.context).is_err() || state.revision != revision || !state.entries.is_empty()
            || state.query.as_ref().is_none_or(PickerQuery::is_cancelled) { return; }
        state.listed_at = Instant::now();
        state.entries = sources.into_iter().take(MAX_PICKER_SOURCES).enumerate().map(|(slot, (_, name, kind, source))| Entry {
            presentation: PickerSource { id: format!("{}native-source:{}:{}:{}", if kind == PickerKind::Camera { "camera:" } else { "" }, self.context.view_generation, revision, slot),
                name: name.chars().filter(|ch| !ch.is_control()).take(1024).collect(), kind, preview_revision: 0 }, source, preview: None,
        }).collect();
    }

    fn desktop_inventory(&self, revision: u32, kind: PickerKind, sources: Vec<ScreenSource>) {
        self.install(revision, sources.into_iter().filter(|source| source.is_allowed(self.own_window)
            && matches!((kind, source.kind), (PickerKind::Screen, SourceKind::Screen) | (PickerKind::Window, SourceKind::Window)))
            .filter(|source| {
                #[cfg(debug_assertions)]
                if let Some(allowed) = &self.fixture_source { return source.id == allowed.id && source.title == allowed.title && matches!(source.kind, SourceKind::Window); }
                let _ = source;
                true
            })
            .map(|source| (source.key(), source.title.clone(), kind, CaptureSource::Desktop(source))).collect());
    }

    fn camera_inventory(&self, revision: u32, sources: Vec<(String, String)>) {
        #[cfg(debug_assertions)]
        if self.fixture_source.is_some() { return; }
        self.install(revision, sources.into_iter().filter(|(id, _)| crate::stream_contract::valid_id(id))
            .map(|(id, name)| (format!("camera:{id}"), name, PickerKind::Camera, CaptureSource::Camera(id))).collect());
    }

    fn preview(&self, revision: u32, key: &str, image: Option<PickerImage>) {
        let Ok(mut state) = self.state.lock() else { return; };
        if self.current(&state, &self.context).is_err() || state.revision != revision || state.query.as_ref().is_none_or(PickerQuery::is_cancelled) { return; }
        let Some(entry) = state.entries.iter_mut().find(|entry| match &entry.source {
            CaptureSource::Desktop(source) => source.key() == key,
            CaptureSource::Camera(device) => format!("camera:{device}") == key,
        }) else { return; };
        if let Some(image) = image.filter(|image| image.width != 0 && image.height != 0 && image.width <= 320 && image.height <= 180
            && image.rgba.len() == image.width as usize * image.height as usize * 4) {
            if let Some(next) = entry.presentation.preview_revision.checked_add(1) {
                entry.presentation.preview_revision = next;
                entry.preview = Some(image);
            }
        }
    }

    pub fn snapshot(&self, context: &Context) -> Result<PickerSnapshot, Error> {
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.current(&state, context)?;
        Ok(PickerSnapshot { context: self.context.clone(), revision: state.revision, sources: state.entries.iter().map(|entry| entry.presentation.clone()).collect() })
    }

    pub fn preview_frame(&self, context: &Context, id: &str, after: u32) -> Result<Vec<u8>, Error> {
        let state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.current(&state, context)?;
        if state.query.is_none() { return Ok(Vec::new()); }
        let (slot, entry) = state.entries.iter().enumerate().find(|(_, entry)| entry.presentation.id == id).ok_or(Error::Stale)?;
        let Some(image) = entry.preview.as_ref().filter(|_| entry.presentation.preview_revision > after) else { return Ok(Vec::new()); };
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(48 + image.rgba.len()).map_err(|_| Error::Unavailable)?;
        for field in [0x5053425a, 1, 48, self.context.account_generation, self.context.view_generation, state.revision,
            slot as u32, entry.presentation.preview_revision, image.width, image.height, 0, 0] { bytes.extend_from_slice(&field.to_le_bytes()); }
        bytes.extend_from_slice(&image.rgba);
        Ok(bytes)
    }

    pub fn resolve(&self, context: &Context, id: &str) -> Result<CaptureSource, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        self.current(&state, context)?;
        #[cfg(debug_assertions)]
        if self.fixture_source.as_ref().is_some_and(|source| !ScreenCapture::window_source_is_available(source, self.own_window)) { return Err(Error::Stale); }
        if state.listed_at.elapsed() > Duration::from_secs(15) { state.entries.clear(); return Err(Error::Stale); }
        let entry = state.entries.iter().find(|entry| entry.presentation.id == id).ok_or(Error::Stale)?;
        Ok(match &entry.source { CaptureSource::Desktop(source) => CaptureSource::Desktop(source.clone()), CaptureSource::Camera(device) => CaptureSource::Camera(device.clone()) })
    }

    fn retire_query(state: &mut State) -> Option<Arc<Cleanup>> {
        let Some(query) = state.query.take() else { return state.cleanup.clone(); };
        query.cancel();
        let previous = state.cleanup.clone();
        let (completed, completion) = watch::channel(None);
        let cleanup = Arc::new(Cleanup { completion });
        state.cleanup = Some(cleanup.clone());
        tokio::spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(5), async {
                if let Some(previous) = previous { previous.wait().await?; }
                query.wait_for_cleanup().await.map_err(|_| Error::CleanupIncomplete)
            }).await.map_err(|_| Error::Timeout).and_then(|result| result);
            completed.send_replace(Some(result));
        });
        Some(cleanup)
    }

    #[cfg(test)]
    pub async fn close(&self, context: &Context) -> Result<(), Error> {
        if context != &self.context { return Err(Error::Stale); }
        self.retire()?.wait().await
    }

    pub(crate) fn retire(&self) -> Result<Arc<Cleanup>, Error> {
        let cleanup = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            state.closed = true;
            state.entries.clear();
            Self::retire_query(&mut state).unwrap_or_else(|| {
                let (_, completion) = watch::channel(Some(Ok(())));
                let cleanup = Arc::new(Cleanup { completion });
                state.cleanup = Some(cleanup.clone());
                cleanup
            })
        };
        Ok(cleanup)
    }

    pub async fn pause(&self, context: &Context) -> Result<(), Error> {
        let cleanup = {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            self.current(&state, context)?;
            Self::retire_query(&mut state)
        };
        if let Some(cleanup) = cleanup { cleanup.wait().await?; }
        Ok(())
    }
}

impl Drop for StreamPicker {
    fn drop(&mut self) {
        if let Ok(state) = self.state.get_mut() { if let Some(query) = &state.query { query.cancel(); } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_contract::VoiceContext;

    #[tokio::test]
    async fn native_picker_retains_exact_sources_and_delivers_only_bounded_binary_owned_previews() {
        let application = Arc::new(Application::start("https://stream-picker-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| panic!("metadata fixture cannot capture"))).unwrap());
        let context = Context { account_generation: 7, view_generation: 11, owner: "owner".into(), voice: VoiceContext::Channel { id: "channel".into() } };
        let picker = StreamPicker::new(application.clone(), application.intents().ticket(), context.clone(), 42).unwrap();
        {
            let mut state = picker.state.lock().unwrap();
            state.revision = 1;
            state.query = Some(PickerQuery::new(application.stop_token().clone()));
        }
        picker.desktop_inventory(1, PickerKind::Window, (0..80).map(|index| ScreenSource { id: index, title: format!("owned metadata {index}"), kind: SourceKind::Window }).collect());
        let snapshot = picker.snapshot(&context).unwrap();
        assert_eq!(snapshot.sources.len(), 64);
        assert!(!snapshot.sources.iter().any(|source| source.name == "owned metadata 42"));
        let source = snapshot.sources[3].clone();
        let key = match picker.resolve(&context, &source.id).unwrap() { CaptureSource::Desktop(source) => source.key(), _ => panic!() };
        assert!(picker.resolve(&context, &key).is_err());
        assert!(picker.resolve(&Context { view_generation: 12, ..context.clone() }, &source.id).is_err());
        picker.preview(1, &key, Some(PickerImage { width: 16, height: 8, rgba: vec![17; 16 * 8 * 4] }));
        let bytes = picker.preview_frame(&context, &source.id, 0).unwrap();
        assert_eq!(bytes.len(), 48 + 16 * 8 * 4);
        let fields: Vec<_> = bytes[..48].as_chunks::<4>().0.iter().map(|bytes| u32::from_le_bytes(*bytes)).collect();
        assert_eq!(fields, [0x5053425a, 1, 48, 7, 11, 1, 3, 1, 16, 8, 0, 0]);
        assert!(picker.preview_frame(&context, &source.id, 1).unwrap().is_empty());
        picker.pause(&context).await.unwrap();
        assert!(picker.resolve(&context, &source.id).is_ok());
        picker.close(&context).await.unwrap();
        assert!(picker.resolve(&context, &source.id).is_err());
        assert_eq!(application.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn dropped_picker_pause_keeps_retirement_and_stale_close_returns_the_same_cleanup_failure() {
        let application = Arc::new(Application::start("https://stream-picker-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| {})).unwrap());
        let ticket = application.intents().ticket();
        let context = Context { account_generation: 7, view_generation: 11, owner: "owner".into(), voice: VoiceContext::Channel { id: "channel".into() } };
        let picker = StreamPicker::new(application.clone(), ticket, context.clone(), 42).unwrap();
        let (completed, completion) = watch::channel(None);
        {
            let mut state = picker.state.lock().unwrap();
            state.query = Some(PickerQuery::new(application.stop_token().clone()));
            state.cleanup = Some(Arc::new(Cleanup { completion }));
        }
        {
            let pause = picker.pause(&context); tokio::pin!(pause);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut pause).await.is_err());
        }
        application.intents().request(zabor_native::critical_intents::CriticalAction::Leave);
        {
            let close = picker.close(&context); tokio::pin!(close);
            assert!(tokio::time::timeout(Duration::from_millis(40), &mut close).await.is_err());
        }
        completed.send_replace(Some(Err(Error::CleanupIncomplete)));
        assert_eq!(picker.close(&context).await, Err(Error::CleanupIncomplete));
        assert_eq!(picker.close(&context).await, Err(Error::CleanupIncomplete));
        assert_eq!(application.shutdown().await, Ok(()));
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn owned_fixture_picker_admits_only_its_exact_window_and_never_camera_screen_or_capture_audio() {
        let application = Arc::new(Application::start("https://stream-picker-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| panic!("fixture scope test cannot capture"))).unwrap());
        let context = Context { account_generation: 7, view_generation: 11, owner: "owner".into(), voice: VoiceContext::Channel { id: "channel".into() } };
        let source = ScreenSource { id: 42, title: format!("zabor-hybrid-capture-{}", "a".repeat(32)), kind: SourceKind::Window };
        let picker = StreamPicker::owned_fixture(application.clone(), application.intents().ticket(), context.clone(), 99, source.clone()).unwrap();
        assert!(!picker.permits_capture_audio());
        for kind in [PickerKind::Screen, PickerKind::Camera] { assert!(picker.list(&context, kind).await.unwrap().sources.is_empty()); }
        {
            let mut state = picker.state.lock().unwrap();
            state.revision = 3;
            state.query = Some(PickerQuery::new(application.stop_token().clone()));
        }
        picker.desktop_inventory(3, PickerKind::Window, vec![source.clone(), ScreenSource { id: 43, ..source.clone() }, ScreenSource { title: "foreign".into(), ..source.clone() }]);
        picker.camera_inventory(3, vec![("foreign-camera".into(), "foreign".into())]);
        let snapshot = picker.snapshot(&context).unwrap();
        assert_eq!(snapshot.sources.len(), 1);
        assert_eq!(snapshot.sources[0].kind, PickerKind::Window);
        assert_eq!(snapshot.sources[0].name, source.title);
        assert!(StreamPicker::owned_fixture(application.clone(), application.intents().ticket(), context.clone(), 42, source.clone()).is_err());
        assert!(StreamPicker::owned_fixture(application.clone(), application.intents().ticket(), context.clone(), 99, ScreenSource { kind: SourceKind::Screen, ..source }).is_err());
        picker.close(&context).await.unwrap();
        assert_eq!(application.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn camera_capture_resolves_only_the_exact_opaque_inventory_and_rejects_audio_and_control_before_native_start() {
        use crate::stream_contract::{CaptureAction, Quality};
        let application = Arc::new(Application::start("https://stream-picker-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| {})).unwrap());
        let context = Context { account_generation: 7, view_generation: 11, owner: "owner".into(), voice: VoiceContext::Channel { id: "channel".into() } };
        let picker = StreamPicker::new(application.clone(), application.intents().ticket(), context.clone(), 42).unwrap();
        {
            let mut state = picker.state.lock().unwrap();
            state.revision = 1;
            state.query = Some(PickerQuery::new(application.stop_token().clone()));
        }
        picker.camera_inventory(1, vec![("native-camera-id".into(), "camera".into())]);
        let source = picker.snapshot(&context).unwrap().sources[0].id.clone();
        let action = |source: String, include_audio, allow_remote_control| CaptureAction::Start { context: context.clone(), source, quality: Quality::Camera, include_audio, allow_remote_control };
        assert!(matches!(crate::stream_dispatch::capture_operation(&picker, &action(source.clone(), false, false)), Ok(zabor_native::voice::StreamOperation::Camera { device }) if device == "native-camera-id"));
        assert!(matches!(crate::stream_dispatch::capture_operation(&picker, &action("camera:native-camera-id".into(), false, false)), Err(Error::Stale)));
        assert!(matches!(crate::stream_dispatch::capture_operation(&picker, &action(source.clone(), true, false)), Err(Error::Invalid)));
        assert!(matches!(crate::stream_dispatch::capture_operation(&picker, &action(source, false, true)), Err(Error::ControlUnsupported)));
        picker.close(&context).await.unwrap();
        assert_eq!(application.shutdown().await, Ok(()));
    }
}
