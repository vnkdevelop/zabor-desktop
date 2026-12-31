pub mod adpcm;
pub mod denoiser;
#[cfg(feature = "neural")]
pub mod df_ort;
pub mod expander;
pub mod filters;
pub mod jitter;
pub mod lpc;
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
    use crate::adpcm::{decode_adpcm_block, AdpcmEncoder};
    use crate::expander::{db_to_lin, SoftExpander};
    use crate::filters::{AdaptiveNotchBank, UllConditioner, FRAME_LEN};
    use crate::jitter::{
        FrameCadence, JitterRing, PopAction, UllCodec, UltraVoiceHeader, ULTRA_VOICE_VERSION,
    };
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
        let tone_gain = out_rms / in_rms;
        assert!(
            (1.20..=1.45).contains(&tone_gain),
            "quiet voice should receive gentle static +3 dB boost (cold-start crossover), got {tone_gain:.3}x"
        );
        cond.reset();
        let mut loud_1k: Vec<f32> = (0..4800)
            .map(|i| 0.80 * (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin() as f32)
            .collect();
        let loud_in = block_rms(&loud_1k[2400..]);
        cond.process_slice(&mut loud_1k);
        let loud_out = block_rms(&loud_1k[2400..]);
        let loud_peak = loud_1k[2400..].iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(loud_peak <= 0.995, "loud voice must not clip, got {loud_peak}");
        assert!(loud_out / loud_in < 1.35, "loud mic must stay soft-limited, got {:.2}x", loud_out / loud_in);
        cond.reset();
        let mut first_click = vec![0.6_f32; 96];
        cond.process_slice(&mut first_click);
        assert!(first_click[0].abs() < 1e-4, "startup ramp must begin smoothly at 0");
        cond.reset();
        let noise_amp = db_to_lin(-55.0) as f32;
        let mut rng = 0x9E37_79B9_u32;
        let mut quiet_tail = Vec::new();
        for b in 0..80 {
            let mut blk = [0.0_f32; 96];
            for s in &mut blk {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let w = ((rng >> 16) as f32 / 32768.0 - 1.0) * noise_amp * 1.732;
                *s = w;
            }
            cond.process_slice(&mut blk);
            if b >= 60 {
                quiet_tail.extend_from_slice(&blk);
            }
        }
        let quiet_out_db = 20.0 * block_rms(&quiet_tail).max(1e-6).log10();
        assert!(quiet_out_db < -54.0, "ULL steady noise floor should be suppressed below -54 dBFS, got {quiet_out_db:.2} dBFS");
        cond.reset();
        let mut silence_head = [0.0_f32; 96];
        cond.process_slice(&mut silence_head);
        let mut room_tail = Vec::new();
        for b in 0..120 {
            let mut blk = [0.0_f32; 96];
            for s in &mut blk {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let w = ((rng >> 16) as f32 / 32768.0 - 1.0) * noise_amp * 1.732;
                *s = w;
            }
            cond.process_slice(&mut blk);
            if b >= 100 {
                room_tail.extend_from_slice(&blk);
            }
        }
        let room_out_db = 20.0 * block_rms(&room_tail).max(1e-6).log10();
        assert!(room_out_db < -54.0, "ULL noise floor must recover after initial silence, got {room_out_db:.2} dBFS");
    }

    #[test]
    fn ull_conditioner_static_gain_never_pumps_or_drifts_across_pauses_and_loud_bursts() {
        let make_room_noise = |len: usize| -> Vec<f32> {
            let noise_amp = db_to_lin(-60.0) as f32;
            let mut rng = 0x51F7_2341_u32;
            (0..len)
                .map(|_| {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    ((rng >> 16) as f32 / 32768.0 - 1.0) * noise_amp * 1.732
                })
                .collect()
        };
        let make_tone = |amp: f32, len: usize| -> Vec<f32> {
            (0..len)
                .map(|i| amp * (2.0 * PI * 1000.0 * i as f64 / 48_000.0).sin() as f32)
                .collect()
        };
        let mut cond = UllConditioner::new(48_000.0);
        let mut warmup = make_room_noise(9600);
        cond.process_slice(&mut warmup);
        let tone1_in = make_tone(0.10, 9600);
        let mut tone1 = tone1_in.clone();
        cond.process_slice(&mut tone1);
        let g1 = block_rms(&tone1[4800..]) / block_rms(&tone1_in[4800..]);
        let mut pause1 = vec![0.0_f32; 48_000 * 6];
        cond.process_slice(&mut pause1);
        let mut loud = make_tone(0.85, 48_000);
        cond.process_slice(&mut loud);
        let mut pause2 = vec![0.0_f32; 48_000 * 2];
        cond.process_slice(&mut pause2);
        let tone2_in = make_tone(0.10, 9600);
        let mut tone2 = tone2_in.clone();
        cond.process_slice(&mut tone2);
        let g2 = block_rms(&tone2[4800..]) / block_rms(&tone2_in[4800..]);
        let mut fresh = UllConditioner::new(48_000.0);
        let mut fresh_warmup = make_room_noise(9600);
        fresh.process_slice(&mut fresh_warmup);
        let tone3_in = make_tone(0.10, 9600);
        let mut tone3 = tone3_in.clone();
        fresh.process_slice(&mut tone3);
        let g3 = block_rms(&tone3[4800..]) / block_rms(&tone3_in[4800..]);
        assert!((1.38..=1.45).contains(&g1), "expected static +3 dB gain, got {g1:.4}x");
        assert!((g2 - g1).abs() < 0.01, "ULL gain drifted across pauses and loud burst: {g1:.4}x -> {g2:.4}x");
        assert!((g3 - g1).abs() < 0.001, "ULL gain differed across sessions: {g1:.4}x vs {g3:.4}x");
    }

    #[test]
    fn ull_conditioner_suppresses_noisy_mic_above_minus_44_db_without_boosting_silence() {
        let mut cond = UllConditioner::new(48_000.0);
        let noise_amp = db_to_lin(-34.0) as f32;
        let mut rng = 0xA1B2_C3D4_u32;
        let mut tail = Vec::new();
        for b in 0..500 {
            let mut blk = [0.0_f32; 96];
            for s in &mut blk {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                *s = ((rng >> 16) as f32 / 32768.0 - 1.0) * noise_amp * 1.732;
            }
            cond.process_slice(&mut blk);
            if b >= 420 {
                tail.extend_from_slice(&blk);
            }
        }
        let out_db = 20.0 * block_rms(&tail).max(1e-6).log10();
        assert!(
            out_db < -50.0,
            "noisy -34 dBFS mic must be attenuated below -50 dBFS without silence boost, got {out_db:.2} dBFS"
        );
        assert!(cond.is_quiet(), "steady noisy mic idle floor must report quiet");
    }

    #[test]
    fn ull_conditioner_notches_mains_hum_harmonics_before_hpf() {
        let mut cond = UllConditioner::new(48_000.0);
        let mut in_tail = Vec::new();
        let mut out_tail = Vec::new();
        for b in 0..350 {
            let mut blk = [0.0_f32; 96];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * 96 + i) as f64 / 48_000.0;
                *s = 0.06 * (2.0 * PI * 50.0 * t).sin() as f32
                    + 0.05 * (2.0 * PI * 100.0 * t).sin() as f32
                    + 0.04 * (2.0 * PI * 150.0 * t).sin() as f32
                    + 0.03 * (2.0 * PI * 200.0 * t).sin() as f32;
            }
            if b >= 300 {
                in_tail.extend_from_slice(&blk);
            }
            cond.process_slice(&mut blk);
            if b >= 300 {
                out_tail.extend_from_slice(&blk);
            }
        }
        let atten_db = 20.0 * (block_rms(&out_tail) / block_rms(&in_tail)).log10();
        assert!(
            atten_db <= -18.0,
            "ULL conditioner must attenuate 50/100/150/200 Hz hum >= 18 dB, got {atten_db:.2} dB"
        );
    }

    #[test]
    fn ull_conditioner_preserves_quiet_sibilants_over_background_hiss() {
        let mut cond = UllConditioner::new(48_000.0);
        let hiss_amp = db_to_lin(-52.0) as f32;
        let rumble_amp = db_to_lin(-36.0) as f32;
        let sib_amp = db_to_lin(-35.0) as f32;
        let mut rng = 0x55AA_33CC_u32;
        for b in 0..300 {
            let mut blk = [0.0_f32; 96];
            for (i, s) in blk.iter_mut().enumerate() {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let hiss = ((rng >> 16) as f32 / 32768.0 - 1.0) * hiss_amp * 1.732;
                let t = (b * 96 + i) as f64 / 48_000.0;
                let rumble = rumble_amp * (2.0 * PI * 130.0 * t).sin() as f32;
                *s = hiss + rumble;
            }
            cond.process_slice(&mut blk);
        }
        let mut sib_in = Vec::new();
        let mut sib_out = Vec::new();
        for b in 300..360 {
            let mut blk = [0.0_f32; 96];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * 96 + i) as f64 / 48_000.0;
                let sib = sib_amp * 0.9 * (2.0 * PI * 5500.0 * t).sin() as f32
                    + sib_amp * 0.7 * (2.0 * PI * 7200.0 * t).sin() as f32;
                let rumble = rumble_amp * (2.0 * PI * 130.0 * t).sin() as f32;
                *s = sib + rumble;
                if b >= 325 {
                    sib_in.push(sib);
                }
            }
            cond.process_slice(&mut blk);
            if b >= 325 {
                sib_out.extend_from_slice(&blk);
            }
        }
        let mut hp = crate::filters::Biquad::high_pass(48_000.0, 3500.0, core::f64::consts::FRAC_1_SQRT_2);
        let mut lp = crate::filters::Biquad::low_pass(48_000.0, 300.0, core::f64::consts::FRAC_1_SQRT_2);
        let mut sib_high = sib_out.clone();
        let mut sib_low = sib_out;
        hp.process_slice(&mut sib_high);
        lp.process_slice(&mut sib_low);
        let ratio = block_rms(&sib_high[96..]) / block_rms(&sib_in[96..]);
        let rumble_out_db = 20.0 * block_rms(&sib_low[96..]).max(1e-6).log10();
        assert!(
            ratio >= 0.75,
            "quiet sibilant must survive rumble/hiss floor without gating, got {ratio:.3}"
        );
        assert!(
            rumble_out_db < -50.0,
            "steady 130 Hz rumble must stay suppressed while sibilants pass, got {rumble_out_db:.2} dBFS"
        );
    }

    #[test]
    fn ull_conditioner_never_eats_sustained_quiet_speech() {
        let mut cond = UllConditioner::new(48_000.0);
        let noise_amp = db_to_lin(-52.0) as f32;
        let speech_amp = db_to_lin(-30.0) as f32;
        let mut rng = 0x1357_9BDF_u32;
        for _ in 0..200 {
            let mut blk = [0.0_f32; 96];
            for s in &mut blk {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                *s = ((rng >> 16) as f32 / 32768.0 - 1.0) * noise_amp * 1.732;
            }
            cond.process_slice(&mut blk);
        }
        let mut in_tail = Vec::new();
        let mut out_tail = Vec::new();
        for b in 0..1000 {
            let mut blk = [0.0_f32; 96];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * 96 + i) as f64 / 48_000.0;
                let env = 0.65 + 0.35 * (2.0 * PI * 3.5 * t).sin();
                let voice = speech_amp
                    * env as f32
                    * (0.7 * (2.0 * PI * 240.0 * t).sin() as f32
                        + 0.6 * (2.0 * PI * 720.0 * t).sin() as f32
                        + 0.3 * (2.0 * PI * 1440.0 * t).sin() as f32);
                *s = voice;
                if b >= 850 {
                    in_tail.push(voice);
                }
            }
            cond.process_slice(&mut blk);
            if b >= 850 {
                out_tail.extend_from_slice(&blk);
            }
        }
        let ratio = block_rms(&out_tail) / block_rms(&in_tail);
        assert!(
            ratio >= 0.90,
            "sustained 2s quiet speech must never be eaten by floor tracker, got {ratio:.3}"
        );
    }

    #[test]
    fn hq_pipeline_notches_mains_hum_harmonics_before_hpf() {
        let mut pipe = crate::denoiser::CausalHqPipeline::new(
            Box::new(crate::denoiser::NullDenoiser),
            true,
            false,
            15.0,
            None,
        );
        let mut in_harmonics = Vec::new();
        let mut out_tail = Vec::new();
        for b in 0..160 {
            let mut inp = [0.0_f32; FRAME_LEN];
            for (i, s) in inp.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                let h50 = 0.08 * (2.0 * PI * 50.0 * t).sin() as f32;
                let h_upper = 0.06 * (2.0 * PI * 100.0 * t).sin() as f32
                    + 0.04 * (2.0 * PI * 150.0 * t).sin() as f32
                    + 0.03 * (2.0 * PI * 200.0 * t).sin() as f32;
                *s = h50 + h_upper;
                if b >= 140 {
                    in_harmonics.push(h_upper);
                }
            }
            let mut out = [0.0_f32; FRAME_LEN];
            let _ = pipe.process_frame(&inp, &mut out).unwrap();
            if b >= 140 {
                out_tail.extend_from_slice(&out);
            }
        }
        let atten_db = 20.0 * (block_rms(&out_tail) / block_rms(&in_harmonics)).log10();
        assert!(
            atten_db <= -14.0,
            "CausalHqPipeline must notch 100/150/200 Hz harmonics >= 14 dB, got {atten_db:.2} dB"
        );
    }

    #[test]
    fn makeup_agc_calibrates_quiet_mic_steadily_without_pumping_or_noise_boost() {
        let mut agc = crate::expander::MakeupAgc::new(48_000.0);
        let quiet_amp = (db_to_lin(-26.0) * 2.0_f64.sqrt()) as f32;
        let mut out_tail = Vec::new();
        for b in 0..260 {
            let mut blk = [0.0_f32; FRAME_LEN];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = quiet_amp * (2.0 * PI * 300.0 * t).sin() as f32;
            }
            agc.process_block(&mut blk, true);
            if b >= 220 {
                out_tail.extend_from_slice(&blk);
            }
        }
        let out_db = 20.0 * block_rms(&out_tail).max(1e-6).log10();
        assert!(
            out_db >= -21.5 && out_db <= -19.0,
            "quiet -26 dBFS mic should gently calibrate to ~-20.4 dBFS, got {out_db:.2} dBFS"
        );
        let calibrated_gain = agc.gain_db();
        for _ in 0..600 {
            let mut silence = [0.0_f32; FRAME_LEN];
            agc.process_block(&mut silence, false);
        }
        assert!(
            (agc.gain_db() - calibrated_gain).abs() < 1e-4,
            "6s pause must keep calibrated gain rock-solid, before={calibrated_gain:.2} after={:.2}",
            agc.gain_db()
        );
        let tail_amp = (db_to_lin(-34.0) * 2.0_f64.sqrt()) as f32;
        for b in 0..100 {
            let mut tail = [0.0_f32; FRAME_LEN];
            for (i, s) in tail.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = tail_amp * (2.0 * PI * 300.0 * t).sin() as f32;
            }
            agc.process_block(&mut tail, true);
        }
        assert!(
            (agc.gain_db() - calibrated_gain).abs() < 1e-4,
            "quiet hangover tails inside speech_active must not inflate calibrated gain, before={calibrated_gain:.2} after={:.2}",
            agc.gain_db()
        );
        for b in 0..40 {
            let mut loud = [0.0_f32; FRAME_LEN];
            for (i, s) in loud.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = 0.65 * (2.0 * PI * 440.0 * t).sin() as f32;
            }
            agc.process_block(&mut loud, true);
        }
        assert!(
            (agc.gain_db() - calibrated_gain).abs() < 0.25,
            "short loud burst must not yank calibrated gain down, before={calibrated_gain:.2} after={:.2}",
            agc.gain_db()
        );
        agc.set_downstream_gain(2.0);
        for b in 0..100 {
            let mut blk = [0.0_f32; FRAME_LEN];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = quiet_amp * (2.0 * PI * 300.0 * t).sin() as f32;
            }
            agc.process_block(&mut blk, true);
        }
        assert!(
            agc.gain_db() <= 0.1,
            "raising downstream input gain to 2.0 must cap MakeupAgc promptly even during speech, got {:.2} dB",
            agc.gain_db()
        );

        let mut noisy_agc = crate::expander::MakeupAgc::new(48_000.0);
        let floor_amp = (db_to_lin(-55.0) * 2.0_f64.sqrt()) as f32;
        for b in 0..50 {
            let mut blk = [0.0_f32; FRAME_LEN];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = floor_amp * (2.0 * PI * 500.0 * t).sin() as f32;
            }
            noisy_agc.process_block(&mut blk, false);
        }
        for b in 0..260 {
            let mut blk = [0.0_f32; FRAME_LEN];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = quiet_amp * (2.0 * PI * 300.0 * t).sin() as f32;
            }
            noisy_agc.process_block(&mut blk, true);
        }
        assert!(
            noisy_agc.gain_db() <= 3.1,
            "noise floor at -55 dBFS must cap boost at +3 dB (<= -52 dBFS output floor), got {:.2} dB",
            noisy_agc.gain_db()
        );

        let mut loud_agc = crate::expander::MakeupAgc::new(48_000.0);
        let loud_amp = (db_to_lin(-14.0) * 2.0_f64.sqrt()) as f32;
        for b in 0..200 {
            let mut blk = [0.0_f32; FRAME_LEN];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = loud_amp * (2.0 * PI * 300.0 * t).sin() as f32;
            }
            loud_agc.process_block(&mut blk, true);
        }
        assert!(
            loud_agc.gain_db().abs() < 1e-4,
            "loud -14 dBFS mic must remain untouched at 0 dB, got {:.2} dB",
            loud_agc.gain_db()
        );

        let mut pipe = crate::denoiser::CausalHqPipeline::new(
            Box::new(crate::denoiser::NullDenoiser),
            false,
            true,
            15.0,
            None,
        );
        for b in 0..220 {
            let inp: [f32; FRAME_LEN] = core::array::from_fn(|i| {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                quiet_amp * (2.0 * PI * 300.0 * t).sin() as f32
            });
            let mut out = [0.0_f32; FRAME_LEN];
            let _ = pipe.process_frame(&inp, &mut out).unwrap();
        }
        let before_gap = pipe.agc_gain_db();
        assert!(before_gap > 3.0, "pipeline should have calibrated quiet mic, got {before_gap:.2}");
        pipe.reset_keep_calibration().unwrap();
        assert_eq!(pipe.agc_gain_db(), before_gap);
        pipe.reset().unwrap();
        assert_eq!(pipe.agc_gain_db(), 0.0);
    }

    #[test]
    fn makeup_agc_restores_saved_calibration_without_jump_or_drift() {
        let mut agc = crate::expander::MakeupAgc::new(48_000.0);
        assert!(!agc.is_calibrated());
        agc.apply_saved_calibration(4.2);
        assert!(agc.is_calibrated());
        assert!((agc.gain_db() - 4.2).abs() < 1e-4);
        let speech_amp = (db_to_lin(-24.0) * 2.0_f64.sqrt()) as f32;
        let mut first_block = [0.0_f32; FRAME_LEN];
        for (i, s) in first_block.iter_mut().enumerate() {
            let t = i as f64 / 48_000.0;
            *s = speech_amp * (2.0 * PI * 300.0 * t).sin() as f32;
        }
        let in_rms = block_rms(&first_block);
        agc.process_block(&mut first_block, true);
        let out_rms = block_rms(&first_block);
        let first_gain_db = 20.0 * (out_rms / in_rms).log10();
        assert!((first_gain_db - 4.2).abs() < 0.05, "expected immediate 4.2 dB on frame 1, got {first_gain_db:.3}");
        for b in 1..200 {
            let mut blk = [0.0_f32; FRAME_LEN];
            for (i, s) in blk.iter_mut().enumerate() {
                let t = (b * FRAME_LEN + i) as f64 / 48_000.0;
                *s = speech_amp * (2.0 * PI * 300.0 * t).sin() as f32;
            }
            agc.process_block(&mut blk, true);
        }
        assert!((agc.gain_db() - 4.2).abs() < 0.05, "saved calibration drifted on matching speech: {:.3}", agc.gain_db());
        agc.reset();
        assert!(!agc.is_calibrated());
        assert_eq!(agc.gain_db(), 0.0);
    }

    #[test]
    fn soft_expander_holds_word_tails_during_brief_consonant_dip() {
        let mut expander = SoftExpander::new(48_000.0);
        let noise_amp = db_to_lin(-55.0) as f32;
        for b in 0..80 {
            let mut block = [0.0_f32; FRAME_LEN];
            for (i, s) in block.iter_mut().enumerate() {
                *s = ((b * FRAME_LEN + i) as f64 * 0.73).sin() as f32 * noise_amp;
            }
            expander.process_block(&mut block);
        }
        let vowel_amp = db_to_lin(-18.0) as f32;
        for b in 0..10 {
            let mut block = [0.0_f32; FRAME_LEN];
            for (i, s) in block.iter_mut().enumerate() {
                *s = (2.0 * PI * 250.0 * (b * FRAME_LEN + i) as f64 / 48_000.0).sin() as f32 * vowel_amp;
            }
            expander.process_block(&mut block);
        }
        let dip_amp = db_to_lin(-52.0) as f32;
        let mut dip_in = [0.0_f32; FRAME_LEN];
        for (i, s) in dip_in.iter_mut().enumerate() {
            *s = (2.0 * PI * 6000.0 * i as f64 / 48_000.0).sin() as f32 * dip_amp;
        }
        let mut preserved = 0.0;
        for _ in 0..5 {
            let mut blk = dip_in;
            expander.process_block(&mut blk);
            preserved = block_rms(&blk) / block_rms(&dip_in);
        }
        assert!(
            preserved >= 0.85,
            "50ms dip right after speech must stay open via hold timer, got {preserved:.3}"
        );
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
            codec: UllCodec::Opus,
            has_redundant_prev: false,
            cap_adpcm: true,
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
                codec: UllCodec::Opus,
                has_redundant_prev: false,
                cap_adpcm: false,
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
            codec: UllCodec::Opus,
            has_redundant_prev: false,
            cap_adpcm: false,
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
                    codec: UllCodec::Opus,
                    has_redundant_prev: false,
                    cap_adpcm: false,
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

    #[test]
    fn adpcm_ull_codec_is_zero_delay_high_snr_and_recovers_lost_packets() {
        let mut enc = AdpcmEncoder::new();
        let total = 96 * 20;
        let input: Vec<f32> = (0..total)
            .map(|i| 0.35 * (2.0 * PI * 440.0 * i as f64 / 48_000.0).sin() as f32)
            .collect();
        let mut decoded = Vec::with_capacity(total);
        let mut buf = [0u8; 64];
        for chunk in input.chunks_exact(96) {
            let n = enc.encode_block(chunk, &mut buf).unwrap();
            assert_eq!(n, 51);
            let mut out = [0.0_f32; 96];
            assert_eq!(decode_adpcm_block(&buf[..n], 96, &mut out), Some(96));
            decoded.extend_from_slice(&out);
        }
        let sig_energy: f64 = input[96..].iter().map(|s| f64::from(*s).powi(2)).sum();
        let err_energy: f64 = input[96..]
            .iter()
            .zip(decoded[96..].iter())
            .map(|(a, b)| (f64::from(*a) - f64::from(*b)).powi(2))
            .sum();
        let snr_db = 10.0 * (sig_energy / err_energy.max(1e-12)).log10();
        assert!(snr_db > 30.0, "expected ADPCM SNR > 30 dB, got {snr_db:.2} dB");

        let mut ring = JitterRing::new();
        let h0 = UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2,
            dtx_silence: false,
            codec: UllCodec::Adpcm,
            has_redundant_prev: false,
            cap_adpcm: true,
            seq: 10,
            capture_epoch: 1,
            timestamp_samples: 0,
            rx_loss_pct: 0,
        };
        ring.push_packet(&h0, &[0.2_f32; 96], 0);
        let h2 = UltraVoiceHeader {
            seq: 12,
            timestamp_samples: 192,
            has_redundant_prev: true,
            ..h0
        };
        assert!(ring.needs_previous_seq(&h2));
        assert!(ring.push_recovered_previous(11, &[0.3_f32; 96]));
        ring.push_packet(&h2, &[0.4_f32; 96], 4000);
        assert_eq!(ring.buffered_samples(), 288);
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
        let mut s_rng = 0x51A7_2026_u32;
        let noise_frames: Vec<[f32; FRAME_LEN]> = (0..60)
            .map(|_| {
                std::array::from_fn(|_| {
                    s_rng = s_rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    ((s_rng >> 16) as f32 / 32768.0 - 1.0) * 0.03
                })
            })
            .collect();
        let mut noise_in_sq = 0.0_f64;
        let mut noise_in_n = 0usize;
        for f in &noise_frames[30..] {
            for &s in f {
                noise_in_sq += f64::from(s) * f64::from(s);
                noise_in_n += 1;
            }
        }
        let noise_in_db = 20.0 * (noise_in_sq / noise_in_n as f64).sqrt().max(1e-6).log10();
        let mut tail_db = [0.0_f64; 4];
        for (idx, strength) in [5.0_f32, 15.0, 25.0, 30.0].into_iter().enumerate() {
            let mut d = DeepFilterOrtDenoiser::from_bytes(&bytes, strength, 0.0, "ort").unwrap();
            let mut out = [0.0_f32; FRAME_LEN];
            let mut sum_sq = 0.0_f64;
            let mut count = 0usize;
            for (fi, f) in noise_frames.iter().enumerate() {
                d.process_frame(f, &mut out).unwrap();
                if fi >= 30 {
                    for &s in &out {
                        sum_sq += f64::from(s) * f64::from(s);
                        count += 1;
                    }
                }
            }
            tail_db[idx] = 20.0 * (sum_sq / count as f64).sqrt().max(1e-6).log10();
        }
        let atten: Vec<f64> = tail_db.iter().map(|t| noise_in_db - t).collect();
        eprintln!(
            "[DF3_SLIDER] in={noise_in_db:.1}dB | s5={:.1}dB(-{:.1}) s15={:.1}dB(-{:.1}) s25={:.1}dB(-{:.1}) s30={:.1}dB(-{:.1})",
            tail_db[0], atten[0], tail_db[1], atten[1], tail_db[2], atten[2], tail_db[3], atten[3]
        );
        assert!(atten[0] >= 4.0 && atten[0] <= 7.0, "s5 expected ~5 dB atten, got {:.1} dB", atten[0]);
        assert!(atten[1] >= 13.5 && atten[1] <= 17.0, "s15 expected ~15 dB atten, got {:.1} dB", atten[1]);
        assert!(atten[2] >= 23.0 && atten[2] <= 27.5, "s25 expected ~25 dB atten, got {:.1} dB", atten[2]);
        assert!(atten[3] >= 30.0, "s30 expected >= 30 dB atten, got {:.1} dB", atten[3]);
        ort.reset().unwrap();
        for (f, expected) in frames.iter().zip(run1.iter()) {
            let mut out = [0.0_f32; FRAME_LEN];
            ort.process_frame(f, &mut out).unwrap();
            for (&a, &b) in out.iter().zip(expected.iter()) {
                assert!((a - b).abs() < 1e-6, "post-reset determinism diff {}", (a - b).abs());
            }
        }
        if let Ok(wav_path) = std::env::var("ZABOR_BENCH_WAV") {
            let raw = std::fs::read(&wav_path).unwrap();
            let mut pos = 12usize;
            let mut pcm = Vec::new();
            while pos + 8 <= raw.len() {
                let id = &raw[pos..pos + 4];
                let sz = u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]) as usize;
                pos += 8;
                if pos + sz > raw.len() {
                    break;
                }
                if id == b"data" {
                    for ch in raw[pos..pos + sz].chunks_exact(4) {
                        pcm.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
                    }
                    break;
                }
                pos += sz + (sz & 1);
            }
            let measure = |name: &str, d: &mut dyn VoiceDenoiser| {
                let mut times = Vec::new();
                let mut sp_sq = 0.0_f64;
                let mut sp_n = 0usize;
                let mut q_sq = 0.0_f64;
                let mut q_n = 0usize;
                let mut over_10ms = 0usize;
                let mut prev = 0.0_f32;
                let mut max_jump = 0.0_f32;
                let mut out_f = [0.0_f32; FRAME_LEN];
                let mut in_f = [0.0_f32; FRAME_LEN];
                for chunk in pcm.chunks_exact(FRAME_LEN) {
                    in_f.copy_from_slice(chunk);
                    let in_r = block_rms(&in_f);
                    let t0 = std::time::Instant::now();
                    d.process_frame(&in_f, &mut out_f).unwrap();
                    let us = t0.elapsed().as_micros() as u64;
                    times.push(us);
                    if us > 10_000 {
                        over_10ms += 1;
                    }
                    for &s in &out_f {
                        let j = (s - prev).abs();
                        if j > max_jump {
                            max_jump = j;
                        }
                        prev = s;
                    }
                    if in_r > 0.015 {
                        for &s in &out_f {
                            sp_sq += f64::from(s) * f64::from(s);
                            sp_n += 1;
                        }
                    } else if in_r < 0.002 {
                        for &s in &out_f {
                            q_sq += f64::from(s) * f64::from(s);
                            q_n += 1;
                        }
                    }
                }
                times.sort_unstable();
                let p = |q: f64| times[((times.len().saturating_sub(1)) as f64 * q) as usize];
                let sp_db = 20.0 * (sp_sq / sp_n.max(1) as f64).sqrt().max(1e-6).log10();
                let q_db = 20.0 * (q_sq / q_n.max(1) as f64).sqrt().max(1e-6).log10();
                eprintln!(
                    "[BENCH] {name}: p50={}us p95={}us p99={}us max={}us over10ms={over_10ms}/{} speech={sp_db:.1}dB quiet={q_db:.1}dB max_jump={max_jump:.3}",
                    p(0.50), p(0.95), p(0.99), *times.last().unwrap_or(&0), times.len()
                );
            };
            for s in [5.0_f32, 10.0, 15.0, 20.0, 25.0, 30.0] {
                let mut d = DeepFilterOrtDenoiser::from_bytes(&bytes, s, 0.0, "df3-ll").unwrap();
                measure(&format!("df3_ll_s{s}"), &mut d);
            }
            for s in [15.0_f32, 19.0, 30.0] {
                let mut d = crate::denoiser::RnnoiseV02::new(s).unwrap();
                measure(&format!("rnnoise_s{s}"), &mut d);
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

        if let Ok(wav_path) = std::env::var("ZABOR_TEST_WAV") {
            let raw = std::fs::read(&wav_path).expect("read ZABOR_TEST_WAV");
            let mut pos = 12usize;
            let mut pcm = Vec::new();
            while pos + 8 <= raw.len() {
                let id = &raw[pos..pos + 4];
                let sz = u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]) as usize;
                pos += 8;
                if pos + sz > raw.len() {
                    break;
                }
                if id == b"data" {
                    for ch in raw[pos..pos + sz].chunks_exact(4) {
                        pcm.push(f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]));
                    }
                    break;
                }
                pos += sz + (sz & 1);
            }
            assert!(pcm.len() > 48_000 * 5);
            let mut stress = Vec::with_capacity(pcm.len() + 48_000 * 2);
            for i in 0..24_000 {
                let t = i as f64 / 48_000.0;
                stress.push((0.92 * (2.0 * PI * 48.0 * t).sin()) as f32);
            }
            stress.extend(std::iter::repeat_n(0.0_f32, 9_600));
            stress.push(0.95);
            stress.push(-0.90);
            stress.push(0.70);
            stress.extend(std::iter::repeat_n(0.0_f32, 9_597));
            stress.extend_from_slice(&pcm);

            let df_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../zabor-native/assets/models/DeepFilterNet3_ll_onnx.tar.gz");
            let df_bytes = std::fs::read(&df_path).unwrap();

            for (label, scale, use_df, _use_rnn) in [
                ("df3_ll_normal", 1.0_f32, true, false),
                ("df3_ll_whisper_m18db", 0.125_f32, true, false),
                ("rnnoise_normal", 1.0_f32, false, true),
                ("rnnoise_whisper_m18db", 0.125_f32, false, true),
            ] {
                let mut denoiser: Box<dyn crate::denoiser::VoiceDenoiser> = if use_df {
                    Box::new(
                        crate::denoiser::DeepFilterOrtDenoiser::from_bytes(
                            &df_bytes,
                            15.0,
                            0.025,
                            "df3-ll",
                        )
                        .unwrap(),
                    )
                } else {
                    Box::new(crate::denoiser::RnnoiseV02::new(19.0).unwrap())
                };
                let mut dc = crate::filters::DcBlocker::new(48_000.0, 20.0);
                let mut hpf = crate::filters::Biquad::high_pass(
                    48_000.0,
                    75.0,
                    core::f64::consts::FRAC_1_SQRT_2,
                );
                let mut notch = crate::filters::AdaptiveNotchBank::new(48_000.0);
                let mut sg_raw = SileroSpeechGate::from_bytes(&bytes).unwrap();
                let mut sg_post = SileroSpeechGate::from_bytes(&bytes).unwrap();
                let mut delay_buf = [[0.0_f32; FRAME_LEN]; 4];
                let mut idx = 0usize;
                let delay_frames = (denoiser.algorithmic_delay_samples() / FRAME_LEN).min(3);
                let blow_end_frame = (24_000 + 9_600 + 9_600) / FRAME_LEN;
                let mut raw_states = Vec::new();
                let mut post_states = Vec::new();
                let mut raw_blow = 0usize;
                let mut post_blow = 0usize;
                let mut raw_only = 0usize;
                let mut post_only = 0usize;
                let mut raw_quiet_open = 0usize;
                let mut post_quiet_open = 0usize;
                let mut quiet_frames = 0usize;
                for (fi, chunk) in stress.chunks_exact(FRAME_LEN).enumerate() {
                    let mut inp = [0.0_f32; FRAME_LEN];
                    for (d, &s) in inp.iter_mut().zip(chunk.iter()) {
                        *d = if fi >= blow_end_frame { s * scale } else { s };
                    }
                    let in_r = block_rms(&inp);
                    let mut clean = inp;
                    dc.process_slice(&mut clean);
                    hpf.process_slice(&mut clean);
                    notch.process_block(&mut clean);
                    delay_buf[idx].copy_from_slice(&clean);
                    let read_idx = (idx + 4 - delay_frames) % 4;
                    idx = (idx + 1) % 4;
                    let mut den_out = [0.0_f32; FRAME_LEN];
                    denoiser.process_frame(&clean, &mut den_out).unwrap();
                    let mut g_raw_out = den_out;
                    let mut g_post_out = den_out;
                    sg_raw.process_frame(&delay_buf[read_idx], &mut g_raw_out).unwrap();
                    let post_analysis = den_out;
                    sg_post.process_frame(&post_analysis, &mut g_post_out).unwrap();
                    let ro = sg_raw.is_speech_active();
                    let po = sg_post.is_speech_active();
                    if fi < blow_end_frame {
                        if ro {
                            raw_blow += 1;
                        }
                        if po {
                            post_blow += 1;
                        }
                    } else {
                        raw_states.push(ro);
                        post_states.push(po);
                        if ro && !po {
                            raw_only += 1;
                        } else if po && !ro {
                            post_only += 1;
                        }
                        if in_r < 0.002 * f64::from(scale) {
                            quiet_frames += 1;
                            if ro {
                                raw_quiet_open += 1;
                            }
                            if po {
                                post_quiet_open += 1;
                            }
                        }
                    }
                }
                let count_gaps = |st: &[bool]| -> usize {
                    let mut gaps = 0usize;
                    let mut seen_open = false;
                    let mut closed_run = 0usize;
                    for &v in st {
                        if v {
                            if seen_open && (1..=15).contains(&closed_run) {
                                gaps += 1;
                            }
                            seen_open = true;
                            closed_run = 0;
                        } else if seen_open {
                            closed_run += 1;
                        }
                    }
                    gaps
                };
                let n = raw_states.len().max(1) as f64;
                let r_pct = 100.0 * raw_states.iter().filter(|&&x| x).count() as f64 / n;
                let p_pct = 100.0 * post_states.iter().filter(|&&x| x).count() as f64 / n;
                let rq_pct = 100.0 * raw_quiet_open as f64 / quiet_frames.max(1) as f64;
                let pq_pct = 100.0 * post_quiet_open as f64 / quiet_frames.max(1) as f64;
                eprintln!(
                    "[COMPARE] {label}: RAW(open={r_pct:.1}%, blow={raw_blow}, gaps={}, quiet_open={rq_pct:.1}%) vs POST(open={p_pct:.1}%, blow={post_blow}, gaps={}, quiet_open={pq_pct:.1}%) | raw_only={raw_only} post_only={post_only}",
                    count_gaps(&raw_states),
                    count_gaps(&post_states),
                );
                assert!(raw_blow == 0, "{label}: blow/knock must not open raw-aligned Silero ({raw_blow})");
                assert!(r_pct > 25.0, "{label}: raw-aligned Silero missed speech ({r_pct:.1}%)");
            }
            for (label, scale, use_df, use_rnn) in [
                ("silero_normal_after_blow", 1.0_f32, false, false),
                ("silero_whisper_minus18db_after_blow", 0.125_f32, false, false),
                ("df3_ll_plus_silero", 1.0_f32, true, false),
                ("rnnoise_plus_silero", 1.0_f32, false, true),
            ] {
                let denoiser: Box<dyn crate::denoiser::VoiceDenoiser> = if use_df {
                    Box::new(
                        crate::denoiser::DeepFilterOrtDenoiser::from_bytes(
                            &df_bytes,
                            15.0,
                            0.025,
                            "df3-ll",
                        )
                        .unwrap(),
                    )
                } else if use_rnn {
                    Box::new(crate::denoiser::RnnoiseV02::new(19.0).unwrap())
                } else {
                    Box::new(crate::denoiser::NullDenoiser)
                };
                let sg = SileroSpeechGate::from_bytes(&bytes).unwrap();
                let mut pipe = crate::denoiser::CausalHqPipeline::new(
                    denoiser,
                    use_df || use_rnn,
                    use_df || use_rnn,
                    15.0,
                    None,
                )
                .with_speech_gate(Some(sg));
                let mut blow_opened = 0usize;
                let mut voice_open = 0usize;
                let mut voice_frames = 0usize;
                let mut voice_sq = 0.0_f64;
                let mut voice_n = 0usize;
                let mut quiet_sq = 0.0_f64;
                let mut quiet_n = 0usize;
                let blow_end_frame = (24_000 + 9_600 + 9_600) / FRAME_LEN;
                for (fi, chunk) in stress.chunks_exact(FRAME_LEN).enumerate() {
                    let mut inp = [0.0_f32; FRAME_LEN];
                    for (d, &s) in inp.iter_mut().zip(chunk.iter()) {
                        *d = if fi >= blow_end_frame { s * scale } else { s };
                    }
                    let mut out = [0.0_f32; FRAME_LEN];
                    let _ = pipe.process_frame(&inp, &mut out).unwrap();
                    if fi < blow_end_frame {
                        if pipe.is_speech_active() {
                            blow_opened += 1;
                        }
                    } else {
                        voice_frames += 1;
                        let in_r = block_rms(&inp);
                        if pipe.is_speech_active() {
                            voice_open += 1;
                        }
                        if in_r > 0.008 * f64::from(scale) {
                            for &s in &out {
                                voice_sq += f64::from(s) * f64::from(s);
                                voice_n += 1;
                            }
                        } else if in_r < 0.002 * f64::from(scale) {
                            for &s in &out {
                                quiet_sq += f64::from(s) * f64::from(s);
                                quiet_n += 1;
                            }
                        }
                    }
                }
                let open_pct = 100.0 * voice_open as f64 / voice_frames.max(1) as f64;
                let v_db = 20.0 * (voice_sq / voice_n.max(1) as f64).sqrt().max(1e-6).log10();
                let q_db = 20.0 * (quiet_sq / quiet_n.max(1) as f64).sqrt().max(1e-6).log10();
                eprintln!(
                    "[REAL_VOICE] {label}: blow_open_frames={blow_opened} voice_open={open_pct:.1}% speech_rms={v_db:.1}dB quiet_rms={q_db:.1}dB"
                );
                assert!(blow_opened == 0, "{label}: blow/knock must not open Silero (opened {blow_opened})");
                assert!(open_pct > 25.0, "{label}: Silero failed to recognize real speech ({open_pct:.1}%)");
            }
            let mut ull = UllConditioner::new(48_000.0);
            let mut enc = AdpcmEncoder::new();
            let mut buf = [0u8; 64];
            let mut sp_sq = 0.0_f64;
            let mut sp_n = 0usize;
            let mut q_sq = 0.0_f64;
            let mut q_n = 0usize;
            for chunk in pcm.chunks_exact(96) {
                let in_r = block_rms(chunk);
                let mut work = [0.0_f32; 96];
                work.copy_from_slice(chunk);
                ull.process_slice(&mut work);
                let n = enc.encode_block(&work, &mut buf).unwrap();
                let mut dec = [0.0_f32; 96];
                let _ = decode_adpcm_block(&buf[..n], 96, &mut dec).unwrap();
                if in_r > 0.015 {
                    for &s in &dec {
                        sp_sq += f64::from(s) * f64::from(s);
                        sp_n += 1;
                    }
                } else if in_r < 0.002 {
                    for &s in &dec {
                        q_sq += f64::from(s) * f64::from(s);
                        q_n += 1;
                    }
                }
            }
            let sp_db = 20.0 * (sp_sq / sp_n.max(1) as f64).sqrt().max(1e-6).log10();
            let q_db = 20.0 * (q_sq / q_n.max(1) as f64).sqrt().max(1e-6).log10();
            eprintln!("[REAL_VOICE] ull_plus_adpcm: speech_rms={sp_db:.1}dB quiet_rms={q_db:.1}dB");
        }
    }
}
