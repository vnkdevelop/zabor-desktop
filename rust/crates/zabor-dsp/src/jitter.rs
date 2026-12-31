use std::collections::BTreeMap;

pub const ULTRA_VOICE_HEADER_LEN: usize = 12;
pub const ULTRA_VOICE_VERSION: u8 = 0x02;
pub const ULTRA_VOICE_CTRL_VERSION: u8 = 0x03;
pub const ULTRA_CTRL_PING: u8 = 1;
pub const ULTRA_CTRL_PONG: u8 = 2;
pub const ULTRA_CTRL_UDP_SETUP: u8 = 3;
pub const ULTRA_CTRL_UDP_SETUP_SIGNED: u8 = 4;
pub const MIN_JITTER_SAMPLES: usize = 96;
pub const MAX_JITTER_SAMPLES: usize = 5760;
pub const MAX_PLC_SAMPLES: usize = 1920;
pub const PLC_FADE_SAMPLES: usize = 960;
const MAX_PLC_RECOVERY_SAMPLES: usize = 480;
const MAX_LATE_PAD_SAMPLES: f64 = 576.0;
const RING_CAPACITY: usize = 16_384;
const LOSS_WINDOW_PACKETS: usize = 200;
const EXCESS_WINDOW_PACKETS: usize = 64;

pub fn encode_ping_pong(kind: u8, ping_id: u32, tx_us: u64) -> [u8; 14] {
    let mut out = [0u8; 14];
    out[0] = ULTRA_VOICE_CTRL_VERSION;
    out[1] = kind;
    out[2..6].copy_from_slice(&ping_id.to_le_bytes());
    out[6..14].copy_from_slice(&tx_us.to_le_bytes());
    out
}

pub fn decode_ping_pong(bytes: &[u8]) -> Option<(u8, u32, u64)> {
    if bytes.len() < 14 || bytes[0] != ULTRA_VOICE_CTRL_VERSION {
        return None;
    }
    let kind = bytes[1];
    if kind != ULTRA_CTRL_PING && kind != ULTRA_CTRL_PONG {
        return None;
    }
    let ping_id = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
    let tx_us = u64::from_le_bytes([
        bytes[6], bytes[7], bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13],
    ]);
    Some((kind, ping_id, tx_us))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameCadence {
    Ms2_5 = 0,
    Ms5 = 1,
    Ms10 = 2,
    Ms2 = 3,
}

impl FrameCadence {
    pub fn from_code(code: u8) -> Option<Self> {
        match code & 0b11 {
            0 => Some(Self::Ms2_5),
            1 => Some(Self::Ms5),
            2 => Some(Self::Ms10),
            3 => Some(Self::Ms2),
            _ => None,
        }
    }

    pub fn samples_48k(self) -> usize {
        match self {
            Self::Ms2 => 96,
            Self::Ms2_5 => 120,
            Self::Ms5 => 240,
            Self::Ms10 => 480,
        }
    }

    pub fn duration_ms_f32(self) -> f32 {
        match self {
            Self::Ms2 => 2.0,
            Self::Ms2_5 => 2.5,
            Self::Ms5 => 5.0,
            Self::Ms10 => 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum UllCodec {
    #[default]
    Opus = 0,
    Adpcm = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UltraVoiceHeader {
    pub version: u8,
    pub cadence: FrameCadence,
    pub dtx_silence: bool,
    pub codec: UllCodec,
    pub has_redundant_prev: bool,
    pub cap_adpcm: bool,
    pub seq: u16,
    pub capture_epoch: u16,
    pub timestamp_samples: u32,
    pub rx_loss_pct: u8,
}

impl UltraVoiceHeader {
    pub fn encode(&self, out: &mut [u8; ULTRA_VOICE_HEADER_LEN]) {
        out[0] = self.version;
        let mut flags = self.cadence as u8;
        if self.dtx_silence {
            flags |= 0b0000_0100;
        }
        if self.codec == UllCodec::Adpcm {
            flags |= 0b0000_1000;
        }
        if self.has_redundant_prev {
            flags |= 0b0001_0000;
        }
        if self.cap_adpcm {
            flags |= 0b0010_0000;
        }
        out[1] = flags;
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
        let dtx_silence = (bytes[1] & 0b0000_0100) != 0;
        let codec = if (bytes[1] & 0b0000_1000) != 0 {
            UllCodec::Adpcm
        } else {
            UllCodec::Opus
        };
        let has_redundant_prev = (bytes[1] & 0b0001_0000) != 0;
        let cap_adpcm = (bytes[1] & 0b0010_0000) != 0;
        let seq = u16::from_le_bytes([bytes[2], bytes[3]]);
        let capture_epoch = u16::from_le_bytes([bytes[4], bytes[5]]);
        let timestamp_samples = u32::from_le_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]);
        let rx_loss_pct = bytes[10].min(100);
        Some(Self {
            version: bytes[0],
            cadence,
            dtx_silence,
            codec,
            has_redundant_prev,
            cap_adpcm,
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
    excess_ring: [f32; EXCESS_WINDOW_PACKETS],
    excess_idx: usize,
    excess_count: usize,
    pkt_since_percentile: u8,
    p90_samples: f64,
    late_pad_samples: f64,
    last_arrival_us: Option<u64>,
    last_timestamp: Option<u32>,
    capture_epoch: Option<u16>,
    next_seq: Option<u16>,
    reorder: BTreeMap<i16, (u16, Vec<f32>)>,
    pending_plc_samples: usize,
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
            excess_ring: [0.0; EXCESS_WINDOW_PACKETS],
            excess_idx: 0,
            excess_count: 0,
            pkt_since_percentile: 0,
            p90_samples: 0.0,
            late_pad_samples: 0.0,
            last_arrival_us: None,
            last_timestamp: None,
            capture_epoch: None,
            next_seq: None,
            reorder: BTreeMap::new(),
            pending_plc_samples: 0,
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
        self.excess_ring.fill(0.0);
        self.excess_idx = 0;
        self.excess_count = 0;
        self.pkt_since_percentile = 0;
        self.p90_samples = 0.0;
        self.late_pad_samples = 0.0;
        self.last_arrival_us = None;
        self.last_timestamp = None;
        self.next_seq = None;
        self.reorder.clear();
        self.pending_plc_samples = 0;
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

    pub fn needs_previous_seq(&self, header: &UltraVoiceHeader) -> bool {
        if !header.has_redundant_prev {
            return false;
        }
        let Some(expected) = self.next_seq else {
            return false;
        };
        let delta = header.seq.wrapping_sub(expected) as i16;
        delta == 1
    }

    pub fn push_recovered_previous(&mut self, prev_seq: u16, prev_samples: &[f32]) -> bool {
        let Some(expected) = self.next_seq else {
            return false;
        };
        if prev_seq != expected {
            return false;
        }
        self.record_outcome(false);
        self.push_pcm(prev_samples);
        self.next_seq = Some(prev_seq.wrapping_add(1));
        let _ = self.drain_reorder();
        true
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
                let excess = (arrival_delta - media_delta)
                    .abs()
                    .clamp(0.0, MAX_JITTER_SAMPLES as f64);
                self.jitter_samples += (excess - self.jitter_samples) / 16.0;
                self.excess_ring[self.excess_idx] = excess as f32;
                self.excess_idx = (self.excess_idx + 1) % EXCESS_WINDOW_PACKETS;
                self.excess_count = (self.excess_count + 1).min(EXCESS_WINDOW_PACKETS);
                self.pkt_since_percentile = self.pkt_since_percentile.saturating_add(1);
                if self.excess_count < 8 || self.pkt_since_percentile >= 2 {
                    self.pkt_since_percentile = 0;
                    let mut scratch = [0.0_f32; EXCESS_WINDOW_PACKETS];
                    scratch[..self.excess_count]
                        .copy_from_slice(&self.excess_ring[..self.excess_count]);
                    scratch[..self.excess_count].sort_unstable_by(f32::total_cmp);
                    let idx = (self.excess_count.saturating_sub(1) * 90) / 100;
                    self.p90_samples = f64::from(scratch[idx]);
                }
                self.late_pad_samples = (self.late_pad_samples - 0.20).max(0.0);
                let loss_pad = f64::from(self.reported_loss_pct()) * 24.0;
                let desired = (MIN_JITTER_SAMPLES as f64
                    + 1.05 * self.p90_samples
                    + self.late_pad_samples
                    + loss_pad)
                    .clamp(MIN_JITTER_SAMPLES as f64, MAX_JITTER_SAMPLES as f64);
                let alpha = if desired > self.target_samples {
                    0.25
                } else {
                    0.08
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
            let missing_pkts = first_delta.max(1) as usize;
            for _ in 0..missing_pkts {
                self.record_outcome(true);
            }
            let target_seq = expected.wrapping_add(first_delta as u16);
            if let Some((_, pcm)) = self.reorder.remove(&first_delta) {
                let frame_samples = pcm.len().max(self.last_cadence.samples_48k());
                let missing_samples = missing_pkts
                    .saturating_mul(frame_samples)
                    .min(MAX_PLC_SAMPLES);
                self.pending_plc_samples = self
                    .pending_plc_samples
                    .saturating_add(missing_samples)
                    .min(MAX_PLC_SAMPLES);
                self.late_pad_samples = (self.late_pad_samples + 48.0).min(MAX_LATE_PAD_SAMPLES);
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
            (target.saturating_add(480)).max(960).min(RING_CAPACITY - 1)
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
        if self.primed {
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
        self.drift_ratio_for(0)
    }

    pub fn drift_ratio_for(&self, pop_samples: usize) -> f64 {
        let post_fill = self.filled.saturating_sub(pop_samples) as f64;
        let err = post_fill - self.target_samples;
        if err.abs() <= 24.0 {
            return 1.0;
        }
        if err > 24.0 {
            if err <= 192.0 {
                return (1.002 + ((err - 24.0) / 168.0) * 0.016).clamp(1.002, 1.018);
            }
            let excess = ((err - 192.0) / 768.0).clamp(0.0, 1.0);
            return (1.018 + excess * 0.014).clamp(1.018, 1.032);
        }
        let deficit = ((-err - 24.0) / 168.0).clamp(0.0, 1.0);
        (1.0 - deficit * 0.015).clamp(0.985, 0.998)
    }

    pub fn pop_into(&mut self, out: &mut [f32]) -> PopAction {
        if out.is_empty() {
            return PopAction::Samples(0);
        }
        if !self.primed {
            let prime_goal = self
                .target_samples
                .round()
                .min(480.0)
                .max((out.len().min(480)) as f64);
            if self.filled as f64 >= prime_goal {
                self.primed = true;
            } else {
                out.fill(0.0);
                return PopAction::Silence(out.len());
            }
        }
        if self.filled < 4 && self.pending_plc_samples == 0 {
            let _ = self.flush_missing_for_plc();
        }
        if self.pending_plc_samples > 0 {
            let n = out.len().min(self.pending_plc_samples);
            self.pending_plc_samples -= n;
            return PopAction::Plc {
                samples: n,
                gain: 1.0,
            };
        }
        let recovery_cushion = if out.len() >= 240 {
            0
        } else {
            (self.target_samples * 0.5).clamp(MIN_JITTER_SAMPLES as f64, 192.0) as usize
        };
        let recovery_exit = out
            .len()
            .saturating_add(recovery_cushion)
            .min(MAX_JITTER_SAMPLES);
        let hold_for_recovery = self.plc_elapsed > 0
            && self.plc_elapsed < MAX_PLC_RECOVERY_SAMPLES
            && self.filled < recovery_exit;
        if self.filled < 4 || hold_for_recovery {
            let n = out.len();
            if self.plc_elapsed == 0 {
                self.late_pad_samples = (self.late_pad_samples + 48.0).min(MAX_LATE_PAD_SAMPLES);
            }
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
        let ratio = self.drift_ratio_for(out.len());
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_header(seq: u16, ts: u32) -> UltraVoiceHeader {
        UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2,
            dtx_silence: false,
            codec: UllCodec::Adpcm,
            has_redundant_prev: false,
            cap_adpcm: true,
            seq,
            capture_epoch: 1,
            timestamp_samples: ts,
            rx_loss_pct: 0,
        }
    }

    #[test]
    fn percentile_target_rejects_single_spike_and_widens_on_plc() {
        let mut ring = JitterRing::new();
        let frame = [0.1_f32; 96];
        let mut arrival = 0u64;
        for i in 0..80u32 {
            if i == 30 {
                arrival += 22_000;
            } else if i == 31 {
                arrival += 100;
            } else if i > 0 {
                arrival += 2_000;
            }
            ring.push_packet(&mk_header(i as u16, i * 96), &frame, arrival);
        }
        let target = ring.target_delay_ms();
        assert!(
            target <= 4.0,
            "single 20ms outlier must not inflate target_delay_ms: {target}"
        );

        while ring.buffered_samples() >= 4 {
            let mut tmp = [0.0_f32; 96];
            if !matches!(ring.pop_into(&mut tmp), PopAction::Samples(_)) {
                break;
            }
        }
        let mut plc_out = [0.0_f32; 96];
        let action = ring.pop_into(&mut plc_out);
        assert!(matches!(action, PopAction::Plc { .. }));
        ring.push_packet(&mk_header(80, 80 * 96), &frame, arrival + 2_000);
        assert!(ring.target_delay_ms() > target);
    }

    #[test]
    fn drift_ratio_bounds_and_ping_pong_codec() {
        let mut ring = JitterRing::new();
        let frame = [0.0_f32; 96];
        assert!((0.985..=1.0).contains(&ring.drift_ratio_for(0)));
        ring.push_packet(&mk_header(0, 0), &frame, 0);
        assert_eq!(ring.drift_ratio_for(0), 1.0);
        assert!((0.985..=1.0).contains(&ring.drift_ratio_for(96)));
        for i in 1..20u16 {
            ring.push_packet(&mk_header(i, u32::from(i) * 96), &frame, u64::from(i) * 2_000);
        }
        let r = ring.drift_ratio_for(0);
        assert!((1.002..=1.032).contains(&r), "unexpected drift ratio: {r}");

        let pkt = encode_ping_pong(ULTRA_CTRL_PING, 42, 123_456_789);
        assert_eq!(
            decode_ping_pong(&pkt),
            Some((ULTRA_CTRL_PING, 42, 123_456_789))
        );
        assert_eq!(decode_ping_pong(&pkt[..10]), None);
    }

    #[test]
    fn ren_10ms_plc_recovery_restores_cushion_without_swallowing_tail() {
        let mut ring = JitterRing::new();
        let frame = [0.2_f32; 96];
        let mut out = [0.0_f32; 480];
        ring.push_packet(&mk_header(0, 0), &frame, 0);
        assert_eq!(ring.pop_into(&mut out), PopAction::Silence(480));
        for i in 1..5u16 {
            ring.push_packet(&mk_header(i, u32::from(i) * 96), &frame, u64::from(i) * 2_000);
        }
        assert!(matches!(ring.pop_into(&mut out), PopAction::Samples(_)));
        while ring.buffered_samples() >= 4 {
            let mut drain = [0.0_f32; 16];
            if !matches!(ring.pop_into(&mut drain), PopAction::Samples(_)) {
                break;
            }
        }
        let mut tail = [0.0_f32; 4];
        assert!(matches!(ring.pop_into(&mut tail), PopAction::Plc { .. }));
        ring.push_packet(&mk_header(5, 5 * 96), &frame, 10_000);
        assert!(matches!(ring.pop_into(&mut out), PopAction::Plc { .. }));
        let mut played = false;
        for _ in 0..3 {
            if matches!(ring.pop_into(&mut out), PopAction::Samples(_)) {
                played = true;
                break;
            }
        }
        assert!(played, "PLC recovery must exit after MAX_PLC_RECOVERY_SAMPLES");
    }

    #[test]
    fn lost_packet_emits_plc_instead_of_splicing_time_skip() {
        let mut ring = JitterRing::new();
        let frame = [0.25_f32; 96];
        for i in 0..5u16 {
            ring.push_packet(&mk_header(i, u32::from(i) * 96), &frame, u64::from(i) * 2_000);
        }
        let mut out = [0.0_f32; 96];
        for _ in 0..5 {
            assert!(matches!(ring.pop_into(&mut out), PopAction::Samples(_)));
        }
        ring.push_packet(&mk_header(6, 6 * 96), &frame, 12_000);
        let first = ring.pop_into(&mut out);
        assert!(
            matches!(first, PopAction::Plc { samples: 96, .. }),
            "missing seq 5 must emit PLC before seq 6, got {first:?}"
        );
        let second = ring.pop_into(&mut out);
        assert!(
            matches!(second, PopAction::Samples(n) if n >= 90),
            "seq 6 must play right after PLC for seq 5, got {second:?}"
        );
    }

    #[test]
    fn single_reordered_packet_on_10ms_render_is_not_dropped_while_buffer_has_audio() {
        let mut ring = JitterRing::new();
        let f0 = [0.1_f32; 96];
        let f1 = [0.2_f32; 96];
        let f2 = [0.3_f32; 96];
        for i in 0..5u16 {
            ring.push_packet(&mk_header(i, u32::from(i) * 96), &f0, u64::from(i) * 2_000);
        }
        let mut out = [0.0_f32; 480];
        assert!(matches!(ring.pop_into(&mut out), PopAction::Samples(_)));
        ring.push_packet(&mk_header(5, 5 * 96), &f0, 10_000);
        ring.push_packet(&mk_header(7, 7 * 96), &f2, 12_000);
        let mut out_short = [0.0_f32; 240];
        let _ = ring.pop_into(&mut out_short);
        ring.push_packet(&mk_header(6, 6 * 96), &f1, 13_000);
        assert!(
            ring.buffered_samples() >= 180,
            "late seq 6 must still be accepted with seq 7, buffered={}",
            ring.buffered_samples()
        );
    }

    #[test]
    fn full_10ms_frame_exits_plc_recovery_immediately() {
        let mut ring = JitterRing::new();
        let frame = [0.2_f32; 96];
        let mut out = [0.0_f32; 480];
        for i in 0..5u16 {
            ring.push_packet(&mk_header(i, u32::from(i) * 96), &frame, u64::from(i) * 2_000);
        }
        assert!(matches!(ring.pop_into(&mut out), PopAction::Samples(_)));
        while ring.buffered_samples() >= 4 {
            let mut drain = [0.0_f32; 16];
            if !matches!(ring.pop_into(&mut drain), PopAction::Samples(_)) {
                break;
            }
        }
        let mut tail = [0.0_f32; 8];
        assert!(matches!(ring.pop_into(&mut tail), PopAction::Plc { .. }));
        for i in 5..10u16 {
            ring.push_packet(&mk_header(i, u32::from(i) * 96), &frame, u64::from(i) * 2_000);
        }
        let action = ring.pop_into(&mut out);
        assert!(
            matches!(action, PopAction::Samples(n) if n >= 470),
            "full 10ms frame ready in buffer must play immediately, got {action:?}"
        );
    }
}
