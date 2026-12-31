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
    hold_samples: usize,
    hold_rem: usize,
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
            hold_samples: ((sr * 0.14).round() as usize).max(1),
            hold_rem: 0,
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
        self.hold_rem = 0;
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
            let auto_atten = (self.max_atten_db * 0.55).clamp(-18.0, -10.0);
            (
                (self.noise_floor_db + self.margin_db).clamp(-76.0, -40.0),
                1.7,
                auto_atten,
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
                self.hold_rem = self.hold_samples;
                0.0
            } else if self.hold_rem > 0 {
                if env_db >= threshold_db - 2.0 {
                    self.hold_rem = self.hold_samples;
                } else {
                    self.hold_rem -= 1;
                }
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
    pull_fraction: f64,
    gain_db: f64,
    speech_rms_ema: f64,
    speech_frames: u32,
    calibrated: bool,
    capped_by_headroom: bool,
    noise_floor_db: f64,
    noise_initialized: bool,
    last_applied_gain: f32,
    downstream_gain: f64,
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
            max_gain_db: 6.0,
            pull_fraction: 0.70,
            gain_db: 0.0,
            speech_rms_ema: 0.0,
            speech_frames: 0,
            calibrated: false,
            capped_by_headroom: false,
            noise_floor_db: -74.0,
            noise_initialized: false,
            last_applied_gain: 1.0,
            downstream_gain: 1.0,
            sample_rate: sample_rate.max(1.0),
        }
    }

    pub fn set_downstream_gain(&mut self, gain: f32) {
        self.downstream_gain = if gain.is_finite() {
            f64::from(gain).clamp(1.0, 2.0)
        } else {
            1.0
        };
    }

    pub fn reset(&mut self) {
        self.gain_db = 0.0;
        self.speech_rms_ema = 0.0;
        self.speech_frames = 0;
        self.calibrated = false;
        self.capped_by_headroom = false;
        self.noise_floor_db = -74.0;
        self.noise_initialized = false;
        self.last_applied_gain = 1.0;
    }

    pub fn gain_db(&self) -> f32 {
        self.gain_db as f32
    }

    pub fn is_calibrated(&self) -> bool {
        self.calibrated
    }

    pub fn apply_saved_calibration(&mut self, gain_db: f32) {
        if !gain_db.is_finite() {
            return;
        }
        let clamped = f64::from(gain_db).clamp(0.0, self.max_gain_db);
        let avg_db = self.target_rms_db - clamped / self.pull_fraction;
        self.gain_db = clamped;
        self.speech_rms_ema = db_to_lin(avg_db);
        self.speech_frames = 350;
        self.calibrated = true;
        self.capped_by_headroom = false;
        self.last_applied_gain = db_to_lin(clamped) as f32;
    }

    pub fn process_block(&mut self, samples: &mut [f32], speech_active: bool) {
        if samples.is_empty() {
            return;
        }
        let rms = rms_f64(samples);
        let db = lin_to_db(rms);
        let dt_ms = samples.len() as f64 * 1000.0 / self.sample_rate;
        let dt_sec = dt_ms * 0.001;
        let downstream = self.downstream_gain;
        if !speech_active && db > -95.0 {
            if !self.noise_initialized {
                self.noise_floor_db = db.clamp(-82.0, -42.0);
                self.noise_initialized = true;
            } else if db < self.noise_floor_db {
                let fall = 1.0 - (-dt_ms / 150.0).exp();
                self.noise_floor_db += fall * (db.max(-82.0) - self.noise_floor_db);
            } else if db < self.noise_floor_db + 8.0 && db < -42.0 {
                let rise = 1.0 - (-dt_ms / 2500.0).exp();
                self.noise_floor_db += rise * (db - self.noise_floor_db);
            }
        }
        let noise_cap_db = (-52.0 - self.noise_floor_db).clamp(0.0, self.max_gain_db);
        let headroom_cap_db =
            (self.max_gain_db - lin_to_db(downstream)).clamp(0.0, self.max_gain_db);
        let effective_cap_db = noise_cap_db.min(headroom_cap_db);
        if self.gain_db > effective_cap_db {
            self.capped_by_headroom = true;
            let drop_step = (6.0 * dt_sec).min(self.gain_db - effective_cap_db);
            self.gain_db = (self.gain_db - drop_step).max(0.0);
        } else if speech_active
            && db > -40.0
            && db > self.noise_floor_db + 10.0
            && (self.speech_frames < 20 || rms >= self.speech_rms_ema * 0.35)
        {
            if self.speech_frames == 0 {
                self.speech_rms_ema = rms;
            } else {
                let clamped = rms.clamp(self.speech_rms_ema * 0.5, self.speech_rms_ema * 2.0);
                let ema_tau = if self.speech_frames < 180 {
                    600.0
                } else {
                    15_000.0
                };
                let ema_alpha = 1.0 - (-dt_ms / ema_tau).exp();
                self.speech_rms_ema += ema_alpha * (clamped - self.speech_rms_ema);
            }
            self.speech_frames = self.speech_frames.saturating_add(1);
            let avg_db = lin_to_db(self.speech_rms_ema);
            let desired = ((self.target_rms_db - avg_db) * self.pull_fraction)
                .clamp(0.0, effective_cap_db);
            let delta = desired - self.gain_db;
            if !self.calibrated || self.capped_by_headroom {
                let max_step = 3.0 * dt_sec;
                self.gain_db = (self.gain_db + delta.clamp(-max_step, max_step))
                    .clamp(0.0, effective_cap_db);
                if (self.speech_frames >= 180 && (desired - self.gain_db).abs() <= 0.25)
                    || self.speech_frames >= 350
                {
                    if (desired - self.gain_db).abs() <= 0.25 {
                        self.capped_by_headroom = false;
                    }
                    self.calibrated = true;
                }
            } else if delta.abs() > 2.0 {
                let max_step = 0.35 * dt_sec;
                self.gain_db = (self.gain_db + delta.clamp(-max_step, max_step))
                    .clamp(0.0, effective_cap_db);
            }
        }
        let target_gain = db_to_lin(self.gain_db) as f32;
        let start_gain = self.last_applied_gain;
        let ramp_len = samples.len().min(64);
        if (target_gain - start_gain).abs() > 1e-4 && ramp_len > 0 {
            let inv = 1.0 / ramp_len as f32;
            for (i, sample) in samples.iter_mut().enumerate() {
                let g = if i < ramp_len {
                    start_gain + (target_gain - start_gain) * ((i + 1) as f32 * inv)
                } else {
                    target_gain
                };
                *sample *= g;
            }
        } else if (target_gain - 1.0).abs() > 1e-4 {
            for sample in samples {
                *sample *= target_gain;
            }
        }
        self.last_applied_gain = target_gain;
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
