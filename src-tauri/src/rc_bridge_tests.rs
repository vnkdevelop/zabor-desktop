use super::*;
use crate::rc_contract::Input;
use crate::rc_native::UnavailableSurface;
use zabor_native::critical_intents::{CriticalAction, CriticalIntents};
use zabor_native::media::MediaEngine;
use zabor_native::remote_viewer::desktop::ViewerRequest;

fn context() -> Context { Context { account_generation: 7, view_generation: 11, owner: "owner".into() } }

fn application() -> Arc<Application> {
    Arc::new(Application::start("https://rc-owned-fixture.invalid/zabor".into(), None, Arc::new(|_| {}), Arc::new(|_| panic!("idle RC owner must not capture"))).unwrap())
}

async fn bridge(app: Arc<Application>) -> Bridge {
    Bridge::spawn(app, context(), Box::new(|| Ok(Box::new(UnavailableSurface))), Box::new(|_| panic!("idle fixture must not create native windows")), None).await.unwrap()
}

fn target() -> (MediaEngine, ControlTarget) {
    let (mut engine, _events) = MediaEngine::new("fixture-owner".into());
    engine.authorize_peers(["peer".into()]);
    engine.create_data_channel("peer", "rc-owned-fixture", libwebrtc::data_channel::DataChannelInit::default()).unwrap();
    let target = ControlTarget::retained(&engine, "peer").unwrap();
    (engine, target)
}

fn action(input: Input) -> Action {
    Action { context: context(), handle: "0123456789abcdef0123456789abcdef".into(), source_handle: "abcdef0123456789abcdef0123456789".into(), sequence: 1, operation: Operation::Input { input } }
}

#[test]
fn indicator_name_uses_controller_display_name_with_safe_fallback() {
    assert_eq!(crate::rc_bridge::indicator_name(Some(" Vank0_0 ")), "Vank0_0");
    assert_eq!(crate::rc_bridge::indicator_name(Some("")), "viewer");
    assert_eq!(crate::rc_bridge::indicator_name(Some("bad\nname")), "viewer");
    assert_eq!(crate::rc_bridge::indicator_name(None), "viewer");
}

#[test]
fn original_packet_contract_rejects_forged_geometry_shortcuts_and_extra_capability_fields() {
    for input in [Input::Move { x: f32::NAN, y: 0.5 }, Input::Move { x: 1.1, y: 0.5 }, Input::Mouse { button: 3, down: true },
        Input::Key { vk: 0x5b, down: true, modifiers: 0 }, Input::Key { vk: 0x2e, down: true, modifiers: 6 }, Input::Key { vk: 65, down: true, modifiers: 8 }] {
        assert!(input.packet().is_err());
    }
    assert!(Input::Key { vk: 65, down: false, modifiers: 8 }.packet().unwrap().is_release());
    assert!(serde_json::from_str::<Action>(r#"{"context":{"accountGeneration":7,"viewGeneration":11,"owner":"owner"},"handle":"0123456789abcdef0123456789abcdef","sourceHandle":"abcdef0123456789abcdef0123456789","sequence":1,"operation":{"kind":"start"},"nativeWindow":123}"#).is_err());
    assert!(serde_json::from_str::<Action>(r#"{"context":{"accountGeneration":7,"viewGeneration":11,"owner":"owner"},"handle":"0123456789abcdef0123456789abcdef","sourceHandle":"abcdef0123456789abcdef0123456789","sequence":1,"operation":{"kind":"input","input":{"kind":"move","x":0.5,"y":0.5,"decodedAt":1}}}"#).is_err());
}

#[test]
fn untrusted_layout_stays_inside_owned_native_client_at_actual_scale() {
    let client = zabor_input::Rect { left: 0, top: 0, width: 1200, height: 800 };
    assert!(crate::rc_window::bounded(client, [10.0, 20.0, 300.0, 200.0], 2.0));
    for (bounds, scale) in [([-1.0, 0.0, 1.0, 1.0], 2.0), ([0.0, 0.0, 601.0, 400.0], 2.0), ([0.0, 0.0, 1.0, 1.0], f64::NAN), ([0.0, 0.0, 1.0, 1.0], 0.0), ([f64::MAX, 0.0, 1.0, 1.0], 2.0)] {
        assert!(!crate::rc_window::bounded(client, bounds, scale));
    }
}

#[tokio::test]
async fn real_dispatcher_is_send_sync_but_owns_thread_affine_surface_until_original_application_join() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<Bridge>();
    let app = application();
    let bridge = bridge(app.clone()).await;
    let initial = bridge.snapshot(&context()).await.unwrap();
    assert_eq!(initial.phase, "inactive");
    assert_eq!(initial.cleanup, "restored");
    assert!(bridge.original_owner_joined(true).await.is_err());
    bridge.close().await.unwrap();
    app.shutdown().await.unwrap();
    bridge.original_owner_joined(true).await.unwrap();
    assert_eq!(bridge.snapshot(&context()).await.unwrap_err(), Error::Unavailable);
}

#[tokio::test]
async fn stale_context_and_unretained_handles_never_reach_original_application_commands() {
    let app = application();
    let bridge = bridge(app.clone()).await;
    let mut foreign = action(Input::Move { x: 0.5, y: 0.5 });
    foreign.context.view_generation += 1;
    assert_eq!(bridge.action(foreign).await.unwrap_err(), Error::Stale);
    assert_eq!(bridge.action(action(Input::Key { vk: 65, down: true, modifiers: 0 })).await.unwrap_err(), Error::Stale);
    assert_eq!(bridge.surface_hints(&context(), "forged-source".into(), [0.0, 0.0, 1.0, 1.0], false).await, Err(Error::Unavailable));
    assert_eq!(bridge.snapshot(&context()).await.unwrap().phase, "inactive");
    bridge.close().await.unwrap(); app.shutdown().await.unwrap(); bridge.original_owner_joined(true).await.unwrap();
}

#[tokio::test]
async fn equal_numeric_ticket_does_not_replace_canonical_intents_owner_or_grant_a_native_surface() {
    let app = application();
    let bridge = bridge(app.clone()).await;
    let (mut engine, target) = target();
    let intents = Arc::new(CriticalIntents::default());
    let ticket = intents.ticket();
    assert_eq!(ticket, app.intents().ticket());
    let request = Arc::new(ViewerRequest::default());
    let voice = intents.voice_token(ticket);
    let target = target.with_request(request.clone(), ticket, voice.clone());
    let binding = ViewerBinding { intents, ticket, target: target.clone(), generation: app.video_generation.clone(), voice, request: (*request).clone() };
    assert_eq!(bridge.register_viewer(binding, [0.0, 0.0, 300.0, 200.0]).await.unwrap_err(), Error::Unavailable);
    assert_eq!(bridge.snapshot(&context()).await.unwrap().phase, "inactive");
    assert!(!target.is_retired());
    bridge.close().await.unwrap(); engine.close(); app.shutdown().await.unwrap(); bridge.original_owner_joined(true).await.unwrap();
}

#[tokio::test]
async fn native_event_binding_rejects_unguarded_and_retired_voice_callbacks() {
    let app = application();
    let bridge = bridge(app.clone()).await;
    assert!(!bridge.observe(&UiEvent::VoiceEnded).unwrap());
    let ticket = app.intents().ticket();
    let event = UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::VoiceEnded));
    assert!(bridge.observe(&event).unwrap());
    app.intents().request(CriticalAction::Leave);
    assert!(!bridge.observe(&event).unwrap());
    bridge.close().await.unwrap(); app.shutdown().await.unwrap(); bridge.original_owner_joined(true).await.unwrap();
}

#[tokio::test]
async fn native_cleanup_failure_is_sticky_even_after_the_original_worker_eventually_joins() {
    let app = application();
    let bridge = bridge(app.clone()).await;
    bridge.close().await.unwrap(); app.shutdown().await.unwrap();
    assert_eq!(bridge.original_owner_joined(false).await, Err(Error::Cleanup));
}

#[tokio::test]
async fn dispatcher_queue_full_drops_only_moves_and_retires_exact_original_channels_for_critical_input() {
    for input in [Input::Move { x: 0.5, y: 0.5 }, Input::Mouse { button: 0, down: true }, Input::Wheel { vertical: 120, horizontal: 0 }, Input::Key { vk: 65, down: false, modifiers: 0 }] {
        let app = application();
        let (mut engine, target) = target();
        let (sender, _receiver) = mpsc::sync_channel(1);
        sender.try_send(Message::Wake).unwrap();
        let shared = Arc::new(Shared { closing: AtomicBool::new(false), failed: AtomicBool::new(false), targets: Mutex::new(vec![target.clone()]), latest: Mutex::new(None), owner_joined: Mutex::new(None) });
        let bridge = Bridge { sender, shared: shared.clone(), application: app.clone(), context: context(), thread: Mutex::new(None) };
        let is_move = matches!(input, Input::Move { .. });
        assert_eq!(bridge.action(action(input)).await.unwrap_err(), Error::QueueFull);
        assert_eq!(shared.failed.load(Ordering::Acquire), !is_move);
        assert_eq!(target.is_retired(), !is_move);
        assert_eq!(target.channel.is_alive(), is_move);
        engine.close(); app.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn replacement_same_peer_channel_is_not_closed_by_original_queued_failure() {
    let app = application();
    let (mut original, old) = target();
    let (mut replacement, current) = target();
    let shared = Shared { closing: AtomicBool::new(false), failed: AtomicBool::new(false), targets: Mutex::new(vec![old.clone()]), latest: Mutex::new(None), owner_joined: Mutex::new(None) };
    shared.emergency();
    assert!(old.is_retired()); assert!(!current.is_retired()); assert!(current.channel.is_alive());
    assert!(!old.lifetime.is_same(&current.lifetime)); assert!(!old.channel.is_same(&current.channel));
    original.close(); replacement.close(); app.shutdown().await.unwrap();
}

#[tokio::test]
async fn view_cleanup_can_join_an_idle_surface_without_shutting_down_the_original_account() {
    let app = application();
    let bridge = Bridge::fixture(app.clone(), context()).await.unwrap();
    bridge.finish_view().await.unwrap();
    assert!(!app.stop_token().is_cancelled());
    assert_eq!(bridge.snapshot(&context()).await.unwrap_err(), Error::Unavailable);
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn release_events_remain_admitted_after_sealing_but_never_renew_a_retired_ticket() {
    let app = application();
    let bridge = bridge(app.clone()).await;
    bridge.seal();
    assert!(bridge.sealed());
    let event = UiEvent::Guarded(app.intents().ticket(), IntentScope::Voice, Box::new(UiEvent::VoiceEnded));
    assert!(bridge.observe(&event).unwrap());
    bridge.finish_view().await.unwrap();
    assert!(!app.stop_token().is_cancelled());
    app.shutdown().await.unwrap();
}

struct RetainedSurface { source: Option<String> }

impl ViewerSurface for RetainedSurface {
    fn window(&self) -> Option<u64> { Some(1) }
    fn layout(&self) -> Option<([f64; 4], f64)> { Some(([0.0, 0.0, 300.0, 200.0], 1.0)) }
    fn focused(&self) -> bool { true }
    fn modal(&self) -> bool { false }
    fn source_current(&self, source: &str) -> bool { self.source.as_deref() == Some(source) }
    fn select(&mut self, reference: &Reference, _: &ControlTarget) -> Result<(), Error> { self.source = Some(reference.source_handle.clone()); Ok(()) }
    fn hints(&mut self, _: &str, _: [f64; 4], _: bool) -> Result<(), Error> { Ok(()) }
}

#[tokio::test]
async fn sealed_registered_view_cannot_claim_cleanup_until_the_original_worker_is_joined() {
    let app = application();
    let (changes, mut updated) = watch::channel(());
    let bridge = Bridge::spawn(app.clone(), context(), Box::new(|| Ok(Box::new(RetainedSurface { source: None }))), Box::new(|_| Err(Error::Unavailable)), Some(changes)).await.unwrap();
    let initial = bridge.snapshot(&context()).await.unwrap();
    assert!(!updated.has_changed().unwrap());
    let (mut engine, target) = target();
    let intents = app.shared_intents();
    let ticket = intents.ticket();
    let voice = intents.voice_token(ticket);
    let request = Arc::new(ViewerRequest::default());
    let binding = ViewerBinding { intents, ticket, target: target.with_request(request.clone(), ticket, voice.clone()), generation: app.video_generation.clone(), voice, request: (*request).clone() };
    let reference = bridge.register_viewer(binding, [0.0, 0.0, 300.0, 200.0]).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), updated.changed()).await.unwrap().unwrap();
    let selected = bridge.snapshot(&context()).await.unwrap();
    assert_eq!(selected.phase, "inactive");
    assert!(selected.revision > initial.revision);
    assert_eq!(selected.target, Some(reference.clone()));
    bridge.surface_hints(&context(), reference.source_handle, [0.0, 0.0, 300.0, 200.0], false).await.unwrap();
    assert_eq!(bridge.snapshot(&context()).await.unwrap().revision, selected.revision);
    assert!(!updated.has_changed().unwrap());
    let mut cleanup = Box::pin(bridge.finish_view());
    tokio::select! { result = &mut cleanup => { let _ = result; panic!("submission is not worker release"); }, _ = tokio::time::sleep(Duration::from_millis(50)) => {} }
    assert!(!app.stop_token().is_cancelled());
    app.shutdown().await.unwrap();
    bridge.notify_owner_joined(true).unwrap();
    cleanup.await.unwrap();
    engine.close();
}

#[tokio::test]
async fn critical_failure_stays_failed_but_still_joins_original_registered_view_retirement() {
    let app = application();
    let bridge = Bridge::spawn(app.clone(), context(), Box::new(|| Ok(Box::new(RetainedSurface { source: None }))), Box::new(|_| Err(Error::Unavailable)), None).await.unwrap();
    let (mut engine, target) = target();
    let intents = app.shared_intents();
    let ticket = intents.ticket();
    let voice = intents.voice_token(ticket);
    let request = Arc::new(ViewerRequest::default());
    let binding = ViewerBinding { intents, ticket, target: target.with_request(request.clone(), ticket, voice.clone()), generation: app.video_generation.clone(), voice, request: (*request).clone() };
    bridge.register_viewer(binding, [0.0, 0.0, 300.0, 200.0]).await.unwrap();
    bridge.shared.emergency();
    let mut cleanup = Box::pin(bridge.finish_view());
    tokio::select! { result = &mut cleanup => { let _ = result; panic!("critical failure cannot bypass original retirement"); }, _ = tokio::time::sleep(Duration::from_millis(50)) => {} }
    assert!(!app.stop_token().is_cancelled());
    app.shutdown().await.unwrap();
    bridge.notify_owner_joined(true).unwrap();
    assert_eq!(cleanup.await, Err(Error::Cleanup));
    assert!(bridge.thread.lock().unwrap().is_none());
    engine.close();
}
