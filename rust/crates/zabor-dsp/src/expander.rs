use core::f32::consts::PI;

#[derive(Clone, Copy, Debug)]
pub struct SoftLimiter {
    pub knee: f32,
    pub ceiling: f32,
}

impl Default for SoftLimiter {
    fn default() -> Self {
        Self {
            knee: 0.891,
            ceiling: 0.995,
        }
    }
}

impl SoftLimiter {
    pub fn process_sample(&self, sample: f32) -> f32 {
        if !sample.is_finite() {
            return 0.0;
        }
        let peak = sample.abs();
        if peak <= self.knee {
            return sample;
        }
        let excess = peak - self.knee;
        let headroom = (self.ceiling - self.knee).max(1e-4);
        let limited = self.knee + headroom * (excess / (excess + headroom));
        limited.copysign(sample)
    }

    pub fn process_slice(&self, samples: &mut [f32]) {
        for sample in samples {
            *sample = self.process_sample(*sample);
        }
    }
}

#[derive(Clone, Debug)]
pub struct SoftExpander {
    sample_rate: f64,
    margin_db: f64,
    ratio: f64,
    max_atten_db: f64,
    env_sq: f64,
    noise_floor_db: f64,
    gain_lin: f64,
    attack_coeff: f64,
    release_coeff: f64,
    env_attack: f64,
    env_release: f64,
    floor_down: f64,
    floor_up: f64,
    level_db: f32,
    speech_active: bool,
    manual_threshold_db: Option<f64>,
    initialized: bool,
}

impl Default for SoftExpander {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl SoftExpander {
    pub fn new(sample_rate: f64) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            sample_rate: sr,
            margin_db: 4.0,
            ratio: 2.5,
            max_atten_db: -22.0,
            env_sq: 1e-10,
            noise_floor_db: -70.0,
            gain_lin: 1.0,
            attack_coeff: coeff_from_ms(sr, 2.0),
            release_coeff: coeff_from_ms(sr, 90.0),
            env_attack: coeff_from_ms(sr, 2.0),
            env_release: coeff_from_ms(sr, 45.0),
            floor_down: coeff_from_ms(sr, 150.0),
            floor_up: coeff_from_ms(sr, 2500.0),
            level_db: -100.0,
            speech_active: false,
            manual_threshold_db: None,
            initialized: false,
        }
    }

    pub fn is_manual(&self) -> bool {
        self.manual_threshold_db.is_some()
    }

    pub fn set_manual_threshold_db(&mut self, threshold_db: Option<f32>) {
        self.manual_threshold_db = threshold_db
            .filter(|v| v.is_finite())
            .map(|v| f64::from(v.clamp(-70.0, -12.0)));
    }

    pub fn set_strength(&mut self, strength: f32) {
        if !strength.is_finite() {
            return;
        }
        let norm = if strength <= 1.0 {
            strength.clamp(0.0, 1.0)
        } else {
            ((strength - 5.0) / 25.0).clamp(0.0, 1.0)
        };
        self.max_atten_db = -14.0 - 18.0 * f64::from(norm);
        self.ratio = 1.8 + 1.6 * f64::from(norm);
    }

    pub fn reset(&mut self) {
        self.env_sq = 1e-10;
        self.noise_floor_db = -70.0;
        self.gain_lin = 1.0;
        self.level_db = -100.0;
        self.speech_active = false;
        self.initialized = false;
    }

    pub fn is_speech_active(&self) -> bool {
        self.speech_active
    }

    pub fn level_db(&self) -> f32 {
        self.level_db
    }

    pub fn noise_floor_db(&self) -> f32 {
        self.noise_floor_db as f32
    }

    pub fn detect_speech(&self, samples: &[f32]) -> bool {
        if samples.is_empty() {
            return false;
        }
        let frame_db = lin_to_db(rms_f64(samples));
        let floor = if self.initialized {
            self.noise_floor_db
        } else {
            frame_db.clamp(-85.0, -42.0)
        };
        let threshold_db = self
            .manual_threshold_db
            .unwrap_or((floor + self.margin_db).clamp(-76.0, -36.0));
        frame_db > threshold_db - 2.0 && frame_db > -58.0
    }

    pub fn process_block(&mut self, samples: &mut [f32]) {
        if samples.is_empty() {
            return;
        }
        let frame_rms = rms_f64(samples);
        let frame_db = lin_to_db(frame_rms);
        if !self.initialized {
            self.noise_floor_db = frame_db.clamp(-85.0, -42.0);
            self.initialized = true;
        }
        let dt_ms = samples.len() as f64 * 1000.0 / self.sample_rate;
        let floor_fall = 1.0 - (-dt_ms / 150.0).exp();
        let floor_rise = 1.0 - (-dt_ms / 2500.0).exp();
        if frame_db < self.noise_floor_db {
            self.noise_floor_db += floor_fall * (frame_db.max(-85.0) - self.noise_floor_db);
        } else if frame_db < self.noise_floor_db + 10.0 && frame_db < -38.0 {
            self.noise_floor_db += floor_rise * (frame_db - self.noise_floor_db);
        }
        let (threshold_db, ratio, max_atten_db) = if let Some(manual) = self.manual_threshold_db {
            (manual, self.ratio, self.max_atten_db)
        } else {
            (
                (self.noise_floor_db + self.margin_db).clamp(-76.0, -44.0),
                1.6,
                -10.0,
            )
        };
        self.level_db = frame_db as f32;
        self.speech_active = frame_db > threshold_db - 2.0 && frame_db > -58.0;
        let _ = (self.floor_down, self.floor_up);
        let slope = 1.0 - 1.0 / ratio.max(1.0);
        for sample in samples.iter_mut() {
            let s = if sample.is_finite() {
                f64::from(*sample)
            } else {
                0.0
            };
            let sq = s * s;
            let ec = if sq > self.env_sq {
                self.env_attack
            } else {
                self.env_release
            };
            self.env_sq += ec * (sq - self.env_sq);
            let env_db = lin_to_db(self.env_sq.sqrt());
            let target_gain_db = if env_db >= threshold_db {
                0.0
            } else {
                -((threshold_db - env_db) * slope).clamp(0.0, -max_atten_db)
            };
            let target_lin = db_to_lin(target_gain_db);
            let gc = if target_lin > self.gain_lin {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.gain_lin += gc * (target_lin - self.gain_lin);
            *sample = (s * self.gain_lin) as f32;
        }
    }
}

#[derive(Clone, Debug)]
pub struct MakeupAgc {
    target_rms_db: f64,
    max_gain_db: f64,
    gain_db: f64,
    sample_rate: f64,
}

impl Default for MakeupAgc {
    fn default() -> Self {
        Self::new(48_000.0)
    }
}

impl MakeupAgc {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            target_rms_db: -18.0,
            max_gain_db: 8.0,
            gain_db: 0.0,
            sample_rate: sample_rate.max(1.0),
        }
    }

    pub fn reset(&mut self) {
        self.gain_db = 0.0;
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db as f32
    }

    pub fn process_block(&mut self, samples: &mut [f32], speech_active: bool) {
        if samples.is_empty() {
            return;
        }
        let rms = rms_f64(samples);
        let peak = samples
            .iter()
            .map(|s| if s.is_finite() { f64::from(s.abs()) } else { 0.0 })
            .fold(0.0_f64, f64::max);
        let db = lin_to_db(rms);
        let dt_ms = samples.len() as f64 * 1000.0 / self.sample_rate;
        if speech_active && db > -48.0 {
            let desired = (self.target_rms_db - db).clamp(0.0, self.max_gain_db);
            let peak_cap = if peak > 1e-4 {
                lin_to_db(0.89 / peak).clamp(0.0, self.max_gain_db)
            } else {
                self.max_gain_db
            };
            let target = desired.min(peak_cap);
            let tau = if target < self.gain_db { 250.0 } else { 1200.0 };
            let alpha = 1.0 - (-dt_ms / tau).exp();
            self.gain_db += alpha * (target - self.gain_db);
        } else {
            let alpha = 1.0 - (-dt_ms / 15_000.0).exp();
            self.gain_db += alpha * (0.0 - self.gain_db);
        }
        let max_safe_lin = if peak > 1e-4 {
            (0.92 / peak).max(1.0)
        } else {
            db_to_lin(self.max_gain_db)
        };
        let gain = db_to_lin(self.gain_db).min(max_safe_lin) as f32;
        for sample in samples {
            *sample *= gain;
        }
    }
}

#[derive(Clone, Debug)]
pub struct Crossfader {
    len: usize,
    pos: usize,
    active: bool,
}

impl Default for Crossfader {
    fn default() -> Self {
        Self::new(480)
    }
}

impl Crossfader {
    pub fn new(len: usize) -> Self {
        let len = len.max(1);
        Self {
            len,
            pos: len,
            active: false,
        }
    }

    pub fn trigger(&mut self) {
        self.pos = 0;
        self.active = true;
    }

    pub fn reset(&mut self) {
        self.pos = self.len;
        self.active = false;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn mix_in_place(&mut self, from: &[f32], to: &mut [f32]) {
        if !self.active {
            return;
        }
        for (a, b) in from.iter().zip(to.iter_mut()) {
            let t = (self.pos as f32 / self.len as f32).clamp(0.0, 1.0);
            let w = 0.5 * (1.0 - (PI * t).cos());
            *b = *a * (1.0 - w) + *b * w;
            if self.pos < self.len {
                self.pos += 1;
            }
        }
        if self.pos >= self.len {
            self.active = false;
        }
    }
}

fn coeff_from_ms(sample_rate: f64, ms: f64) -> f64 {
    1.0 - (-1.0 / (sample_rate * (ms.max(0.05) * 0.001))).exp()
}

fn rms_f64(samples: &[f32]) -> f64 {
    let mut sum = 0.0_f64;
    for &sample in samples {
        let v = if sample.is_finite() {
            f64::from(sample)
        } else {
            0.0
        };
        sum += v * v;
    }
    (sum / samples.len() as f64).sqrt()
}

pub fn lin_to_db(lin: f64) -> f64 {
    20.0 * lin.max(1e-6).log10()
}

pub fn db_to_lin(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}
