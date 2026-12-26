pub mod denoiser;
#[cfg(feature = "neural")]
pub mod df_ort;
pub mod expander;
pub mod filters;
pub mod jitter;
#[cfg(feature = "neural")]
pub mod silero_ort;

const TAPS: usize = 49;
const PITCH_SIZE: usize = 512;
const WINDOW: usize = 256;
const MIN_LAG: usize = 40;
const MAX_LAG: usize = 229;
const SPAN: usize = WINDOW + MAX_LAG + 1;

#[derive(Clone)]
pub struct Decimator48To16 {
    taps: [f32; TAPS],
    history: [f32; TAPS],
    write_index: usize,
    phase: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OutputTooSmall;

impl Decimator48To16 {
    pub fn new(taps: [f32; TAPS]) -> Self {
        Self {
            taps,
            history: [0.0; TAPS],
            write_index: 0,
            phase: 0,
        }
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.write_index = 0;
        self.phase = 0;
    }

    pub fn process_block(
        &mut self,
        input: &[f32],
        output: &mut [f64],
    ) -> Result<usize, OutputTooSmall> {
        let required = input.len() / 3 + (input.len() % 3 + self.phase) / 3;
        if output.len() < required {
            return Err(OutputTooSmall);
        }
        let mut written = 0;
        for &sample in input {
            self.history[self.write_index] = sample;
            self.write_index = (self.write_index + 1) % TAPS;
            self.phase += 1;
            if self.phase < 3 {
                continue;
            }
            self.phase = 0;
            let mut filtered = 0.0_f64;
            let mut index = (self.write_index + TAPS - 1) % TAPS;
            for &tap in &self.taps {
                filtered += f64::from(tap) * f64::from(self.history[index]);
                index = (index + TAPS - 1) % TAPS;
            }
            output[written] = filtered.clamp(-1.0, 1.0);
            written += 1;
        }
        Ok(written)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Voicing {
    pub score: f64,
    pub lag: usize,
}

#[derive(Clone)]
pub struct VoicingEstimator {
    buffer: [f32; PITCH_SIZE],
    scratch: [f32; PITCH_SIZE],
    write_index: usize,
    filled: usize,
}

impl Default for VoicingEstimator {
    fn default() -> Self {
        Self {
            buffer: [0.0; PITCH_SIZE],
            scratch: [0.0; PITCH_SIZE],
            write_index: 0,
            filled: 0,
        }
    }
}

impl VoicingEstimator {
    pub fn reset(&mut self) {
        self.buffer.fill(0.0);
        self.scratch.fill(0.0);
        self.write_index = 0;
        self.filled = 0;
    }

    pub fn push_block(&mut self, input: &[f32]) {
        for &sample in input {
            self.buffer[self.write_index] = sample;
            self.write_index = (self.write_index + 1) % PITCH_SIZE;
        }
        self.filled = self.filled.saturating_add(input.len()).min(PITCH_SIZE);
    }

    pub fn measure(&mut self) -> Voicing {
        measure_voicing_ring(
            &self.buffer,
            &mut self.scratch,
            self.write_index,
            self.filled,
        )
    }
}

pub fn measure_voicing_ring(
    buffer: &[f32; PITCH_SIZE],
    scratch: &mut [f32; PITCH_SIZE],
    write_index: usize,
    filled: usize,
) -> Voicing {
    let empty = Voicing { score: 0.0, lag: 0 };
    if !(SPAN..=PITCH_SIZE).contains(&filled) || write_index >= PITCH_SIZE {
        return empty;
    }
    let mut index = (write_index + PITCH_SIZE - 1) % PITCH_SIZE;
    for sample in &mut scratch[..SPAN] {
        *sample = buffer[index];
        index = (index + PITCH_SIZE - 1) % PITCH_SIZE;
    }
    let mut frame_energy = 0.0_f64;
    for &sample in &scratch[..WINDOW] {
        frame_energy += f64::from(sample) * f64::from(sample);
    }
    if frame_energy < 1e-9 {
        return empty;
    }
    let mut lag_energy = 0.0_f64;
    for &sample in &scratch[MIN_LAG..MIN_LAG + WINDOW] {
        lag_energy += f64::from(sample) * f64::from(sample);
    }
    let mut best = empty;
    for lag in MIN_LAG..=MAX_LAG {
        if lag_energy > 1e-9 {
            let mut correlation = 0.0_f64;
            for i in 0..WINDOW {
                correlation += f64::from(scratch[i]) * f64::from(scratch[i + lag]);
            }
            let score = correlation / (frame_energy * lag_energy).sqrt();
            if score > best.score {
                best = Voicing { score, lag };
            }
        }
        let entering = f64::from(scratch[lag + WINDOW]);
        let leaving = f64::from(scratch[lag]);
        lag_energy += entering * entering - leaving * leaving;
    }
    best.score = best.score.clamp(0.0, 1.0);
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expander::{db_to_lin, SoftExpander};
    use crate::filters::{AdaptiveNotchBank, UllConditioner, FRAME_LEN};
    use crate::jitter::{FrameCadence, JitterRing, PopAction, UltraVoiceHeader, ULTRA_VOICE_VERSION};
    use core::f64::consts::PI;

    fn block_rms(samples: &[f32]) -> f64 {
        let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
        (sum / samples.len() as f64).sqrt()
    }

    #[test]
    fn insufficient_output_does_not_advance_decimator_state() {
        let mut taps = [0.0; TAPS];
        taps[0] = 1.0;
        let mut filter = Decimator48To16::new(taps);
        assert_eq!(
            filter.process_block(&[0.1, 0.2, 0.3], &mut []),
            Err(OutputTooSmall)
        );
        let mut output = [0.0];
        assert_eq!(filter.process_block(&[0.1, 0.2, 0.3], &mut output), Ok(1));
        assert_eq!(output[0], f64::from(0.3_f32));
    }

    #[test]
    fn reset_restores_silence_and_decimation_phase() {
        let mut filter = Decimator48To16::new([1.0; TAPS]);
        filter.process_block(&[1.0, 1.0], &mut []).unwrap();
        filter.reset();
        assert_eq!(filter.process_block(&[0.0, 0.0], &mut []), Ok(0));
        let mut output = [1.0];
        filter.process_block(&[0.0], &mut output).unwrap();
        assert_eq!(output[0], 0.0);
        let mut pitch = VoicingEstimator::default();
        pitch.push_block(&[0.5; PITCH_SIZE]);
        pitch.reset();
        assert_eq!(pitch.measure(), Voicing { score: 0.0, lag: 0 });
    }

    #[test]
    fn ull_conditioner_has_zero_delay_and_removes_dc_and_sub_bass() {
        let mut cond = UllConditioner::new(48_000.0);
        assert_eq!(cond.algorithmic_delay_samples(), 0);
        let mut dc = vec![0.4_f32; 4800];
        cond.process_slice(&mut dc);
        assert!(block_rms(&dc[3840..]) < 0.01);
        cond.reset();
        let mut tone_1k: Vec<f32> = (0..4800)
            .map(|i| 0.15 * (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin() as f32)
            .collect();
        let in_rms = block_rms(&tone_1k[2400..]);
        cond.process_slice(&mut tone_1k);
        let out_rms = block_rms(&tone_1k[2400..]);
        assert!(out_rms / in_rms > 2.2, "quiet voice should receive clean boost, got {:.2}x", out_rms / in_rms);
        cond.reset();
        let mut loud_1k: Vec<f32> = (0..4800)
            .map(|i| 0.80 * (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin() as f32)
            .collect();
        let loud_in = block_rms(&loud_1k[2400..]);
        cond.process_slice(&mut loud_1k);
        let loud_out = block_rms(&loud_1k[2400..]);
        let loud_peak = loud_1k[2400..].iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(loud_peak <= 0.995, "loud voice must not clip, got {loud_peak}");
        assert!(loud_out / loud_in < 1.15, "loud mic must not be over-boosted, got {:.2}x", loud_out / loud_in);
    }

    #[test]
    fn soft_expander_preserves_whispers_and_attenuates_steady_noise() {
        let mut expander = SoftExpander::new(48_000.0);
        let noise_amp = db_to_lin(-60.0) as f32;
        let whisper_amp = db_to_lin(-35.0) as f32;
        let mut last_noise = [0.0_f32; FRAME_LEN];
        for b in 0..80 {
            let mut block = [0.0_f32; FRAME_LEN];
            for (i, s) in block.iter_mut().enumerate() {
                let n = ((b * FRAME_LEN + i) as f64 * 0.73).sin() as f32;
                *s = n * noise_amp;
            }
            expander.process_block(&mut block);
            last_noise = block;
        }
        assert!(block_rms(&last_noise) < f64::from(noise_amp));
        let mut whisper = [0.0_f32; FRAME_LEN];
        for (i, s) in whisper.iter_mut().enumerate() {
            *s = (2.0 * PI * 320.0 * i as f64 / 48_000.0).sin() as f32 * whisper_amp * 1.414;
        }
        let in_rms = block_rms(&whisper);
        let mut preserved = 0.0_f64;
        for _ in 0..6 {
            let mut block = whisper;
            expander.process_block(&mut block);
            preserved = block_rms(&block);
        }
        assert!(preserved / in_rms >= 0.90);
    }

    #[test]
    fn adaptive_notch_attenuates_mains_hum_without_cutting_clean_voice_fundamental() {
        let mut bank = AdaptiveNotchBank::new(48_000.0);
        let mut clean_tail = Vec::new();
        for b in 0..60 {
            let mut block = [0.0_f32; FRAME_LEN];
            for (i, s) in block.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = 0.1 * (2.0 * PI * 150.0 * t).sin() as f32;
            }
            bank.process_block(&mut block);
            if b >= 45 {
                clean_tail.extend_from_slice(&block);
            }
        }
        assert!(20.0 * (block_rms(&clean_tail) / (0.1 / 2.0_f64.sqrt())).log10() > -1.0);
        bank.reset();
        let mut hum_in_tail = Vec::new();
        let mut hum_out_tail = Vec::new();
        for b in 0..160 {
            let mut block = [0.0_f32; FRAME_LEN];
            for (i, s) in block.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = 0.08 * (2.0 * PI * 50.0 * t).sin() as f32
                    + 0.05 * (2.0 * PI * 100.0 * t).sin() as f32
                    + 0.03 * (2.0 * PI * 150.0 * t).sin() as f32;
            }
            if b >= 140 {
                hum_in_tail.extend_from_slice(&block);
            }
            bank.process_block(&mut block);
            if b >= 140 {
                hum_out_tail.extend_from_slice(&block);
            }
        }
        let atten_db = 20.0 * (block_rms(&hum_out_tail) / block_rms(&hum_in_tail)).log10();
        assert!(atten_db <= -18.0, "expected <= -18 dB, got {atten_db:.2} dB");
    }

    #[test]
    fn jitter_ring_handles_header_epoch_flush_loss_and_drift() {
        let header = UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2_5,
            dtx_silence: false,
            seq: 42,
            capture_epoch: 7,
            timestamp_samples: 123_456,
            rx_loss_pct: 5,
        };
        let mut raw = [0u8; 12];
        header.encode(&mut raw);
        assert_eq!(UltraVoiceHeader::decode(&raw), Some(header));

        let mut ring = JitterRing::new();
        let mut ts = 0u32;
        let mut arr = 0u64;
        for seq in 0u16..40 {
            if seq % 10 == 5 {
                ts = ts.wrapping_add(120);
                arr += 2500;
                continue;
            }
            let cadence = if seq >= 20 {
                FrameCadence::Ms5
            } else {
                FrameCadence::Ms2_5
            };
            let n = cadence.samples_48k();
            let h = UltraVoiceHeader {
                version: ULTRA_VOICE_VERSION,
                cadence,
                dtx_silence: false,
                seq,
                capture_epoch: 1,
                timestamp_samples: ts,
                rx_loss_pct: 0,
            };
            let pcm = vec![0.25_f32; n];
            ring.push_packet(&h, &pcm, arr);
            ts = ts.wrapping_add(n as u32);
            arr += (cadence.duration_ms_f32() * 1000.0) as u64 + 500;
        }
        let mut out = [0.0_f32; 120];
        assert!(matches!(ring.pop_into(&mut out), PopAction::Samples(_)));
        let epoch_hdr = UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2_5,
            dtx_silence: false,
            seq: 0,
            capture_epoch: 2,
            timestamp_samples: 0,
            rx_loss_pct: 0,
        };
        assert!(ring.reset_on_epoch(epoch_hdr.capture_epoch));
        assert_eq!(ring.buffered_samples(), 0);

        let mut burst_ring = JitterRing::new();
        let mut b_ts = 0u32;
        let mut b_seq = 0u16;
        let mut b_arr = 0u64;
        for _burst in 0..40 {
            for _p in 0..4 {
                let h = UltraVoiceHeader {
                    version: ULTRA_VOICE_VERSION,
                    cadence: FrameCadence::Ms2_5,
                    dtx_silence: false,
                    seq: b_seq,
                    capture_epoch: 3,
                    timestamp_samples: b_ts,
                    rx_loss_pct: 0,
                };
                burst_ring.push_packet(&h, &[0.1_f32; 120], b_arr);
                b_seq = b_seq.wrapping_add(1);
                b_ts = b_ts.wrapping_add(120);
            }
            let mut render_out = [0.0_f32; 480];
            let _ = burst_ring.pop_into(&mut render_out);
            b_arr += 10_000;
        }
        assert!(
            burst_ring.target_delay_ms() < 12.0,
            "10ms burst cadence must not inflate target to 18ms+, got {:.2}ms",
            burst_ring.target_delay_ms()
        );
        assert!(
            burst_ring.buffered_samples() <= 720,
            "steady burst buffered samples too high: {}",
            burst_ring.buffered_samples()
        );
    }

    #[cfg(feature = "resampler")]
    #[test]
    fn resampler_round_trips_44100_and_96000_to_48000() {
        for rate in [44_100u32, 96_000u32] {
            let mut up = crate::jitter::Resampler48::new(rate, 48_000, 1, 256).unwrap();
            let input: Vec<f32> = (0..4096)
                .map(|i| 0.3 * (2.0 * PI * 440.0 * i as f64 / f64::from(rate)).sin() as f32)
                .collect();
            let mut out = vec![0.0_f32; 8192];
            let written = up.process_mono_into(&input, &mut out);
            assert!(written > 1000);
            let rms = block_rms(&out[512..written]);
            assert!((rms - 0.3 / 2.0_f64.sqrt()).abs() < 0.05);
        }
    }

    #[cfg(feature = "neural")]
    #[test]
    fn rnnoise_is_delay_and_phase_aligned_without_comb_cancellation() {
        use crate::denoiser::{RnnoiseV02, VoiceDenoiser};

        let mut model = RnnoiseV02::new(15.0).unwrap();
        assert_eq!(model.algorithmic_delay_samples(), 2 * FRAME_LEN);
        let frames = 20usize;
        let total = frames * FRAME_LEN;
        let input: Vec<f32> = (0..total)
            .map(|i| 0.25 * (2.0 * PI * 440.0 * i as f64 / 48_000.0).sin() as f32)
            .collect();
        let mut output = vec![0.0_f32; total];
        let mut in_f = [0.0_f32; FRAME_LEN];
        let mut out_f = [0.0_f32; FRAME_LEN];
        for f in 0..frames {
            let start = f * FRAME_LEN;
            in_f.copy_from_slice(&input[start..start + FRAME_LEN]);
            model.process_frame(&in_f, &mut out_f).unwrap();
            output[start..start + FRAME_LEN].copy_from_slice(&out_f);
        }
        let delay = model.algorithmic_delay_samples();
        let tail_start = 8 * FRAME_LEN;
        let tail_len = total - delay - tail_start;
        let mut dot = 0.0_f64;
        let mut e_in = 0.0_f64;
        let mut e_out = 0.0_f64;
        for i in 0..tail_len {
            let x = f64::from(input[tail_start + i]);
            let y = f64::from(output[tail_start + delay + i]);
            dot += x * y;
            e_in += x * x;
            e_out += y * y;
        }
        let corr = dot / (e_in * e_out).sqrt();
        assert!(corr > 0.90, "expected phase-aligned correlation > 0.90, got {corr:.4}");
    }

    #[cfg(feature = "neural")]
    #[test]
    fn deepfilter_ort_streams_cleanly_and_resets_deterministically() {
        use crate::denoiser::{DeepFilterOrtDenoiser, VoiceDenoiser};

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../zabor-native/assets/models/DeepFilterNet3_ll_onnx.tar.gz");
        let bytes = std::fs::read(&path).expect("DeepFilterNet3_ll_onnx.tar.gz must exist");
        let mut ort = DeepFilterOrtDenoiser::from_bytes(&bytes, 15.0, 0.025, "ort").unwrap();
        assert_eq!(ort.algorithmic_delay_samples(), FRAME_LEN);
        let mut rng = 0x1234_5678_u32;
        let frames: Vec<[f32; FRAME_LEN]> = (0..40)
            .map(|f| {
                std::array::from_fn(|i| {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    let noise = ((rng >> 16) as f32 / 32768.0 - 1.0) * 0.02;
                    let t = (f * FRAME_LEN + i) as f64 / 48_000.0;
                    let speech = if (10..32).contains(&f) {
                        (0.15 * (2.0 * PI * 220.0 * t).sin() + 0.05 * (2.0 * PI * 660.0 * t).sin())
                            as f32
                    } else {
                        0.0
                    };
                    speech + noise
                })
            })
            .collect();
        let mut run1 = Vec::with_capacity(frames.len());
        for f in &frames {
            let mut out = [0.0_f32; FRAME_LEN];
            ort.process_frame(f, &mut out).unwrap();
            assert!(out.iter().all(|s| s.is_finite()));
            run1.push(out);
        }
        let noise_in = block_rms(&frames[5]);
        let noise_out = block_rms(&run1[5]);
        assert!(noise_out < noise_in, "expected noise attenuation: {noise_out} < {noise_in}");
        ort.reset().unwrap();
        for (f, expected) in frames.iter().zip(run1.iter()) {
            let mut out = [0.0_f32; FRAME_LEN];
            ort.process_frame(f, &mut out).unwrap();
            for (&a, &b) in out.iter().zip(expected.iter()) {
                assert!((a - b).abs() < 1e-6, "post-reset determinism diff {}", (a - b).abs());
            }
        }
    }

    #[cfg(feature = "neural")]
    #[test]
    fn silero_vad_ort_mutes_silence_and_impulses_and_resets_deterministically() {
        use crate::silero_ort::{SileroSpeechGate, SileroVadOrt};

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../src/renderer/public/silero_vad.onnx");
        let bytes = std::fs::read(&path).expect("silero_vad.onnx must exist");
        let mut vad = SileroVadOrt::from_bytes(&bytes).unwrap();
        let silence = [0.0_f32; 512];
        let p_silence = vad.probability(&silence).unwrap();
        assert!(p_silence < 0.2, "silence probability too high: {p_silence}");

        let mut gate = SileroSpeechGate::from_bytes(&bytes).unwrap();
        assert_eq!(gate.algorithmic_delay_samples(), 8 * FRAME_LEN);
        for f in 0..40 {
            let mut frame = [0.0_f32; FRAME_LEN];
            if f == 20 {
                frame[0] = 0.9;
                frame[1] = -0.8;
            }
            let analysis = frame;
            gate.process_frame(&analysis, &mut frame).unwrap();
            assert!(frame.iter().all(|s| s.is_finite()));
        }
        assert!(!gate.is_speech_active(), "isolated click must not open speech gate");
        gate.reset();
        assert!(!gate.is_speech_active());
    }
}
