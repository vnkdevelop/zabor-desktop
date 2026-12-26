#![forbid(unsafe_code)]

#[cfg(test)]
mod tests {
    use crate::stream_bridge::StreamBridge;
    use crate::stream_contract::{CaptureAction, Context, Error, FrameRequest, Interest, VoiceContext};
    use libwebrtc::data_channel::DataChannelInit;
    use libwebrtc::peer_connection_factory::{native::PeerConnectionFactoryExt, PeerConnectionFactory};
    use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
    use libwebrtc::video_source::{native::NativeVideoSource, VideoResolution};
    use std::sync::{atomic::Ordering, Arc};
    use std::time::Duration;
    use tokio::sync::mpsc;
    use zabor_native::application::{Application, FrameUpdate, UiEvent};
    use zabor_native::critical_intents::{CriticalAction, IntentScope};
    use zabor_native::media::{MediaEngine, PeerLifetime};
    use zabor_native::video::{VideoDelivery, VideoReceiver};

    fn context() -> Context {
        Context {
            account_generation: 7,
            view_generation: 11,
            owner: "owner".into(),
            voice: VoiceContext::Channel { id: "channel".into() },
        }
    }

    fn application() -> Arc<Application> {
        Arc::new(Application::start(
            "https://stream-fixture.invalid/zabor".into(),
            None,
            Arc::new(|_| {}),
            Arc::new(|_| panic!("idle Application must not capture media")),
        ).unwrap())
    }

    fn peer(engine: &mut MediaEngine, id: &str) -> PeerLifetime {
        engine.create_data_channel(id, "stream-contract-fixture", DataChannelInit::default()).unwrap();
        engine.peer_lifetime(id).unwrap()
    }

    fn interest(revision: u32, slots: Vec<u8>) -> Interest {
        Interest { context: context(), revision, state_revision: 1, visible: !slots.is_empty(), slots, focus: None }
    }

    #[test]
    fn contracts_reject_unknown_ownership_and_duplicate_or_hidden_demand() {
        let mut valid = interest(1, vec![0, 1, 2]);
        assert!(valid.valid());
        valid.slots.push(0);
        assert!(!valid.valid());
        valid.slots = vec![0];
        valid.visible = false;
        assert!(!valid.valid());
        assert!(serde_json::from_str::<Interest>(r#"{"context":{"accountGeneration":7,"viewGeneration":11,"owner":"owner","voice":{"kind":"channel","id":"channel"}},"revision":1,"stateRevision":1,"visible":true,"slots":[0],"ticket":"foreign"}"#).is_err());
        assert!(serde_json::from_str::<CaptureAction>(r#"{"kind":"start","context":{"accountGeneration":7,"viewGeneration":11,"owner":"owner","voice":{"kind":"channel","id":"channel"}},"source":"owned","quality":"low","includeAudio":false,"allowRemoteControl":false,"endpoint":"foreign"}"#).is_err());
    }

    #[test]
    fn native_demand_requires_an_explicit_current_presentation_revision_without_a_legacy_downgrade() {
        assert!(serde_json::from_str::<Interest>(r#"{"context":{"accountGeneration":7,"viewGeneration":11,"owner":"owner","voice":{"kind":"channel","id":"channel"}},"revision":1,"visible":true,"slots":[0]}"#).is_err());
        let mut value = interest(1, vec![0]);
        value.state_revision = 0;
        assert!(!value.valid());
    }

    #[tokio::test]
    async fn current_original_application_view_never_invents_capture_demand_or_cleanup_success() {
        let app = application();
        let ticket = app.intents().ticket();
        let bridge = StreamBridge::bind(app.clone(), ticket, context(), ["peer".into()].into()).unwrap();
        assert_eq!(bridge.snapshot(&context()).unwrap().sources.len(), 0);
        assert_eq!(bridge.interest_without_core_hook(interest(1, vec![])), Err(Error::DemandHookRequired));
        assert_eq!(bridge.capture_without_core_hook(&CaptureAction::Stop { context: context() }), Err(Error::CaptureHookRequired));
        assert_eq!(bridge.close_without_core_hook(&context()), Err(Error::CleanupHookRequired));
        assert_eq!(bridge.snapshot(&context()).unwrap_err(), Error::Stale);
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn capture_adapter_awaits_original_application_rejection_and_never_fakes_an_idle_stop() {
        let app = application();
        let ticket = app.intents().ticket();
        let bridge = StreamBridge::bind(app.clone(), ticket, context(), ["peer".into()].into()).unwrap();
        let picker = crate::stream_picker::StreamPicker::new(app.clone(), ticket, context(), 1).unwrap();
        let action = CaptureAction::Stop { context: context() };
        assert!(matches!(crate::stream_dispatch::capture(&bridge, &picker, &action).await, Err(Error::Unavailable)));
        assert!(!bridge.snapshot(&context()).unwrap().sharing);
        assert!(app.intents().is_current(ticket, IntentScope::Voice));
        app.intents().request(CriticalAction::Leave);
        assert!(matches!(crate::stream_dispatch::capture(&bridge, &picker, &action).await, Err(Error::Stale)));
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn metadata_source_registry_is_bounded_guarded_and_rejects_stale_original_lifetimes() {
        let app = application();
        let ticket = app.intents().ticket();
        let ids = ["peer-0", "peer-1", "peer-2", "peer-3"];
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(ids.map(str::to_owned));
        let bridge = StreamBridge::bind(app.clone(), ticket, context(), ids.map(str::to_owned).into()).unwrap();
        let lifetimes: Vec<_> = ids.iter().map(|id| peer(&mut engine, id)).collect();
        for (id, lifetime) in ids.iter().zip(&lifetimes).take(3) { bridge.bind_source(id, lifetime.clone(), None).unwrap(); }
        assert_eq!(bridge.bind_source(ids[3], lifetimes[3].clone(), None).unwrap_err(), Error::Busy);
        assert_eq!(bridge.snapshot(&context()).unwrap().sources.len(), 3);
        let wrong = UiEvent::RemoveVideo(ids[0].into());
        assert!(!bridge.apply_event(&wrong).unwrap());
        let wrong_peer = UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::PeerGuarded(lifetimes[1].clone(), Box::new(UiEvent::RemoveVideo(ids[0].into())))));
        assert!(!bridge.apply_event(&wrong_peer).unwrap());
        assert!(bridge.apply_event(&UiEvent::Guarded(ticket, IntentScope::Voice, Box::new(UiEvent::Sharing(true)))).unwrap());
        assert!(bridge.snapshot(&context()).unwrap().sharing);
        engine.disconnect_peer(ids[0]);
        assert_eq!(bridge.snapshot(&context()).unwrap().sources.len(), 2);
        assert_eq!(bridge.bind_source(ids[0], lifetimes[0].clone(), None).unwrap_err(), Error::Stale);
        app.intents().request(CriticalAction::Leave);
        assert_eq!(bridge.snapshot(&context()).unwrap_err(), Error::Stale);
        assert_eq!(bridge.prepare_interest(interest(2, vec![])), Err(Error::Stale));
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn real_original_receiver_delivery_uses_latest_binary_slot_and_exact_source_replacement() {
        let app = application();
        let ticket = app.intents().ticket();
        app.video_generation.store(u64::MAX - 1, Ordering::Release);
        let bridge = StreamBridge::bind(app.clone(), ticket, context(), ["peer".into()].into()).unwrap();
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into()]);
        let lifetime = peer(&mut engine, "peer");
        let first = bridge.bind_source("peer", lifetime.clone(), Some(u64::MAX)).unwrap();
        let factory = PeerConnectionFactory::default();
        let source = NativeVideoSource::new(VideoResolution { width: 16, height: 8 }, true);
        let track = factory.create_video_track("owned-memory-stream-fixture", source.clone());
        let (frames, mut received) = mpsc::channel::<VideoDelivery>(1);
        let mut receiver = VideoReceiver::new(track, lifetime.clone(), Arc::new(move |frame| { frames.try_send(frame).unwrap(); }));
        receiver.start();
        let update = |delivery: VideoDelivery, epoch| FrameUpdate {
            peer: "peer".into(), ticket, generation: u64::MAX - 1,
            lease: delivery.lease, frame: delivery.frame, source_epoch: epoch,
        };
        let capture = || source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(16, 8)));
        capture();
        let delivery = tokio::time::timeout(Duration::from_secs(2), received.recv()).await.unwrap().unwrap();
        assert!(!bridge.publish(update(delivery, Some(u64::MAX))).unwrap());
        let mut admitted = interest(1, vec![0]);
        admitted.state_revision = bridge.snapshot(&context()).unwrap().revision;
        bridge.prepare_interest(admitted.clone()).unwrap();
        bridge.acknowledge_interest(&admitted).unwrap();
        for _ in 0..2 {
            capture();
            let delivery = tokio::time::timeout(Duration::from_secs(2), received.recv()).await.unwrap().unwrap();
            assert!(bridge.publish(update(delivery, Some(u64::MAX))).unwrap());
        }
        let request = FrameRequest { context: context(), slot: first.slot, source_generation: first.source_generation };
        let bytes = bridge.frame(&request).unwrap();
        let fields: Vec<_> = bytes[..64].as_chunks::<4>().0.iter().map(|bytes| u32::from_le_bytes(*bytes)).collect();
        assert_eq!(fields, [0x4653425a, 1, 64, 7, 11, 0, 1, 2, 16, 8, u32::MAX - 1, u32::MAX, u32::MAX, u32::MAX, 1, 0]);
        assert_eq!(bytes.len(), 64 + 16 * 8 * 4);
        assert!(bridge.frame(&request).unwrap().is_empty());
        capture();
        let old = tokio::time::timeout(Duration::from_secs(2), received.recv()).await.unwrap().unwrap();
        let next = bridge.bind_source("peer", lifetime.clone(), None).unwrap();
        assert!(next.source_generation > first.source_generation);
        assert!(!bridge.publish(update(old, Some(u64::MAX))).unwrap());
        assert_eq!(bridge.acknowledge_interest(&admitted), Err(Error::SourcesChanged));
        let mut resumed = interest(2, vec![0]);
        resumed.state_revision = bridge.snapshot(&context()).unwrap().revision;
        bridge.prepare_interest(resumed.clone()).unwrap();
        bridge.acknowledge_interest(&resumed).unwrap();
        capture();
        let new = tokio::time::timeout(Duration::from_secs(2), received.recv()).await.unwrap().unwrap();
        assert!(bridge.publish(update(new, None)).unwrap());
        assert_eq!(bridge.frame(&request), Err(Error::Stale));
        let mut zero = interest(3, vec![]);
        zero.state_revision = bridge.snapshot(&context()).unwrap().revision;
        bridge.prepare_interest(zero.clone()).unwrap();
        receiver.stop();
        receiver.wait_for_cleanup().await.unwrap();
        bridge.acknowledge_interest(&zero).unwrap();
        assert!(bridge.frame(&FrameRequest { source_generation: next.source_generation, ..request }).unwrap().is_empty());
        assert_eq!(bridge.snapshot(&context()).unwrap().sources.len(), 1);
        bridge.retire_presentation().unwrap();
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }

    #[tokio::test]
    async fn i420_receiver_delivery_packs_version2_planes_without_rgba_conversion() {
        let app = application();
        let ticket = app.intents().ticket();
        app.video_generation.store(42, Ordering::Release);
        let bridge = StreamBridge::bind(app.clone(), ticket, context(), ["peer".into()].into()).unwrap();
        let (mut engine, _events) = MediaEngine::new_data_only("owner".into());
        engine.authorize_peers(["peer".into()]);
        let lifetime = peer(&mut engine, "peer");
        let first = bridge.bind_source("peer", lifetime.clone(), None).unwrap();
        let factory = PeerConnectionFactory::default();
        let source = NativeVideoSource::new(VideoResolution { width: 16, height: 8 }, true);
        let track = factory.create_video_track("owned-i420-stream-fixture", source.clone());
        let (frames, mut received) = mpsc::channel::<VideoDelivery>(1);
        let mut receiver = VideoReceiver::new(track, lifetime.clone(), Arc::new(move |frame| { frames.try_send(frame).unwrap(); })).with_i420();
        receiver.start();
        let mut admitted = interest(1, vec![0]);
        admitted.state_revision = bridge.snapshot(&context()).unwrap().revision;
        bridge.prepare_interest(admitted.clone()).unwrap();
        bridge.acknowledge_interest(&admitted).unwrap();
        source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(16, 8)));
        let delivery = tokio::time::timeout(Duration::from_secs(2), received.recv()).await.unwrap().unwrap();
        assert!(delivery.frame.rgba.is_empty());
        assert!(bridge.publish(FrameUpdate {
            peer: "peer".into(),
            ticket,
            generation: 42,
            lease: delivery.lease,
            frame: delivery.frame,
            source_epoch: None,
        }).unwrap());
        let bytes = bridge.frame(&FrameRequest { context: context(), slot: first.slot, source_generation: first.source_generation }).unwrap();
        let fields: Vec<_> = bytes[..64].as_chunks::<4>().0.iter().map(|bytes| u32::from_le_bytes(*bytes)).collect();
        assert_eq!(fields, [0x4653425a, 2, 64, 7, 11, 0, 1, 1, 16, 8, 42, 0, 0, 0, 0, 1]);
        assert_eq!(bytes.len(), 64 + 16 * 8 + 2 * (8 * 4));
        receiver.stop();
        receiver.wait_for_cleanup().await.unwrap();
        bridge.retire_presentation().unwrap();
        engine.close();
        assert_eq!(app.shutdown().await, Ok(()));
    }
}
