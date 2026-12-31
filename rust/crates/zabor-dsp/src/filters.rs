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

const ULL_STATIC_GAIN: f32 = 1.412_537_5;
const ULL_FADE_IN_SAMPLES: usize = 720;

#[derive(Clone, Copy, Debug)]
struct Allpass1 {
    c: f64,
    x1: f64,
    y1: f64,
}

impl Allpass1 {
    fn new(sample_rate: f64, freq_hz: f64) -> Self {
        let sr = sample_rate.max(1.0);
        let fc = freq_hz.clamp(1.0, sr * 0.45);
        let t = (PI * fc / sr).tan();
        let c = (t - 1.0) / (t + 1.0);
        Self {
            c,
            x1: 0.0,
            y1: 0.0,
        }
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    fn process_sample(&mut self, input: f64) -> f64 {
        let y = self.c * input + self.x1 - self.c * self.y1;
        self.x1 = input;
        self.y1 = y;
        y
    }
}

#[derive(Clone, Copy, Debug)]
struct BandGate {
    env_sq: f64,
    noise_floor_db: f64,
    smooth_db: f64,
    floor_initialized: bool,
    warmup_ms: f64,
    stationary_ms: f64,
    open: bool,
    hold_samples: usize,
    hold_rem: usize,
    gain: f64,
    open_margin_db: f64,
    close_margin_db: f64,
    max_atten_db: f64,
    env_coeff: f64,
    gain_attack: f64,
    gain_release: f64,
}

impl BandGate {
    #[allow(clippy::too_many_arguments)]
    fn new(
        sr: f64,
        env_ms: f64,
        gain_attack_ms: f64,
        gain_release_ms: f64,
        hold_ms: f64,
        open_margin_db: f64,
        close_margin_db: f64,
        max_atten_db: f64,
    ) -> Self {
        let coeff = |ms: f64| 1.0 - (-1.0 / (sr * (ms * 0.001))).exp();
        Self {
            env_sq: 1e-10,
            noise_floor_db: -70.0,
            smooth_db: -70.0,
            floor_initialized: false,
            warmup_ms: 0.0,
            stationary_ms: 0.0,
            open: false,
            hold_samples: ((sr * hold_ms * 0.001).round() as usize).max(1),
            hold_rem: 0,
            gain: 1.0,
            open_margin_db,
            close_margin_db,
            max_atten_db,
            env_coeff: coeff(env_ms),
            gain_attack: coeff(gain_attack_ms),
            gain_release: coeff(gain_release_ms),
        }
    }

    fn reset(&mut self) {
        self.env_sq = 1e-10;
        self.noise_floor_db = -70.0;
        self.smooth_db = -70.0;
        self.floor_initialized = false;
        self.warmup_ms = 0.0;
        self.stationary_ms = 0.0;
        self.open = false;
        self.hold_rem = 0;
        self.gain = 1.0;
    }

    fn update_floor(&mut self, block_rms_sq: f64, dt_ms: f64, speech_active: bool, init_cap_db: f64) {
        let rms_sq = if self.warmup_ms >= 16.0 {
            self.env_sq.max(1e-12)
        } else {
            block_rms_sq.max(1e-12)
        };
        let band_db = 20.0 * rms_sq.sqrt().max(1e-6).log10();
        if band_db <= -92.0 {
            return;
        }
        self.warmup_ms += dt_ms;
        if self.warmup_ms < 16.0 {
            self.open = false;
            self.hold_rem = 0;
            return;
        }
        if !self.floor_initialized {
            self.noise_floor_db = if band_db > init_cap_db {
                -70.0
            } else {
                band_db.clamp(-82.0, -24.0)
            };
            self.smooth_db = band_db;
            self.floor_initialized = true;
            return;
        }
        let smooth_a = 1.0 - (-dt_ms / 180.0).exp();
        self.smooth_db += smooth_a * (band_db - self.smooth_db);
        let flat_steady = (band_db - self.smooth_db).abs() < 1.8 && band_db < -24.0;
        if flat_steady && !self.open && !speech_active {
            self.stationary_ms = (self.stationary_ms + dt_ms).min(4000.0);
        } else if flat_steady && !speech_active {
            self.stationary_ms = (self.stationary_ms + dt_ms * 0.5).min(4000.0);
        } else {
            self.stationary_ms = (self.stationary_ms - dt_ms * 3.0).max(0.0);
        }
        let fall = 1.0 - (-dt_ms / 150.0).exp();
        if band_db < self.noise_floor_db {
            self.noise_floor_db += fall * (band_db.max(-82.0) - self.noise_floor_db);
        } else if !self.open
            && !speech_active
            && band_db < -24.0
            && (self.stationary_ms >= 600.0 || band_db < self.noise_floor_db + 5.5)
        {
            let rise_tau = if self.stationary_ms >= 600.0 {
                900.0
            } else {
                2200.0
            };
            let rise = 1.0 - (-dt_ms / rise_tau).exp();
            self.noise_floor_db += rise * (band_db.min(-24.0) - self.noise_floor_db);
        } else if self.stationary_ms >= 1500.0 && band_db < -24.0 {
            let rise = 1.0 - (-dt_ms / 2000.0).exp();
            self.noise_floor_db += rise * (band_db.min(-24.0) - self.noise_floor_db);
        }
    }

    fn process_sample(&mut self, sample: f64, margin_relax_db: f64) -> f64 {
        let sq = sample * sample;
        self.env_sq += self.env_coeff * (sq - self.env_sq);
        if !self.floor_initialized {
            return sample;
        }
        let env_db = 20.0 * self.env_sq.sqrt().max(1e-6).log10();
        let floor_db = self.noise_floor_db.clamp(-82.0, -24.0);
        let open_th = floor_db + (self.open_margin_db - margin_relax_db).max(3.5);
        let close_th = floor_db + (self.close_margin_db - margin_relax_db * 0.5).max(1.5);
        if self.open {
            if env_db >= close_th {
                self.hold_rem = self.hold_samples;
            } else if self.hold_rem > 0 {
                self.hold_rem -= 1;
            } else {
                self.open = false;
            }
        } else if env_db >= open_th {
            self.open = true;
            self.hold_rem = self.hold_samples;
        }
        let target_db = if self.open {
            0.0
        } else if env_db <= close_th {
            self.max_atten_db
        } else {
            let span = (open_th - close_th).max(1.0);
            let t = ((env_db - close_th) / span).clamp(0.0, 1.0);
            let smooth = t * t * (3.0 - 2.0 * t);
            self.max_atten_db * (1.0 - smooth)
        };
        let target_lin = 10.0_f64.powf(target_db / 20.0);
        let gc = if target_lin > self.gain {
            self.gain_attack
        } else {
            self.gain_release
        };
        self.gain += gc * (target_lin - self.gain);
        sample * self.gain
    }

    fn is_quiet(&self) -> bool {
        self.floor_initialized && !self.open && self.gain < 0.25
    }
}

#[derive(Clone, Debug)]
pub struct UllConditioner {
    sample_rate: f64,
    dc: DcBlocker,
    notch: AdaptiveNotchBank,
    hpf1: Biquad,
    hpf2: Biquad,
    lpf: Biquad,
    low_lp: Biquad,
    low_hp: Biquad,
    mid_lp: Biquad,
    mid_hp: Biquad,
    low_ap: Allpass1,
    band_low: BandGate,
    band_mid: BandGate,
    band_high: BandGate,
    limiter: SoftLimiter,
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
        Self {
            sample_rate: sr,
            dc: DcBlocker::new(sr, 20.0),
            notch: AdaptiveNotchBank::new(sr),
            hpf1: Biquad::high_pass(sr, 90.0, 0.541_196_1),
            hpf2: Biquad::high_pass(sr, 90.0, 1.306_563_0),
            lpf: Biquad::low_pass(sr, 12_500.0, core::f64::consts::FRAC_1_SQRT_2),
            low_lp: Biquad::low_pass(sr, 350.0, 0.5),
            low_hp: Biquad::high_pass(sr, 350.0, 0.5),
            mid_lp: Biquad::low_pass(sr, 3200.0, 0.5),
            mid_hp: Biquad::high_pass(sr, 3200.0, 0.5),
            low_ap: Allpass1::new(sr, 3200.0),
            band_low: BandGate::new(sr, 18.0, 1.0, 110.0, 140.0, 8.5, 4.0, -26.0),
            band_mid: BandGate::new(sr, 8.0, 0.6, 110.0, 150.0, 7.0, 3.0, -24.0),
            band_high: BandGate::new(sr, 4.0, 0.4, 95.0, 110.0, 6.5, 2.5, -22.0),
            limiter: SoftLimiter {
                knee: 0.85,
                ceiling: 0.985,
            },
            fade_in_pos: 0,
        }
    }

    pub fn reset(&mut self) {
        self.dc.reset();
        self.notch.reset();
        self.hpf1.reset();
        self.hpf2.reset();
        self.lpf.reset();
        self.low_lp.reset();
        self.low_hp.reset();
        self.mid_lp.reset();
        self.mid_hp.reset();
        self.low_ap.reset();
        self.band_low.reset();
        self.band_mid.reset();
        self.band_high.reset();
        self.fade_in_pos = 0;
    }

    pub fn algorithmic_delay_samples(&self) -> usize {
        0
    }

    pub fn is_quiet(&self) -> bool {
        self.band_low.is_quiet() && self.band_mid.is_quiet() && self.band_high.is_quiet()
    }

    pub fn process_sample(&mut self, sample: f32) -> f32 {
        let s = self.dc.process_sample(sample);
        let s = self.hpf1.process_sample(s);
        let s = self.hpf2.process_sample(s);
        let s = self.lpf.process_sample(s);
        let (low, mid, high) = self.split_bands(s);
        let out = self.process_bands_sample(low, mid, high);
        self.apply_fade_in(out)
    }

    fn split_bands(&mut self, s: f32) -> (f64, f64, f64) {
        let raw_low = f64::from(self.low_lp.process_sample(s));
        let mid_high = -self.low_hp.process_sample(s);
        let mid = f64::from(self.mid_lp.process_sample(mid_high));
        let high = -f64::from(self.mid_hp.process_sample(mid_high));
        let low = self.low_ap.process_sample(raw_low);
        (low, mid, high)
    }

    fn process_bands_sample(&mut self, low: f64, mid: f64, high: f64) -> f32 {
        let mid_out = self.band_mid.process_sample(mid, 0.0);
        let speech_coupled = if self.band_mid.open { 2.0 } else { 0.0 };
        let low_out = self.band_low.process_sample(low, 0.0);
        let high_out = self.band_high.process_sample(high, speech_coupled);
        let cleaned = (low_out + mid_out + high_out) as f32;
        self.limiter.process_sample(cleaned * ULL_STATIC_GAIN)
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
        self.dc.process_slice(samples);
        self.notch.process_block(samples);
        for sample in samples.iter_mut() {
            let s = self.hpf1.process_sample(*sample);
            let s = self.hpf2.process_sample(s);
            *sample = self.lpf.process_sample(s);
        }
        let mut chunk_start = 0usize;
        while chunk_start < samples.len() {
            let chunk_end = (chunk_start + FRAME_LEN).min(samples.len());
            let chunk = &mut samples[chunk_start..chunk_end];
            let n = chunk.len();
            let mut low_buf = [0.0_f64; FRAME_LEN];
            let mut mid_buf = [0.0_f64; FRAME_LEN];
            let mut high_buf = [0.0_f64; FRAME_LEN];
            let mut low_sq = 0.0_f64;
            let mut mid_sq = 0.0_f64;
            let mut high_sq = 0.0_f64;
            for i in 0..n {
                let (l, m, h) = self.split_bands(chunk[i]);
                low_buf[i] = l;
                mid_buf[i] = m;
                high_buf[i] = h;
                low_sq += l * l;
                mid_sq += m * m;
                high_sq += h * h;
            }
            let inv_n = 1.0 / n as f64;
            let dt_ms = n as f64 * 1000.0 / self.sample_rate;
            let speech_open = self.band_mid.open;
            self.band_low.update_floor(low_sq * inv_n, dt_ms, speech_open, -24.0);
            self.band_mid.update_floor(mid_sq * inv_n, dt_ms, speech_open, -28.0);
            self.band_high.update_floor(high_sq * inv_n, dt_ms, speech_open, -24.0);
            for i in 0..n {
                let out = self.process_bands_sample(low_buf[i], mid_buf[i], high_buf[i]);
                chunk[i] = self.apply_fade_in(out);
            }
            chunk_start = chunk_end;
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
        let (side_offset, side_q) = if freq_hz <= 70.0 {
            (14.0, 12.0)
        } else {
            (20.0, 22.0)
        };
        let low_freq = (freq_hz - side_offset).max(15.0);
        let high_freq = (freq_hz + side_offset).min(sample_rate * 0.45);
        Self {
            notch: Biquad::notch(sample_rate, freq_hz, q),
            center_bp: Biquad::band_pass(sample_rate, freq_hz, q),
            low_bp: Biquad::band_pass(sample_rate, low_freq, side_q),
            high_bp: Biquad::band_pass(sample_rate, high_freq, side_q),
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
