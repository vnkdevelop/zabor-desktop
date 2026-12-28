#![cfg(feature = "native-media")]

use futures_util::StreamExt;
use libwebrtc::audio_frame::AudioFrame;
use libwebrtc::audio_source::{native::NativeAudioSource, AudioSourceOptions};
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::data_channel::{DataChannelInit, DataChannelState};
use libwebrtc::media_stream_track::MediaStreamTrack;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::timeout;
use zabor_native::media::{MediaEngine, MediaError, MediaEvent};

#[tokio::test]
async fn native_peers_exchange_sctp_data_without_a_server_or_microphone() {
    timeout(Duration::from_secs(20), async {
        let (mut alice, mut alice_events) = MediaEngine::new("alice".into());
        let (mut bob, mut bob_events) = MediaEngine::new("bob".into());
        assert!(matches!(alice.offer("uninvited", false).await, Err(MediaError::UnauthorizedPeer)));
        alice.authorize_peers(["bob".into()]);
        bob.authorize_peers(["alice".into()]);
        let source = NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20);
        alice.attach_audio_source(source.clone()).unwrap();
        let channel = alice.create_data_channel("bob", "local-fixture", DataChannelInit::default()).unwrap();
        let opened = Arc::new(Notify::new());
        let opened_callback = opened.clone();
        channel.on_state_change(Some(Box::new(move |state| { if state == DataChannelState::Open { opened_callback.notify_one(); } })));
        let offer = alice.offer("bob", false).await.unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();
        let mut remote = None;
        let mut audio = None;
        while channel.state() != DataChannelState::Open || remote.is_none() || audio.is_none() {
            tokio::select! {
                _ = opened.notified() => {},
                event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                event = bob_events.recv() => { match event {
                    Some(MediaEvent::Ice { payload, .. }) => alice.receive_ice("bob", &payload).await.unwrap(),
                    Some(MediaEvent::DataChannel { channel, .. }) => remote = Some(channel),
                    Some(MediaEvent::Track { track: MediaStreamTrack::Audio(track), .. }) => audio = Some(NativeAudioStream::new(track, 48000, 1)),
                    _ => {},
                } },
            }
        }
        let remote = remote.unwrap();
        let received = Arc::new(Notify::new());
        let notify = received.clone();
        remote.on_message(Some(Box::new(move |buffer| { if buffer.binary && buffer.data == b"native-local-roundtrip" { notify.notify_one(); } })));
        channel.send(b"native-local-roundtrip", true).unwrap();
        received.notified().await;
        let producer = tokio::spawn(async move {
            let mut frame = AudioFrame::new(48000, 1, 480);
            for block in 0..100 {
                for (index, sample) in frame.data.to_mut().iter_mut().enumerate() { *sample = (((block * 480 + index) as f64 * 440.0 * std::f64::consts::TAU / 48000.0).sin() * 8000.0) as i16; }
                source.capture_frame(&frame).await.unwrap();
            }
        });
        let mut audio = audio.unwrap();
        let mut decoded = 0;
        while decoded < 10 {
            let frame = audio.next().await.unwrap();
            assert_eq!(frame.sample_rate, 48000);
            assert_eq!(frame.num_channels, 1);
            if frame.data.iter().any(|sample| sample.unsigned_abs() > 500) { decoded += 1; }
        }
        producer.abort();
        let _ = producer.await;
        audio.close();
        remote.on_message(None);
        remote.close();
        channel.close();
        channel.on_state_change(None);
        alice.close();
        bob.close();
        assert!(matches!(alice.offer("bob", false).await, Err(MediaError::UnauthorizedPeer)));
    }).await.unwrap();
}

#[tokio::test]
async fn replaced_peers_invalidate_queued_callbacks_and_do_not_reuse_offer_epochs() {
    timeout(Duration::from_secs(15), async {
        let (mut alice, mut events) = MediaEngine::new_data_only("alice".into());
        let (mut bob, _) = MediaEngine::new_data_only("bob".into());
        alice.authorize_peers(["bob".into()]);
        bob.authorize_peers(["alice".into()]);
        alice
            .create_data_channel("bob", "fixture", DataChannelInit::default())
            .unwrap();
        let offer = alice.offer("bob", false).await.unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        let queued = events.recv().await.unwrap();
        assert!(queued.is_alive());
        let previous = alice.peer_lifetime("bob").unwrap();
        alice.disconnect_peer("bob");
        assert!(!previous.is_alive());
        assert!(!queued.is_alive());
        bob.disconnect_peer("alice");
        alice
            .create_data_channel("bob", "replacement", DataChannelInit::default())
            .unwrap();
        let replacement = alice.offer("bob", false).await.unwrap();
        let old: serde_json::Value = serde_json::from_str(&offer).unwrap();
        let new: serde_json::Value = serde_json::from_str(&replacement).unwrap();
        assert_ne!(old["epoch"], new["epoch"]);
        let mut stale: serde_json::Value = serde_json::from_str(&answer).unwrap();
        stale["sdp"] = serde_json::json!("must not be parsed");
        alice
            .receive_answer("bob", &stale.to_string())
            .await
            .unwrap();
        let answer = bob
            .receive_offer("alice", &replacement)
            .await
            .unwrap()
            .unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();
        let current = alice.peer_lifetime("bob").unwrap();
        assert!(current.is_alive());
        assert!(!previous.is_alive());
        alice.authorize_peers(Vec::new());
        assert!(!current.is_alive());
        alice.close();
        bob.close();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn video_subscription_restarts_on_the_existing_rtp_receiver_and_invalidates_old_frames() {
    use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
    use libwebrtc::video_source::{native::NativeVideoSource, VideoResolution};
    use zabor_native::video::{VideoDelivery, VideoReceiver};

    timeout(Duration::from_secs(20), async {
        let (mut alice, mut alice_events) = MediaEngine::new("alice".into());
        let (mut bob, mut bob_events) = MediaEngine::new("bob".into());
        alice.authorize_peers(["bob".into()]);
        bob.authorize_peers(["alice".into()]);
        let source = NativeVideoSource::new(VideoResolution { width: 160, height: 96 }, true);
        alice.set_video_with_quality(source.clone(), "low").unwrap();
        let offer = alice.offer("bob", false).await.unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();
        let (sender, mut frames) = tokio::sync::mpsc::channel::<VideoDelivery>(8);
        let sink = Arc::new(move |frame| { let _ = sender.try_send(frame); });
        let mut receiver = loop {
            tokio::select! {
                event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                event = bob_events.recv() => match event {
                    Some(MediaEvent::Ice { payload, .. }) => alice.receive_ice("bob", &payload).await.unwrap(),
                    Some(MediaEvent::Track { track: MediaStreamTrack::Video(track), lifetime, .. }) => break VideoReceiver::new(track, lifetime, sink),
                    _ => {},
                },
            }
        };
        let mut ticker = tokio::time::interval(Duration::from_millis(33));
        let mut first_lease = None;
        for _ in 0..3 {
            receiver.start();
            assert!(receiver.is_playing());
            let frame = loop {
                tokio::select! {
                    _ = ticker.tick() => { source.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    frame = frames.recv() => {
                        let frame = frame.unwrap();
                        if frame.lease.is_alive() { break frame; }
                    },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                }
            };
            assert_eq!((frame.frame.width, frame.frame.height), (160, 96));
            assert!(frame.lease.is_alive());
            receiver.stop();
            assert!(!receiver.is_playing());
            assert!(receiver.is_alive());
            assert!(!frame.lease.is_alive());
            first_lease.get_or_insert(frame.lease);
        }
        receiver.start();
        assert!(!first_lease.unwrap().is_alive());
        bob.disconnect_peer("alice");
        assert!(!receiver.is_alive());
        assert!(!receiver.is_playing());
        receiver.stop();
        receiver.start();
        assert!(!receiver.is_playing());
        alice.close();
        bob.close();
    }).await.unwrap();
}

#[tokio::test]
async fn mid_session_screen_share_renegotiation_delivers_video_both_ways_and_across_restarts() {
    use libwebrtc::audio_source::{native::NativeAudioSource, AudioSourceOptions};
    use libwebrtc::peer_connection::PeerConnectionState;
    use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
    use libwebrtc::video_source::{native::NativeVideoSource, VideoResolution};
    use zabor_native::video::{VideoDelivery, VideoReceiver};

    timeout(Duration::from_secs(30), async {
        let (mut alice, mut alice_events) = MediaEngine::new("alice".into());
        let (mut bob, mut bob_events) = MediaEngine::new("bob".into());
        alice.authorize_peers(["bob".into()]);
        bob.authorize_peers(["alice".into()]);
        alice.attach_audio_source(NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20)).unwrap();
        bob.attach_audio_source(NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20)).unwrap();

        let offer = alice.offer("bob", false).await.unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();

        let mut alice_connected = false;
        let mut bob_connected = false;
        while !alice_connected || !bob_connected {
            tokio::select! {
                event = alice_events.recv() => match event {
                    Some(MediaEvent::Ice { payload, .. }) => bob.receive_ice("alice", &payload).await.unwrap(),
                    Some(MediaEvent::Connection { state: PeerConnectionState::Connected, .. }) => alice_connected = true,
                    Some(MediaEvent::Track { track: MediaStreamTrack::Video(_), .. }) => panic!("unexpected video track on alice during voice-only connect"),
                    _ => {},
                },
                event = bob_events.recv() => match event {
                    Some(MediaEvent::Ice { payload, .. }) => alice.receive_ice("bob", &payload).await.unwrap(),
                    Some(MediaEvent::Connection { state: PeerConnectionState::Connected, .. }) => bob_connected = true,
                    Some(MediaEvent::Track { track: MediaStreamTrack::Video(_), .. }) => panic!("unexpected video track on bob during voice-only connect"),
                    _ => {},
                },
            }
        }

        let source_a1 = NativeVideoSource::new(VideoResolution { width: 160, height: 96 }, true);
        alice.set_video_with_quality(source_a1.clone(), "medium").unwrap();
        let offer = alice.offer_when_stable("bob").await.unwrap().unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();

        let (tx_b1, mut frames_b1) = tokio::sync::mpsc::channel::<VideoDelivery>(8);
        let sink_b1 = Arc::new(move |frame| { let _ = tx_b1.try_send(frame); });
        let mut recv_b1 = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_a1.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                    event = bob_events.recv() => match event {
                        Some(MediaEvent::Ice { payload, .. }) => alice.receive_ice("bob", &payload).await.unwrap(),
                        Some(MediaEvent::Track { track: MediaStreamTrack::Video(track), lifetime, .. }) => break VideoReceiver::new(track, lifetime, sink_b1),
                        _ => {},
                    },
                }
            }
        }).await.expect("bob must receive video track when alice starts sharing after voice connect");
        recv_b1.start();
        let frame = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_a1.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    frame = frames_b1.recv() => { let frame = frame.unwrap(); if frame.lease.is_alive() { break frame; } },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                }
            }
        }).await.expect("bob must decode video frame from alice");
        assert_eq!((frame.frame.width, frame.frame.height), (160, 96));

        let source_b = NativeVideoSource::new(VideoResolution { width: 160, height: 96 }, true);
        bob.set_video_with_quality(source_b.clone(), "low").unwrap();
        let offer = bob.offer_when_stable("alice").await.unwrap().unwrap();
        let answer = alice.receive_offer("bob", &offer).await.unwrap().unwrap();
        bob.receive_answer("alice", &answer).await.unwrap();

        let (tx_a, mut frames_a) = tokio::sync::mpsc::channel::<VideoDelivery>(8);
        let sink_a = Arc::new(move |frame| { let _ = tx_a.try_send(frame); });
        let mut recv_a = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_b.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                    event = alice_events.recv() => match event {
                        Some(MediaEvent::Ice { payload, .. }) => bob.receive_ice("alice", &payload).await.unwrap(),
                        Some(MediaEvent::Track { track: MediaStreamTrack::Video(track), lifetime, .. }) => break VideoReceiver::new(track, lifetime, sink_a),
                        _ => {},
                    },
                }
            }
        }).await.expect("alice must receive video track when bob starts sharing simultaneously");
        recv_a.start();
        let frame = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_b.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    frame = frames_a.recv() => { let frame = frame.unwrap(); if frame.lease.is_alive() { break frame; } },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                }
            }
        }).await.expect("alice must decode video frame from bob");
        assert_eq!((frame.frame.width, frame.frame.height), (160, 96));

        recv_b1.stop();
        alice.set_video(None).unwrap();
        let offer = alice.offer_when_stable("bob").await.unwrap().unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();

        let source_a2 = NativeVideoSource::new(VideoResolution { width: 160, height: 96 }, true);
        alice.set_video_with_quality(source_a2.clone(), "high").unwrap();
        let offer = alice.offer_when_stable("bob").await.unwrap().unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();

        let (tx_b2, mut frames_b2) = tokio::sync::mpsc::channel::<VideoDelivery>(8);
        let sink_b2 = Arc::new(move |frame| { let _ = tx_b2.try_send(frame); });
        let mut recv_b2 = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_a2.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                    event = bob_events.recv() => match event {
                        Some(MediaEvent::Ice { payload, .. }) => alice.receive_ice("bob", &payload).await.unwrap(),
                        Some(MediaEvent::Track { track: MediaStreamTrack::Video(track), lifetime, .. }) => break VideoReceiver::new(track, lifetime, sink_b2),
                        _ => {},
                    },
                }
            }
        }).await.expect("bob must receive video track after alice stops and restarts stream");
        recv_b2.start();
        let frame = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_a2.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    frame = frames_b2.recv() => { let frame = frame.unwrap(); if frame.lease.is_alive() { break frame; } },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                }
            }
        }).await.expect("bob must decode restarted video frame from alice");
        assert_eq!((frame.frame.width, frame.frame.height), (160, 96));

        recv_a.stop();
        recv_b2.stop();
        alice.close();
        bob.close();
    }).await.unwrap();
}

#[tokio::test]
async fn answerer_shares_first_and_late_joiner_offers_first_deliver_video_frames() {
    use libwebrtc::audio_source::{native::NativeAudioSource, AudioSourceOptions};
    use libwebrtc::peer_connection::PeerConnectionState;
    use libwebrtc::video_frame::{I420Buffer, VideoFrame, VideoRotation};
    use libwebrtc::video_source::{native::NativeVideoSource, VideoResolution};
    use zabor_native::video::{VideoDelivery, VideoReceiver};

    timeout(Duration::from_secs(30), async {
        let (mut alice, mut alice_events) = MediaEngine::new("alice".into());
        let (mut bob, mut bob_events) = MediaEngine::new("bob".into());
        alice.authorize_peers(["bob".into()]);
        bob.authorize_peers(["alice".into()]);
        alice.attach_audio_source(NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20)).unwrap();
        bob.attach_audio_source(NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20)).unwrap();

        let offer = alice.offer("bob", false).await.unwrap();
        let answer = bob.receive_offer("alice", &offer).await.unwrap().unwrap();
        alice.receive_answer("bob", &answer).await.unwrap();

        let mut alice_connected = false;
        let mut bob_connected = false;
        while !alice_connected || !bob_connected {
            tokio::select! {
                event = alice_events.recv() => match event {
                    Some(MediaEvent::Ice { payload, .. }) => bob.receive_ice("alice", &payload).await.unwrap(),
                    Some(MediaEvent::Connection { state: PeerConnectionState::Connected, .. }) => alice_connected = true,
                    Some(MediaEvent::Track { track: MediaStreamTrack::Video(_), .. }) => panic!("unexpected video track on alice"),
                    _ => {},
                },
                event = bob_events.recv() => match event {
                    Some(MediaEvent::Ice { payload, .. }) => alice.receive_ice("bob", &payload).await.unwrap(),
                    Some(MediaEvent::Connection { state: PeerConnectionState::Connected, .. }) => bob_connected = true,
                    Some(MediaEvent::Track { track: MediaStreamTrack::Video(_), .. }) => panic!("unexpected video track on bob"),
                    _ => {},
                },
            }
        }

        let source_bob = NativeVideoSource::new(VideoResolution { width: 160, height: 96 }, true);
        bob.set_video_with_quality(source_bob.clone(), "medium").unwrap();
        let offer = bob.offer_when_stable("alice").await.unwrap().unwrap();
        let answer = alice.receive_offer("bob", &offer).await.unwrap().unwrap();
        bob.receive_answer("alice", &answer).await.unwrap();

        let (tx, mut frames) = tokio::sync::mpsc::channel::<VideoDelivery>(8);
        let sink = Arc::new(move |frame| { let _ = tx.try_send(frame); });
        let mut recv = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_bob.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                    event = alice_events.recv() => match event {
                        Some(MediaEvent::Ice { payload, .. }) => bob.receive_ice("alice", &payload).await.unwrap(),
                        Some(MediaEvent::Track { track: MediaStreamTrack::Video(track), lifetime, .. }) => break VideoReceiver::new(track, lifetime, sink),
                        _ => {},
                    },
                }
            }
        }).await.expect("alice must receive video track when answerer bob shares first");
        recv.start();
        let frame = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_bob.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    frame = frames.recv() => { let frame = frame.unwrap(); if frame.lease.is_alive() { break frame; } },
                    event = bob_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { alice.receive_ice("bob", &payload).await.unwrap(); } },
                    event = alice_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { bob.receive_ice("alice", &payload).await.unwrap(); } },
                }
            }
        }).await.expect("alice must decode video frame from answerer bob");
        assert_eq!((frame.frame.width, frame.frame.height), (160, 96));
        recv.stop();
        alice.close();
        bob.close();

        let (mut streamer, mut streamer_events) = MediaEngine::new("streamer".into());
        let (mut joiner, mut joiner_events) = MediaEngine::new("joiner".into());
        streamer.authorize_peers(["joiner".into()]);
        joiner.authorize_peers(["streamer".into()]);
        streamer.attach_audio_source(NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20)).unwrap();
        joiner.attach_audio_source(NativeAudioSource::new(AudioSourceOptions { echo_cancellation: false, noise_suppression: false, auto_gain_control: false }, 48000, 1, 20)).unwrap();

        let source_late = NativeVideoSource::new(VideoResolution { width: 160, height: 96 }, true);
        streamer.set_video_with_quality(source_late.clone(), "medium").unwrap();

        let offer = joiner.offer("streamer", false).await.unwrap();
        let answer = streamer.receive_offer("joiner", &offer).await.unwrap().unwrap();
        joiner.receive_answer("streamer", &answer).await.unwrap();

        let (tx_late, mut frames_late) = tokio::sync::mpsc::channel::<VideoDelivery>(8);
        let sink_late = Arc::new(move |frame| { let _ = tx_late.try_send(frame); });
        let mut recv_late = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_late.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    event = streamer_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { joiner.receive_ice("streamer", &payload).await.unwrap(); } },
                    event = joiner_events.recv() => match event {
                        Some(MediaEvent::Ice { payload, .. }) => streamer.receive_ice("joiner", &payload).await.unwrap(),
                        Some(MediaEvent::Track { track: MediaStreamTrack::Video(track), lifetime, .. }) => break VideoReceiver::new(track, lifetime, sink_late),
                        _ => {},
                    },
                }
            }
        }).await.expect("late joiner offering first must receive video track from existing streamer");
        recv_late.start();
        let frame = timeout(Duration::from_secs(5), async {
            let mut ticker = tokio::time::interval(Duration::from_millis(33));
            loop {
                tokio::select! {
                    _ = ticker.tick() => { source_late.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, I420Buffer::new_black(160, 96))); },
                    frame = frames_late.recv() => { let frame = frame.unwrap(); if frame.lease.is_alive() { break frame; } },
                    event = streamer_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { joiner.receive_ice("streamer", &payload).await.unwrap(); } },
                    event = joiner_events.recv() => { if let Some(MediaEvent::Ice { payload, .. }) = event { streamer.receive_ice("joiner", &payload).await.unwrap(); } },
                }
            }
        }).await.expect("late joiner offering first must decode video frame from existing streamer");
        assert_eq!((frame.frame.width, frame.frame.height), (160, 96));
        recv_late.stop();
        streamer.close();
        joiner.close();
    }).await.unwrap();
}
