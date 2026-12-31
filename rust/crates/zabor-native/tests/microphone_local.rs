#![cfg(feature = "native-media")]

use futures_util::StreamExt;
use libwebrtc::audio_stream::native::NativeAudioStream;
use libwebrtc::peer_connection_factory::{native::PeerConnectionFactoryExt, PeerConnectionFactory};
use std::sync::{atomic::Ordering, Arc};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use zabor_native::audio_mix::{AudioControls, AudioMixer};
use zabor_native::audio_settings::AudioSettings;
use zabor_native::microphone::{audio_source, MicProcessor, MicSubmission};

fn processor(settings: AudioSettings) -> (Arc<AudioControls>, Arc<AudioMixer>, MicProcessor) {
    let controls = Arc::new(AudioControls::new(settings));
    let mixer = Arc::new(AudioMixer::new(controls.clone()));
    let processor = MicProcessor::new(controls.clone(), mixer.clone()).unwrap();
    (controls, mixer, processor)
}

#[test]
fn raw_mono_stereo_gain_and_ultra_low_latency_keep_the_reference_branches() {
    let (controls, _, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    });
    let mono = mic.process(&[0.1; 480], 1, false);
    assert!(mono.iter().all(|sample| sample.abs_diff(3277) <= 1));
    let stereo: Vec<f32> = (0..480).flat_map(|_| [0.0, 0.2]).collect();
    assert_eq!(mic.process(&stereo, 2, false), mono);
    let settings = AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        input_volume: 50.0,
        ..AudioSettings::default()
    };
    assert!(controls.apply_settings(settings));
    assert!(mic
        .process(&[0.1; 480], 1, false)
        .iter()
        .all(|sample| sample.abs_diff(1638) <= 1));
    controls.apply_settings(AudioSettings {
        ultra_low_latency: true,
        input_volume: 100.0,
        ..AudioSettings::default()
    });
    let tone: Vec<f32> = (0..480)
        .map(|i| 0.25 * (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin())
        .collect();
    let _ = mic.process(&tone, 1, false);
    let ull_ac = mic.process(&tone, 1, false);
    let peak = ull_ac.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
    assert!(peak > 6000, "expected ULL 1kHz passband peak > 6000, got {peak}");
    controls.apply_settings(AudioSettings {
        ultra_low_latency: true,
        input_volume: 0.0,
        ..AudioSettings::default()
    });
    assert!(mic.process(&tone, 1, false).iter().all(|&s| s == 0));
    assert!(!controls.processor_failed.load(Ordering::Acquire));
}

#[test]
fn invalid_device_frames_fail_closed_and_a_discontinuity_resets_the_failure() {
    let (controls, _, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    });
    for (samples, channels) in [
        (vec![f32::NAN; 480], 1),
        (vec![0.1; 479], 1),
        (vec![0.1; 480], 0),
    ] {
        assert_eq!(mic.process(&samples, channels, false), [0; 480]);
        assert!(controls.processor_failed.load(Ordering::Acquire));
        assert_eq!(mic.process(&[0.1; 480], 1, false), [0; 480]);
        assert!(mic
            .process(&[0.1; 480], 1, true)
            .iter()
            .any(|sample| *sample != 0));
        assert!(!controls.processor_failed.load(Ordering::Acquire));
    }
}

#[test]
fn user_and_server_restrictions_independently_silence_the_capture_path() {
    let (controls, _, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    });
    for state in [(true, false), (false, true), (true, true)] {
        controls.set_user_state(state.0, state.1);
        assert_eq!(mic.process(&[0.2; 480], 1, false), [0; 480]);
        assert!(!controls.speaking.load(Ordering::Acquire));
        assert_eq!(
            f32::from_bits(controls.mic_db.load(Ordering::Acquire)),
            -100.0
        );
    }
    controls.set_user_state(false, false);
    controls.set_server_state(true, false);
    assert_eq!(mic.process(&[0.2; 480], 1, false), [0; 480]);
    controls.set_user_state(false, false);
    assert!(controls.effectively_muted());
    controls.set_server_state(false, true);
    assert_eq!(mic.process(&[0.2; 480], 1, false), [0; 480]);
    controls.set_server_state(false, false);
    assert!(mic
        .process(&[0.2; 480], 1, false)
        .iter()
        .any(|sample| *sample != 0));
}

#[test]
fn google_vad_drives_speaking_with_150ms_hangover_and_clears_immediately_on_mute() {
    let (controls, _, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    });
    let mut detected = false;
    for block in 0..20 {
        let voice: [f32; 480] = std::array::from_fn(|index| {
            let t = (block * 480 + index) as f64 / 48_000.0;
            ((t * std::f64::consts::TAU * 160.0).sin() * 0.10
                + (t * std::f64::consts::TAU * 720.0).sin() * 0.04) as f32
        });
        let _ = mic.process(&voice, 1, false);
        if controls.speaking.load(Ordering::Acquire) {
            detected = true;
        }
    }
    assert!(detected, "Google VAD must detect voiced speech");
    let mut held_frames = 0_u32;
    for _ in 0..40 {
        let _ = mic.process(&[0.0; 480], 1, false);
        if !controls.speaking.load(Ordering::Acquire) {
            break;
        }
        held_frames += 1;
    }
    let mut detector = zabor_native::voice_activity::VoiceActivity::default();
    for block in 0..20 {
        let voice: [f32; 480] = std::array::from_fn(|index| {
            let t = (block * 480 + index) as f64 / 48_000.0;
            ((t * std::f64::consts::TAU * 160.0).sin() * 0.10
                + (t * std::f64::consts::TAU * 720.0).sin() * 0.04) as f32
        });
        let _ = detector.process(&voice);
    }
    let mut expected_held = 0_u32;
    for _ in 0..40 {
        if !detector.process(&[0.0; 480]) {
            break;
        }
        expected_held += 1;
    }
    assert_eq!(
        held_frames, expected_held,
        "MicProcessor speaking hold must match raw Google VAD hangover exactly without extra delay"
    );
    assert!(
        held_frames >= 15,
        "Google VAD hangover must be at least 150ms, got {held_frames} frames"
    );
    for block in 0..10 {
        let voice: [f32; 480] = std::array::from_fn(|index| {
            let t = (block * 480 + index) as f64 / 48_000.0;
            ((t * std::f64::consts::TAU * 160.0).sin() * 0.10
                + (t * std::f64::consts::TAU * 720.0).sin() * 0.04) as f32
        });
        let _ = mic.process(&voice, 1, false);
    }
    assert!(controls.speaking.load(Ordering::Acquire));
    controls.set_user_state(true, false);
    let _ = mic.process_monitored(&[0.1; 480], 1, false);
    assert!(!controls.speaking.load(Ordering::Acquire));
    controls.set_user_state(false, false);
    controls.apply_settings(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        input_volume: 0.0,
        ..AudioSettings::default()
    });
    for block in 0..10 {
        let voice: [f32; 480] = std::array::from_fn(|index| {
            let t = (block * 480 + index) as f64 / 48_000.0;
            ((t * std::f64::consts::TAU * 160.0).sin() * 0.10
                + (t * std::f64::consts::TAU * 720.0).sin() * 0.04) as f32
        });
        let _ = mic.process(&voice, 1, false);
    }
    assert!(!controls.speaking.load(Ordering::Acquire));
}

#[tokio::test]
async fn final_submission_rechecks_mute_epochs_and_cancellation_without_a_device() {
    let (controls, _, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    });
    let source = audio_source();
    let factory = PeerConnectionFactory::default();
    let track = factory.create_audio_track("local-fixture", source.clone());
    let mut output = NativeAudioStream::new(track, 48000, 1);
    let stop = CancellationToken::new();
    let submit = MicSubmission::new(source, controls.clone(), stop.clone());
    let mut pcm = mic.process(&[0.1; 480], 1, false);
    controls.set_user_state(true, false);
    controls.set_user_state(false, false);
    submit.submit(&mut pcm, mic.epoch()).unwrap();
    assert_eq!(pcm, [0; 480]);
    assert!(tokio::time::timeout(Duration::from_secs(1), output.next())
        .await
        .unwrap()
        .unwrap()
        .data
        .iter()
        .all(|sample| *sample == 0));
    let mut pcm = mic.process(&[0.1; 480], 1, false);
    submit.submit(&mut pcm, mic.epoch()).unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(1), output.next())
        .await
        .unwrap()
        .unwrap()
        .data
        .iter()
        .any(|sample| *sample != 0));
    stop.cancel();
    let mut pcm = mic.process(&[0.1; 480], 1, false);
    submit.submit(&mut pcm, mic.epoch()).unwrap();
    assert_eq!(pcm, [0; 480]);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), output.next())
            .await
            .is_err()
    );
    output.close();
}

#[tokio::test]
async fn device_switch_rejects_old_device_pcm_even_after_the_processor_observes_new_settings() {
    let (controls, _, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    });
    let source = audio_source();
    let factory = PeerConnectionFactory::default();
    let track = factory.create_audio_track("switch-fixture", source.clone());
    let mut output = NativeAudioStream::new(track, 48000, 1);
    let submit = MicSubmission::new(source, controls.clone(), CancellationToken::new());
    let settings = AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        selected_input: "new-input".into(),
        ..AudioSettings::default()
    };
    controls.apply_settings(settings);
    let mut pcm = mic.process(&[0.1; 480], 1, false);
    assert!(pcm.iter().any(|sample| *sample != 0));
    submit.submit(&mut pcm, mic.epoch()).unwrap();
    assert_eq!(pcm, [0; 480]);
    assert!(tokio::time::timeout(Duration::from_secs(1), output.next())
        .await
        .unwrap()
        .unwrap()
        .data
        .iter()
        .all(|sample| *sample == 0));
    controls.input_route_epoch.store(
        controls.input_device_epoch.load(Ordering::Acquire),
        Ordering::Release,
    );
    controls.capture_restarting();
    let mut pcm = mic.process(&[0.1; 480], 1, false);
    submit.submit(&mut pcm, mic.epoch()).unwrap();
    assert!(tokio::time::timeout(Duration::from_secs(1), output.next())
        .await
        .unwrap()
        .unwrap()
        .data
        .iter()
        .any(|sample| *sample != 0));
    output.close();
}

#[test]
fn aec_consumes_only_committed_bounded_reverse_frames_and_never_emits_nonfinite_pcm() {
    let (controls, mixer, mut mic) = processor(AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        echo_cancellation: true,
        ..AudioSettings::default()
    });
    for _ in 0..30 {
        mixer.played(&[0.1; 960]);
    }
    assert_eq!(mixer.reverse_len(), 4800);
    let _ = mic.process(&[0.05; 480], 1, false);
    assert_eq!(mixer.reverse_len(), 0);
    assert!(!controls.processor_failed.load(Ordering::Acquire));
    controls.set_user_state(true, false);
    assert_eq!(mic.process(&[0.05; 480], 1, false), [0; 480]);
}

#[cfg(feature = "neural-dsp")]
#[test]
fn neural_models_stay_on_the_owner_thread_and_clear_speech_after_mute_and_gaps() {
    use zabor_native::audio_settings::{NoiseModel, ThresholdMode};
    for model in [NoiseModel::Rnnoise, NoiseModel::Deepfilter] {
        std::thread::Builder::new()
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let (controls, _, mut mic) = processor(AudioSettings {
                    smart_noise_model: model,
                    mic_threshold_mode: ThresholdMode::Manual,
                    speech_analyzer: true,
                    ..AudioSettings::default()
                });
                let mut audible = false;
                for block in 0..80 {
                    let input: [f32; 480] = std::array::from_fn(|index| {
                        ((block * 480 + index) as f64 * std::f64::consts::TAU * 220.0 / 48000.0)
                            .sin() as f32
                            * 0.15
                    });
                    audible |= mic
                        .process(&input, 1, false)
                        .iter()
                        .any(|sample| sample.unsigned_abs() > 10);
                }
                assert!(audible, "model {model:?} never reached the media output");
                assert!(!controls.processor_failed.load(Ordering::Acquire));
                controls.set_user_state(true, false);
                controls.set_user_state(false, false);
                for _ in 0..40 {
                    assert_eq!(mic.process(&[0.0; 480], 1, false), [0; 480]);
                }
                assert_eq!(mic.process(&[0.1; 480], 1, true), [0; 480]);
                assert!(!controls.speaking.load(Ordering::Acquire));
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[cfg(all(windows, feature = "native-media"))]
#[tokio::test]
async fn cancelled_audio_start_never_opens_physical_devices() {
    let stop = CancellationToken::new();
    stop.cancel();
    let controls = Arc::new(AudioControls::new(AudioSettings::default()));
    assert!(
        zabor_native::native_audio::NativeAudio::start(controls, stop)
            .await
            .is_err()
    );
}

#[cfg(not(feature = "neural-dsp"))]
#[test]
fn missing_neural_features_cannot_silently_replace_noise_suppression_with_raw_audio() {
    let controls = Arc::new(AudioControls::new(AudioSettings::default()));
    let mixer = Arc::new(AudioMixer::new(controls.clone()));
    assert!(MicProcessor::new(controls, mixer).is_err());
}

#[test]
fn hq_calibration_persists_per_device_and_applies_immediately_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let cal_path = dir.path().join("mic-calibration.json");
    let settings_a = AudioSettings {
        selected_input: "mic-a".into(),
        noise_suppression: true,
        speech_analyzer: false,
        input_volume: 100.0,
        ..AudioSettings::default()
    };
    let quiet_amp = (10.0_f64.powf(-26.0 / 20.0) * 2.0_f64.sqrt()) as f32;
    let tone = |block: usize| -> [f32; 480] {
        std::array::from_fn(|i| {
            ((block * 480 + i) as f64 * std::f64::consts::TAU * 300.0 / 48_000.0).sin() as f32
                * quiet_amp
        })
    };
    let rms = |pcm: &[i16; 480]| -> f64 {
        let sum: f64 = pcm
            .iter()
            .map(|&s| {
                let v = f64::from(s) / 32768.0;
                v * v
            })
            .sum();
        (sum / pcm.len() as f64).sqrt()
    };
    let controls = Arc::new(AudioControls::new(settings_a.clone()));
    let mixer = Arc::new(AudioMixer::new(controls.clone()));
    let mut mic = MicProcessor::new_with_calibration_path(controls, mixer, &cal_path).unwrap();
    for block in 0..240 {
        let _ = mic.process(&tone(block), 1, false);
    }
    let calibrated_pcm = mic.process(&tone(240), 1, false);
    let calibrated_rms = rms(&calibrated_pcm);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !cal_path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(cal_path.exists(), "calibration file was not persisted");
    drop(mic);
    let controls2 = Arc::new(AudioControls::new(settings_a));
    let mixer2 = Arc::new(AudioMixer::new(controls2.clone()));
    let mut mic2 = MicProcessor::new_with_calibration_path(controls2.clone(), mixer2, &cal_path).unwrap();
    let first_pcm = mic2.process(&tone(0), 1, false);
    let first_rms = rms(&first_pcm);
    let ratio_db = 20.0 * (first_rms / calibrated_rms.max(1e-6)).log10();
    assert!(
        ratio_db.abs() < 0.5,
        "restarted session should apply saved gain on frame 1, diff={ratio_db:.2} dB"
    );
    controls2.apply_settings(AudioSettings {
        selected_input: "mic-b".into(),
        noise_suppression: true,
        speech_analyzer: false,
        input_volume: 100.0,
        ..AudioSettings::default()
    });
    let uncal_pcm = mic2.process(&tone(1), 1, false);
    let uncal_rms = rms(&uncal_pcm);
    let uncal_db = 20.0 * (uncal_rms / calibrated_rms.max(1e-6)).log10();
    assert!(
        uncal_db < -3.0,
        "switching to uncalibrated mic-b should not inherit mic-a gain, diff={uncal_db:.2} dB"
    );
}
