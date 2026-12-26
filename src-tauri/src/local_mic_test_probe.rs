use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use zabor_native::audio_mix::AudioControls;
use zabor_native::audio_runtime::SharedAudio;
use zabor_native::audio_settings::AudioSettings;
use zabor_native::mic_test::{MicTestIssue, MicTestSnapshot, MicTestStage, CLIP_SAMPLES};
use zabor_native::mic_test_ui::MicTestUi;

fn valid_clip(snapshot: &MicTestSnapshot, observed_recording: bool) -> bool {
    observed_recording
        && snapshot.stage == MicTestStage::Ready
        && snapshot.issue != Some(MicTestIssue::Failed)
        && snapshot.failure.is_none()
        && snapshot.stored_samples == CLIP_SAMPLES
        && snapshot.duration_seconds == 5.0
        && snapshot.peak_db.is_some()
}

pub async fn run() -> Result<Value, &'static str> {
    let settings = AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        echo_cancellation: false,
        ..AudioSettings::default()
    };
    let controls = Arc::new(AudioControls::new(settings));
    let stop = CancellationToken::new();
    let shared = SharedAudio::native(controls, stop.child_token());
    let worker = tokio::spawn(shared.clone().run());
    let mut ui = MicTestUi::new(shared.clone());
    let handle = tokio::runtime::Handle::current();
    let result = tokio::time::timeout(Duration::from_secs(45), async {
        ui.synchronize("owned-local-mic-test", true, true, true, &handle);
        if !ui.record(Instant::now(), &handle) {
            return Err("mic-test-record-not-admitted");
        }
        let mut observed_recording = false;
        let recorded = loop {
            let snapshot = ui.snapshot(Instant::now());
            observed_recording |= snapshot.stage == MicTestStage::Recording;
            if snapshot.issue == Some(MicTestIssue::Failed) || snapshot.failure.is_some() {
                return Err("mic-test-native-capture-failed");
            }
            if snapshot.stage == MicTestStage::Ready {
                break snapshot;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let playback_started = Instant::now();
        if !valid_clip(&recorded, observed_recording) {
            return Err("mic-test-native-clip-invalid");
        }
        if !recorded.playing && !ui.toggle_playback() {
            return Err("mic-test-native-playback-not-admitted");
        }
        let started = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snapshot = ui.snapshot(Instant::now());
                if !snapshot.playing || snapshot.failure.is_some() {
                    return Err("mic-test-native-playback-stopped");
                }
                if snapshot.position_seconds > 0.0 {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await;
        if !matches!(started, Ok(Ok(()))) {
            let snapshot = ui.snapshot(Instant::now());
            eprintln!("{}", json!({"state":"local-mic-test-playback-failed","playing":snapshot.playing,"positionSeconds":snapshot.position_seconds,"storedSamples":snapshot.stored_samples,"issue":format!("{:?}", snapshot.issue),"failure":format!("{:?}", snapshot.failure),"recordings":false,"networkPeers":0}));
            return Err("mic-test-native-playback-not-advancing");
        }
        let first_playback_advance_ms = playback_started.elapsed().as_millis();
        tokio::time::sleep(Duration::from_millis(250)).await;
        if !ui.toggle_playback() {
            return Err("mic-test-native-pause-not-admitted");
        }
        let paused = ui.snapshot(Instant::now());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let still_paused = ui.snapshot(Instant::now());
        if paused.playing
            || still_paused.playing
            || still_paused.position_seconds != paused.position_seconds
            || !ui.seek(2.5)
            || ui.snapshot(Instant::now()).position_seconds != 2.5
            || !ui.toggle_playback()
        {
            return Err("mic-test-native-pause-seek-failed");
        }
        let ended = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let snapshot = ui.snapshot(Instant::now());
                if snapshot.issue == Some(MicTestIssue::Failed) || snapshot.failure.is_some() {
                    return Err("mic-test-native-render-failed");
                }
                if !snapshot.playing {
                    return Ok(snapshot);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .map_err(|_| "mic-test-native-playback-timeout")??;
        if ended.position_seconds != ended.duration_seconds {
            return Err("mic-test-native-playback-incomplete");
        }
        Ok(json!({"state":"local-mic-test-probe-complete","storedSamples":recorded.stored_samples,"durationSeconds":recorded.duration_seconds,"peakDb":recorded.peak_db,"silent":recorded.issue==Some(MicTestIssue::Silent),"recordingStageObserved":observed_recording,"nativeAutoPlayback":recorded.playing,"playbackAdvanced":true,"firstPlaybackAdvanceMs":first_playback_advance_ms,"pauseStable":true,"seekSeconds":2.5,"playbackCompleted":true,"recordings":false,"networkPeers":0,"profiles":"none","neuralDsp":false,"scope":"original SharedAudio/NativeAudio/MicTestUi and default WASAPI devices; five-second RAM clip and local playback; no network, disk recording or React UI acceptance"}))
    })
    .await
    .map_err(|_| "mic-test-native-probe-timeout")
    .and_then(|result| result);
    ui.close();
    let cleared = shared.mic_test.snapshot(Instant::now());
    stop.cancel();
    let joined = worker.await.map_err(|_| "mic-test-audio-worker-failed");
    shared.reset();
    let sealed = shared.seal_cleanup().map_err(|_| "mic-test-cleanup-failed");
    let cleaned = tokio::time::timeout(Duration::from_secs(10), shared.wait_for_cleanup())
        .await
        .map_err(|_| "mic-test-cleanup-timeout")
        .and_then(|result| result.map_err(|_| "mic-test-cleanup-failed"));
    joined?;
    sealed?;
    cleaned?;
    if cleared.stored_samples != 0 || cleared.captured_samples != 0 || cleared.playing {
        return Err("mic-test-ram-clip-not-cleared");
    }
    if result.is_err() {
        eprintln!(
            "{}",
            json!({"state":"local-mic-test-probe-cleanup-complete","ramClipCleared":true,"cleanupComplete":true,"recordings":false,"networkPeers":0})
        );
    }
    result.map(|mut report| {
        report["ramClipCleared"] = json!(true);
        report["cleanupComplete"] = json!(true);
        report
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_requires_the_actual_five_second_native_clip_and_recording_stage() {
        let snapshot = MicTestSnapshot {
            stage: MicTestStage::Ready,
            stored_samples: CLIP_SAMPLES,
            duration_seconds: 5.0,
            peak_db: Some(-100),
            issue: Some(MicTestIssue::Silent),
            ..Default::default()
        };
        assert!(valid_clip(&snapshot, true));
        assert!(!valid_clip(&snapshot, false));
        for invalid in [
            MicTestSnapshot {
                stage: MicTestStage::Recording,
                ..snapshot
            },
            MicTestSnapshot {
                stored_samples: CLIP_SAMPLES - 1,
                ..snapshot
            },
            MicTestSnapshot {
                duration_seconds: 4.9,
                ..snapshot
            },
            MicTestSnapshot {
                peak_db: None,
                ..snapshot
            },
            MicTestSnapshot {
                issue: Some(MicTestIssue::Failed),
                ..snapshot
            },
        ] {
            assert!(!valid_clip(&invalid, true));
        }
    }
}
