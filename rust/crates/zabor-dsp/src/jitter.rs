use std::collections::BTreeMap;

pub const ULTRA_VOICE_HEADER_LEN: usize = 12;
pub const ULTRA_VOICE_VERSION: u8 = 0x02;
pub const MIN_JITTER_SAMPLES: usize = 168;
pub const MAX_JITTER_SAMPLES: usize = 5760;
pub const MAX_PLC_SAMPLES: usize = 1920;
pub const PLC_FADE_SAMPLES: usize = 960;
const RING_CAPACITY: usize = 16_384;
const LOSS_WINDOW_PACKETS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameCadence {
    Ms2_5 = 0,
    Ms5 = 1,
    Ms10 = 2,
}

impl FrameCadence {
    pub fn from_code(code: u8) -> Option<Self> {
        match code & 0b11 {
            0 => Some(Self::Ms2_5),
            1 => Some(Self::Ms5),
            2 => Some(Self::Ms10),
            _ => None,
        }
    }

    pub fn samples_48k(self) -> usize {
        match self {
            Self::Ms2_5 => 120,
            Self::Ms5 => 240,
            Self::Ms10 => 480,
        }
    }

    pub fn duration_ms_f32(self) -> f32 {
        match self {
            Self::Ms2_5 => 2.5,
            Self::Ms5 => 5.0,
            Self::Ms10 => 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UltraVoiceHeader {
    pub version: u8,
    pub cadence: FrameCadence,
    pub dtx_silence: bool,
    pub seq: u16,
    pub capture_epoch: u16,
    pub timestamp_samples: u32,
    pub rx_loss_pct: u8,
}

impl UltraVoiceHeader {
    pub fn encode(&self, out: &mut [u8; ULTRA_VOICE_HEADER_LEN]) {
        out[0] = self.version;
        out[1] = (self.cadence as u8) | if self.dtx_silence { 0b100 } else { 0 };
        out[2..4].copy_from_slice(&self.seq.to_le_bytes());
        out[4..6].copy_from_slice(&self.capture_epoch.to_le_bytes());
        out[6..10].copy_from_slice(&self.timestamp_samples.to_le_bytes());
        out[10] = self.rx_loss_pct.min(100);
        out[11] = 0;
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < ULTRA_VOICE_HEADER_LEN || bytes[0] != ULTRA_VOICE_VERSION {
            return None;
        }
        let cadence = FrameCadence::from_code(bytes[1])?;
        let dtx_silence = (bytes[1] & 0b100) != 0;
        let seq = u16::from_le_bytes([bytes[2], bytes[3]]);
        let capture_epoch = u16::from_le_bytes([bytes[4], bytes[5]]);
        let timestamp_samples = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
        let rx_loss_pct = bytes[10].min(100);
        Some(Self {
            version: bytes[0],
            cadence,
            dtx_silence,
            seq,
            capture_epoch,
            timestamp_samples,
            rx_loss_pct,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PopAction {
    Samples(usize),
    Plc { samples: usize, gain: f32 },
    Silence(usize),
}

pub struct JitterRing {
    pcm: Vec<f32>,
    read_pos: usize,
    write_pos: usize,
    filled: usize,
    frac_pos: f64,
    target_samples: f64,
    jitter_samples: f64,
    rel_arrival_samples: f64,
    rel_media_samples: f64,
    min_transit: f64,
    transit_initialized: bool,
    last_arrival_us: Option<u64>,
    last_timestamp: Option<u32>,
    capture_epoch: Option<u16>,
    next_seq: Option<u16>,
    reorder: BTreeMap<i16, (u16, Vec<f32>)>,
    plc_elapsed: usize,
    primed: bool,
    loss_ring: [bool; LOSS_WINDOW_PACKETS],
    loss_idx: usize,
    loss_count: usize,
    seen_packets: usize,
    last_cadence: FrameCadence,
}

impl Default for JitterRing {
    fn default() -> Self {
        Self::new()
    }
}

impl JitterRing {
    pub fn new() -> Self {
        Self {
            pcm: vec![0.0; RING_CAPACITY],
            read_pos: 0,
            write_pos: 0,
            filled: 0,
            frac_pos: 0.0,
            target_samples: MIN_JITTER_SAMPLES as f64,
            jitter_samples: 0.0,
            rel_arrival_samples: 0.0,
            rel_media_samples: 0.0,
            min_transit: 0.0,
            transit_initialized: false,
            last_arrival_us: None,
            last_timestamp: None,
            capture_epoch: None,
            next_seq: None,
            reorder: BTreeMap::new(),
            plc_elapsed: 0,
            primed: false,
            loss_ring: [false; LOSS_WINDOW_PACKETS],
            loss_idx: 0,
            loss_count: 0,
            seen_packets: 0,
            last_cadence: FrameCadence::Ms2_5,
        }
    }

    pub fn reset(&mut self) {
        self.read_pos = 0;
        self.write_pos = 0;
        self.filled = 0;
        self.frac_pos = 0.0;
        self.target_samples = MIN_JITTER_SAMPLES as f64;
        self.jitter_samples = 0.0;
        self.rel_arrival_samples = 0.0;
        self.rel_media_samples = 0.0;
        self.min_transit = 0.0;
        self.transit_initialized = false;
        self.last_arrival_us = None;
        self.last_timestamp = None;
        self.next_seq = None;
        self.reorder.clear();
        self.plc_elapsed = 0;
        self.primed = false;
    }

    pub fn reset_on_epoch(&mut self, capture_epoch: u16) -> bool {
        if self.capture_epoch != Some(capture_epoch) {
            self.capture_epoch = Some(capture_epoch);
            self.reset();
            return true;
        }
        false
    }

    pub fn buffered_samples(&self) -> usize {
        self.filled
    }

    pub fn target_delay_ms(&self) -> f32 {
        self.target_samples as f32 / 48.0
    }

    pub fn reported_loss_pct(&self) -> u8 {
        if self.seen_packets == 0 {
            return 0;
        }
        ((self.loss_count * 100) / self.seen_packets).min(100) as u8
    }

    pub fn last_cadence(&self) -> FrameCadence {
        self.last_cadence
    }

    fn record_outcome(&mut self, lost: bool) {
        if self.seen_packets < LOSS_WINDOW_PACKETS {
            self.seen_packets += 1;
        } else if self.loss_ring[self.loss_idx] {
            self.loss_count = self.loss_count.saturating_sub(1);
        }
        self.loss_ring[self.loss_idx] = lost;
        if lost {
            self.loss_count += 1;
        }
        self.loss_idx = (self.loss_idx + 1) % LOSS_WINDOW_PACKETS;
    }

    pub fn push_packet(
        &mut self,
        header: &UltraVoiceHeader,
        samples: &[f32],
        arrival_us: u64,
    ) -> usize {
        self.reset_on_epoch(header.capture_epoch);
        self.last_cadence = header.cadence;
        if let (Some(prev_arr), Some(prev_ts)) = (self.last_arrival_us, self.last_timestamp) {
            let arrival_delta = arrival_us.saturating_sub(prev_arr) as f64 * 0.048;
            let media_delta = header.timestamp_samples.wrapping_sub(prev_ts) as f64;
            if arrival_delta <= MAX_JITTER_SAMPLES as f64 * 4.0
                && media_delta <= MAX_JITTER_SAMPLES as f64 * 4.0
            {
                self.rel_arrival_samples += arrival_delta;
                self.rel_media_samples += media_delta;
                let transit = self.rel_arrival_samples - self.rel_media_samples;
                if !self.transit_initialized || transit < self.min_transit {
                    self.min_transit = transit;
                    self.transit_initialized = true;
                } else {
                    self.min_transit += (transit - self.min_transit) * 0.002;
                }
                let excess = (transit - self.min_transit).clamp(0.0, MAX_JITTER_SAMPLES as f64);
                self.jitter_samples += (excess - self.jitter_samples) / 16.0;
                let loss_pad = f64::from(self.reported_loss_pct()) * 20.0;
                let desired = (MIN_JITTER_SAMPLES as f64 + 1.35 * self.jitter_samples + loss_pad)
                    .clamp(MIN_JITTER_SAMPLES as f64, MAX_JITTER_SAMPLES as f64);
                let alpha = if desired > self.target_samples {
                    0.20
                } else {
                    0.04
                };
                self.target_samples += alpha * (desired - self.target_samples);
            }
        }
        self.last_arrival_us = Some(arrival_us);
        self.last_timestamp = Some(header.timestamp_samples);
        let expected = match self.next_seq {
            Some(seq) => seq,
            None => {
                self.next_seq = Some(header.seq.wrapping_add(1));
                self.record_outcome(false);
                self.push_pcm(samples);
                return 0;
            }
        };
        let delta = header.seq.wrapping_sub(expected) as i16;
        if delta < 0 {
            return 0;
        }
        if delta == 0 {
            self.record_outcome(false);
            self.push_pcm(samples);
            self.next_seq = Some(header.seq.wrapping_add(1));
            self.plc_elapsed = 0;
            return self.drain_reorder();
        }
        if (delta as usize) <= 8 {
            self.reorder.insert(delta, (header.seq, samples.to_vec()));
            return 0;
        }
        let mut missing = 0usize;
        let skip = (delta as usize).min(16);
        for _ in 0..skip {
            self.record_outcome(true);
            missing += 1;
        }
        self.reorder.clear();
        self.next_seq = Some(header.seq.wrapping_add(1));
        self.record_outcome(false);
        self.push_pcm(samples);
        self.plc_elapsed = 0;
        missing
    }

    pub fn flush_missing_for_plc(&mut self) -> bool {
        let Some(expected) = self.next_seq else {
            return false;
        };
        if self.reorder.is_empty() {
            return false;
        }
        let mut progressed = false;
        let keys: Vec<i16> = self.reorder.keys().copied().collect();
        if let Some(first_delta) = keys.first().copied() {
            for _ in 0..first_delta.max(1) as usize {
                self.record_outcome(true);
            }
            let target_seq = expected.wrapping_add(first_delta as u16);
            if let Some((_, pcm)) = self.reorder.remove(&first_delta) {
                self.push_pcm(&pcm);
                self.record_outcome(false);
                self.next_seq = Some(target_seq.wrapping_add(1));
                progressed = true;
            }
            let shifted: BTreeMap<i16, (u16, Vec<f32>)> = self
                .reorder
                .iter()
                .filter_map(|(_, (seq, pcm))| {
                    let nd = seq.wrapping_sub(self.next_seq.unwrap_or(0)) as i16;
                    (nd >= 0).then(|| (nd, (*seq, pcm.clone())))
                })
                .collect();
            self.reorder = shifted;
            let _ = self.drain_reorder();
        }
        progressed
    }

    fn drain_reorder(&mut self) -> usize {
        let missing = 0usize;
        while let Some(next_expected) = self.next_seq {
            let entry = self
                .reorder
                .iter()
                .find(|(_, (seq, _))| *seq == next_expected)
                .map(|(&k, _)| k);
            let Some(key) = entry else {
                break;
            };
            if let Some((_, pcm)) = self.reorder.remove(&key) {
                self.record_outcome(false);
                self.push_pcm(&pcm);
                self.next_seq = Some(next_expected.wrapping_add(1));
            }
        }
        missing
    }

    pub fn push_plc_samples(&mut self, samples: &[f32], gain: f32) {
        for &s in samples {
            let v = if s.is_finite() { s * gain } else { 0.0 };
            self.push_one(v);
        }
    }

    fn push_pcm(&mut self, samples: &[f32]) {
        let target = self.target_samples.round() as usize;
        let max_keep = if !self.primed {
            (target.saturating_add(240)).max(480).min(RING_CAPACITY - 1)
        } else {
            MAX_JITTER_SAMPLES.saturating_mul(2).min(RING_CAPACITY - 1)
        };
        if self.filled + samples.len() > max_keep {
            let drop_n = (self.filled + samples.len()) - max_keep;
            self.advance_read(drop_n.min(self.filled));
        }
        for &s in samples {
            let v = if s.is_finite() { s } else { 0.0 };
            self.push_one(v);
        }
        if !self.primed {
            if self.filled as f64 >= self.target_samples {
                self.primed = true;
            }
        } else {
            let hard_cap = (target.saturating_add(1440)).max(2400).min(RING_CAPACITY - 1);
            let trim_to = (target.saturating_add(480)).max(720);
            if self.filled > hard_cap && self.filled > trim_to {
                let drop_n = self.filled - trim_to;
                let fade = drop_n.min(96).min(trim_to);
                if fade >= 8 {
                    let mut head = [0.0_f32; 96];
                    for (i, slot) in head[..fade].iter_mut().enumerate() {
                        *slot = self.peek(i);
                    }
                    self.advance_read(drop_n);
                    for (i, &old_s) in head[..fade].iter().enumerate() {
                        let idx = (self.read_pos + i) % RING_CAPACITY;
                        let alpha = (i + 1) as f32 / (fade + 1) as f32;
                        self.pcm[idx] = old_s * (1.0 - alpha) + self.pcm[idx] * alpha;
                    }
                } else {
                    self.advance_read(drop_n);
                }
            }
        }
    }

    fn push_one(&mut self, sample: f32) {
        if self.filled >= RING_CAPACITY {
            self.read_pos = (self.read_pos + 1) % RING_CAPACITY;
            self.filled -= 1;
        }
        self.pcm[self.write_pos] = sample;
        self.write_pos = (self.write_pos + 1) % RING_CAPACITY;
        self.filled += 1;
    }

    fn peek(&self, offset: usize) -> f32 {
        if offset >= self.filled {
            return 0.0;
        }
        self.pcm[(self.read_pos + offset) % RING_CAPACITY]
    }

    fn advance_read(&mut self, count: usize) {
        let n = count.min(self.filled);
        self.read_pos = (self.read_pos + n) % RING_CAPACITY;
        self.filled -= n;
    }

    pub fn drift_ratio(&self) -> f64 {
        let err = self.filled as f64 - self.target_samples;
        if err.abs() <= 48.0 {
            return 1.0;
        }
        if err > 240.0 {
            let excess = ((err - 240.0) / 960.0).clamp(0.0, 1.0);
            return (1.005 + excess * 0.030).clamp(1.005, 1.035);
        }
        let norm = (err / self.target_samples.max(120.0)).clamp(-1.0, 1.0);
        (1.0 + norm * 0.005).clamp(0.995, 1.005)
    }

    pub fn pop_into(&mut self, out: &mut [f32]) -> PopAction {
        if out.is_empty() {
            return PopAction::Samples(0);
        }
        if !self.primed {
            if self.filled as f64 >= self.target_samples {
                self.primed = true;
            } else {
                out.fill(0.0);
                return PopAction::Silence(out.len());
            }
        }
        if self.filled < out.len() + 4 {
            let _ = self.flush_missing_for_plc();
        }
        if self.filled < 4 {
            let n = out.len();
            if self.plc_elapsed < MAX_PLC_SAMPLES {
                self.plc_elapsed = self.plc_elapsed.saturating_add(n);
                return PopAction::Plc {
                    samples: n,
                    gain: 1.0,
                };
            }
            let fade_pos = self.plc_elapsed - MAX_PLC_SAMPLES;
            if fade_pos < PLC_FADE_SAMPLES {
                let t = (fade_pos as f32 / PLC_FADE_SAMPLES as f32).clamp(0.0, 1.0);
                let gain = 0.5 * (1.0 + (core::f32::consts::PI * t).cos());
                self.plc_elapsed = self.plc_elapsed.saturating_add(n);
                return PopAction::Plc { samples: n, gain };
            }
            out.fill(0.0);
            return PopAction::Silence(n);
        }
        self.plc_elapsed = 0;
        let ratio = self.drift_ratio();
        let mut produced = 0usize;
        for sample in out.iter_mut() {
            if self.filled < 4 {
                *sample = 0.0;
                break;
            }
            let y0 = self.peek(0);
            let y1 = self.peek(1);
            let y2 = self.peek(2);
            let y3 = self.peek(3);
            let t = self.frac_pos as f32;
            *sample = hermite(y0, y1, y2, y3, t);
            self.frac_pos += ratio;
            let whole = self.frac_pos.floor() as usize;
            if whole > 0 {
                self.frac_pos -= whole as f64;
                self.advance_read(whole);
            }
            produced += 1;
        }
        PopAction::Samples(produced)
    }
}

fn hermite(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    (((c3 * t + c2) * t + c1) * t + c0).clamp(-1.0, 1.0)
}

#[cfg(feature = "resampler")]
pub struct Resampler48 {
    inner: Option<rubato::SincFixedIn<f32>>,
    channels: usize,
    chunk_in: usize,
    in_buf: Vec<Vec<f32>>,
    out_buf: Vec<Vec<f32>>,
    acc: Vec<Vec<f32>>,
    acc_len: usize,
    passthrough: bool,
}

#[cfg(feature = "resampler")]
impl Resampler48 {
    pub fn new(src_rate: u32, dst_rate: u32, channels: usize, chunk_in: usize) -> Option<Self> {
        let channels = channels.clamp(1, 2);
        let chunk_in = chunk_in.max(16);
        if src_rate == 0 || dst_rate == 0 {
            return None;
        }
        if src_rate == dst_rate {
            return Some(Self {
                inner: None,
                channels,
                chunk_in,
                in_buf: Vec::new(),
                out_buf: Vec::new(),
                acc: Vec::new(),
                acc_len: 0,
                passthrough: true,
            });
        }
        let params = rubato::SincInterpolationParameters {
            sinc_len: 64,
            f_cutoff: 0.92,
            interpolation: rubato::SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: rubato::WindowFunction::BlackmanHarris2,
        };
        let ratio = f64::from(dst_rate) / f64::from(src_rate);
        let inner = rubato::SincFixedIn::<f32>::new(ratio, 1.1, params, chunk_in, channels).ok()?;
        let out_max = rubato::Resampler::output_frames_max(&inner);
        Some(Self {
            inner: Some(inner),
            channels,
            chunk_in,
            in_buf: vec![vec![0.0; chunk_in]; channels],
            out_buf: vec![vec![0.0; out_max]; channels],
            acc: vec![vec![0.0; chunk_in]; channels],
            acc_len: 0,
            passthrough: false,
        })
    }

    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }

    pub fn reset(&mut self) {
        self.acc_len = 0;
        for ch in &mut self.acc {
            ch.fill(0.0);
        }
        if let Some(inner) = &mut self.inner {
            rubato::Resampler::reset(inner);
        }
    }

    pub fn process_interleaved(&mut self, input: &[f32], output: &mut Vec<f32>) {
        if self.passthrough {
            output.extend_from_slice(input);
            return;
        }
        let Some(inner) = &mut self.inner else {
            return;
        };
        let chs = self.channels;
        for frame in input.chunks_exact(chs) {
            for c in 0..chs {
                self.acc[c][self.acc_len] = if frame[c].is_finite() { frame[c] } else { 0.0 };
            }
            self.acc_len += 1;
            if self.acc_len == self.chunk_in {
                for c in 0..chs {
                    self.in_buf[c].copy_from_slice(&self.acc[c]);
                }
                self.acc_len = 0;
                if let Ok((_, out_frames)) = rubato::Resampler::process_into_buffer(
                    inner,
                    &self.in_buf,
                    &mut self.out_buf,
                    None,
                ) {
                    for i in 0..out_frames {
                        for c in 0..chs {
                            output.push(self.out_buf[c][i]);
                        }
                    }
                }
            }
        }
    }

    pub fn process_mono_into(&mut self, input: &[f32], out: &mut [f32]) -> usize {
        if self.passthrough {
            let n = input.len().min(out.len());
            out[..n].copy_from_slice(&input[..n]);
            return n;
        }
        let Some(inner) = &mut self.inner else {
            return 0;
        };
        let mut written = 0usize;
        for &s in input {
            self.acc[0][self.acc_len] = if s.is_finite() { s } else { 0.0 };
            self.acc_len += 1;
            if self.acc_len == self.chunk_in {
                self.in_buf[0].copy_from_slice(&self.acc[0]);
                self.acc_len = 0;
                if let Ok((_, out_frames)) = rubato::Resampler::process_into_buffer(
                    inner,
                    &self.in_buf,
                    &mut self.out_buf,
                    None,
                ) {
                    let take = out_frames.min(out.len().saturating_sub(written));
                    out[written..written + take].copy_from_slice(&self.out_buf[0][..take]);
                    written += take;
                }
            }
        }
        written
    }
}
