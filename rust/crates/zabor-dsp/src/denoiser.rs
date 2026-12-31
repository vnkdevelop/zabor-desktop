use crate::expander::{Crossfader, MakeupAgc, SoftExpander, SoftLimiter};
use crate::filters::{AdaptiveNotchBank, Biquad, DcBlocker, UllConditioner, FRAME_LEN, SAMPLE_RATE};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DenoiserError {
    Init(String),
    Process,
}

impl core::fmt::Display for DenoiserError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Init(msg) => write!(f, "denoiser init failed: {msg}"),
            Self::Process => write!(f, "denoiser processing failed"),
        }
    }
}

impl std::error::Error for DenoiserError {}

pub trait VoiceDenoiser: Send {
    fn process_frame(
        &mut self,
        input: &[f32; FRAME_LEN],
        output: &mut [f32; FRAME_LEN],
    ) -> Result<(), DenoiserError>;
    fn set_strength(&mut self, strength: f32);
    fn reset(&mut self) -> Result<(), DenoiserError>;
    fn algorithmic_delay_samples(&self) -> usize;
    fn name(&self) -> &'static str;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NullDenoiser;

impl VoiceDenoiser for NullDenoiser {
    fn process_frame(
        &mut self,
        input: &[f32; FRAME_LEN],
        output: &mut [f32; FRAME_LEN],
    ) -> Result<(), DenoiserError> {
        output.copy_from_slice(input);
        Ok(())
    }

    fn set_strength(&mut self, _strength: f32) {}

    fn reset(&mut self) -> Result<(), DenoiserError> {
        Ok(())
    }

    fn algorithmic_delay_samples(&self) -> usize {
        0
    }

    fn name(&self) -> &'static str {
        "null"
    }
}

#[cfg(feature = "neural")]
pub struct RnnoiseV02 {
    model: rnnoise2::Denoiser,
    scaled_in: [f32; FRAME_LEN],
    hp_mem: [f32; 2],
    dry_delay: [[f32; FRAME_LEN]; 2],
    wet_mix: f32,
}

#[cfg(feature = "neural")]
impl RnnoiseV02 {
    pub fn new(strength: f32) -> Result<Self, DenoiserError> {
        if rnnoise2::Denoiser::frame_size() != FRAME_LEN {
            return Err(DenoiserError::Init("unexpected rnnoise frame size".into()));
        }
        let model = rnnoise2::Denoiser::new(None)
            .ok_or_else(|| DenoiserError::Init("rnnoise init returned none".into()))?;
        let mut this = Self {
            model,
            scaled_in: [0.0; FRAME_LEN],
            hp_mem: [0.0; 2],
            dry_delay: [[0.0; FRAME_LEN]; 2],
            wet_mix: 1.0,
        };
        this.set_strength(strength);
        Ok(this)
    }

    fn normalize_strength(strength: f32) -> f32 {
        if !strength.is_finite() {
            return 1.0;
        }
        let atten_db = if strength <= 1.0 {
            5.0 + 25.0 * strength.clamp(0.0, 1.0)
        } else {
            strength.clamp(5.0, 30.0)
        };
        if atten_db >= 29.5 {
            0.99
        } else {
            (1.0 - 10.0_f32.powf(-atten_db / 20.0)).clamp(0.0, 0.99)
        }
    }

    fn apply_matched_hpf(&mut self, input: &[f32; FRAME_LEN], out: &mut [f32; FRAME_LEN]) {
        const A0: f64 = -1.99599;
        const A1: f64 = 0.99600;
        const B0: f64 = -2.0;
        const B1: f64 = 1.0;
        for (dst, &xi) in out.iter_mut().zip(input.iter()) {
            let yi = xi + self.hp_mem[0];
            let m0 = f64::from(self.hp_mem[1]) + (B0 * f64::from(xi) - A0 * f64::from(yi));
            let m1 = B1 * f64::from(xi) - A1 * f64::from(yi);
            self.hp_mem[0] = m0 as f32;
            self.hp_mem[1] = m1 as f32;
            *dst = yi;
        }
    }
}

#[cfg(feature = "neural")]
impl VoiceDenoiser for RnnoiseV02 {
    fn process_frame(
        &mut self,
        input: &[f32; FRAME_LEN],
        output: &mut [f32; FRAME_LEN],
    ) -> Result<(), DenoiserError> {
        if input.iter().any(|s| !s.is_finite()) {
            output.fill(0.0);
            return Err(DenoiserError::Process);
        }
        let mut filtered_dry = [0.0_f32; FRAME_LEN];
        self.apply_matched_hpf(input, &mut filtered_dry);
        let aligned_dry = self.dry_delay[0];
        self.dry_delay[0] = self.dry_delay[1];
        self.dry_delay[1] = filtered_dry;
        for (dst, &src) in self.scaled_in.iter_mut().zip(input.iter()) {
            *dst = src * 32768.0;
        }
        let _ = self.model.process(&self.scaled_in, output);
        let wet = self.wet_mix;
        let dry = 1.0 - wet;
        for (dst, &src) in output.iter_mut().zip(aligned_dry.iter()) {
            let denoised = *dst / 32768.0;
            *dst = src * dry + denoised * wet;
            if !dst.is_finite() {
                *dst = 0.0;
            }
        }
        Ok(())
    }

    fn set_strength(&mut self, strength: f32) {
        self.wet_mix = Self::normalize_strength(strength);
    }

    fn reset(&mut self) -> Result<(), DenoiserError> {
        self.model = rnnoise2::Denoiser::new(None)
            .ok_or_else(|| DenoiserError::Init("rnnoise reset failed".into()))?;
        self.scaled_in.fill(0.0);
        self.hp_mem = [0.0; 2];
        self.dry_delay = [[0.0; FRAME_LEN]; 2];
        Ok(())
    }

    fn algorithmic_delay_samples(&self) -> usize {
        2 * FRAME_LEN
    }

    fn name(&self) -> &'static str {
        "rnnoise-v02"
    }
}

#[cfg(feature = "neural")]
pub use crate::df_ort::DeepFilterOrtDenoiser;
#[cfg(feature = "neural")]
pub use crate::silero_ort::SileroSpeechGate;

const MODEL_PREGAIN_TARGET_RMS: f64 = 0.10;
const MODEL_PREGAIN_PEAK_CEIL: f64 = 0.70;
const MODEL_PREGAIN_MAX: f64 = 8.0;
const MODEL_PREGAIN_MIN_SPEECH_RMS: f64 = 0.006;
const MODEL_PREGAIN_SLEW: f64 = 1.029_200_5;
const MODEL_PREGAIN_DROP_SLEW: f64 = 0.794_328_2;

pub struct CausalHqPipeline {
    dc: DcBlocker,
    hpf: Biquad,
    notch: AdaptiveNotchBank,
    denoiser: Box<dyn VoiceDenoiser>,
    #[cfg(feature = "neural")]
    speech_gate: Option<SileroSpeechGate>,
    expander: SoftExpander,
    agc: MakeupAgc,
    limiter: SoftLimiter,
    bypass: UllConditioner,
    crossfader: Crossfader,
    expander_enabled: bool,
    agc_enabled: bool,
    in_fallback: bool,
    model_speech_rms: f64,
    model_noise_rms: f64,
    model_peak_env: f64,
    model_speech_frames: u32,
    model_target_gain: f64,
    model_applied_gain: f64,
    last_out_inv_gain: f32,
    model_gain_delay: [f32; 4],
    model_analysis_delay: [[f32; FRAME_LEN]; 4],
    model_gain_idx: usize,
    model_in: [f32; FRAME_LEN],
    scratch: [f32; FRAME_LEN],
    bypass_buf: [f32; FRAME_LEN],
}

impl CausalHqPipeline {
    pub fn new(
        denoiser: Box<dyn VoiceDenoiser>,
        expander_enabled: bool,
        agc_enabled: bool,
        strength: f32,
        manual_threshold_db: Option<f32>,
    ) -> Self {
        let mut expander = SoftExpander::new(SAMPLE_RATE);
        expander.set_strength(strength);
        expander.set_manual_threshold_db(manual_threshold_db);
        Self {
            dc: DcBlocker::new(SAMPLE_RATE, 20.0),
            hpf: Biquad::high_pass(SAMPLE_RATE, 75.0, core::f64::consts::FRAC_1_SQRT_2),
            notch: AdaptiveNotchBank::new(SAMPLE_RATE),
            denoiser,
            #[cfg(feature = "neural")]
            speech_gate: None,
            expander,
            agc: MakeupAgc::new(SAMPLE_RATE),
            limiter: SoftLimiter {
                knee: 0.95,
                ceiling: 0.995,
            },
            bypass: UllConditioner::new(SAMPLE_RATE),
            crossfader: Crossfader::new(FRAME_LEN),
            expander_enabled,
            agc_enabled,
            in_fallback: false,
            model_speech_rms: 0.0,
            model_noise_rms: 0.002,
            model_peak_env: 0.0,
            model_speech_frames: 0,
            model_target_gain: 1.0,
            model_applied_gain: 1.0,
            last_out_inv_gain: 1.0,
            model_gain_delay: [1.0; 4],
            model_analysis_delay: [[0.0; FRAME_LEN]; 4],
            model_gain_idx: 0,
            model_in: [0.0; FRAME_LEN],
            scratch: [0.0; FRAME_LEN],
            bypass_buf: [0.0; FRAME_LEN],
        }
    }

    #[cfg(feature = "neural")]
    pub fn with_speech_gate(mut self, gate: Option<SileroSpeechGate>) -> Self {
        self.speech_gate = gate;
        self
    }

    pub fn set_strength(&mut self, strength: f32) {
        self.denoiser.set_strength(strength);
        self.expander.set_strength(strength);
    }

    pub fn set_manual_threshold_db(&mut self, threshold_db: Option<f32>) {
        self.expander.set_manual_threshold_db(threshold_db);
    }

    pub fn set_flags(&mut self, expander_enabled: bool, agc_enabled: bool) {
        self.expander_enabled = expander_enabled;
        self.agc_enabled = agc_enabled;
    }

    pub fn set_output_gain(&mut self, gain: f32) {
        self.agc.set_downstream_gain(gain);
    }

    pub fn algorithmic_delay_samples(&self) -> usize {
        #[cfg(feature = "neural")]
        let gate_delay = self
            .speech_gate
            .as_ref()
            .map(|g| g.algorithmic_delay_samples())
            .unwrap_or(0);
        #[cfg(not(feature = "neural"))]
        let gate_delay = 0;
        self.denoiser.algorithmic_delay_samples() + gate_delay
    }

    pub fn is_speech_active(&self) -> bool {
        #[cfg(feature = "neural")]
        if let Some(gate) = &self.speech_gate {
            return gate.is_speech_active();
        }
        self.expander.is_speech_active()
    }

    pub fn level_db(&self) -> f32 {
        #[cfg(feature = "neural")]
        if let Some(gate) = &self.speech_gate {
            return gate.level_db();
        }
        self.expander.level_db()
    }

    pub fn reset(&mut self) -> Result<(), DenoiserError> {
        self.reset_inner(true)
    }

    pub fn reset_keep_calibration(&mut self) -> Result<(), DenoiserError> {
        self.reset_inner(false)
    }

    fn reset_inner(&mut self, reset_agc: bool) -> Result<(), DenoiserError> {
        self.dc.reset();
        self.hpf.reset();
        self.notch.reset();
        self.denoiser.reset()?;
        #[cfg(feature = "neural")]
        if let Some(gate) = &mut self.speech_gate {
            gate.reset();
        }
        self.expander.reset();
        if reset_agc {
            self.agc.reset();
        }
        self.bypass.reset();
        self.crossfader.reset();
        self.in_fallback = false;
        self.model_speech_rms = 0.0;
        self.model_noise_rms = 0.002;
        self.model_peak_env = 0.0;
        self.model_speech_frames = 0;
        self.model_target_gain = 1.0;
        self.model_applied_gain = 1.0;
        self.last_out_inv_gain = 1.0;
        self.model_gain_delay = [1.0; 4];
        for buf in &mut self.model_analysis_delay {
            buf.fill(0.0);
        }
        self.model_gain_idx = 0;
        self.model_in.fill(0.0);
        self.scratch.fill(0.0);
        self.bypass_buf.fill(0.0);
        Ok(())
    }

    pub fn agc_gain_db(&self) -> f32 {
        self.agc.gain_db()
    }

    pub fn is_agc_calibrated(&self) -> bool {
        self.agc.is_calibrated()
    }

    pub fn apply_saved_agc_calibration(&mut self, gain_db: f32) {
        self.agc.apply_saved_calibration(gain_db);
    }

    pub fn reset_agc(&mut self) {
        self.agc.reset();
    }

    pub fn process_frame(
        &mut self,
        input: &[f32; FRAME_LEN],
        output: &mut [f32; FRAME_LEN],
    ) -> Result<bool, DenoiserError> {
        self.scratch.copy_from_slice(input);
        self.dc.process_slice(&mut self.scratch);
        self.notch.process_block(&mut self.scratch);
        self.hpf.process_slice(&mut self.scratch);
        let delay_frames = (self.denoiser.algorithmic_delay_samples() / FRAME_LEN).min(3);
        let use_model_pregain = self.expander_enabled && self.denoiser.name() != "null";
        let applied_gain = if use_model_pregain {
            let mut sum_sq = 0.0_f64;
            let mut peak = 0.0_f64;
            for &s in &self.scratch {
                let v = if s.is_finite() { f64::from(s) } else { 0.0 };
                sum_sq += v * v;
                peak = peak.max(v.abs());
            }
            let rms = (sum_sq / FRAME_LEN as f64).sqrt();
            self.model_peak_env = if peak > self.model_peak_env {
                peak
            } else {
                self.model_peak_env + 0.004 * (peak - self.model_peak_env)
            };
            if rms < self.model_noise_rms {
                self.model_noise_rms += 0.15 * (rms.max(0.0003) - self.model_noise_rms);
            } else if rms < self.model_noise_rms * 1.8 && rms < 0.02 {
                self.model_noise_rms += 0.004 * (rms - self.model_noise_rms);
            }
            let learn_floor = (self.model_speech_rms * 0.35)
                .max(self.model_noise_rms * 2.2)
                .max(MODEL_PREGAIN_MIN_SPEECH_RMS);
            if rms >= learn_floor {
                if self.model_speech_frames == 0 {
                    self.model_speech_rms = rms;
                } else {
                    let clamped = rms.min(self.model_speech_rms * 4.0);
                    self.model_speech_rms += 0.006 * (clamped - self.model_speech_rms);
                }
                self.model_speech_frames = self.model_speech_frames.saturating_add(1);
                let seeding = self.model_speech_frames <= 40;
                let rms_g = MODEL_PREGAIN_TARGET_RMS / self.model_speech_rms.max(MODEL_PREGAIN_MIN_SPEECH_RMS);
                let peak_g = MODEL_PREGAIN_PEAK_CEIL / self.model_peak_env.max(MODEL_PREGAIN_MIN_SPEECH_RMS);
                let target = rms_g.min(peak_g).clamp(1.0, MODEL_PREGAIN_MAX);
                let rate = if seeding { 0.06 } else { 0.01 };
                self.model_target_gain += (target - self.model_target_gain) * rate;
            }
            let next_gain = if self.model_target_gain > self.model_applied_gain {
                self.model_target_gain
                    .min(self.model_applied_gain * MODEL_PREGAIN_SLEW)
            } else {
                self.model_target_gain
                    .max(self.model_applied_gain / MODEL_PREGAIN_SLEW)
            }
            .clamp(1.0, MODEL_PREGAIN_MAX);
            let peak_cap = if peak > 1e-4 {
                (0.95 / peak).max(1.0)
            } else {
                MODEL_PREGAIN_MAX
            };
            let min_drop = (self.model_applied_gain * MODEL_PREGAIN_DROP_SLEW).max(1.0);
            let desired = next_gain.min(peak_cap);
            self.model_applied_gain = desired.max(min_drop).min(next_gain);
            let g = self.model_applied_gain as f32;
            let pre_limiter = SoftLimiter {
                knee: 0.92,
                ceiling: 0.99,
            };
            for (dst, &src) in self.model_in.iter_mut().zip(self.scratch.iter()) {
                *dst = pre_limiter.process_sample(src * g);
            }
            g
        } else {
            self.model_in.copy_from_slice(&self.scratch);
            1.0
        };
        let write_idx = self.model_gain_idx;
        self.model_gain_delay[write_idx] = applied_gain;
        self.model_analysis_delay[write_idx].copy_from_slice(&self.scratch);
        self.model_gain_idx = (write_idx + 1) % 4;
        let read_idx = (write_idx + 4 - delay_frames) % 4;
        let out_gain = self.model_gain_delay[read_idx].max(1.0);
        let fell_back = match self.denoiser.process_frame(&self.model_in, output) {
            Ok(()) => {
                if self.in_fallback {
                    self.in_fallback = false;
                    self.crossfader.trigger();
                }
                false
            }
            Err(_) => {
                if !self.in_fallback {
                    self.in_fallback = true;
                    self.crossfader.trigger();
                }
                self.bypass_buf.copy_from_slice(input);
                self.bypass.process_slice(&mut self.bypass_buf);
                output.copy_from_slice(&self.bypass_buf);
                true
            }
        };
        if !fell_back {
            if use_model_pregain {
                let target_inv = 1.0 / out_gain;
                let start_inv = self.last_out_inv_gain;
                if (start_inv - 1.0).abs() > 1e-4 || (target_inv - 1.0).abs() > 1e-4 {
                    let denom = FRAME_LEN as f32;
                    for (i, s) in output.iter_mut().enumerate() {
                        let t = (i + 1) as f32 / denom;
                        *s *= start_inv + (target_inv - start_inv) * t;
                    }
                }
                self.last_out_inv_gain = target_inv;
            } else {
                self.last_out_inv_gain = 1.0;
            }
            #[cfg(feature = "neural")]
            let has_speech_gate = self.speech_gate.is_some();
            #[cfg(not(feature = "neural"))]
            let has_speech_gate = false;
            if has_speech_gate {
                #[cfg(feature = "neural")]
                if let Some(gate) = &mut self.speech_gate {
                    let _ = gate.process_frame(&self.model_analysis_delay[read_idx], output);
                    if self.agc_enabled {
                        self.agc.process_block(output, gate.is_speech_active());
                    }
                }
            } else {
                if self.expander_enabled {
                    self.expander.process_block(output);
                }
                let speech_active = if self.expander_enabled {
                    self.expander.is_speech_active()
                } else {
                    true
                };
                if self.agc_enabled {
                    self.agc.process_block(output, speech_active);
                }
            }
            self.limiter.process_slice(output);
        }
        if self.crossfader.is_active() {
            if fell_back {
                self.crossfader.mix_in_place(&self.scratch, output);
            } else {
                self.bypass_buf.copy_from_slice(input);
                self.bypass.process_slice(&mut self.bypass_buf);
                self.crossfader.mix_in_place(&self.bypass_buf, output);
            }
        }
        Ok(fell_back)
    }

    pub fn process_fallback_frame(&mut self, input: &[f32; FRAME_LEN], output: &mut [f32; FRAME_LEN]) {
        if !self.in_fallback {
            self.in_fallback = true;
            self.crossfader.trigger();
        }
        output.copy_from_slice(input);
        self.bypass.process_slice(output);
        if self.crossfader.is_active() {
            self.crossfader.mix_in_place(&self.scratch, output);
        }
    }
}
