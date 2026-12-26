use std::sync::{
    atomic::{AtomicU32, Ordering},
    Arc,
};
use zabor_native::audio_settings::{AudioSettings, ThresholdMode};
use zabor_native::smart_gate::{NoiseProcessor, SmartGate, VoiceProbability};
use zabor_native::voice_activity::VoiceActivity;

struct FixedVad(Arc<AtomicU32>);

impl VoiceProbability for FixedVad {
    fn probability(&mut self, _input: &[f32; 512], _sequence: u64) -> Option<f32> {
        Some(f32::from_bits(self.0.load(Ordering::Acquire)))
    }
}

struct BrokenModel;

impl NoiseProcessor for BrokenModel {
    fn process(&mut self, _input: &[f32; 480], output: &mut [f32; 480]) -> bool {
        output.fill(f32::NAN);
        true
    }
    fn configure(&mut self, _strength: f32, _post_filter: f32) {}
    fn attenuation_limited(&self) -> bool {
        true
    }
}

#[test]
fn denoiser_output_uses_the_original_gain_even_when_a_loud_frame_follows_quiet_speech() {
    struct DelayedModel([f32; 480]);

    impl NoiseProcessor for DelayedModel {
        fn process(&mut self, input: &[f32; 480], output: &mut [f32; 480]) -> bool {
            *output = std::mem::replace(&mut self.0, *input);
            true
        }
        fn configure(&mut self, _: f32, _: f32) {}
        fn attenuation_limited(&self) -> bool {
            false
        }
        fn latency_frames(&self) -> usize {
            1
        }
    }

    let settings = AudioSettings {
        speech_analyzer: false,
        ..AudioSettings::default()
    };
    let mut reference = SmartGate::new(settings.clone(), None, None);
    let mut delayed = SmartGate::new(settings, Some(Box::new(DelayedModel([0.0; 480]))), None);
    let mut expected = [0.0; 480];
    let mut previous = [0.0; 480];
    let mut actual = [0.0; 480];
    for frame in 0..250 {
        let amplitude = if frame == 200 { 0.9 } else { 0.005 };
        let input = std::array::from_fn(|index| {
            let phase = index as f32 * std::f32::consts::TAU / 96.0;
            (phase.sin() * 0.8 + (phase * 3.0).sin() * 0.2) * amplitude
        });
        assert!(!reference.process(&input, &mut expected, false).model_failed);
        assert!(!delayed.process(&input, &mut actual, false).model_failed);
        if frame > 0 {
            let max_error = actual
                .iter()
                .zip(previous)
                .map(|(sample, reference)| (*sample - reference).abs())
                .fold(0.0_f32, f32::max);
            assert!(max_error < 1e-6, "frame {frame}: {max_error}");
        }
        previous = expected;
    }
}

#[test]
fn invalid_pcm_and_invalid_model_output_cannot_escape_to_the_encoder() {
    let mut gate = SmartGate::new(AudioSettings::default(), Some(Box::new(BrokenModel)), None);
    let mut output = [0.0; 480];
    let input = std::array::from_fn(|index| match index % 3 {
        0 => f32::MAX,
        1 => f32::NAN,
        _ => f32::NEG_INFINITY,
    });
    for _ in 0..100 {
        let metrics = gate.process(&input, &mut output, false);
        assert!(metrics.db.is_finite() && metrics.rms.is_finite() && metrics.peak.is_finite());
        assert!(output
            .iter()
            .all(|sample| sample.is_finite() && sample.abs() <= 0.999));
    }
    assert!(gate.process(&input, &mut output, false).model_failed);
}

#[test]
fn mute_discards_queued_audio_and_restarts_the_delay_with_silence() {
    let settings = AudioSettings {
        noise_suppression: false,
        speech_analyzer: false,
        ..AudioSettings::default()
    };
    let mut gate = SmartGate::new(settings, None, None);
    let mut output = [0.0; 480];
    for _ in 0..5 {
        gate.process(&[0.25; 480], &mut output, false);
    }
    assert!(output.iter().all(|sample| *sample == 0.25));
    let metrics = gate.process(&[0.25; 480], &mut output, true);
    assert!(!metrics.speaking && metrics.db == -100.0);
    assert!(output.iter().all(|sample| *sample == 0.0));
    for _ in 0..10 {
        gate.process(&[0.0; 480], &mut output, false);
        assert!(output.iter().all(|sample| *sample == 0.0));
    }
}

#[test]
fn silero_gate_rejects_unvoiced_medium_noise_and_avoids_mid_speech_pauses() {
    let prob = Arc::new(AtomicU32::new(0.72_f32.to_bits()));
    let settings = AudioSettings {
        noise_suppression: false,
        speech_analyzer: true,
        mic_threshold_mode: ThresholdMode::Auto,
        ..AudioSettings::default()
    };
    let mut gate = SmartGate::new(settings.clone(), None, Some(Box::new(FixedVad(prob.clone()))));
    let mut output = [0.0; 480];
    let mut state = 0x1234_5678_u32;
    for _ in 0..45 {
        let noise: [f32; 480] = std::array::from_fn(|_| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            ((state >> 16) as f32 / 32768.0 - 1.0) * 0.04
        });
        let metrics = gate.process(&noise, &mut output, false);
        assert!(!metrics.speaking);
    }

    let prob = Arc::new(AtomicU32::new(0.70_f32.to_bits()));
    let mut gate = SmartGate::new(settings, None, Some(Box::new(FixedVad(prob.clone()))));
    let mut sample_idx = 0_usize;
    let mut opened = false;
    for _ in 0..50 {
        let voice: [f32; 480] = std::array::from_fn(|_| {
            let t = sample_idx as f32 / 48000.0;
            sample_idx += 1;
            0.08 * (2.0 * std::f32::consts::PI * 200.0 * t).sin()
        });
        let metrics = gate.process(&voice, &mut output, false);
        opened |= metrics.speaking;
    }
    assert!(opened, "confident voiced speech must open gate");

    prob.store(0.05_f32.to_bits(), Ordering::Release);
    for _ in 0..24 {
        let metrics = gate.process(&[0.0; 480], &mut output, false);
        assert!(metrics.speaking, "brief dip must not chop speech with a pause");
    }

    prob.store(0.02_f32.to_bits(), Ordering::Release);
    let mut last = false;
    for _ in 0..95 {
        last = gate.process(&[0.0; 480], &mut output, false).speaking;
    }
    assert!(!last, "sustained silence must close gate");
}

#[test]
fn silero_gate_opens_fast_on_confident_voiced_onset_and_releases_without_long_tail() {
    let prob = Arc::new(AtomicU32::new(0.05_f32.to_bits()));
    let settings = AudioSettings {
        noise_suppression: false,
        speech_analyzer: true,
        mic_threshold_mode: ThresholdMode::Auto,
        ..AudioSettings::default()
    };
    let mut gate = SmartGate::new(settings, None, Some(Box::new(FixedVad(prob.clone()))));
    let mut output = [0.0; 480];
    for _ in 0..30 {
        let _ = gate.process(&[0.0; 480], &mut output, false);
    }

    prob.store(0.85_f32.to_bits(), Ordering::Release);
    let mut sample_idx = 0_usize;
    let mut open_frame = None;
    for frame_idx in 0..20 {
        let voice: [f32; 480] = std::array::from_fn(|_| {
            let t = sample_idx as f32 / 48000.0;
            sample_idx += 1;
            0.08 * (2.0 * std::f32::consts::PI * 200.0 * t).sin()
        });
        if gate.process(&voice, &mut output, false).speaking {
            open_frame = Some(frame_idx);
            break;
        }
    }
    assert!(
        open_frame.is_some_and(|frame| frame <= 9),
        "confident voiced speech must light speaking border within 100ms, got {open_frame:?}"
    );
    for _ in 0..10 {
        let voice: [f32; 480] = std::array::from_fn(|_| {
            let t = sample_idx as f32 / 48000.0;
            sample_idx += 1;
            0.08 * (2.0 * std::f32::consts::PI * 200.0 * t).sin()
        });
        assert!(gate.process(&voice, &mut output, false).speaking);
    }

    prob.store(0.05_f32.to_bits(), Ordering::Release);
    for _ in 0..24 {
        assert!(
            gate.process(&[0.0; 480], &mut output, false).speaking,
            "speaking border must survive 240ms mid-speech dip"
        );
    }

    prob.store(0.02_f32.to_bits(), Ordering::Release);
    let mut released_at = None;
    for extra in 0..20 {
        if !gate.process(&[0.0; 480], &mut output, false).speaking {
            released_at = Some(24 + extra);
            break;
        }
    }
    assert!(
        released_at.is_some_and(|frames| frames <= 38),
        "speaking border must release within 380ms after speech ends, got {released_at:?}"
    );
}

#[test]
fn google_vad_hold_stays_within_200_to_300ms_window() {
    let mut detector = VoiceActivity::with_hangover_frames(18);
    let silence = [0.0_f32; 480];
    for _ in 0..20 {
        assert!(!detector.process(&silence));
    }
    let mut last_voice = false;
    let mut sample_idx = 0_usize;
    for _ in 0..40 {
        let voice: [f32; 480] = std::array::from_fn(|_| {
            let t = sample_idx as f32 / 48000.0;
            sample_idx += 1;
            (t * std::f32::consts::TAU * 160.0).sin() * 0.08
                + (t * std::f32::consts::TAU * 720.0).sin() * 0.03
        });
        last_voice = detector.process(&voice);
    }
    assert!(last_voice);

    let mut held_frames = 0_u32;
    for _ in 0..40 {
        if !detector.process(&silence) {
            break;
        }
        held_frames += 1;
    }
    assert!(
        (25..=30).contains(&held_frames),
        "expected total Google VAD hold between 250ms and 300ms, got {held_frames}0ms"
    );
}

#[cfg(feature = "neural-dsp")]
#[test]
fn loud_mic_blow_does_not_suppress_subsequent_speech_for_seconds() {
    use zabor_dsp::denoiser::{
        CausalHqPipeline, DeepFilterOrtDenoiser, NullDenoiser, RnnoiseV02, VoiceDenoiser,
    };

    let df_bytes = include_bytes!("../assets/models/DeepFilterNet3_ll_onnx.tar.gz");
    let kinds = ["null", "rnnoise", "deepfilter-ll-ort"];
    for kind in kinds {
        let denoiser: Box<dyn VoiceDenoiser> = match kind {
            "null" => Box::new(NullDenoiser),
            "rnnoise" => Box::new(RnnoiseV02::new(15.0).unwrap()),
            _ => Box::new(
                DeepFilterOrtDenoiser::from_bytes(df_bytes, 15.0, 0.025, "deepfilter-ll-ort")
                    .unwrap(),
            ),
        };
        let mut pipe = CausalHqPipeline::new(denoiser, true, true, 15.0, None);
        let mut output = [0.0; 480];
        let mut rng = 0x9e37_79b9_u32;
        let mut next_noise = || {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            (rng >> 16) as f32 / 32768.0 - 1.0
        };
        for _ in 0..80 {
            let quiet: [f32; 480] = std::array::from_fn(|_| next_noise() * 0.004);
            let _ = pipe.process_frame(&quiet, &mut output).unwrap();
        }
        let mut blow_lp = 0.0_f32;
        for _ in 0..100 {
            let blow: [f32; 480] = std::array::from_fn(|_| {
                blow_lp += 0.08 * (next_noise() - blow_lp);
                (blow_lp * 1.4).clamp(-0.98, 0.98)
            });
            let _ = pipe.process_frame(&blow, &mut output).unwrap();
        }
        let mut sample_idx = 0_usize;
        let mut first_speaking_frame = None;
        for frame_idx in 0..150 {
            let voice: [f32; 480] = std::array::from_fn(|_| {
                let t = sample_idx as f32 / 48000.0;
                sample_idx += 1;
                0.05 * (2.0 * std::f32::consts::PI * 180.0 * t).sin()
                    + 0.025 * (2.0 * std::f32::consts::PI * 360.0 * t).sin()
                    + 0.01 * (2.0 * std::f32::consts::PI * 720.0 * t).sin()
            });
            let _ = pipe.process_frame(&voice, &mut output).unwrap();
            if pipe.is_speech_active() && first_speaking_frame.is_none() {
                first_speaking_frame = Some(frame_idx);
            }
        }
        assert!(
            first_speaking_frame.is_some_and(|frame| frame <= 35),
            "speech after a loud mic blow must open within 350ms for {kind}, got {first_speaking_frame:?}"
        );
    }
}
