const LPC_ORDER: usize = 8;
const HISTORY_LEN: usize = 768;
const ANALYSIS_LEN: usize = 240;
const RESIDUAL_LEN: usize = 640;
const PITCH_MIN_LAG: usize = 80;
const PITCH_MAX_LAG: usize = 540;
const PITCH_WINDOW: usize = 96;
const RECOVERY_FADE_SAMPLES: usize = 32;

pub struct LpcExtrapolator {
    history: [f32; HISTORY_LEN],
    synth_buf: [f32; HISTORY_LEN],
    synth_pos: usize,
    residual: [f32; HISTORY_LEN],
    res_pos: usize,
    a: [f32; LPC_ORDER + 1],
    pitch_lag: usize,
    pitch_gain: f32,
    low_energy: bool,
    last_sample: f32,
    emitted: usize,
    prepared: bool,
    recovery_fade_rem: usize,
}

impl Default for LpcExtrapolator {
    fn default() -> Self {
        Self::new()
    }
}

impl LpcExtrapolator {
    pub fn new() -> Self {
        let mut a = [0.0_f32; LPC_ORDER + 1];
        a[0] = 1.0;
        Self {
            history: [0.0; HISTORY_LEN],
            synth_buf: [0.0; HISTORY_LEN],
            synth_pos: 0,
            residual: [0.0; HISTORY_LEN],
            res_pos: 0,
            a,
            pitch_lag: 0,
            pitch_gain: 0.0,
            low_energy: true,
            last_sample: 0.0,
            emitted: 0,
            prepared: false,
            recovery_fade_rem: 0,
        }
    }

    pub fn reset(&mut self) {
        self.history.fill(0.0);
        self.synth_buf.fill(0.0);
        self.synth_pos = 0;
        self.residual.fill(0.0);
        self.res_pos = 0;
        self.a.fill(0.0);
        self.a[0] = 1.0;
        self.pitch_lag = 0;
        self.pitch_gain = 0.0;
        self.low_energy = true;
        self.last_sample = 0.0;
        self.emitted = 0;
        self.prepared = false;
        self.recovery_fade_rem = 0;
    }

    pub fn push_clean(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        if samples.len() >= HISTORY_LEN {
            let tail = &samples[samples.len() - HISTORY_LEN..];
            for (dst, &src) in self.history.iter_mut().zip(tail.iter()) {
                *dst = if src.is_finite() { src } else { 0.0 };
            }
        } else {
            let keep = HISTORY_LEN - samples.len();
            self.history.copy_within(samples.len()..HISTORY_LEN, 0);
            for (dst, &src) in self.history[keep..].iter_mut().zip(samples.iter()) {
                *dst = if src.is_finite() { src } else { 0.0 };
            }
        }
        self.last_sample = self.history[HISTORY_LEN - 1];
        self.prepared = false;
        self.emitted = 0;
    }

    #[inline]
    fn synth_at(&self, back: usize) -> f32 {
        let idx = (self.synth_pos + HISTORY_LEN - back) % HISTORY_LEN;
        self.synth_buf[idx]
    }

    #[inline]
    fn res_at(&self, back: usize) -> f32 {
        let idx = (self.res_pos + HISTORY_LEN - back) % HISTORY_LEN;
        self.residual[idx]
    }

    fn pitch_score(residual: &[f32; HISTORY_LEN], ref_start: usize, ref_energy: f64, lag: usize) -> (f64, f64) {
        let mut corr = 0.0_f64;
        let mut lag_energy = 0.0_f64;
        for i in 0..PITCH_WINDOW {
            let x = f64::from(residual[ref_start + i]);
            let y = f64::from(residual[ref_start + i - lag]);
            corr += x * y;
            lag_energy += y * y;
        }
        if lag_energy <= 1e-8 {
            return (0.0, 0.0);
        }
        let norm = corr / (ref_energy * lag_energy).sqrt();
        (norm, corr / lag_energy)
    }

    fn prepare(&mut self) {
        self.prepared = true;
        self.emitted = 0;
        self.a.fill(0.0);
        self.a[0] = 1.0;
        self.pitch_lag = 0;
        self.pitch_gain = 0.0;
        self.synth_buf.copy_from_slice(&self.history);
        self.synth_pos = 0;
        self.residual.fill(0.0);
        self.res_pos = 0;

        let win = &self.history[HISTORY_LEN - ANALYSIS_LEN..];
        let mut r = [0.0_f64; LPC_ORDER + 1];
        for lag in 0..=LPC_ORDER {
            let mut sum = 0.0_f64;
            for n in lag..ANALYSIS_LEN {
                sum += f64::from(win[n]) * f64::from(win[n - lag]);
            }
            r[lag] = sum;
        }
        if !r[0].is_finite() || r[0] < 1e-8 {
            self.low_energy = true;
            return;
        }
        self.low_energy = false;
        r[0] = r[0] * 1.001 + 1e-7;

        let mut a = [0.0_f64; LPC_ORDER + 1];
        let mut a_prev = [0.0_f64; LPC_ORDER + 1];
        a[0] = 1.0;
        let mut err = r[0];
        for i in 1..=LPC_ORDER {
            let mut acc = r[i];
            for j in 1..i {
                acc += a[j] * r[i - j];
            }
            let k = (-acc / err).clamp(-0.92, 0.92);
            a_prev[..=i].copy_from_slice(&a[..=i]);
            for j in 1..i {
                a[j] = a_prev[j] + k * a_prev[i - j];
            }
            a[i] = k;
            err *= 1.0 - k * k;
            if !err.is_finite() || err <= 1e-12 {
                break;
            }
        }
        let mut bw = 1.0_f32;
        for i in 1..=LPC_ORDER {
            bw *= 0.96;
            self.a[i] = (a[i] as f32) * bw;
        }

        let start = HISTORY_LEN - RESIDUAL_LEN;
        for n in start..HISTORY_LEN {
            let mut e = self.history[n];
            for k in 1..=LPC_ORDER {
                if n >= k {
                    e += self.a[k] * self.history[n - k];
                }
            }
            self.residual[n] = if e.is_finite() { e } else { 0.0 };
        }

        let ref_start = HISTORY_LEN - PITCH_WINDOW;
        let mut ref_energy = 0.0_f64;
        for n in ref_start..HISTORY_LEN {
            let v = f64::from(self.residual[n]);
            ref_energy += v * v;
        }
        if ref_energy > 1e-8 {
            let mut best_lag = 0usize;
            let mut best_score = 0.0_f64;
            let mut best_gain = 0.0_f64;
            for lag in (PITCH_MIN_LAG..=PITCH_MAX_LAG).step_by(2) {
                let (norm, gain) = Self::pitch_score(&self.residual, ref_start, ref_energy, lag);
                if norm > best_score {
                    best_score = norm;
                    best_lag = lag;
                    best_gain = gain;
                }
            }
            if best_lag > 0 {
                let lo = best_lag.saturating_sub(1).max(PITCH_MIN_LAG);
                let hi = (best_lag + 1).min(PITCH_MAX_LAG);
                for lag in lo..=hi {
                    if lag == best_lag {
                        continue;
                    }
                    let (norm, gain) =
                        Self::pitch_score(&self.residual, ref_start, ref_energy, lag);
                    if norm > best_score {
                        best_score = norm;
                        best_lag = lag;
                        best_gain = gain;
                    }
                }
            }
            if best_score >= 0.25 && best_lag > 0 {
                self.pitch_lag = best_lag;
                self.pitch_gain = (best_gain as f32).clamp(0.0, 0.88);
            }
        }
    }

    fn next_sample(&mut self) -> f32 {
        if self.low_energy {
            self.last_sample *= 0.90;
            self.emitted = self.emitted.saturating_add(1);
            return self.last_sample.clamp(-0.98, 0.98);
        }
        let exc = if self.pitch_lag > 0 && self.pitch_gain > 0.0 {
            self.res_at(self.pitch_lag) * self.pitch_gain
        } else {
            0.0
        };
        let mut pred = exc;
        for k in 1..=LPC_ORDER {
            pred -= self.a[k] * self.synth_at(k);
        }
        let decay = if self.emitted < 96 {
            1.0
        } else {
            0.9965_f32
                .powi((self.emitted - 96).min(1000) as i32)
                .max(0.05)
        };
        let y = if pred.is_finite() {
            (pred * decay).clamp(-0.98, 0.98)
        } else {
            0.0
        };
        let raw_exc = if exc.is_finite() {
            exc.clamp(-0.98, 0.98)
        } else {
            0.0
        };
        self.synth_buf[self.synth_pos] = y;
        self.synth_pos = (self.synth_pos + 1) % HISTORY_LEN;
        self.residual[self.res_pos] = raw_exc;
        self.res_pos = (self.res_pos + 1) % HISTORY_LEN;
        self.last_sample = y;
        self.emitted = self.emitted.saturating_add(1);
        y
    }

    pub fn synthesize(&mut self, out: &mut [f32], gain: f32) {
        if !self.prepared {
            self.prepare();
        }
        let safe_gain = if gain.is_finite() {
            gain.clamp(0.0, 1.0)
        } else {
            0.0
        };
        for slot in out.iter_mut() {
            *slot = self.next_sample() * safe_gain;
        }
        self.recovery_fade_rem = RECOVERY_FADE_SAMPLES;
    }

    pub fn apply_recovery_crossfade(&mut self, clean: &mut [f32]) {
        if self.recovery_fade_rem == 0 || clean.is_empty() {
            self.recovery_fade_rem = 0;
            return;
        }
        if !self.prepared {
            self.prepare();
        }
        let n = clean.len().min(self.recovery_fade_rem);
        for (i, sample) in clean[..n].iter_mut().enumerate() {
            let cont = self.next_sample();
            let t = (i + 1) as f32 / (n + 1) as f32;
            let w = 0.5 * (1.0 - (core::f32::consts::PI * t).cos());
            let c = if sample.is_finite() { *sample } else { 0.0 };
            *sample = (cont * (1.0 - w) + c * w).clamp(-1.0, 1.0);
        }
        self.recovery_fade_rem = 0;
    }

    #[cfg(test)]
    pub(crate) fn detected_pitch_lag(&self) -> usize {
        self.pitch_lag
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voiced_vowel_extrapolates_smoothly_and_crossfades_cleanly() {
        let mut lpc = LpcExtrapolator::new();
        let total = 1200;
        let mut signal = vec![0.0_f32; total];
        for (i, s) in signal.iter_mut().enumerate() {
            let t = i as f32 / 48_000.0;
            let p = core::f32::consts::TAU * t;
            *s = 0.30 * (p * 140.0).sin()
                + 0.18 * (p * 280.0).sin()
                + 0.10 * (p * 420.0).sin();
        }
        lpc.push_clean(&signal[..768]);
        let mut gap = [0.0_f32; 192];
        lpc.synthesize(&mut gap, 1.0);
        let boundary = (gap[0] - signal[767]).abs();
        assert!(boundary < 0.08, "boundary jump too large: {boundary}");
        assert!(gap.iter().all(|s| s.is_finite() && s.abs() <= 0.98));

        let mut next = signal[960..1056].to_vec();
        let pre_last = gap[191];
        lpc.apply_recovery_crossfade(&mut next);
        let rec_jump = (next[0] - pre_last).abs();
        assert!(rec_jump < 0.10, "recovery jump too large: {rec_jump}");
    }

    #[test]
    fn male_110hz_fundamental_tracks_pitch_and_stays_continuous() {
        let mut lpc = LpcExtrapolator::new();
        let total = 1200;
        let mut signal = vec![0.0_f32; total];
        for (i, s) in signal.iter_mut().enumerate() {
            let t = i as f32 / 48_000.0;
            let p = core::f32::consts::TAU * t;
            *s = 0.28 * (p * 110.0).sin()
                + 0.16 * (p * 220.0).sin()
                + 0.09 * (p * 330.0).sin();
        }
        lpc.push_clean(&signal[..768]);
        let mut gap = [0.0_f32; 192];
        lpc.synthesize(&mut gap, 1.0);
        let lag = lpc.detected_pitch_lag();
        assert!(
            (420..=452).contains(&lag),
            "expected ~436 lag for 110Hz male voice, got {lag}"
        );
        let boundary = (gap[0] - signal[767]).abs();
        assert!(boundary < 0.08, "boundary jump too large: {boundary}");
        assert!(gap.iter().all(|s| s.is_finite() && s.abs() <= 0.98));
    }

    #[test]
    fn extreme_inputs_stay_finite_and_bounded() {
        let mut lpc = LpcExtrapolator::new();
        let mut out = [0.0_f32; 192];

        lpc.push_clean(&[0.0; 768]);
        lpc.synthesize(&mut out, 1.0);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() < 1e-4));

        lpc.reset();
        lpc.push_clean(&[0.9; 768]);
        lpc.synthesize(&mut out, 1.0);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 0.98));

        lpc.reset();
        let mut impulse = [0.0_f32; 768];
        impulse[767] = 1.0;
        lpc.push_clean(&impulse);
        lpc.synthesize(&mut out, 1.0);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 0.98));

        lpc.reset();
        let mut state = 0x1234_5678u32;
        let noise: Vec<f32> = (0..768)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((state >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
            })
            .collect();
        lpc.push_clean(&noise);
        lpc.synthesize(&mut out, 1.0);
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 0.98));
    }
}
