use crate::expander::SoftLimiter;
use core::f64::consts::PI;

pub const SAMPLE_RATE: f64 = 48_000.0;
pub const FRAME_LEN: usize = 480;

#[derive(Clone, Copy, Debug)]
pub struct DcBlocker {
    r: f64,
    x1: f64,
    y1: f64,
}

impl Default for DcBlocker {
    fn default() -> Self {
        Self::new(SAMPLE_RATE, 20.0)
    }
}

impl DcBlocker {
    pub fn new(sample_rate: f64, cutoff_hz: f64) -> Self {
        let sr = sample_rate.max(1.0);
        let fc = cutoff_hz.clamp(1.0, sr * 0.25);
        let r = (-2.0 * PI * fc / sr).exp().clamp(0.5, 0.9999);
        Self { r, x1: 0.0, y1: 0.0 }
    }

    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    pub fn process_sample(&mut self, input: f32) -> f32 {
        let x = if input.is_finite() {
            f64::from(input)
        } else {
            0.0
        };
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = y;
        y as f32
    }

    pub fn process_slice(&mut self, samples: &mut [f32]) {
        for sample in samples {
            *sample = self.process_sample(*sample);
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn high_pass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let (w0, alpha) = omega_alpha(sample_rate, freq_hz, q);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        Self::from_normalized(
            (1.0 + cos_w0) * 0.5 / a0,
            -(1.0 + cos_w0) / a0,
            (1.0 + cos_w0) * 0.5 / a0,
            -2.0 * cos_w0 / a0,
            (1.0 - alpha) / a0,
        )
    }

    pub fn low_pass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let (w0, alpha) = omega_alpha(sample_rate, freq_hz, q);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        Self::from_normalized(
            (1.0 - cos_w0) * 0.5 / a0,
            (1.0 - cos_w0) / a0,
            (1.0 - cos_w0) * 0.5 / a0,
            -2.0 * cos_w0 / a0,
            (1.0 - alpha) / a0,
        )
    }

    pub fn notch(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let (w0, alpha) = omega_alpha(sample_rate, freq_hz, q);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        Self::from_normalized(
            1.0 / a0,
            -2.0 * cos_w0 / a0,
            1.0 / a0,
            -2.0 * cos_w0 / a0,
            (1.0 - alpha) / a0,
        )
    }

    pub fn band_pass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let (w0, alpha) = omega_alpha(sample_rate, freq_hz, q);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        Self::from_normalized(
            alpha / a0,
            0.0,
            -alpha / a0,
            -2.0 * cos_w0 / a0,
            (1.0 - alpha) / a0,
        )
    }

    fn from_normalized(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub fn process_sample(&mut self, input: f32) -> f32 {
        let x = if input.is_finite() {
            f64::from(input)
        } else {
            0.0
        };
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y as f32
    }

    pub fn process_slice(&mut self, samples: &mut [f32]) {
        for sample in samples {
            *sample = self.process_sample(*sample);
        }
    }
}

fn omega_alpha(sample_rate: f64, freq_hz: f64, q: f64) -> (f64, f64) {
    let sr = sample_rate.max(1.0);
    let freq = freq_hz.clamp(1.0, sr * 0.49);
    let safe_q = q.clamp(0.1, 100.0);
    let w0 = 2.0 * PI * freq / sr;
    let alpha = w0.sin() / (2.0 * safe_q);
    (w0, alpha)
}

const ULL_NOMINAL_GAIN: f32 = 3.548_134;
const ULL_PEAK_CEILING: f32 = 0.85;
const ULL_FADE_IN_SAMPLES: usize = 720;

#[derive(Clone, Debug)]
pub struct UllConditioner {
    sample_rate: f64,
    dc: DcBlocker,
    hpf: Biquad,
    lpf: Biquad,
    notch: AdaptiveNotchBank,
    limiter: SoftLimiter,
    env_sq: f64,
    noise_floor_db: f64,
    floor_initialized: bool,
    exp_gain: f64,
    env_attack: f64,
    env_release: f64,
    exp_attack: f64,
    exp_release: f64,
    peak_env: f32,
    gain: f32,
    peak_attack: f32,
    peak_release: f32,
    gain_down: f32,
    gain_up: f32,
    fade_in_pos: usize,
}

impl Default for UllConditioner {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

impl UllConditioner {
    pub fn new(sample_rate: f64) -> Self {
        let sr = sample_rate.max(1.0);
        let coeff64 = |ms: f64| 1.0 - (-1.0 / (sr * (ms * 0.001))).exp();
        let coeff = |ms: f64| coeff64(ms) as f32;
        Self {
            sample_rate: sr,
            dc: DcBlocker::new(sr, 20.0),
            hpf: Biquad::high_pass(sr, 85.0, core::f64::consts::FRAC_1_SQRT_2),
            lpf: Biquad::low_pass(sr, 13_500.0, core::f64::consts::FRAC_1_SQRT_2),
            notch: AdaptiveNotchBank::new(sr),
            limiter: SoftLimiter {
                knee: 0.85,
                ceiling: 0.985,
            },
            env_sq: 1e-10,
            noise_floor_db: -70.0,
            floor_initialized: false,
            exp_gain: 1.0,
            env_attack: coeff64(4.0),
            env_release: coeff64(35.0),
            exp_attack: coeff64(0.5),
            exp_release: coeff64(110.0),
            peak_env: 0.0,
            gain: ULL_NOMINAL_GAIN,
            peak_attack: coeff(0.5),
            peak_release: coeff(3000.0),
            gain_down: coeff(2.0),
            gain_up: coeff(2500.0),
            fade_in_pos: 0,
        }
    }

    pub fn reset(&mut self) {
        self.dc.reset();
        self.hpf.reset();
        self.lpf.reset();
        self.notch.reset();
        self.env_sq = 1e-10;
        self.noise_floor_db = -70.0;
        self.floor_initialized = false;
        self.exp_gain = 1.0;
        self.peak_env = 0.0;
        self.gain = ULL_NOMINAL_GAIN;
        self.fade_in_pos = 0;
    }

    pub fn algorithmic_delay_samples(&self) -> usize {
        0
    }

    pub fn is_quiet(&self) -> bool {
        if !self.floor_initialized {
            return false;
        }
        let floor_db = self.noise_floor_db.clamp(-78.0, -44.0);
        let env_db = 20.0 * self.env_sq.sqrt().max(1e-6).log10();
        self.exp_gain < 0.25 && env_db <= floor_db + 3.5
    }

    pub fn process_sample(&mut self, sample: f32) -> f32 {
        let s = self.dc.process_sample(sample);
        let s = self.hpf.process_sample(s);
        let s = self.lpf.process_sample(s);
        let s = self.apply_floor_and_gain(s, self.noise_floor_db.clamp(-78.0, -44.0));
        self.apply_fade_in(s)
    }

    fn apply_floor_and_gain(&mut self, s: f32, floor_db: f64) -> f32 {
        let sf = if s.is_finite() { f64::from(s) } else { 0.0 };
        let sq = sf * sf;
        let ec = if sq > self.env_sq {
            self.env_attack
        } else {
            self.env_release
        };
        self.env_sq += ec * (sq - self.env_sq);
        let env_db = 20.0 * self.env_sq.sqrt().max(1e-6).log10();
        let low_knee = floor_db + 3.0;
        let high_knee = floor_db + 9.0;
        let target_db = if env_db >= high_knee {
            0.0
        } else if env_db <= low_knee {
            -16.0
        } else {
            let t = (env_db - low_knee) / (high_knee - low_knee);
            let smooth = t * t * (3.0 - 2.0 * t);
            -16.0 * (1.0 - smooth)
        };
        let target_lin = 10.0_f64.powf(target_db / 20.0);
        let gc = if target_lin > self.exp_gain {
            self.exp_attack
        } else {
            self.exp_release
        };
        self.exp_gain += gc * (target_lin - self.exp_gain);
        let cleaned = (sf * self.exp_gain) as f32;
        let abs_s = cleaned.abs();
        let env_c = if abs_s > self.peak_env {
            self.peak_attack
        } else {
            self.peak_release
        };
        self.peak_env += env_c * (abs_s - self.peak_env);
        let target_gain =
            (ULL_PEAK_CEILING / self.peak_env.max(1e-4)).clamp(1.0, ULL_NOMINAL_GAIN);
        let gain_c = if target_gain < self.gain {
            self.gain_down
        } else {
            self.gain_up
        };
        self.gain += gain_c * (target_gain - self.gain);
        self.limiter.process_sample(cleaned * self.gain)
    }

    fn apply_fade_in(&mut self, s: f32) -> f32 {
        if self.fade_in_pos >= ULL_FADE_IN_SAMPLES {
            return s;
        }
        let t = self.fade_in_pos as f64 / ULL_FADE_IN_SAMPLES as f64;
        let w = (0.5 * (1.0 - (PI * t).cos())) as f32;
        self.fade_in_pos += 1;
        s * w
    }

    pub fn process_slice(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }
        for sample in samples.iter_mut() {
            let s = self.dc.process_sample(*sample);
            let s = self.hpf.process_sample(s);
            *sample = self.lpf.process_sample(s);
        }
        self.notch.process_block(samples);
        let mut sum_sq = 0.0_f64;
        for &s in samples.iter() {
            let sf = if s.is_finite() { f64::from(s) } else { 0.0 };
            sum_sq += sf * sf;
        }
        let frame_db = 20.0 * (sum_sq / samples.len() as f64).sqrt().max(1e-6).log10();
        if frame_db > -90.0 {
            if !self.floor_initialized {
                self.noise_floor_db = frame_db.clamp(-78.0, -44.0);
                self.floor_initialized = true;
            } else {
                let dt_ms = samples.len() as f64 * 1000.0 / self.sample_rate;
                let fall = 1.0 - (-dt_ms / 120.0).exp();
                let rise = 1.0 - (-dt_ms / 2500.0).exp();
                if frame_db < self.noise_floor_db {
                    self.noise_floor_db += fall * (frame_db.max(-78.0) - self.noise_floor_db);
                } else if frame_db < -46.0 || frame_db < self.noise_floor_db + 8.0 && frame_db < -42.0
                {
                    self.noise_floor_db += rise * (frame_db.min(-44.0) - self.noise_floor_db);
                }
            }
        }
        let floor_db = self.noise_floor_db.clamp(-78.0, -44.0);
        for sample in samples.iter_mut() {
            let out = self.apply_floor_and_gain(*sample, floor_db);
            *sample = self.apply_fade_in(out);
        }
    }
}

#[derive(Clone, Debug)]
struct NotchSlot {
    notch: Biquad,
    center_bp: Biquad,
    low_bp: Biquad,
    high_bp: Biquad,
    smooth_center: f64,
    persistence: u16,
    engaged: bool,
    wet: f64,
    required_frames: u16,
    harmonic_of: Option<usize>,
}

impl NotchSlot {
    fn new(
        sample_rate: f64,
        freq_hz: f64,
        q: f64,
        required_frames: u16,
        harmonic_of: Option<usize>,
    ) -> Self {
        let side_offset = if freq_hz <= 70.0 { 14.0 } else { 18.0 };
        let low_freq = (freq_hz - side_offset).max(15.0);
        let high_freq = (freq_hz + side_offset).min(sample_rate * 0.45);
        Self {
            notch: Biquad::notch(sample_rate, freq_hz, q),
            center_bp: Biquad::band_pass(sample_rate, freq_hz, q),
            low_bp: Biquad::band_pass(sample_rate, low_freq, 12.0),
            high_bp: Biquad::band_pass(sample_rate, high_freq, 12.0),
            smooth_center: 0.0,
            persistence: 0,
            engaged: false,
            wet: 0.0,
            required_frames,
            harmonic_of,
        }
    }

    fn reset(&mut self) {
        self.notch.reset();
        self.center_bp.reset();
        self.low_bp.reset();
        self.high_bp.reset();
        self.smooth_center = 0.0;
        self.persistence = 0;
        self.engaged = false;
        self.wet = 0.0;
    }
}

#[derive(Clone, Debug)]
pub struct AdaptiveNotchBank {
    slots: [NotchSlot; 7],
    attack_coeff: f64,
    release_coeff: f64,
    accum_center_sq: [f64; 7],
    accum_side_sq: [f64; 7],
    accum_samples: usize,
}

impl Default for AdaptiveNotchBank {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

impl AdaptiveNotchBank {
    pub fn new(sample_rate: f64) -> Self {
        let sr = sample_rate.max(1.0);
        let slots = [
            NotchSlot::new(sr, 50.0, 20.0, 8, None),
            NotchSlot::new(sr, 100.0, 24.0, 10, Some(0)),
            NotchSlot::new(sr, 150.0, 24.0, 10, Some(0)),
            NotchSlot::new(sr, 200.0, 24.0, 10, Some(0)),
            NotchSlot::new(sr, 60.0, 20.0, 8, None),
            NotchSlot::new(sr, 120.0, 24.0, 10, Some(4)),
            NotchSlot::new(sr, 180.0, 24.0, 10, Some(4)),
        ];
        Self {
            slots,
            attack_coeff: 1.0 - (-1.0 / (0.06 * sr)).exp(),
            release_coeff: 1.0 - (-1.0 / (0.40 * sr)).exp(),
            accum_center_sq: [0.0; 7],
            accum_side_sq: [0.0; 7],
            accum_samples: 0,
        }
    }

    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            slot.reset();
        }
        self.accum_center_sq = [0.0; 7];
        self.accum_side_sq = [0.0; 7];
        self.accum_samples = 0;
    }

    pub fn active_count(&self) -> usize {
        self.slots.iter().filter(|slot| slot.engaged).count()
    }

    pub fn process_block(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }
        for &sample in samples.iter() {
            for (i, slot) in self.slots.iter_mut().enumerate() {
                let c = f64::from(slot.center_bp.process_sample(sample));
                let l = f64::from(slot.low_bp.process_sample(sample));
                let h = f64::from(slot.high_bp.process_sample(sample));
                self.accum_center_sq[i] += c * c;
                self.accum_side_sq[i] += 0.5 * (l * l + h * h);
            }
        }
        self.accum_samples += samples.len();
        if self.accum_samples >= FRAME_LEN {
            let inv_len = 1.0 / self.accum_samples as f64;
            let mut active_fundamental = [false; 7];
            for i in [0, 4] {
                let slot = &mut self.slots[i];
                let c_rms = (self.accum_center_sq[i] * inv_len).sqrt();
                let s_rms = (self.accum_side_sq[i] * inv_len).sqrt();
                let stationary = slot.smooth_center <= 1e-6
                    || ((c_rms - slot.smooth_center).abs() / (slot.smooth_center + 1e-6)) < 0.55;
                slot.smooth_center = if slot.smooth_center == 0.0 {
                    c_rms
                } else {
                    0.85 * slot.smooth_center + 0.15 * c_rms
                };
                let tonal = c_rms > 1.5e-4 && c_rms / (s_rms + 1e-6) > 2.2 && stationary;
                if tonal {
                    slot.persistence = slot.persistence.saturating_add(1).min(80);
                } else {
                    slot.persistence = slot.persistence.saturating_sub(2);
                }
                slot.engaged = slot.persistence >= slot.required_frames;
                active_fundamental[i] = slot.engaged;
            }
            for i in [1, 2, 3, 5, 6] {
                let parent = self.slots[i].harmonic_of.unwrap_or(0);
                let slot = &mut self.slots[i];
                let c_rms = (self.accum_center_sq[i] * inv_len).sqrt();
                let s_rms = (self.accum_side_sq[i] * inv_len).sqrt();
                let stationary = slot.smooth_center <= 1e-6
                    || ((c_rms - slot.smooth_center).abs() / (slot.smooth_center + 1e-6)) < 0.55;
                slot.smooth_center = if slot.smooth_center == 0.0 {
                    c_rms
                } else {
                    0.85 * slot.smooth_center + 0.15 * c_rms
                };
                let tonal = active_fundamental[parent]
                    && c_rms > 1.0e-4
                    && c_rms / (s_rms + 1e-6) > 2.0
                    && stationary;
                if tonal {
                    slot.persistence = slot.persistence.saturating_add(1).min(80);
                } else {
                    slot.persistence = slot.persistence.saturating_sub(2);
                }
                slot.engaged =
                    active_fundamental[parent] && slot.persistence >= slot.required_frames;
            }
            self.accum_center_sq = [0.0; 7];
            self.accum_side_sq = [0.0; 7];
            self.accum_samples = 0;
        }
        for sample in samples.iter_mut() {
            let mut x = *sample;
            for slot in &mut self.slots {
                let target = if slot.engaged { 1.0 } else { 0.0 };
                let coeff = if target > slot.wet {
                    self.attack_coeff
                } else {
                    self.release_coeff
                };
                slot.wet += coeff * (target - slot.wet);
                if slot.wet > 1e-4 {
                    let notched = slot.notch.process_sample(x);
                    x = x + (notched - x) * (slot.wet as f32);
                } else {
                    let _ = slot.notch.process_sample(x);
                }
            }
            *sample = x;
        }
    }
}
