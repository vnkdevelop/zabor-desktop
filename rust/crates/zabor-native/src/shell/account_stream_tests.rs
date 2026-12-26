use super::*;
use super::super::account::{StreamAction, StreamBinding, StreamContext, StreamResult};
use crate::audio_runtime::{AudioCleanup, AudioCleanupError};
use crate::voice::{StreamCompletion, StreamOperation};

fn binding(application: &Application, context: StreamContext) -> StreamBinding {
    StreamBinding { owner: "owner".into(), context, ticket: application.intents().ticket(), channel_epoch: application.intents().channel_epoch() }
}

fn channel(application: &Application) -> StreamBinding {
    binding(application, StreamContext::Channel("channel".into()))
}

fn stop(binding: StreamBinding) -> Operation {
    Operation::Stream(StreamAction { binding, operation: StreamOperation::Stop })
}

fn stopped(outcome: Outcome, original: &StreamBinding) -> StreamResult {
    let Outcome::Stream(result) = outcome else { panic!("original stream completion required") };
    assert_eq!(&result.binding, original);
    assert_eq!(result.completion, StreamCompletion::Stopped);
    assert!(!result.sharing);
    assert!(result.cleanup_complete);
    result
}

async fn prepare(application: &Application, binding: StreamBinding, cleanup: Option<Arc<AudioCleanup>>) {
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(Command::StreamFixture(Box::new(super::super::account::stream::Fixture { binding: binding.clone(), cleanup, local: None, videos: vec![], reply })), binding.ticket).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
}

async fn authenticated(fixture: &Fixture) -> Application {
    let (application, _) = application(fixture);
    assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
    application
}

async fn wait_stream_count(fixture: &mut Fixture, count: usize) {
    timeout(Duration::from_secs(3), async {
        while fixture.stream_requests.lock().unwrap().len() < count {
            fixture.methods.recv().await.unwrap();
        }
    }).await.unwrap();
}

async fn wait_method(fixture: &mut Fixture, method: &str) {
    timeout(Duration::from_secs(3), async {
        while fixture.methods.recv().await.unwrap() != method {}
    }).await.unwrap();
}

struct NativeVideos {
    engine: crate::media::MediaEngine,
    _factory: libwebrtc::peer_connection_factory::PeerConnectionFactory,
    sources: Vec<libwebrtc::video_source::native::NativeVideoSource>,
    videos: Vec<(String, libwebrtc::video_track::RtcVideoTrack, crate::media::PeerLifetime, Option<u64>)>,
}

impl NativeVideos {
    fn new(count: usize) -> Self {
        use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
        let (mut engine, _) = crate::media::MediaEngine::new_data_only("owner".into());
        engine.authorize_peers((0..count).map(|index| format!("peer-{index}")));
        let factory = libwebrtc::peer_connection_factory::PeerConnectionFactory::default();
        let mut sources = Vec::new();
        let mut videos = Vec::new();
        for index in 0..count {
            let peer = format!("peer-{index}");
            engine.create_data_channel(&peer, "owned-video-source-tests", libwebrtc::data_channel::DataChannelInit::default()).unwrap();
            let source = libwebrtc::video_source::native::NativeVideoSource::new(libwebrtc::video_source::VideoResolution { width: 16, height: 8 }, true);
            let track = factory.create_video_track("owned-application-video", source.clone());
            videos.push((peer.clone(), track, engine.peer_lifetime(&peer).unwrap(), Some(u64::MAX - index as u64)));
            sources.push(source);
        }
        Self { engine, _factory: factory, sources, videos }
    }
    fn capture(&self, index: usize) {
        self.sources[index].capture_frame(&libwebrtc::video_frame::VideoFrame::new(libwebrtc::video_frame::VideoRotation::VideoRotation0, libwebrtc::video_frame::I420Buffer::new_black(16, 8)));
    }
}

async fn prepare_videos(application: &Application, binding: StreamBinding, videos: &NativeVideos) {
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(Command::StreamFixture(Box::new(super::super::account::stream::Fixture { binding: binding.clone(), cleanup: None, local: None, videos: videos.videos.clone(), reply })), binding.ticket).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
}

async fn source_snapshot(application: &Application, binding: &StreamBinding) -> super::super::account::StreamSources {
    let Outcome::StreamSources(sources) = application.account(Operation::StreamSources(binding.clone())).await.unwrap() else { panic!("original video source snapshot required") };
    assert_eq!(&sources.binding, binding);
    sources
}

fn demand(sources: &super::super::account::StreamSources, peers: &[usize]) -> Operation {
    Operation::StreamDemand(super::super::account::StreamDemand { binding: sources.binding.clone(), generation: sources.generation, sources: peers.iter().map(|index| sources.sources[*index].clone()).collect(), focus: None })
}

#[tokio::test]
async fn guarded_remote_terminal_stop_retires_exact_source_and_rejects_old_demand_without_leaving_voice() {
    let mut fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let (updates, mut events) = mpsc::unbounded_channel();
    let (sender, mut frames) = mpsc::channel(8);
    let application = Application::start(fixture.endpoint.clone(), None, Arc::new(move |event| { let _ = updates.send(event); }), Arc::new(move |frame| { let _ = sender.try_send(frame); })).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = channel(&application);
    let native = NativeVideos::new(2);
    prepare_videos(&application, original.clone(), &native).await;
    for peer in ["peer-0", "peer-1"] {
        fixture.emit("UserJoinedChannel", json!([{"id":peer,"username":peer,"displayName":peer},"channel"])).await;
        wait_method(&mut fixture, "SendWebRTCOffer").await;
    }
    let Outcome::VoiceEvidence(before_voice) = application.account(Operation::VoiceEvidence("peer-0".into())).await.unwrap() else { panic!("original voice peer required") };
    let before = source_snapshot(&application, &original).await;
    assert_eq!(before.sources.len(), 2);
    assert!(application.account(demand(&before, &[0])).await.is_ok());
    native.capture(0);
    let frame = timeout(Duration::from_secs(2), frames.recv()).await.unwrap().unwrap();
    assert!(frame.lease.belongs_to(&before.sources[0].lease));
    fixture.emit("UserStoppedStreaming", json!(["peer-0"])).await;
    timeout(Duration::from_secs(3), async {
        while let Some(event) = events.recv().await {
            if let UiEvent::Guarded(ticket, IntentScope::Voice, inner) = event {
                if ticket == original.ticket && matches!(*inner, UiEvent::RemoveVideo(ref peer) if peer == "peer-0") { return; }
            }
        }
        panic!("guarded remote stop notification required");
    }).await.unwrap();
    let after = source_snapshot(&application, &original).await;
    let old_demand = application.account(demand(&before, &[0])).await;
    let Outcome::VoiceEvidence(after_voice) = application.account(Operation::VoiceEvidence("peer-0".into())).await.unwrap() else { panic!("remote Stop must preserve voice") };
    let exact_source_retired = !before.sources[0].lease.is_alive();
    let exact_frame_retired = !frame.lease.is_alive();
    let unrelated_source_alive = before.sources[1].lease.is_alive();
    let voice_preserved = before_voice.lifetime.is_same(&after_voice.lifetime) && before_voice.lifetime.is_alive();
    let ticket_current = application.intents().is_current(original.ticket, IntentScope::Voice);
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
    assert!(exact_source_retired, "terminal remote Stop must retire source authority, not only pause its subscription");
    assert!(exact_frame_retired && unrelated_source_alive && voice_preserved && ticket_current);
    assert_eq!(after.sources.iter().map(|source| source.peer.as_str()).collect::<Vec<_>>(), vec!["peer-1"]);
    assert!(matches!(old_demand, Err(Error::StreamUnavailable)));
    before.sources[0].lease.wait_for_retirement().await.unwrap();
}

#[tokio::test]
async fn original_source_query_requires_auth_and_exact_voice_binding_without_fabricating_sources() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let (application, _) = application(&fixture);
    let original = channel(&application);
    assert!(matches!(application.account(Operation::StreamSources(original.clone())).await, Err(Error::Auth(AuthError::Network))));
    assert!(application.account(authenticate(None)).await.is_ok());
    assert!(matches!(application.account(Operation::StreamSources(original.clone())).await, Err(Error::StreamUnavailable)));
    prepare(&application, original.clone(), None).await;
    assert!(source_snapshot(&application, &original).await.sources.is_empty());
    for binding in [
        StreamBinding { owner: "foreign".into(), ..original.clone() },
        StreamBinding { context: StreamContext::Call("foreign".into()), ..original.clone() },
        StreamBinding { channel_epoch: original.channel_epoch + 1, ..original.clone() },
    ] {
        assert!(matches!(application.account(Operation::StreamSources(binding)).await, Err(Error::SessionOwner)));
    }
    application.leave_voice().await.unwrap();
    assert!(application.account(Operation::StreamSources(original)).await.is_err());
    assert_eq!(application.shutdown().await, Ok(())); fixture.finish().await;
}

#[tokio::test]
async fn typed_stream_admission_uses_one_original_worker_without_reusing_general_account_admission() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    prepare(&application, original.clone(), None).await;
    let general = application.account_lane.try_acquire().unwrap();
    let sources = source_snapshot(&application, &original).await;
    assert!(sources.sources.is_empty());
    assert!(sources.cleanup.as_ref().unwrap().is_alive());
    assert!(application.account(demand(&sources, &[])).await.is_ok());
    let stream = application.stream_lane.try_acquire().unwrap();
    assert!(matches!(application.account(Operation::StreamSources(original.clone())).await, Err(Error::Busy)));
    assert!(matches!(application.account(demand(&sources, &[])).await, Err(Error::Busy)));
    drop(stream);
    drop(general);
    application.leave_voice().await.unwrap();
    assert!(application.account(Operation::StreamSources(original)).await.is_err());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn original_local_capture_source_is_registered_without_decoding_before_exact_demand_and_retires_on_terminal_stop() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let (sender, mut frames) = mpsc::channel(8);
    let application = Application::start(fixture.endpoint.clone(), None, Arc::new(|_| {}), Arc::new(move |frame| { let _ = sender.try_send(frame); })).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = channel(&application);
    let source = libwebrtc::video_source::native::NativeVideoSource::new(libwebrtc::video_source::VideoResolution { width: 16, height: 8 }, true);
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(Command::StreamFixture(Box::new(super::super::account::stream::Fixture { binding: original.clone(), cleanup: None, local: Some(source.clone()), videos: vec![], reply })), original.ticket).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
    assert!(application.account(Operation::StreamDemand(super::super::account::StreamDemand { binding: original.clone(), generation: application.video_generation.load(std::sync::atomic::Ordering::Acquire), sources: vec![], focus: None })).await.is_ok());
    let sources = source_snapshot(&application, &original).await;
    assert!(sources.sharing);
    assert_eq!(sources.sources.len(), 1);
    let local = &sources.sources[0];
    assert_eq!(local.peer, original.owner);
    assert_eq!(local.lease.source_epoch(), None);
    let capture = || source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(libwebrtc::video_frame::VideoRotation::VideoRotation0, libwebrtc::video_frame::I420Buffer::new_black(16, 8)));
    capture();
    assert!(timeout(Duration::from_millis(40), frames.recv()).await.is_err());
    let same = source_snapshot(&application, &original).await;
    assert!(same.sources[0].lease.is_same(&local.lease));
    assert!(application.account(demand(&sources, &[0])).await.is_ok());
    capture();
    let frame = timeout(Duration::from_secs(2), frames.recv()).await.unwrap().unwrap();
    assert_eq!(frame.peer, original.owner);
    assert_eq!(frame.ticket, original.ticket);
    assert_eq!(frame.source_epoch, None);
    assert!(frame.lease.belongs_to(&local.lease));
    assert!(application.account(demand(&sources, &[])).await.is_ok());
    assert!(!frame.lease.is_alive());
    assert!(local.lease.is_alive());
    let (result, ()) = tokio::join!(application.account(stop(original.clone())), async {
        timeout(Duration::from_secs(3), fixture.held.notified()).await.unwrap();
        fixture.release.notify_one();
    });
    stopped(result.unwrap(), &original);
    assert!(!local.lease.is_alive());
    timeout(Duration::from_secs(2), local.lease.wait_for_retirement()).await.unwrap().unwrap();
    assert!(source_snapshot(&application, &original).await.sources.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn original_local_stop_receipt_waits_for_its_held_receiver_callback_after_terminal_hub_reply() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let (sender, mut frames) = mpsc::channel(8);
    let (entered, started) = oneshot::channel();
    let entered = Mutex::new(Some(entered));
    let (release, held) = std::sync::mpsc::channel();
    let held = Mutex::new(held);
    let application = Application::start(fixture.endpoint.clone(), None, Arc::new(|_| {}), Arc::new(move |frame| {
        if let Some(entered) = entered.lock().unwrap().take() { entered.send(()).unwrap(); held.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap(); }
        let _ = sender.try_send(frame);
    })).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = binding(&application, StreamContext::Call("peer".into()));
    let source = libwebrtc::video_source::native::NativeVideoSource::new(libwebrtc::video_source::VideoResolution { width: 16, height: 8 }, true);
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(Command::StreamFixture(Box::new(super::super::account::stream::Fixture { binding: original.clone(), cleanup: None, local: Some(source.clone()), videos: vec![], reply })), original.ticket).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
    assert!(application.account(Operation::StreamDemand(super::super::account::StreamDemand { binding: original.clone(), generation: application.video_generation.load(std::sync::atomic::Ordering::Acquire), sources: vec![], focus: None })).await.is_ok());
    let sources = source_snapshot(&application, &original).await;
    assert_eq!(sources.sources.len(), 1);
    assert!(application.account(demand(&sources, &[0])).await.is_ok());
    source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(libwebrtc::video_frame::VideoRotation::VideoRotation0, libwebrtc::video_frame::I420Buffer::new_black(16, 8)));
    timeout(Duration::from_secs(2), started).await.unwrap().unwrap();
    let request = application.account(stop(original.clone())); tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("local stop acknowledged before native hub completion"); },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    assert!(timeout(Duration::from_millis(40), &mut request).await.is_err());
    assert!(timeout(Duration::from_millis(30), sources.sources[0].lease.wait_for_retirement()).await.is_err());
    release.send(()).unwrap();
    stopped(timeout(Duration::from_secs(2), request).await.unwrap().unwrap(), &original);
    let frame = frames.recv().await.unwrap();
    assert_eq!(frame.peer, original.owner);
    assert!(!frame.lease.is_alive());
    sources.sources[0].lease.wait_for_retirement().await.unwrap();
    assert!(source_snapshot(&application, &original).await.sources.is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

async fn local_stop_with_unrelated_runtime_work(failed: bool) {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let (sender, mut frames) = mpsc::channel(8);
    let application = Application::start(fixture.endpoint.clone(), None, Arc::new(|_| {}), Arc::new(move |frame| { let _ = sender.try_send(frame); })).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = channel(&application);
    let source = libwebrtc::video_source::native::NativeVideoSource::new(libwebrtc::video_source::VideoResolution { width: 16, height: 8 }, true);
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(Command::StreamFixture(Box::new(super::super::account::stream::Fixture { binding: original.clone(), cleanup: None, local: Some(source.clone()), videos: vec![], reply })), original.ticket).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
    let sources = source_snapshot(&application, &original).await;
    assert_eq!(sources.sources.len(), 1);
    assert!(application.account(demand(&sources, &[0])).await.is_ok());
    source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(libwebrtc::video_frame::VideoRotation::VideoRotation0, libwebrtc::video_frame::I420Buffer::new_black(16, 8)));
    let frame = timeout(Duration::from_secs(2), frames.recv()).await.unwrap().unwrap();
    assert!(frame.lease.belongs_to(&sources.sources[0].lease));
    let unrelated = application.audio_runtime.cleanup_tracker().prepare_task().unwrap();
    let unrelated = if failed {
        let (entered, started) = oneshot::channel();
        unrelated.spawn_blocking_result(move || { let _ = entered.send(()); Err(AudioCleanupError::Incomplete) });
        started.await.unwrap();
        None
    } else { Some(unrelated) };
    let (result, ()) = tokio::join!(timeout(Duration::from_millis(300), application.account(stop(original.clone()))), async {
        timeout(Duration::from_secs(3), fixture.held.notified()).await.unwrap();
        fixture.release.notify_one();
    });
    let independent_pending = if failed { false } else { timeout(Duration::from_millis(30), application.audio_runtime.wait_for_cleanup()).await.is_err() };
    drop(unrelated);
    assert_eq!(application.shutdown().await, if failed { Err(ApplicationError::Audio) } else { Ok(()) });
    fixture.finish().await;
    stopped(result.expect("local stop must not wait for unrelated runtime work").unwrap(), &original);
    assert!(!sources.sources[0].lease.is_alive());
    assert!(!frame.lease.is_alive());
    sources.sources[0].lease.wait_for_retirement().await.unwrap();
    assert!(failed || independent_pending);
}

#[tokio::test]
async fn original_local_stop_joins_only_its_receiver_while_unrelated_runtime_audio_remains_live() {
    local_stop_with_unrelated_runtime_work(false).await;
}

#[tokio::test]
async fn original_local_stop_does_not_misattribute_unrelated_runtime_failure_but_shutdown_retains_it() {
    local_stop_with_unrelated_runtime_work(true).await;
}

#[tokio::test]
async fn local_source_query_rejects_an_alive_same_owner_receiver_without_original_capture_identity() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    let mut native = NativeVideos::new(1);
    native.videos[0].0 = original.owner.clone();
    prepare_videos(&application, original.clone(), &native).await;
    assert!(matches!(application.account(Operation::StreamSources(original.clone())).await, Err(Error::StreamUnavailable)));
    assert!(native.videos[0].2.is_alive());
    assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
    assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    native.engine.close();
    fixture.finish().await;
}

#[tokio::test]
async fn failed_original_local_receiver_cleanup_cannot_become_a_stopped_receipt_on_a_repeated_request() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let (entered, started) = oneshot::channel();
    let entered = Mutex::new(Some(entered));
    let application = Application::start(fixture.endpoint.clone(), None, Arc::new(|_| {}), Arc::new(move |_| {
        entered.lock().unwrap().take().unwrap().send(()).unwrap();
        panic!("owned local receiver callback failure");
    })).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = channel(&application);
    let source = libwebrtc::video_source::native::NativeVideoSource::new(libwebrtc::video_source::VideoResolution { width: 16, height: 8 }, true);
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(Command::StreamFixture(Box::new(super::super::account::stream::Fixture { binding: original.clone(), cleanup: None, local: Some(source.clone()), videos: vec![], reply })), original.ticket).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
    assert!(application.account(Operation::StreamDemand(super::super::account::StreamDemand { binding: original.clone(), generation: application.video_generation.load(std::sync::atomic::Ordering::Acquire), sources: vec![], focus: None })).await.is_ok());
    let sources = source_snapshot(&application, &original).await;
    assert_eq!(sources.sources.len(), 1);
    assert!(application.account(demand(&sources, &[0])).await.is_ok());
    source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(libwebrtc::video_frame::VideoRotation::VideoRotation0, libwebrtc::video_frame::I420Buffer::new_black(16, 8)));
    timeout(Duration::from_secs(2), started).await.unwrap().unwrap();
    for _ in 0..2 {
        let (result, ()) = tokio::join!(application.account(stop(original.clone())), async {
            timeout(Duration::from_secs(3), fixture.held.notified()).await.unwrap();
            fixture.release.notify_one();
        });
        assert!(matches!(result, Err(Error::StreamUnavailable)));
        assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
        application.submit_with_ticket(Command::MaintainStreams, original.ticket).unwrap();
        assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
        assert!(matches!(application.account(demand(&sources, &[])).await, Err(Error::StreamUnavailable)));
    }
    assert!(matches!(application.account(Operation::StreamSources(original.clone())).await, Err(Error::StreamUnavailable)));
    assert!(matches!(application.account(Operation::Stream(StreamAction { binding: original, operation: StreamOperation::Camera { device: "unopened-after-failed-retirement".into() } })).await, Err(Error::StreamUnavailable)));
    assert_eq!(application.shutdown().await, Err(ApplicationError::Audio));
    assert_eq!(application.shutdown().await, Err(ApplicationError::Audio));
    fixture.finish().await;
}

#[tokio::test]
async fn original_video_resource_commits_notify_install_and_dead_receiver_retirement_but_not_noop_or_stale_work() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let application = authenticated(&fixture).await;
    let ticket = application.intents().ticket();
    let notifications = Mutex::new(Vec::new());
    let update = |event| {
        if let UiEvent::Guarded(original, IntentScope::Voice, inner) = event {
            if matches!(*inner, UiEvent::StreamSourcesChanged) { notifications.lock().unwrap().push(original); }
        }
    };
    let work = super::super::VoiceWork::new(application.intents(), ticket, application.stop_token(), &update);
    let mut native = NativeVideos::new(1);
    let (peer, track, lifetime, _) = native.videos[0].clone();
    let receiver = crate::video::VideoReceiver::with_audio_runtime(track.clone(), lifetime.clone(), Arc::new(|_| panic!("unstarted resource must not decode")), application.audio_runtime.as_ref());
    let lease = receiver.source_lease();
    let mut videos = std::collections::BTreeMap::new();
    assert!(matches!(work.install_video(&mut videos, Some(ticket), &lifetime, (peer.clone(), receiver), || {}), Some(None)));
    assert_eq!(notifications.lock().unwrap().as_slice(), &[ticket]);
    native.engine.disconnect_peer(&peer);
    let retired = work.retire_videos(&mut videos, Some(ticket), |_, receiver| !receiver.is_alive()).unwrap();
    assert_eq!(retired.len(), 1);
    assert_eq!(notifications.lock().unwrap().as_slice(), &[ticket, ticket]);
    drop(retired);
    lease.wait_for_subscription_cleanup().await.unwrap();
    assert!(work.retire_videos(&mut videos, Some(ticket), |_, _| true).unwrap().is_empty());
    assert_eq!(notifications.lock().unwrap().len(), 2);
    application.intents().request(CriticalAction::Leave);
    let receiver = crate::video::VideoReceiver::with_audio_runtime(track, lifetime.clone(), Arc::new(|_| panic!("stale resource must not decode")), application.audio_runtime.as_ref());
    assert!(work.install_video(&mut videos, Some(ticket), &lifetime, (peer, receiver), || {}).is_none());
    assert_eq!(notifications.lock().unwrap().len(), 2);
    assert_eq!(application.shutdown().await, Ok(()));
    native.engine.close();
    fixture.finish().await;
}

#[tokio::test]
async fn original_receiver_demand_is_bounded_and_replacement_never_accepts_a_previous_source_lease() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    let mut videos = NativeVideos::new(4);
    prepare_videos(&application, original.clone(), &videos).await;
    let first = source_snapshot(&application, &original).await;
    assert_eq!(first.sources.len(), 4);
    assert!(matches!(application.account(demand(&first, &[0, 1, 2, 3])).await, Err(Error::StreamUnavailable)));
    assert!(matches!(application.account(demand(&first, &[0, 0])).await, Err(Error::StreamUnavailable)));
    let Outcome::StreamDemand(receipt) = application.account(demand(&first, &[0, 1])).await.unwrap() else { panic!("native demand completion required") };
    assert_eq!(receipt.peers, ["peer-0", "peer-1"]);
    assert!(receipt.retired_receivers_joined);
    let second_track = libwebrtc::video_source::native::NativeVideoSource::new(libwebrtc::video_source::VideoResolution { width: 16, height: 8 }, true);
    use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
    videos.videos[0].1 = videos._factory.create_video_track("replacement-original-video", second_track);
    prepare_videos(&application, original.clone(), &videos).await;
    let next = source_snapshot(&application, &original).await;
    assert!(!first.sources[0].lease.is_same(&next.sources[0].lease));
    assert!(matches!(application.account(demand(&first, &[0])).await, Err(Error::StreamUnavailable)));
    assert!(matches!(application.account(demand(&next, &[0])).await, Ok(Outcome::StreamDemand(_))));
    assert_eq!(application.shutdown().await, Ok(())); videos.engine.close(); fixture.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn original_demand_receipt_waits_for_held_native_callback_and_preserves_selected_sibling() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let (sender, mut frames) = tokio::sync::mpsc::channel(8);
    let (entered, started) = oneshot::channel();
    let entered = std::sync::Mutex::new(Some(entered));
    let (release, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let application = Application::start(fixture.endpoint.clone(), None, Arc::new(|_| {}), Arc::new(move |frame| {
        if frame.peer == "peer-0" { if let Some(entered) = entered.lock().unwrap().take() { entered.send(()).unwrap(); held.lock().unwrap().recv_timeout(Duration::from_secs(3)).unwrap(); } }
        let _ = sender.try_send(frame);
    })).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = channel(&application);
    let mut videos = NativeVideos::new(2);
    prepare_videos(&application, original.clone(), &videos).await;
    let sources = source_snapshot(&application, &original).await;
    assert!(application.account(demand(&sources, &[0, 1])).await.is_ok());
    videos.capture(0);
    timeout(Duration::from_secs(2), started).await.unwrap().unwrap();
    let request = application.account(demand(&sources, &[1])); tokio::pin!(request);
    assert!(timeout(Duration::from_millis(40), &mut request).await.is_err());
    release.send(()).unwrap();
    let Outcome::StreamDemand(receipt) = timeout(Duration::from_secs(2), &mut request).await.unwrap().unwrap() else { panic!("joined original receiver required") };
    assert_eq!(receipt.peers, ["peer-1"]);
    let old = frames.recv().await.unwrap();
    assert!(!old.lease.is_alive());
    videos.capture(1);
    let current = timeout(Duration::from_secs(2), frames.recv()).await.unwrap().unwrap();
    assert_eq!(current.peer, "peer-1");
    assert!(current.lease.belongs_to(&sources.sources[1].lease));
    assert!(application.account(demand(&sources, &[])).await.is_ok());
    assert!(!current.lease.is_alive());
    assert_eq!(application.shutdown().await, Ok(())); videos.engine.close(); fixture.finish().await;
}

#[tokio::test]
async fn stream_requires_authenticated_original_worker_voice_and_exact_owner_context() {
    let fixture = fixture_mode("StopStream", None, true).await;
    let (application, _) = application(&fixture);
    assert!(matches!(application.account(stop(channel(&application))).await, Err(Error::Auth(AuthError::Network))));
    assert!(matches!(application.account(authenticate(None)).await, Ok(Outcome::SignedIn(_))));
    assert!(matches!(application.account(stop(channel(&application))).await, Err(Error::StreamUnavailable)));
    let original = channel(&application);
    prepare(&application, original.clone(), None).await;
    for invalid in [
        StreamBinding { owner: "other-owner".into(), ..original.clone() },
        StreamBinding { context: StreamContext::Channel("other-channel".into()), ..original.clone() },
        StreamBinding { context: StreamContext::Call("channel".into()), ..original.clone() },
    ] {
        assert!(matches!(application.account(stop(invalid)).await, Err(Error::SessionOwner)));
    }
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn original_worker_stream_stop_waits_for_terminal_hub_reply_not_generic_connected_event() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    prepare(&application, original.clone(), None).await;
    let request = application.account(stop(original.clone()));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("stream stop acknowledged before hub completion") },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.emit("StreamQualityChanged", json!(["unrelated", "high"])).await;
    assert!(timeout(Duration::from_millis(40), &mut request).await.is_err());
    let settings = application.account(Operation::ReadSettings);
    tokio::pin!(settings);
    let observed = timeout(Duration::from_millis(40), &mut settings).await;
    assert!(timeout(Duration::from_millis(40), &mut request).await.is_err());
    fixture.release.notify_one();
    stopped(request.await.unwrap(), &original);
    let settings = match observed { Ok(settings) => settings, Err(_) => settings.await };
    assert!(matches!(settings, Ok(Outcome::Settings(_))));
    {
        let requests = fixture.stream_requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0]["invocationId"].is_string());
        assert_eq!(requests[0]["arguments"], json!([]));
    }
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn native_stream_rejection_is_not_replaced_by_sharing_false_or_a_successful_receipt() {
    for result in [Ok(json!(false)), Ok(json!("true")), Err("fixture-native-rejection")] {
        let mut fixture = fixture_mode("StopStream", Some(result), true).await;
        let application = authenticated(&fixture).await;
        let original = channel(&application);
        prepare(&application, original.clone(), None).await;
        let (result, ()) = tokio::join!(application.account(stop(original.clone())), async {
            timeout(Duration::from_secs(3), fixture.held.notified()).await.unwrap();
            fixture.release.notify_one();
        });
        assert!(matches!(result, Err(Error::Stream(crate::media::MediaError::Backend))));
        assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
        assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
        let completion = application.leave_voice().await.unwrap();
        assert!(completion.stream_hint_sent);
        wait_method(&mut fixture, "LeaveChannel").await;
        assert_eq!(fixture.stream_requests.lock().unwrap().len(), 1);
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn priority_leave_cancels_terminal_stream_and_preserves_stop_and_end_call_hints() {
    let mut fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = binding(&application, StreamContext::Call("peer".into()));
    prepare(&application, original.clone(), None).await;
    let request = application.account(stop(original.clone()));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("held terminal stop did not wait") },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    let completion = timeout(Duration::from_secs(3), application.leave_voice()).await.unwrap().unwrap();
    assert!(completion.channel_hint_sent && completion.stream_hint_sent);
    assert!(matches!(request.await, Err(Error::Cancelled)));
    assert!(application.intents().is_current(original.ticket, IntentScope::Session));
    assert!(!application.intents().is_current(original.ticket, IntentScope::Voice));
    wait_stream_count(&mut fixture, 2).await;
    wait_method(&mut fixture, "EndCall").await;
    let requests = fixture.stream_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].get("invocationId").is_some());
    assert!(requests[1].get("invocationId").is_none());
    fixture.release.notify_one();
    assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn priority_logout_cancels_terminal_stream_without_losing_stop_hint_after_capture_is_removed() {
    let mut fixture = fixture_mode("StopStream", Some(Ok(Value::Null)), true).await;
    let application = authenticated(&fixture).await;
    let original = binding(&application, StreamContext::Call("peer".into()));
    prepare(&application, original.clone(), None).await;
    let request = application.account(stop(original.clone()));
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("held terminal stop did not wait") },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    let completion = timeout(Duration::from_secs(3), application.logout_with_ticket(original.ticket, Duration::from_secs(3))).await.unwrap().unwrap();
    assert!(completion.cleanup_complete && completion.session_cleared);
    assert!(matches!(request.await, Err(Error::Cancelled)));
    wait_stream_count(&mut fixture, 2).await;
    wait_method(&mut fixture, "EndCall").await;
    assert_eq!(fixture.stream_requests.lock().unwrap().len(), 2);
    assert!(fixture.stream_requests.lock().unwrap()[1].get("invocationId").is_none());
    fixture.release.notify_one();
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn stream_timeout_leaves_only_original_voice_and_cannot_reticket_a_replaced_session() {
    let mut fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    prepare(&application, original.clone(), None).await;
    assert!(matches!(application.account_with_timeout(stop(original.clone()), Duration::from_millis(80)).await, Err(Error::Timeout)));
    timeout(Duration::from_secs(3), fixture.held.notified()).await.unwrap();
    fixture.release.notify_one();
    assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
    assert!(application.intents().is_current(original.ticket, IntentScope::Session));
    assert!(!application.intents().is_current(original.ticket, IntentScope::Voice));
    let replacement = binding(&application, StreamContext::Call("peer".into()));
    prepare(&application, replacement.clone(), None).await;
    assert!(matches!(application.account_with_ticket(stop(original), Duration::from_secs(3), replacement.ticket).await, Err(Error::Application(ApplicationError::Stale))));
    assert!(application.intents().is_current(replacement.ticket, IntentScope::Voice));
    wait_method(&mut fixture, "LeaveChannel").await;
    let requests = fixture.stream_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].get("invocationId").is_some());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn dropped_stream_waiter_retains_original_cleanup_and_never_cancels_replacement_voice() {
    let mut fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    prepare(&application, original.clone(), None).await;
    {
        let request = application.account(stop(original.clone()));
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => { let _ = result; panic!("held terminal stop did not wait") },
            result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
        }
    }
    assert!(matches!(application.account(Operation::ReadSettings).await, Ok(Outcome::Settings(_))));
    assert!(application.intents().is_current(original.ticket, IntentScope::Session));
    assert!(!application.intents().is_current(original.ticket, IntentScope::Voice));
    let replacement = binding(&application, StreamContext::Call("replacement-peer".into()));
    prepare(&application, replacement.clone(), None).await;
    fixture.release.notify_one();
    assert!(matches!(application.account(stop(channel(&application))).await, Err(Error::SessionOwner)));
    assert!(application.intents().is_current(replacement.ticket, IntentScope::Voice));
    wait_method(&mut fixture, "LeaveChannel").await;
    let requests = fixture.stream_requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].get("invocationId").is_some());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn original_worker_stream_stop_waits_for_exact_retiring_cleanup_not_unrelated_runtime_work() {
    let fixture = fixture_mode("StopStream", Some(Ok(Value::Null)), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    let cleanup = Arc::new(AudioCleanup::default());
    let retained = cleanup.prepare_task().unwrap();
    cleanup.seal().unwrap();
    let unrelated = application.audio_runtime.cleanup_tracker().prepare_task().unwrap();
    prepare(&application, original.clone(), Some(cleanup.clone())).await;
    let request = application.account(stop(original.clone()));
    tokio::pin!(request);
    assert!(timeout(Duration::from_millis(50), &mut request).await.is_err());
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    drop(retained);
    tokio::select! {
        result = &mut request => { let _ = result; panic!("native stop acknowledged before hub completion") },
        result = timeout(Duration::from_secs(3), fixture.held.notified()) => result.unwrap(),
    }
    fixture.release.notify_one();
    stopped(request.await.unwrap(), &original);
    cleanup.wait().await.unwrap();
    assert!(timeout(Duration::from_millis(30), application.audio_runtime.wait_for_cleanup()).await.is_err());
    drop(unrelated);
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn failed_stream_cleanup_stays_failed_on_repeated_native_worker_requests() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    let cleanup = Arc::new(AudioCleanup::default());
    cleanup.prepare_task().unwrap().spawn_blocking_result(|| Err(AudioCleanupError::Incomplete));
    cleanup.seal().unwrap();
    assert!(cleanup.wait().await.is_err());
    prepare(&application, original.clone(), Some(cleanup)).await;
    for _ in 0..2 {
        assert!(matches!(application.account(stop(original.clone())).await, Err(Error::Stream(crate::media::MediaError::Backend))));
        assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
    }
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    assert_eq!(application.shutdown().await, Err(ApplicationError::Audio));
    assert_eq!(application.shutdown().await, Err(ApplicationError::Audio));
    fixture.finish().await;
}

#[tokio::test]
async fn successful_terminal_stop_clears_only_its_stop_hint_and_accepts_null_or_true_completion() {
    for value in [Value::Null, json!(true)] {
        let mut fixture = fixture_mode("StopStream", Some(Ok(value)), true).await;
        let application = authenticated(&fixture).await;
        let original = channel(&application);
        prepare(&application, original.clone(), None).await;
        let (result, ()) = tokio::join!(application.account(stop(original.clone())), async {
            timeout(Duration::from_secs(3), fixture.held.notified()).await.unwrap();
            fixture.release.notify_one();
        });
        stopped(result.unwrap(), &original);
        let completion = application.leave_voice().await.unwrap();
        assert!(completion.channel_hint_sent);
        assert!(!completion.stream_hint_sent);
        wait_method(&mut fixture, "LeaveChannel").await;
        assert_eq!(fixture.stream_requests.lock().unwrap().len(), 1);
        assert_eq!(application.shutdown().await, Ok(()));
        fixture.finish().await;
    }
}

#[tokio::test]
async fn invalid_stream_requests_and_foreign_focus_do_not_revoke_the_authenticated_voice() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    prepare(&application, original.clone(), None).await;
    for operation in [
        StreamOperation::Camera { device: String::new() },
        StreamOperation::Camera { device: "invalid\nsource".into() },
        StreamOperation::Focus { peer: Some(String::new()) },
        StreamOperation::Desktop { source: crate::screen::ScreenSource { id: 1, title: "fixture".into(), kind: crate::screen::SourceKind::Screen }, quality: "camera".into(), include_audio: false, allow_control: false },
    ] {
        assert!(matches!(application.account(Operation::Stream(StreamAction { binding: original.clone(), operation })).await, Err(Error::StreamUnavailable)));
        assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
    }
    assert!(matches!(application.account(Operation::Stream(StreamAction { binding: original.clone(), operation: StreamOperation::Focus { peer: Some("foreign-peer".into()) } })).await, Err(Error::Stream(crate::media::MediaError::UnauthorizedPeer))));
    let result = application.account(Operation::Stream(StreamAction { binding: original.clone(), operation: StreamOperation::Focus { peer: None } })).await.unwrap();
    let Outcome::Stream(result) = result else { panic!("native focus receipt required") };
    assert_eq!(result.completion, StreamCompletion::Focused);
    assert_eq!(result.binding, original);
    assert!(!result.cleanup_complete);
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn stream_volume_checks_native_generation_source_and_original_peer_without_capture_or_settings_mutation() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    let native = NativeVideos::new(1);
    prepare_videos(&application, original.clone(), &native).await;
    let sources = source_snapshot(&application, &original).await;
    let action = super::super::account::StreamVolume { binding: original.clone(), source: sources.sources[0].clone(), volume: 50 };
    for value in [super::super::account::StreamVolume { volume: 201, ..action.clone() },
        super::super::account::StreamVolume { source: super::super::account::StreamSource { generation: action.source.generation.wrapping_add(1), ..action.source.clone() }, ..action.clone() }, action.clone()] {
        assert!(matches!(application.account(Operation::StreamVolume(value)).await, Err(Error::StreamUnavailable)));
        assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
    }
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    assert_eq!(application.shutdown().await, Ok(())); fixture.finish().await;
}

#[tokio::test]
async fn leave_during_exact_stream_retirement_keeps_cleanup_tracked_until_its_actual_completion() {
    let mut fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let application = authenticated(&fixture).await;
    let original = channel(&application);
    let cleanup = Arc::new(AudioCleanup::default());
    let retained = cleanup.prepare_task().unwrap();
    cleanup.seal().unwrap();
    prepare(&application, original.clone(), Some(cleanup.clone())).await;
    let request = application.account(stop(original.clone()));
    tokio::pin!(request);
    assert!(timeout(Duration::from_millis(40), &mut request).await.is_err());
    let completion = application.leave_voice().await.unwrap();
    assert!(completion.channel_hint_sent && completion.stream_hint_sent);
    assert!(matches!(request.await, Err(Error::Cancelled)));
    wait_method(&mut fixture, "LeaveChannel").await;
    assert!(fixture.stream_requests.lock().unwrap().is_empty());
    assert!(timeout(Duration::from_millis(30), cleanup.wait()).await.is_err());
    let shutdown = application.shutdown();
    tokio::pin!(shutdown);
    assert!(timeout(Duration::from_millis(40), &mut shutdown).await.is_err());
    drop(retained);
    cleanup.wait().await.unwrap();
    assert_eq!(timeout(Duration::from_secs(3), shutdown).await.unwrap(), Ok(()));
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}

#[tokio::test]
async fn offline_disconnect_allows_empty_stream_demand_clear_and_offline_local_stop_while_rejecting_active_stream_requests() {
    let fixture = fixture_mode("StopStream", Some(Ok(json!(true))), true).await;
    let (updates, mut events) = mpsc::unbounded_channel();
    let (sender, mut frames) = mpsc::channel(8);
    let application = Application::start(
        fixture.endpoint.clone(),
        None,
        Arc::new(move |event| { let _ = updates.send(event); }),
        Arc::new(move |frame| { let _ = sender.try_send(frame); }),
    ).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = channel(&application);
    let source = libwebrtc::video_source::native::NativeVideoSource::new(
        libwebrtc::video_source::VideoResolution { width: 16, height: 8 },
        true,
    );
    let (reply, receipt) = oneshot::channel();
    application.submit_with_ticket(
        Command::StreamFixture(Box::new(super::super::account::stream::Fixture {
            binding: original.clone(),
            cleanup: None,
            local: Some(source.clone()),
            videos: vec![],
            reply,
        })),
        original.ticket,
    ).unwrap();
    assert_eq!(timeout(Duration::from_secs(3), receipt).await.unwrap().unwrap(), Ok(()));
    let sources = source_snapshot(&application, &original).await;
    assert_eq!(sources.sources.len(), 1);
    assert!(application.account(demand(&sources, &[0])).await.is_ok());
    source.capture_frame(&libwebrtc::video_frame::VideoFrame::new(
        libwebrtc::video_frame::VideoRotation::VideoRotation0,
        libwebrtc::video_frame::I420Buffer::new_black(16, 8),
    ));
    let frame = timeout(Duration::from_secs(2), frames.recv()).await.unwrap().unwrap();
    assert!(frame.lease.belongs_to(&sources.sources[0].lease));

    fixture.finish().await;
    timeout(Duration::from_secs(3), async {
        while let Some(event) = events.recv().await {
            if matches!(event, UiEvent::Disconnected) {
                return;
            }
        }
        panic!("expected disconnected event");
    }).await.unwrap();

    assert!(matches!(
        application.account(Operation::StreamSources(original.clone())).await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(matches!(
        application.account(demand(&sources, &[0])).await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(matches!(
        application.account(Operation::StreamDemand(super::super::account::StreamDemand {
            binding: original.clone(),
            generation: sources.generation,
            sources: vec![],
            focus: Some(original.owner.clone()),
        })).await,
        Err(Error::StreamUnavailable)
    ));
    assert!(matches!(
        application.account(Operation::Stream(StreamAction {
            binding: original.clone(),
            operation: StreamOperation::Camera { device: "cam-0".into() },
        })).await,
        Err(Error::Auth(AuthError::Network))
    ));
    assert!(matches!(
        application.account(Operation::Stream(StreamAction {
            binding: original.clone(),
            operation: StreamOperation::Focus { peer: Some(original.owner.clone()) },
        })).await,
        Err(Error::Auth(AuthError::Network))
    ));

    let clear = application.account(Operation::StreamDemand(super::super::account::StreamDemand {
        binding: original.clone(),
        generation: sources.generation,
        sources: vec![],
        focus: None,
    })).await.unwrap();
    assert!(matches!(clear, Outcome::StreamDemand(ref receipt) if receipt.peers.is_empty() && receipt.retired_receivers_joined));
    assert!(!frame.lease.is_alive());
    assert!(sources.sources[0].lease.is_alive());

    let outcome = application.account(stop(original.clone())).await.unwrap();
    let result = stopped(outcome, &original);
    assert!(result.cleanup_complete && !result.sharing);
    assert!(!sources.sources[0].lease.is_alive());
    timeout(Duration::from_secs(2), sources.sources[0].lease.wait_for_retirement()).await.unwrap().unwrap();
    assert!(application.intents().is_current(original.ticket, IntentScope::Voice));
    assert_eq!(application.shutdown().await, Ok(()));
}

#[tokio::test]
async fn server_ended_voice_allows_empty_stream_demand_and_stop_cleanup_while_rejecting_active_stream_requests() {
    let fixture = fixture_mode("AcceptCall", Some(Ok(json!(true))), true).await;
    let (updates, mut events) = mpsc::unbounded_channel();
    let application = Application::start(
        fixture.endpoint.clone(),
        None,
        Arc::new(move |event| { let _ = updates.send(event); }),
        Arc::new(|_| {}),
    ).unwrap();
    assert!(application.account(authenticate(None)).await.is_ok());
    let original = binding(&application, StreamContext::Call("peer".into()));
    prepare(&application, original.clone(), None).await;
    let sources = source_snapshot(&application, &original).await;

    fixture.emit("CallEnded", json!([])).await;
    timeout(Duration::from_secs(3), async {
        while let Some(event) = events.recv().await {
            if let UiEvent::Guarded(ticket, IntentScope::Voice, inner) = event {
                if ticket == original.ticket && matches!(*inner, UiEvent::VoiceEnded) {
                    return;
                }
            }
        }
        panic!("expected voice ended event");
    }).await.unwrap();

    assert!(matches!(
        application.account(Operation::StreamSources(original.clone())).await,
        Err(Error::StreamUnavailable)
    ));
    assert!(matches!(
        application.account(Operation::Stream(StreamAction {
            binding: original.clone(),
            operation: StreamOperation::Camera { device: "cam-0".into() },
        })).await,
        Err(Error::StreamUnavailable)
    ));
    assert!(matches!(
        application.account(Operation::StreamDemand(super::super::account::StreamDemand {
            binding: original.clone(),
            generation: sources.generation,
            sources: vec![],
            focus: Some("peer".into()),
        })).await,
        Err(Error::StreamUnavailable)
    ));
    let clear = application.account(Operation::StreamDemand(super::super::account::StreamDemand {
        binding: original.clone(),
        generation: sources.generation,
        sources: vec![],
        focus: None,
    })).await.unwrap();
    assert!(matches!(clear, Outcome::StreamDemand(ref receipt) if receipt.peers.is_empty() && receipt.retired_receivers_joined));
    let result = stopped(application.account(stop(original.clone())).await.unwrap(), &original);
    assert!(result.cleanup_complete && !result.sharing);
    assert_eq!(application.shutdown().await, Ok(()));
    fixture.finish().await;
}
