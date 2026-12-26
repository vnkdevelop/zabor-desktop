use crate::denoiser::DenoiserError;
use crate::df_ort::ort_environment;
use crate::filters::FRAME_LEN;
use crate::{Decimator48To16, VoicingEstimator};
use core::f64::consts::{PI, TAU};
use ort::logging::LogLevel;
use ort::memory::Allocator;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::{IoBinding, Session};
use ort::value::Tensor;

const SILERO_SAMPLE_RATE: i64 = 16_000;
const SILERO_FRAME_SIZE: usize = 512;
const SILERO_CONTEXT_SIZE: usize = 64;
const SILERO_INPUT_SIZE: usize = SILERO_CONTEXT_SIZE + SILERO_FRAME_SIZE;
const VAD_GAIN: f32 = 8.0;
const ANALYSIS_PREGAIN_INIT: f32 = 1.5;
const ANALYSIS_PREGAIN_MIN: f32 = 1.0;
const ANALYSIS_PREGAIN_MAX: f32 = 2.5;
const SATURATION_THRESHOLD: f32 = 0.65;
const SATURATION_CEILING: f32 = 0.98;
const SATURATION_HEADROOM: f32 = SATURATION_CEILING - SATURATION_THRESHOLD;

const LOOKAHEAD_FRAMES: usize = 8;
const RING_LEN: usize = 16;

fn amplify_vad_sample(sample: f32, extra_gain: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    let scaled = sample * VAD_GAIN * extra_gain;
    if scaled > SATURATION_THRESHOLD {
        let excess = scaled - SATURATION_THRESHOLD;
        SATURATION_THRESHOLD + (SATURATION_HEADROOM * excess) / (SATURATION_HEADROOM + excess)
    } else if scaled < -SATURATION_THRESHOLD {
        let excess = -scaled - SATURATION_THRESHOLD;
        -SATURATION_THRESHOLD - (SATURATION_HEADROOM * excess) / (SATURATION_HEADROOM + excess)
    } else {
        scaled
    }
}

fn build_decimator_48_to_16() -> Decimator48To16 {
    let mut taps = [0.0_f32; 49];
    let mut sum = 0.0_f64;
    for (index, tap) in taps.iter_mut().enumerate() {
        let offset = index as f64 - 24.0;
        let sinc = if offset == 0.0 {
            0.3
        } else {
            (TAU * 0.15 * offset).sin() / (PI * offset)
        };
        let value = sinc * (0.54 - 0.46 * (TAU * index as f64 / 48.0).cos());
        *tap = value as f32;
        sum += value;
    }
    for tap in &mut taps {
        *tap = (f64::from(*tap) / sum) as f32;
    }
    Decimator48To16::new(taps)
}

pub struct SileroVadOrt {
    session: Session,
    bindings: [IoBinding; 2],
    states: [Tensor<f32>; 2],
    parity: usize,
    input_tensor: Tensor<f32>,
    _sr_tensor: Option<Tensor<i64>>,
    prob_tensor: Tensor<f32>,
    context: [f32; SILERO_CONTEXT_SIZE],
}

impl SileroVadOrt {
    pub fn from_bytes(model_bytes: &[u8]) -> Result<Self, DenoiserError> {
        let env = ort_environment()?;
        let mut session = Session::builder(env)
            .map_err(|e| DenoiserError::Init(format!("silero builder: {e}")))?
            .with_log_level(LogLevel::Error)
            .map_err(|e| DenoiserError::Init(format!("silero log: {e}")))?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|e| DenoiserError::Init(format!("silero opt: {e}")))?
            .with_intra_threads(1)
            .map_err(|e| DenoiserError::Init(format!("silero intra: {e}")))?
            .with_inter_threads(1)
            .map_err(|e| DenoiserError::Init(format!("silero inter: {e}")))?
            .with_parallel_execution(false)
            .map_err(|e| DenoiserError::Init(format!("silero par: {e}")))?
            .with_memory_pattern(true)
            .map_err(|e| DenoiserError::Init(format!("silero mem: {e}")))?
            .commit_from_memory(model_bytes)
            .map_err(|e| DenoiserError::Init(format!("silero load: {e}")))?;

        let input_names: Vec<String> = session
            .inputs()
            .iter()
            .map(|o| o.name().to_string())
            .collect();
        let output_names: Vec<String> = session
            .outputs()
            .iter()
            .map(|o| o.name().to_string())
            .collect();
        let state_in_name = input_names
            .iter()
            .find(|n| n.to_ascii_lowercase().contains("state"))
            .cloned()
            .unwrap_or_else(|| "state".to_string());
        let sr_in_name = input_names
            .iter()
            .find(|n| {
                let low = n.to_ascii_lowercase();
                low.contains("sr") || low.contains("sample")
            })
            .cloned();
        let audio_in_name = input_names
            .iter()
            .find(|n| **n != state_in_name && sr_in_name.as_ref() != Some(*n))
            .cloned()
            .unwrap_or_else(|| "input".to_string());
        let state_out_name = output_names
            .iter()
            .find(|n| n.to_ascii_lowercase().contains("state"))
            .cloned()
            .unwrap_or_else(|| "stateN".to_string());
        let prob_out_name = output_names
            .iter()
            .find(|n| **n != state_out_name)
            .cloned()
            .unwrap_or_else(|| "output".to_string());

        let alloc = Allocator::default();
        let mut input_tensor = Tensor::<f32>::new(&alloc, [1usize, SILERO_INPUT_SIZE])
            .map_err(|e| DenoiserError::Init(format!("silero input alloc: {e}")))?;
        if let Ok((_, d)) = input_tensor.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        let mut state_a = Tensor::<f32>::new(&alloc, [2usize, 1usize, 128usize])
            .map_err(|e| DenoiserError::Init(format!("silero state alloc: {e}")))?;
        let mut state_b = Tensor::<f32>::new(&alloc, [2usize, 1usize, 128usize])
            .map_err(|e| DenoiserError::Init(format!("silero state alloc: {e}")))?;
        if let Ok((_, d)) = state_a.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        if let Ok((_, d)) = state_b.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        let mut prob_tensor = Tensor::<f32>::new(&alloc, [1usize, 1usize])
            .map_err(|e| DenoiserError::Init(format!("silero prob alloc: {e}")))?;
        if let Ok((_, d)) = prob_tensor.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        let sr_tensor = if sr_in_name.is_some() {
            let mut t = Tensor::<i64>::new(&alloc, [1usize])
                .map_err(|e| DenoiserError::Init(format!("silero sr alloc: {e}")))?;
            if let Ok((_, d)) = t.try_extract_tensor_mut::<i64>() {
                d[0] = SILERO_SAMPLE_RATE;
            }
            Some(t)
        } else {
            None
        };

        let bind_err = |e: ort::Error| DenoiserError::Init(format!("silero bind: {e}"));
        let mut b0 = session.create_binding().map_err(bind_err)?;
        b0.bind_input(audio_in_name.as_str(), &input_tensor)
            .map_err(bind_err)?;
        b0.bind_input(state_in_name.as_str(), &state_a)
            .map_err(bind_err)?;
        if let (Some(sr_name), Some(sr_t)) = (sr_in_name.as_ref(), sr_tensor.as_ref()) {
            b0.bind_input(sr_name.as_str(), sr_t).map_err(bind_err)?;
        }
        b0.bind_output(prob_out_name.as_str(), &mut prob_tensor)
            .map_err(bind_err)?;
        b0.bind_output(state_out_name.as_str(), &mut state_b)
            .map_err(bind_err)?;

        let mut b1 = session.create_binding().map_err(bind_err)?;
        b1.bind_input(audio_in_name.as_str(), &input_tensor)
            .map_err(bind_err)?;
        b1.bind_input(state_in_name.as_str(), &state_b)
            .map_err(bind_err)?;
        if let (Some(sr_name), Some(sr_t)) = (sr_in_name.as_ref(), sr_tensor.as_ref()) {
            b1.bind_input(sr_name.as_str(), sr_t).map_err(bind_err)?;
        }
        b1.bind_output(prob_out_name.as_str(), &mut prob_tensor)
            .map_err(bind_err)?;
        b1.bind_output(state_out_name.as_str(), &mut state_a)
            .map_err(bind_err)?;

        let _ = session.run_binding(&b0).map_err(bind_err)?;
        let mut this = Self {
            session,
            bindings: [b0, b1],
            states: [state_a, state_b],
            parity: 0,
            input_tensor,
            _sr_tensor: sr_tensor,
            prob_tensor,
            context: [0.0; SILERO_CONTEXT_SIZE],
        };
        this.reset();
        Ok(this)
    }

    pub fn reset(&mut self) {
        for s in &mut self.states {
            if let Ok((_, d)) = s.try_extract_tensor_mut::<f32>() {
                d.fill(0.0);
            }
        }
        if let Ok((_, d)) = self.input_tensor.try_extract_tensor_mut::<f32>() {
            d.fill(0.0);
        }
        self.context.fill(0.0);
        self.parity = 0;
    }

    pub fn probability(&mut self, frame_16k: &[f32; SILERO_FRAME_SIZE]) -> Result<f32, DenoiserError> {
        self.probability_with_gain(frame_16k, 1.0)
    }

    pub fn probability_with_gain(
        &mut self,
        frame_16k: &[f32; SILERO_FRAME_SIZE],
        extra_gain: f32,
    ) -> Result<f32, DenoiserError> {
        let gain = extra_gain.clamp(ANALYSIS_PREGAIN_MIN, ANALYSIS_PREGAIN_MAX);
        {
            let (_, dst) = self
                .input_tensor
                .try_extract_tensor_mut::<f32>()
                .map_err(|_| DenoiserError::Process)?;
            dst[..SILERO_CONTEXT_SIZE].copy_from_slice(&self.context);
            for (d, &s) in dst[SILERO_CONTEXT_SIZE..].iter_mut().zip(frame_16k.iter()) {
                *d = amplify_vad_sample(s, gain);
            }
            self.context
                .copy_from_slice(&dst[SILERO_INPUT_SIZE - SILERO_CONTEXT_SIZE..]);
        }
        let _ = self
            .session
            .run_binding(&self.bindings[self.parity])
            .map_err(|_| DenoiserError::Process)?;
        self.parity ^= 1;
        let (_, prob) = self
            .prob_tensor
            .try_extract_tensor::<f32>()
            .map_err(|_| DenoiserError::Process)?;
        let raw = *prob.first().unwrap_or(&0.0);
        Ok(if raw.is_finite() {
            raw.clamp(0.0, 1.0)
        } else {
            0.0
        })
    }
}

#[derive(Clone)]
struct RingFrame {
    samples: [f32; FRAME_LEN],
    id: i64,
    speech: bool,
    transient: bool,
}

impl Default for RingFrame {
    fn default() -> Self {
        Self {
            samples: [0.0; FRAME_LEN],
            id: -1,
            speech: false,
            transient: false,
        }
    }
}

pub struct SileroSpeechGate {
    vad: SileroVadOrt,
    decimator: Decimator48To16,
    voicing: VoicingEstimator,
    vad_buf: [f32; SILERO_FRAME_SIZE],
    vad_fill: usize,
    previous_lag: usize,
    voiced_hold: u32,
    frames: [RingFrame; RING_LEN],
    frame_id: i64,
    write: usize,
    buffered: u64,
    segment_open: bool,
    segment_peak: f64,
    attack: u32,
    attack_gap: u32,
    first_attack: i64,
    silence: u32,
    previous_rms: f64,
    noise_high: f64,
    noise_history: [f32; 200],
    noise_count: usize,
    closed_frames: u32,
    noise_prob_history: [f32; 64],
    noise_prob_count: usize,
    noise_prob_high: f64,
    closed_windows: u32,
    window_rms_peak: f64,
    transient_candidate: Option<(i64, f64, u32)>,
    transient_hold: u32,
    gate_gain: f64,
    gate_hold: u32,
    analysis_gain: f32,
    last_probability: f32,
    last_level_db: f32,
}

impl SileroSpeechGate {
    pub fn from_bytes(model_bytes: &[u8]) -> Result<Self, DenoiserError> {
        let vad = SileroVadOrt::from_bytes(model_bytes)?;
        Ok(Self {
            vad,
            decimator: build_decimator_48_to_16(),
            voicing: VoicingEstimator::default(),
            vad_buf: [0.0; SILERO_FRAME_SIZE],
            vad_fill: 0,
            previous_lag: 0,
            voiced_hold: 0,
            frames: core::array::from_fn(|_| RingFrame::default()),
            frame_id: 0,
            write: 0,
            buffered: 0,
            segment_open: false,
            segment_peak: 0.0,
            attack: 0,
            attack_gap: 0,
            first_attack: -1,
            silence: 0,
            previous_rms: 0.0,
            noise_high: 0.003,
            noise_history: [0.0; 200],
            noise_count: 0,
            closed_frames: 0,
            noise_prob_history: [0.0; 64],
            noise_prob_count: 0,
            noise_prob_high: 0.05,
            closed_windows: 0,
            window_rms_peak: 0.0,
            transient_candidate: None,
            transient_hold: 0,
            gate_gain: 0.0,
            gate_hold: 0,
            analysis_gain: ANALYSIS_PREGAIN_INIT,
            last_probability: 0.0,
            last_level_db: -100.0,
        })
    }

    pub fn reset(&mut self) {
        self.vad.reset();
        self.decimator.reset();
        self.voicing.reset();
        self.vad_buf.fill(0.0);
        self.vad_fill = 0;
        self.previous_lag = 0;
        self.voiced_hold = 0;
        for f in &mut self.frames {
            *f = RingFrame::default();
        }
        self.frame_id = 0;
        self.write = 0;
        self.buffered = 0;
        self.segment_open = false;
        self.segment_peak = 0.0;
        self.attack = 0;
        self.attack_gap = 0;
        self.first_attack = -1;
        self.silence = 0;
        self.previous_rms = 0.0;
        self.noise_high = 0.003;
        self.noise_history.fill(0.0);
        self.noise_count = 0;
        self.closed_frames = 0;
        self.noise_prob_history.fill(0.0);
        self.noise_prob_count = 0;
        self.noise_prob_high = 0.05;
        self.closed_windows = 0;
        self.window_rms_peak = 0.0;
        self.transient_candidate = None;
        self.transient_hold = 0;
        self.gate_gain = 0.0;
        self.gate_hold = 0;
        self.analysis_gain = ANALYSIS_PREGAIN_INIT;
        self.last_probability = 0.0;
        self.last_level_db = -100.0;
    }

    pub const fn algorithmic_delay_samples(&self) -> usize {
        LOOKAHEAD_FRAMES * FRAME_LEN
    }

    pub fn is_speech_active(&self) -> bool {
        self.buffered > LOOKAHEAD_FRAMES as u64 && (self.segment_open || self.gate_gain > 0.05)
    }

    pub fn last_probability(&self) -> f32 {
        self.last_probability
    }

    pub fn level_db(&self) -> f32 {
        self.last_level_db
    }

    fn mark_speech(&mut self, first: i64) {
        for frame in &mut self.frames {
            if frame.id >= first {
                frame.speech = true;
            }
        }
    }

    fn evaluate_probability(
        &mut self,
        probability: f32,
        voiced: bool,
        strong_onset: bool,
        window_rms: f64,
        end: i64,
    ) {
        let probability = f64::from(probability);
        self.last_probability = probability as f32;
        if self.segment_open {
            self.closed_windows = 0;
        } else if self.attack == 0
            && self.voiced_hold == 0
            && !strong_onset
            && probability < 0.25
            && (self.noise_count == 0
                || window_rms <= (self.noise_high * 1.5).clamp(0.005, 0.025))
        {
            self.closed_windows = self.closed_windows.saturating_add(1);
            if self.closed_windows > 8 {
                let idx = self.noise_prob_count % 64;
                self.noise_prob_history[idx] = probability.min(0.25) as f32;
                self.noise_prob_count += 1;
                if self.noise_prob_count.is_multiple_of(2) {
                    let filled = self.noise_prob_count.min(64);
                    let mut history = self.noise_prob_history;
                    history[..filled].sort_by(f32::total_cmp);
                    let p90 = f64::from(history[((filled - 1) as f64 * 0.9).floor() as usize]);
                    self.noise_prob_high = p90.clamp(0.03, 0.22);
                }
            }
        }
        let has_voice_cue = voiced || strong_onset;
        let voiced_threshold = (self.noise_prob_high + 0.14).clamp(0.24, 0.42);
        let semi_threshold = (voiced_threshold + 0.05).clamp(0.28, 0.46);
        let unvoiced_threshold = (voiced_threshold + 0.08).clamp(0.32, 0.50);
        let threshold = if has_voice_cue {
            voiced_threshold
        } else if self.voiced_hold > 0 {
            semi_threshold
        } else {
            unvoiced_threshold
        };
        let level_ok = window_rms >= 0.0001;
        if probability > self.segment_peak
            && (self.segment_open || (probability >= voiced_threshold && level_ok))
        {
            self.segment_peak = probability;
        }
        if self.segment_open && window_rms >= 0.0012 {
            let speech_target = (0.08 / window_rms).clamp(
                f64::from(ANALYSIS_PREGAIN_MIN),
                f64::from(ANALYSIS_PREGAIN_MAX),
            );
            let noise_cap = if self.noise_high > 1e-5 {
                (0.015 / self.noise_high).clamp(
                    f64::from(ANALYSIS_PREGAIN_MIN),
                    f64::from(ANALYSIS_PREGAIN_MAX),
                )
            } else {
                f64::from(ANALYSIS_PREGAIN_MAX)
            };
            let target_gain = speech_target.min(noise_cap) as f32;
            self.analysis_gain += (target_gain - self.analysis_gain) * 0.05;
        }
        if probability >= threshold && (self.segment_open || level_ok) {
            let transient = !has_voice_cue
                && probability < 0.55
                && self
                    .frames
                    .iter()
                    .any(|frame| frame.id >= end - 2 && frame.id <= end && frame.transient);
            if !self.segment_open && transient {
                self.attack = 0;
                self.attack_gap = 0;
                self.first_attack = -1;
                self.silence = 0;
            } else {
                if self.attack == 0 {
                    self.first_attack = end;
                }
                self.attack = self.attack.saturating_add(1);
                self.attack_gap = 0;
                self.silence = 0;
                let fast_open = (has_voice_cue && probability >= voiced_threshold + 0.04)
                    || probability >= unvoiced_threshold + 0.04;
                if !self.segment_open && (self.attack >= 2 || fast_open) {
                    self.segment_open = true;
                    self.closed_windows = 0;
                    self.mark_speech(self.first_attack - LOOKAHEAD_FRAMES as i64);
                    self.first_attack = -1;
                }
            }
        } else if self.segment_open {
            self.attack = 0;
            self.attack_gap = 0;
            self.first_attack = -1;
            let vad_off = 0.10;
            let voiced_keepalive = voiced && window_rms >= (self.noise_high * 1.1).max(0.0004);
            if probability >= vad_off || voiced_keepalive {
                self.silence = 0;
            } else {
                self.silence += 1;
                let release =
                    12 + (4.0 * ((self.segment_peak - 0.35) / 0.55).clamp(0.0, 1.0)).round() as u32;
                if self.silence >= release {
                    self.segment_open = false;
                    self.silence = 0;
                    self.segment_peak = 0.0;
                }
            }
        } else if self.attack > 0 {
            self.attack_gap += 1;
            if probability < 0.10 || self.attack_gap > 3 {
                self.attack = 0;
                self.attack_gap = 0;
                self.first_attack = -1;
            }
        }
    }

    pub fn process_frame(
        &mut self,
        analysis_frame: &[f32; FRAME_LEN],
        audio_frame: &mut [f32; FRAME_LEN],
    ) -> Result<(), DenoiserError> {
        let mut squares = 0.0_f64;
        let mut peak = 0.0_f64;
        for &s in analysis_frame {
            let v = if s.is_finite() { f64::from(s) } else { 0.0 };
            squares += v * v;
            peak = peak.max(v.abs());
        }
        let rms = (squares / FRAME_LEN as f64).sqrt();
        self.last_level_db = (20.0 * rms.max(1e-6).log10()).clamp(-100.0, 0.0) as f32;
        self.window_rms_peak = self.window_rms_peak.max(rms);

        self.transient_hold = self.transient_hold.saturating_sub(1);
        let nominated = 20.0 * (rms / self.previous_rms.max(1e-6)).log10() >= 15.0
            && peak / rms.max(1e-6) >= 6.0
            && rms >= (self.noise_high * 2.0).max(0.0006);
        self.previous_rms = rms;
        let mut convicted = false;
        if let Some((first, mut highest, mut age)) = self.transient_candidate {
            highest = highest.max(rms);
            age += 1;
            if rms <= highest * 0.25 {
                for frame in &mut self.frames {
                    if frame.id >= first {
                        frame.transient = true;
                    }
                }
                self.transient_candidate = None;
                self.transient_hold = 5;
                convicted = true;
            } else if age >= 6 {
                self.transient_candidate = None;
            } else {
                self.transient_candidate = Some((first, highest, age));
            }
        } else if nominated {
            self.transient_candidate = Some((self.frame_id, rms, 0));
        }
        let transient = convicted || self.transient_hold > 0;
        let in_transient = transient || self.transient_candidate.is_some();

        if self.segment_open {
            self.closed_frames = 0;
        } else {
            self.closed_frames = self.closed_frames.saturating_add(1);
            if self.closed_frames > 25 && !in_transient {
                let outlier_burst =
                    self.noise_count >= 15 && rms > (self.noise_high * 2.5).max(0.03);
                if !outlier_burst {
                    let capped = rms.min((self.noise_high * 2.0).max(0.03)).min(0.06);
                    self.noise_history[self.noise_count % 200] = capped as f32;
                    self.noise_count += 1;
                    if self.noise_count.is_multiple_of(5) {
                        let filled = self.noise_count.min(200);
                        let mut history = self.noise_history;
                        history[..filled].sort_by(f32::total_cmp);
                        self.noise_high =
                            f64::from(history[((filled - 1) as f64 * 0.9).floor() as usize]);
                    }
                }
            }
        }

        let mut decimated = [0.0_f64; 160];
        if self.decimator.process_block(analysis_frame, &mut decimated).is_ok() {
            for sample in decimated {
                let s = sample as f32;
                self.vad_buf[self.vad_fill] = s;
                self.vad_fill += 1;
                self.voicing.push_block(core::slice::from_ref(&s));
                if self.vad_fill == SILERO_FRAME_SIZE {
                    let voicing = self.voicing.measure();
                    let lag = voicing.lag;
                    let voiced = voicing.score >= 0.45
                        && lag > 0
                        && self.previous_lag > 0
                        && lag.abs_diff(self.previous_lag) as f64 / self.previous_lag as f64
                            <= 0.25;
                    let strong_onset = voicing.score >= 0.58 && lag > 0;
                    self.previous_lag = lag;
                    self.voiced_hold = if voiced {
                        6
                    } else {
                        self.voiced_hold.saturating_sub(1)
                    };
                    let window_rms = self.window_rms_peak;
                    self.window_rms_peak = 0.0;
                    let prob = self
                        .vad
                        .probability_with_gain(&self.vad_buf, self.analysis_gain)?;
                    self.evaluate_probability(prob, voiced, strong_onset, window_rms, self.frame_id);
                    self.vad_fill = 0;
                }
            }
        }

        let write = self.write;
        self.frames[write] = RingFrame {
            samples: *audio_frame,
            id: self.frame_id,
            speech: self.segment_open,
            transient,
        };
        self.write = (write + 1) % RING_LEN;
        self.buffered += 1;
        self.frame_id = self.frame_id.saturating_add(1);

        let read = (write + RING_LEN - LOOKAHEAD_FRAMES) % RING_LEN;
        let ready = self.buffered > LOOKAHEAD_FRAMES as u64;
        if !ready {
            audio_frame.fill(0.0);
            self.gate_gain = 0.0;
            return Ok(());
        }
        let speech = self.frames[read].speech;
        let mut out = self.frames[read].samples;
        if speech {
            self.gate_hold = 12;
        } else {
            self.gate_hold = self.gate_hold.saturating_sub(1);
        }
        let target = if speech || self.gate_hold > 0 { 1.0 } else { 0.0 };
        for sample in &mut out {
            self.gate_gain += (target - self.gate_gain)
                * if target > self.gate_gain {
                    1.0 / 48.0
                } else {
                    1.0 / 5760.0
                };
            *sample = (f64::from(*sample) * self.gate_gain) as f32;
        }
        if target == 0.0 && self.gate_gain <= 0.004 {
            self.gate_gain = 0.0;
        }
        *audio_frame = out;
        Ok(())
    }
}
