use crate::audio_mix::{AudioLane, AudioLaneEvidence, AudioMixer, AudioOutputEvidence};
use crate::audio_runtime::{AudioCleanup, AudioCleanupError};
use crate::media::{MediaError, PeerLifetime};
use futures_util::StreamExt;
use libwebrtc::audio_stream::native::{NativeAudioStream, NativeAudioStreamOptions};
use libwebrtc::audio_track::RtcAudioTrack;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

struct Subscription {
    id: String,
    lane: Arc<AudioLane>,
    mixer: Arc<AudioMixer>,
    stop: CancellationToken,
    task: tokio::task::AbortHandle,
    stream: bool,
}

struct LaneRetirement(Arc<AudioLane>);

impl Drop for LaneRetirement {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.stop.cancel();
        self.mixer.remove_lane(&self.id, &self.lane);
        self.task.abort();
    }
}

pub struct AudioPlayback {
    mixer: Arc<AudioMixer>,
    subscriptions: BTreeMap<(String, String), Subscription>,
    stream_volumes: BTreeMap<String, (PeerLifetime, u16)>,
    cleanup: Arc<AudioCleanup>,
}

impl AudioPlayback {
    pub fn new(mixer: Arc<AudioMixer>) -> Self {
        Self::with_cleanup(mixer, Arc::new(AudioCleanup::default()))
    }

    pub(crate) fn with_cleanup(mixer: Arc<AudioMixer>, cleanup: Arc<AudioCleanup>) -> Self {
        Self {
            mixer,
            subscriptions: BTreeMap::new(),
            stream_volumes: BTreeMap::new(),
            cleanup,
        }
    }
    pub fn attach(
        &mut self,
        peer: &str,
        track: RtcAudioTrack,
        lifetime: PeerLifetime,
        stream: bool,
    ) -> Result<(), MediaError> {
        let prepared = self
            .cleanup
            .prepare_task()
            .map_err(|_| MediaError::Backend)?;
        let retirement = self
            .cleanup
            .prepare_task()
            .map_err(|_| MediaError::Backend)?;
        self.retain_alive();
        if !lifetime.is_alive() {
            return Err(MediaError::UnauthorizedPeer);
        }
        let key = (peer.to_owned(), track.id());
        if stream {
            self.subscriptions
                .retain(|(id, _), subscription| id != peer || !subscription.stream);
        }
        if self.subscriptions.len() >= 128 && !self.subscriptions.contains_key(&key) {
            return Err(MediaError::Backend);
        }
        self.subscriptions.remove(&key);
        let id = serde_json::to_string(&key).map_err(|_| MediaError::Backend)?;
        let lane = self
            .mixer
            .add(id.clone(), peer, lifetime.clone(), stream)
            .ok_or(MediaError::Backend)?;
        if stream {
            if let Some((owner, volume)) = self.stream_volumes.get(peer).filter(|(owner, _)| owner.is_same(&lifetime)) {
                if !lane.set_stream_volume(owner, *volume) {
                    self.mixer.remove_lane(&id, &lane);
                    return Err(MediaError::Backend);
                }
            }
        }
        let mut audio = retirement.hold(NativeAudioStream::with_options(
            track,
            48000,
            if stream { 2 } else { 1 },
            NativeAudioStreamOptions {
                queue_size_frames: Some(if stream { 4 } else { 1 }),
            },
        ));
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let output = lane.clone();
        let retired = LaneRetirement(output.clone());
        let task = prepared.spawn(stop.clone(), async move {
            let _retired = retired;
            let mut tick = tokio::time::interval(Duration::from_millis(50));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = lifetime.cancelled() => break,
                    _ = tick.tick() => { if !lifetime.is_alive() { break; } },
                    frame = audio.next() => {
                        let Some(frame) = frame else { break; };
                        if !lifetime.is_alive() || cancel.is_cancelled() { break; }
                        let channels = if stream { 2 } else { 1 };
                        if frame.sample_rate == 48000 && frame.num_channels == channels && frame.samples_per_channel as usize * channels as usize == frame.data.len() {
                            output.decoded(&frame.data);
                            if stream { output.push_stereo(&frame.data); } else { output.push(&frame.data); }
                        }
                    }
                }
            }
        });
        self.subscriptions.insert(
            key,
            Subscription {
                id,
                lane,
                mixer: self.mixer.clone(),
                stop,
                task,
                stream,
            },
        );
        Ok(())
    }
    pub fn retain_alive(&mut self) {
        self.stream_volumes.retain(|_, (lifetime, _)| lifetime.is_alive());
        self.subscriptions.retain(|_, subscription| {
            !subscription.task.is_finished() && subscription.lane.is_active()
        });
    }
    pub fn clear(&mut self) {
        self.subscriptions.clear();
        self.stream_volumes.clear();
    }
    #[cfg(any(windows, test))]
    pub(crate) fn set_stream_volume(&mut self, peer: &str, lifetime: &PeerLifetime, volume: u16) -> Result<(), MediaError> {
        if volume > 200 || !lifetime.is_alive() { return Err(MediaError::UnauthorizedPeer); }
        self.retain_alive();
        if self.stream_volumes.len() >= 128 && !self.stream_volumes.contains_key(peer) { return Err(MediaError::Backend); }
        for ((id, _), subscription) in &self.subscriptions {
            if id == peer && subscription.stream && subscription.lane.belongs_to(lifetime) && !subscription.lane.set_stream_volume(lifetime, volume) {
                return Err(MediaError::UnauthorizedPeer);
            }
        }
        self.stream_volumes.insert(peer.to_owned(), (lifetime.clone(), volume));
        Ok(())
    }
    pub(crate) fn remove_stream(&mut self, peer: &str) {
        self.subscriptions
            .retain(|(id, _), subscription| id != peer || !subscription.stream);
    }
    pub fn subscription_count(&self) -> usize {
        self.subscriptions.len()
    }

    pub(crate) fn voice_evidence(
        &self,
        peer: &str,
        lifetime: &PeerLifetime,
    ) -> Option<AudioLaneEvidence> {
        let lanes = self
            .subscriptions
            .iter()
            .filter(|((id, _), subscription)| id == peer && !subscription.stream)
            .filter_map(|(_, subscription)| subscription.lane.evidence(lifetime))
            .collect::<Vec<_>>();
        if lanes.len() != 1 {
            return None;
        }
        lanes.into_iter().next()
    }

    pub(crate) fn output_evidence(&self) -> AudioOutputEvidence {
        self.mixer.output_evidence()
    }

    pub async fn wait_for_cleanup(&self) -> Result<(), AudioCleanupError> {
        self.cleanup.wait().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_mix::AudioControls;
    use crate::audio_runtime::{SharedAudio, SharedAudioDevice};
    use crate::audio_settings::AudioSettings;
    use crate::media::MediaEngine;
    use crate::microphone::audio_source;
    use libwebrtc::data_channel::DataChannelInit;
    use libwebrtc::peer_connection_factory::native::PeerConnectionFactoryExt;
    use libwebrtc::peer_connection_factory::PeerConnectionFactory;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    struct Device;

    impl SharedAudioDevice for Device {
        fn failed(&self) -> bool {
            false
        }

        fn cancel(&self) {}

        fn finish_shutdown(&self) -> Result<(), AudioCleanupError> {
            Ok(())
        }
    }

    fn peer() -> (MediaEngine, PeerLifetime) {
        let (mut engine, _) = MediaEngine::new_data_only("local".into());
        engine.authorize_peers(["remote".into()]);
        engine
            .create_data_channel(
                "remote",
                "playback-cleanup-fixture",
                DataChannelInit::default(),
            )
            .unwrap();
        let lifetime = engine.peer_lifetime("remote").unwrap();
        (engine, lifetime)
    }

    #[test]
    fn decoded_mixed_and_device_receipts_are_distinct_and_old_lanes_cannot_supply_replacement_evidence(
    ) {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = AudioMixer::new(controls.clone());
        let (mut engine, lifetime) = peer();
        let lane = mixer
            .add("voice".into(), "remote", lifetime.clone(), false)
            .unwrap();
        lane.decoded(&[0, 8192, 0, -8192]);
        lane.push(&[0, 8192, 0, -8192]);
        assert_eq!(
            lane.evidence(&lifetime).unwrap(),
            AudioLaneEvidence {
                decoded_samples: 4,
                decoded_nonzero_samples: 2,
                mixed_samples: 0
            }
        );
        let mut output = [0.0; 8];
        mixer.render(&mut output);
        assert_eq!(lane.evidence(&lifetime).unwrap().mixed_samples, 4);
        assert_eq!(mixer.output_evidence(), AudioOutputEvidence::default());
        mixer.device_submitted(&output);
        assert_eq!(
            mixer.output_evidence(),
            AudioOutputEvidence {
                submitted_frames: 4,
                submitted_nonzero_frames: 2
            }
        );
        controls.set_user_state(true, true);
        lane.decoded(&[8192; 4]);
        lane.push(&[8192; 4]);
        mixer.render_pcm(&mut output);
        assert_eq!(output, [0.0; 8]);
        assert_eq!(lane.evidence(&lifetime).unwrap().decoded_samples, 8);
        assert_eq!(lane.evidence(&lifetime).unwrap().mixed_samples, 4);
        engine.disconnect_peer("remote");
        assert!(lane.evidence(&lifetime).is_none());
        engine
            .create_data_channel("remote", "replacement-evidence", Default::default())
            .unwrap();
        let replacement = engine.peer_lifetime("remote").unwrap();
        let fresh = mixer
            .add("voice".into(), "remote", replacement.clone(), false)
            .unwrap();
        lane.decoded(&[8192; 4]);
        assert!(lane.evidence(&replacement).is_none());
        assert!(fresh.evidence(&lifetime).is_none());
        assert_eq!(
            fresh.evidence(&replacement).unwrap(),
            AudioLaneEvidence::default()
        );
        engine.close();
    }

    #[test]
    fn ultra_voice_discards_only_backlog_older_than_two_frames_on_a_low_period_device() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = AudioMixer::new(controls.clone());
        let (mut engine, lifetime) = peer();
        let voice = mixer.add("voice".into(), "remote", lifetime, false).unwrap();
        for value in [1024, 2048, 3072] {
            voice.push(&[value; 480]);
        }
        assert!(controls.apply_settings(AudioSettings {
            ultra_low_latency: true,
            ..AudioSettings::default()
        }));
        let mut output = [0.0; 960];
        for value in [0.0625, 0.09375, 0.0] {
            mixer.render_pcm(&mut output);
            assert_eq!(output, [value; 960]);
        }
        engine.close();
    }

    #[tokio::test]
    async fn stream_route_audio_replaces_only_the_same_peers_stream_lane_and_keeps_voice() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = Arc::new(AudioMixer::new(controls));
        let (engine, lifetime) = peer();
        let factory = PeerConnectionFactory::default();
        let voice = factory.create_audio_track("voice-fixture", audio_source());
        let first = factory.create_audio_track("stream-p2p-fixture", audio_source());
        let second = factory.create_audio_track("stream-sfu-fixture", audio_source());
        let mut playback = AudioPlayback::new(mixer);
        playback
            .attach("remote", voice, lifetime.clone(), false)
            .unwrap();
        playback
            .attach("remote", first, lifetime.clone(), true)
            .unwrap();
        playback
            .attach("remote", second, lifetime.clone(), true)
            .unwrap();
        assert_eq!(playback.subscription_count(), 2);
        assert!(playback
            .subscriptions
            .contains_key(&("remote".into(), "voice-fixture".into())));
        assert!(playback
            .subscriptions
            .contains_key(&("remote".into(), "stream-sfu-fixture".into())));
        assert!(!playback
            .subscriptions
            .contains_key(&("remote".into(), "stream-p2p-fixture".into())));
        assert!(lifetime.is_alive());
        playback.clear();
        playback.wait_for_cleanup().await.unwrap();
        drop(engine);
    }

    #[test]
    fn stream_volume_is_independent_of_voice_gain_and_keeps_focus_deafen_clipping_and_lifetime_guards() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = AudioMixer::new(controls.clone());
        let (mut engine, lifetime) = peer();
        let voice = mixer.add("voice".into(), "remote", lifetime.clone(), false).unwrap();
        let stream = mixer.add("stream".into(), "remote", lifetime.clone(), true).unwrap();
        mixer.focus(Some("remote".into()));
        let settings = AudioSettings::default().with_peer_volume("remote", 50.0).unwrap();
        mixer.update_gains(&settings);
        assert!(stream.set_stream_volume(&lifetime, 200));
        assert!(!voice.set_stream_volume(&lifetime, 200));
        let mut output = [0.0; 4];
        voice.push(&[8192; 2]); stream.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output);
        assert_eq!(output, [0.625; 4]);
        assert!(stream.set_stream_volume(&lifetime, 0));
        voice.push(&[8192; 2]); stream.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.125; 4]);
        assert!(!stream.set_stream_volume(&lifetime, 201));
        assert!(stream.set_stream_volume(&lifetime, 200));
        mixer.focus(None); stream.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.0; 4]);
        mixer.focus(Some("remote".into()));
        let mut settings = settings;
        settings.output_volume = 50.0;
        mixer.update_gains(&settings);
        stream.push_stereo(&[8192; 4]); mixer.render_pcm(&mut output);
        assert_eq!(output, [0.25; 4]);
        mixer.update_gains(&AudioSettings::default());
        stream.push_stereo(&[30000, -15000, 25000, -12500]); mixer.render_pcm(&mut output);
        assert!(0.85 < output[2] && output[2] < output[0] && output[0] < 0.995);
        assert_eq!(output[1], output[0] * -0.5);
        assert_eq!(output[3], output[2] * -0.5);
        controls.set_user_state(false, true); stream.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.0; 4]);
        engine.disconnect_peer("remote");
        assert!(!stream.set_stream_volume(&lifetime, 100));
        engine.close();
    }

    #[tokio::test]
    async fn stream_volume_survives_same_lifetime_route_attach_but_not_replacement_or_clear() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = Arc::new(AudioMixer::new(controls));
        let (mut engine, lifetime) = peer();
        let factory = PeerConnectionFactory::default();
        let mut playback = AudioPlayback::new(mixer.clone());
        playback.set_stream_volume("remote", &lifetime, 25).unwrap();
        playback.attach("remote", factory.create_audio_track("stream-1", audio_source()), lifetime.clone(), true).unwrap();
        mixer.focus(Some("remote".into()));
        let mut output = [0.0; 4];
        playback.subscriptions[&("remote".into(), "stream-1".into())].lane.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.0625; 4]);
        playback.attach("remote", factory.create_audio_track("stream-2", audio_source()), lifetime.clone(), true).unwrap();
        playback.subscriptions[&("remote".into(), "stream-2".into())].lane.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.0625; 4]);
        engine.disconnect_peer("remote");
        engine.create_data_channel("remote", "replacement-volume", Default::default()).unwrap();
        let next = engine.peer_lifetime("remote").unwrap();
        playback.attach("remote", factory.create_audio_track("stream-3", audio_source()), next.clone(), true).unwrap();
        assert!(playback.set_stream_volume("remote", &lifetime, 200).is_err());
        playback.subscriptions[&("remote".into(), "stream-3".into())].lane.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.25; 4]);
        playback.set_stream_volume("remote", &next, 0).unwrap();
        playback.clear(); assert!(playback.stream_volumes.is_empty());
        playback.wait_for_cleanup().await.unwrap(); engine.close();
    }

    struct HeldDrop {
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
        finished: Arc<AtomicBool>,
    }

    #[tokio::test]
    async fn configuring_new_stream_route_never_changes_a_live_previous_route_and_applies_on_exact_attach() {
        let mixer = Arc::new(AudioMixer::new(Arc::new(AudioControls::new(AudioSettings::default()))));
        let (mut first_engine, first) = peer(); let (mut next_engine, next) = peer();
        let factory = PeerConnectionFactory::default(); let mut playback = AudioPlayback::new(mixer.clone());
        playback.attach("remote", factory.create_audio_track("previous-route", audio_source()), first.clone(), true).unwrap();
        playback.set_stream_volume("remote", &first, 50).unwrap();
        playback.set_stream_volume("remote", &next, 25).unwrap();
        mixer.focus(Some("remote".into())); let mut output = [0.0; 4];
        playback.subscriptions[&("remote".into(), "previous-route".into())].lane.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.125; 4]);
        playback.attach("remote", factory.create_audio_track("next-route", audio_source()), next, true).unwrap();
        playback.subscriptions[&("remote".into(), "next-route".into())].lane.push_stereo(&[8192; 4]);
        mixer.render_pcm(&mut output); assert_eq!(output, [0.0625; 4]);
        playback.clear(); playback.wait_for_cleanup().await.unwrap(); first_engine.close(); next_engine.close();
    }

    #[tokio::test]
    async fn playback_worker_exit_retires_only_original_lane_before_subscription_is_removed() {
        for mode in ["normal", "panic", "unexpected-abort"] {
            let cleanup = Arc::new(AudioCleanup::default());
            let controls = Arc::new(AudioControls::new(AudioSettings::default()));
            let mixer = Arc::new(AudioMixer::new(controls));
            let (mut engine, lifetime) = peer();
            let lane = mixer
                .add("retired".into(), "remote", lifetime.clone(), true)
                .unwrap();
            let fresh = mixer
                .add("fresh".into(), "remote", lifetime.clone(), false)
                .unwrap();
            let retired = LaneRetirement(lane.clone());
            let stop = CancellationToken::new();
            let (started, ready) = tokio::sync::oneshot::channel();
            let task = cleanup
                .prepare_task()
                .unwrap()
                .spawn(stop.clone(), async move {
                    let _retired = retired;
                    started.send(()).unwrap();
                    match mode {
                        "normal" => {}
                        "panic" => panic!("Expected original playback worker panic"),
                        _ => std::future::pending::<()>().await,
                    }
                });
            let subscription = Subscription {
                id: "retired".into(),
                lane: lane.clone(),
                mixer: mixer.clone(),
                stop,
                task,
                stream: true,
            };
            ready.await.unwrap();
            if mode == "unexpected-abort" {
                subscription.task.abort();
            }
            let result = tokio::time::timeout(Duration::from_secs(2), cleanup.wait())
                .await
                .unwrap();
            assert_eq!(result.is_err(), mode != "normal");
            assert!(!lane.is_active());
            assert!(fresh.is_active());
            assert!(lifetime.is_alive());
            drop(subscription);
            assert_eq!(cleanup.wait().await.is_err(), result.is_err());
            engine.close();
        }
    }

    impl Drop for HeldDrop {
        fn drop(&mut self) {
            self.entered.send(()).unwrap();
            self.release.recv_timeout(Duration::from_secs(3)).unwrap();
            self.finished.store(true, Ordering::Release);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn subscription_cleanup_keeps_replacement_lane_voice_and_monitor_unchanged_while_task_drop_is_held(
    ) {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let shared =
            SharedAudio::<Device>::new(controls.clone(), CancellationToken::new(), |_, _, _| {
                Box::pin(async { panic!("Playback fixture must not start physical audio") })
            });
        let cleanup = shared.cleanup_tracker();
        let mixer = Arc::new(AudioMixer::new(controls.clone()));
        let (mut engine, lifetime) = peer();
        let lane = mixer
            .add("lane".into(), "remote", lifetime.clone(), false)
            .unwrap();
        let stop = CancellationToken::new();
        let started = Arc::new(tokio::sync::Semaphore::new(0));
        let task_started = started.clone();
        let (drop_entered, drop_waiting) = std::sync::mpsc::channel();
        let (drop_release, drop_blocked) = std::sync::mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let probe = HeldDrop {
            entered: drop_entered,
            release: drop_blocked,
            finished: finished.clone(),
        };
        let task = cleanup
            .spawn_task(stop.clone(), async move {
                let _probe = probe;
                task_started.add_permits(1);
                std::future::pending::<()>().await;
            })
            .unwrap();
        let subscription = Subscription {
            id: "lane".into(),
            lane: lane.clone(),
            mixer: mixer.clone(),
            stop: stop.clone(),
            task,
            stream: false,
        };
        started.acquire().await.unwrap().forget();
        let fresh = mixer
            .add("lane".into(), "remote", lifetime.clone(), false)
            .unwrap();
        let monitor = shared.monitor(true);
        let generation = shared.demand.reserve().unwrap();
        assert!(shared.demand.activate(generation));
        controls.speaking.store(true, Ordering::Release);
        controls
            .mic_db
            .store((-17.0_f32).to_bits(), Ordering::Release);
        let epoch = controls.capture_epoch.load(Ordering::Acquire);
        let snapshot = shared.mic_test.snapshot(Instant::now());
        fresh.push(&[8192; 480]);
        drop(subscription);
        tokio::task::spawn_blocking(move || drop_waiting.recv_timeout(Duration::from_secs(1)))
            .await
            .unwrap()
            .unwrap();
        assert!(stop.is_cancelled());
        assert!(!lane.is_active());
        assert!(fresh.is_active());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), shared.wait_for_cleanup())
                .await
                .is_err()
        );
        assert!(!finished.load(Ordering::Acquire));
        let mut pcm = [0.0; 960];
        mixer.render_pcm(&mut pcm);
        assert!(pcm.iter().any(|sample| *sample != 0.0));
        drop_release.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), shared.wait_for_cleanup())
            .await
            .unwrap()
            .unwrap();
        assert!(finished.load(Ordering::Acquire));
        assert!(fresh.is_active());
        assert!(lifetime.is_alive());
        assert_eq!(shared.demand.active(), generation);
        assert!(shared.demand.is_reserved(generation));
        assert!(monitor.is_current());
        assert_eq!(shared.mic_test.snapshot(Instant::now()), snapshot);
        assert!(controls.speaking.load(Ordering::Acquire));
        assert_eq!(
            f32::from_bits(controls.mic_db.load(Ordering::Acquire)),
            -17.0
        );
        assert_eq!(controls.capture_epoch.load(Ordering::Acquire), epoch);
        engine.close();
        println!("playback cleanup held_task_drop=true original_lane_only=true fresh_lane_voice_monitor_unchanged=true shared_drain_waited=true peer_ticket_unchanged=true physical_audio=false");
    }

    #[tokio::test]
    async fn sealed_shared_playback_rejects_attachment_before_replacing_existing_native_stream_or_lane(
    ) {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let shared =
            SharedAudio::<Device>::new(controls.clone(), CancellationToken::new(), |_, _, _| {
                Box::pin(async { panic!("Sealed playback fixture must not start physical audio") })
            });
        let mixer = Arc::new(AudioMixer::new(controls.clone()));
        let factory = PeerConnectionFactory::default();
        let source = audio_source();
        let track = factory.create_audio_track("sealed-playback", source.clone());
        let (mut engine, lifetime) = peer();
        let mut playback = AudioPlayback::with_cleanup(mixer, shared.cleanup_tracker());
        playback
            .attach("remote", track.clone(), lifetime.clone(), false)
            .unwrap();
        let lane = playback.subscriptions.values().next().unwrap().lane.clone();
        let stop = playback.subscriptions.values().next().unwrap().stop.clone();
        let monitor = shared.monitor(true);
        let generation = shared.demand.reserve().unwrap();
        assert!(shared.demand.activate(generation));
        controls.speaking.store(true, Ordering::Release);
        controls
            .mic_db
            .store((-17.0_f32).to_bits(), Ordering::Release);
        let epoch = controls.capture_epoch.load(Ordering::Acquire);
        let snapshot = shared.mic_test.snapshot(Instant::now());
        shared.seal_cleanup().unwrap();
        shared.seal_cleanup().unwrap();
        assert_eq!(
            playback.attach("remote", track.clone(), lifetime.clone(), false),
            Err(MediaError::Backend)
        );
        assert_eq!(playback.subscription_count(), 1);
        assert!(Arc::ptr_eq(
            &playback.subscriptions.values().next().unwrap().lane,
            &lane
        ));
        assert!(lane.is_active());
        assert!(!stop.is_cancelled());
        assert!(lifetime.is_alive());
        assert_eq!(shared.demand.active(), generation);
        assert!(shared.demand.is_reserved(generation));
        assert!(monitor.is_current());
        assert_eq!(shared.mic_test.snapshot(Instant::now()), snapshot);
        assert!(controls.speaking.load(Ordering::Acquire));
        assert_eq!(
            f32::from_bits(controls.mic_db.load(Ordering::Acquire)),
            -17.0
        );
        assert_eq!(controls.capture_epoch.load(Ordering::Acquire), epoch);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), shared.wait_for_cleanup())
                .await
                .is_err()
        );
        playback.clear();
        tokio::time::timeout(Duration::from_secs(2), shared.wait_for_cleanup())
            .await
            .unwrap()
            .unwrap();
        assert!(stop.is_cancelled());
        assert!(!lane.is_active());
        assert_eq!(
            playback.attach("remote", track.clone(), lifetime.clone(), false),
            Err(MediaError::Backend)
        );
        assert_eq!(playback.subscription_count(), 0);
        assert!(shared.wait_for_cleanup().await.is_ok());
        engine.close();
        println!("audio admission playback=true sealed_before_attach=true old_stream_lane_untouched=true voice_monitor_status_unchanged=true admitted_clear_join_waited=true late_attach_rejected=true physical_audio=false");
    }

    #[tokio::test]
    async fn actual_native_stream_tasks_are_joined_after_replacement_clear_peer_retention_and_playback_drop(
    ) {
        for mode in ["replace", "clear", "peer-retain", "drop"] {
            let controls = Arc::new(AudioControls::new(AudioSettings::default()));
            let shared = SharedAudio::<Device>::new(
                controls.clone(),
                CancellationToken::new(),
                |_, _, _| {
                    Box::pin(async {
                        panic!("Native stream fixture must not start physical audio")
                    })
                },
            );
            let mixer = Arc::new(AudioMixer::new(controls));
            let factory = PeerConnectionFactory::default();
            let source = audio_source();
            let track = factory.create_audio_track("playback-cleanup", source.clone());
            let (mut engine, lifetime) = peer();
            let mut playback = AudioPlayback::with_cleanup(mixer.clone(), shared.cleanup_tracker());
            playback
                .attach("remote", track.clone(), lifetime.clone(), false)
                .unwrap();
            assert_eq!(playback.subscription_count(), 1);
            if mode == "replace" {
                playback
                    .attach("remote", track.clone(), lifetime.clone(), false)
                    .unwrap();
                assert_eq!(playback.subscription_count(), 1);
                assert!(tokio::time::timeout(
                    Duration::from_millis(30),
                    playback.wait_for_cleanup()
                )
                .await
                .is_err());
                assert!(lifetime.is_alive());
                playback.clear();
            } else if mode == "peer-retain" {
                engine.disconnect_peer("remote");
                assert!(!lifetime.is_alive());
                playback.retain_alive();
            } else if mode == "clear" {
                playback.clear();
            }
            if mode != "drop" {
                assert_eq!(playback.subscription_count(), 0);
                tokio::time::timeout(Duration::from_secs(2), playback.wait_for_cleanup())
                    .await
                    .unwrap()
                    .unwrap();
            }
            drop(playback);
            tokio::time::timeout(Duration::from_secs(2), shared.wait_for_cleanup())
                .await
                .unwrap()
                .unwrap();
            assert!(shared.wait_for_cleanup().await.is_ok());
            let mut pcm = [1.0; 960];
            mixer.render_pcm(&mut pcm);
            assert_eq!(pcm, [0.0; 960]);
            assert_eq!(track.id(), "playback-cleanup");
            drop(track);
            drop(source);
            engine.close();
            println!("playback cleanup native_stream=true detach={mode} observed_task_join=true external_track_source_retained=true shared_drain_waited=true last_arc_bounds=false physical_audio=false");
        }
    }
}
