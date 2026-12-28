use super::*;
use crate::audio_mix::{AudioControls, AudioMixer, UllRxHandle};
use crate::media::direct_udp::{
    update_rtt_metrics, DirectUdpContext, DirectUdpIdentity, DirectUdpTransport, ROUTE_DC,
    ROUTE_DC_RELAY, ROUTE_UDP_HOST,
};
use libwebrtc::data_channel::DataChannelState;
use std::sync::atomic::AtomicU8;
use std::time::{Duration, Instant};
use webrtc_sys::opus_codec::{OpusDecoder, OpusEncoder};
use zabor_core::TransportMode;
use zabor_dsp::jitter::{
    decode_ping_pong, encode_ping_pong, FrameCadence, UllCodec, UltraVoiceHeader,
    ULTRA_CTRL_PING, ULTRA_CTRL_PONG, ULTRA_CTRL_UDP_SETUP, ULTRA_CTRL_UDP_SETUP_SIGNED,
    ULTRA_VOICE_CTRL_VERSION, ULTRA_VOICE_VERSION,
};

pub const ULTRA_VOICE_LABEL: &str = "zabor-ultra-voice-v2";
pub const ULTRA_VOICE_CHANNEL_ID: i32 = 4244;
pub const ULL_BUFFER_STEP_UP_BYTES: u64 = 4096;
pub const ULL_BUFFER_DROP_BYTES: u64 = 8192;
pub const ULL_BUFFER_CLEAN_BYTES: u64 = 1024;
pub const ULL_FILE_PACE_BYTES: u64 = 2048;
pub const ULL_LOSS_STEP_UP_PCT: u8 = 8;
pub const ULL_UDP_LOSS_STEP_UP_PCT: u8 = 20;
pub const ULL_LOSS_CLEAN_PCT: u8 = 2;
pub const ULL_LOSS_FALLBACK_PCT: u8 = 25;
pub const ULL_OPEN_TIMEOUT: Duration = Duration::from_millis(1500);
pub const ULL_EVAL_WINDOW: Duration = Duration::from_millis(500);
pub const ULL_RECOVERY_WINDOW: Duration = Duration::from_secs(3);
pub const ULL_UDP_LOSS_SUSTAIN_WINDOW: Duration = Duration::from_secs(3);
pub const ULL_SEVERE_LOSS_WINDOW: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CadenceDecision {
    Send(FrameCadence),
    Drop,
    FallbackToRtp,
}

#[derive(Clone, Debug)]
pub struct CadenceController {
    cadence: FrameCadence,
    allow_adpcm: bool,
    connected_at: Option<Instant>,
    channel_opened: bool,
    fell_back: bool,
    last_eval_at: Instant,
    clean_since: Option<Instant>,
    sustained_udp_loss_since: Option<Instant>,
    severe_loss_since: Option<Instant>,
}

impl CadenceController {
    pub fn new(now: Instant) -> Self {
        Self {
            cadence: FrameCadence::Ms2_5,
            allow_adpcm: false,
            connected_at: Some(now),
            channel_opened: false,
            fell_back: false,
            last_eval_at: now,
            clean_since: None,
            sustained_udp_loss_since: None,
            severe_loss_since: None,
        }
    }

    pub fn cadence(&self) -> FrameCadence {
        self.cadence
    }

    pub fn enable_adpcm(&mut self, enabled: bool) {
        self.allow_adpcm = enabled;
        if enabled && !self.fell_back && self.cadence == FrameCadence::Ms2_5 {
            self.cadence = FrameCadence::Ms2;
        } else if !enabled && self.cadence == FrameCadence::Ms2 {
            self.cadence = FrameCadence::Ms2_5;
        }
    }

    pub fn transport_mode(&self) -> TransportMode {
        if self.fell_back {
            return TransportMode::Rtp10ms;
        }
        match self.cadence {
            FrameCadence::Ms2 => TransportMode::DataChannelAdpcm2ms,
            FrameCadence::Ms2_5 => TransportMode::DataChannel2_5ms,
            FrameCadence::Ms5 => TransportMode::DataChannel5ms,
            FrameCadence::Ms10 => TransportMode::DataChannel10ms,
        }
    }

    pub fn is_fallback(&self) -> bool {
        self.fell_back
    }

    pub fn recover_on_open(&mut self, now: Instant) {
        self.fell_back = false;
        self.channel_opened = true;
        self.connected_at = Some(now);
        self.cadence = if self.allow_adpcm {
            FrameCadence::Ms2
        } else {
            FrameCadence::Ms2_5
        };
        self.last_eval_at = now;
        self.clean_since = None;
        self.sustained_udp_loss_since = None;
        self.severe_loss_since = None;
    }

    fn step_up(&mut self) {
        self.cadence = match self.cadence {
            FrameCadence::Ms2 => FrameCadence::Ms2_5,
            FrameCadence::Ms2_5 => FrameCadence::Ms5,
            FrameCadence::Ms5 | FrameCadence::Ms10 => FrameCadence::Ms10,
        };
    }

    fn step_down(&mut self) {
        self.cadence = match self.cadence {
            FrameCadence::Ms10 => FrameCadence::Ms5,
            FrameCadence::Ms5 => FrameCadence::Ms2_5,
            FrameCadence::Ms2_5 | FrameCadence::Ms2 => {
                if self.allow_adpcm {
                    FrameCadence::Ms2
                } else {
                    FrameCadence::Ms2_5
                }
            }
        };
    }

    pub fn evaluate(
        &mut self,
        now: Instant,
        open: bool,
        buffered_amount: u64,
        rx_loss_pct: u8,
    ) -> CadenceDecision {
        if self.fell_back {
            return CadenceDecision::FallbackToRtp;
        }
        if !open {
            let timed_out = self
                .connected_at
                .is_some_and(|start| now.saturating_duration_since(start) >= ULL_OPEN_TIMEOUT);
            if self.channel_opened || timed_out {
                self.fell_back = true;
                return CadenceDecision::FallbackToRtp;
            }
            return CadenceDecision::Drop;
        }
        self.channel_opened = true;
        if buffered_amount > ULL_BUFFER_DROP_BYTES {
            self.step_up();
            self.clean_since = None;
            self.last_eval_at = now;
            return CadenceDecision::Drop;
        }
        if now.saturating_duration_since(self.last_eval_at) >= ULL_EVAL_WINDOW {
            self.last_eval_at = now;
            if buffered_amount > ULL_BUFFER_STEP_UP_BYTES || rx_loss_pct > ULL_LOSS_STEP_UP_PCT {
                self.step_up();
                self.clean_since = None;
            } else if buffered_amount <= ULL_BUFFER_CLEAN_BYTES && rx_loss_pct < ULL_LOSS_CLEAN_PCT {
                let start = *self.clean_since.get_or_insert(now);
                if now.saturating_duration_since(start) >= ULL_RECOVERY_WINDOW {
                    self.step_down();
                    self.clean_since = Some(now);
                }
            } else {
                self.clean_since = None;
            }
        }
        if self.cadence == FrameCadence::Ms10 && rx_loss_pct > ULL_LOSS_FALLBACK_PCT {
            let start = *self.severe_loss_since.get_or_insert(now);
            if now.saturating_duration_since(start) >= ULL_SEVERE_LOSS_WINDOW {
                self.fell_back = true;
                return CadenceDecision::FallbackToRtp;
            }
        } else {
            self.severe_loss_since = None;
        }
        CadenceDecision::Send(self.cadence)
    }

    pub fn evaluate_udp(
        &mut self,
        now: Instant,
        open: bool,
        rx_loss_pct: u8,
    ) -> CadenceDecision {
        if self.fell_back {
            return CadenceDecision::FallbackToRtp;
        }
        if !open {
            let timed_out = self
                .connected_at
                .is_some_and(|start| now.saturating_duration_since(start) >= ULL_OPEN_TIMEOUT);
            if self.channel_opened || timed_out {
                self.fell_back = true;
                return CadenceDecision::FallbackToRtp;
            }
            return CadenceDecision::Drop;
        }
        self.channel_opened = true;
        if rx_loss_pct > ULL_UDP_LOSS_STEP_UP_PCT {
            self.clean_since = None;
            let start = *self.sustained_udp_loss_since.get_or_insert(now);
            if now.saturating_duration_since(start) >= ULL_UDP_LOSS_SUSTAIN_WINDOW {
                self.step_up();
                self.sustained_udp_loss_since = Some(now);
                self.last_eval_at = now;
            }
        } else {
            self.sustained_udp_loss_since = None;
            if now.saturating_duration_since(self.last_eval_at) >= ULL_EVAL_WINDOW {
                self.last_eval_at = now;
                if rx_loss_pct < ULL_LOSS_CLEAN_PCT {
                    let start = *self.clean_since.get_or_insert(now);
                    if now.saturating_duration_since(start) >= ULL_RECOVERY_WINDOW {
                        self.step_down();
                        self.clean_since = Some(now);
                    }
                } else {
                    self.clean_since = None;
                }
            }
        }
        if self.cadence == FrameCadence::Ms10 && rx_loss_pct > ULL_LOSS_FALLBACK_PCT {
            let start = *self.severe_loss_since.get_or_insert(now);
            if now.saturating_duration_since(start) >= ULL_SEVERE_LOSS_WINDOW {
                self.fell_back = true;
                return CadenceDecision::FallbackToRtp;
            }
        } else {
            self.severe_loss_since = None;
        }
        CadenceDecision::Send(self.cadence)
    }
}

pub struct OpusUllEncoder {
    inner: OpusEncoder,
}

impl OpusUllEncoder {
    pub fn new(bitrate: i32) -> Option<Self> {
        Some(Self {
            inner: OpusEncoder::new(48_000, 1, bitrate)?,
        })
    }

    pub fn encode(&self, pcm: &[f32], cadence: FrameCadence, out: &mut [u8]) -> Option<usize> {
        let frame_size = cadence.samples_48k() as i32;
        let written = self.inner.encode_float(pcm, frame_size, out);
        (written > 0).then_some(written as usize)
    }
}

pub struct OpusUllDecoder {
    inner: OpusDecoder,
}

impl OpusUllDecoder {
    pub fn new() -> Option<Self> {
        Some(Self {
            inner: OpusDecoder::new(48_000, 1)?,
        })
    }

    pub fn decode(&self, payload: &[u8], frame_size: usize, out: &mut [f32]) -> Option<usize> {
        let n = self.inner.decode_float(payload, out, frame_size as i32);
        (n > 0).then_some(n as usize)
    }

    pub fn decode_plc(&self, frame_size: usize, out: &mut [f32]) -> Option<usize> {
        let n = self.inner.decode_plc_float(out, frame_size as i32);
        (n > 0).then_some(n as usize)
    }
}

fn send_ull_hello(channel: &DataChannel) {
    if channel.state() != DataChannelState::Open {
        return;
    }
    let header = UltraVoiceHeader {
        version: ULTRA_VOICE_VERSION,
        cadence: FrameCadence::Ms2,
        dtx_silence: true,
        codec: UllCodec::Opus,
        has_redundant_prev: false,
        cap_adpcm: true,
        seq: 0,
        capture_epoch: 0,
        timestamp_samples: 0,
        rx_loss_pct: 0,
    };
    let mut raw_hdr = [0u8; zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN];
    header.encode(&mut raw_hdr);
    let _ = channel.send(&raw_hdr, true);
}

enum DcTxMsg {
    Voice { data: [u8; 512], len: usize },
    Bytes(Vec<u8>),
}

const DC_TX_QUEUE_CAP: usize = 12;

pub(crate) struct UllTxPeerHandle {
    pub lifetime: PeerLifetime,
    pub channel: DataChannel,
    pub active: Arc<AtomicBool>,
    pub dc_open: Arc<AtomicBool>,
    pub dc_buffered_bytes: Arc<AtomicU64>,
    pub peer_confirmed_ull: Arc<AtomicBool>,
    pub peer_supports_adpcm: Arc<AtomicBool>,
    pub cadence: Arc<Mutex<CadenceController>>,
    pub peer_rx_loss_pct: Arc<AtomicU8>,
    pub local_rx_loss_pct: Arc<AtomicU8>,
    pub direct_udp: Option<Arc<DirectUdpTransport>>,
    dc_tx: Arc<Mutex<Option<std::sync::mpsc::SyncSender<DcTxMsg>>>>,
    started_at: Instant,
    last_ping_at: Mutex<Option<Instant>>,
    last_udp_setup_at: Mutex<Option<Instant>>,
    udp_setup_resends: std::sync::atomic::AtomicU8,
    ping_seq: std::sync::atomic::AtomicU32,
    last_hello_at: Mutex<Option<Instant>>,
    seq: std::sync::atomic::AtomicU16,
    timestamp_samples: std::sync::atomic::AtomicU32,
}

pub(crate) struct UllSendOutcome {
    pub decision: CadenceDecision,
    pub buffered_bytes: u64,
    pub via_udp: bool,
}

impl UllTxPeerHandle {
    fn enqueue_dc(&self, msg: DcTxMsg) -> bool {
        let Ok(mut slot) = self.dc_tx.try_lock() else {
            return false;
        };
        if slot.is_none() {
            let (tx, rx) = std::sync::mpsc::sync_channel::<DcTxMsg>(DC_TX_QUEUE_CAP);
            let channel = self.channel.clone();
            let lifetime = self.lifetime.clone();
            let active = self.active.clone();
            let dc_open = self.dc_open.clone();
            let dc_buffered = self.dc_buffered_bytes.clone();
            let spawned = std::thread::Builder::new()
                .name("zabor-ull-dc-tx".into())
                .stack_size(512 * 1024)
                .spawn(move || {
                    while lifetime.is_alive() && active.load(Ordering::Acquire) {
                        match rx.recv_timeout(Duration::from_millis(50)) {
                            Ok(DcTxMsg::Voice { data, len }) => {
                                if channel.state() == DataChannelState::Open {
                                    let _ = channel.send(&data[..len], true);
                                    dc_buffered.store(channel.buffered_amount(), Ordering::Release);
                                    dc_open.store(true, Ordering::Release);
                                } else {
                                    dc_open.store(false, Ordering::Release);
                                    dc_buffered.store(0, Ordering::Release);
                                }
                            }
                            Ok(DcTxMsg::Bytes(bytes)) => {
                                if channel.state() == DataChannelState::Open {
                                    let _ = channel.send(&bytes, true);
                                    dc_buffered.store(channel.buffered_amount(), Ordering::Release);
                                    dc_open.store(true, Ordering::Release);
                                } else {
                                    dc_open.store(false, Ordering::Release);
                                    dc_buffered.store(0, Ordering::Release);
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                let open = channel.state() == DataChannelState::Open;
                                dc_open.store(open, Ordering::Release);
                                dc_buffered.store(
                                    if open { channel.buffered_amount() } else { 0 },
                                    Ordering::Release,
                                );
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                })
                .is_ok();
            if spawned {
                *slot = Some(tx);
            } else {
                return false;
            }
        }
        slot.as_ref().is_some_and(|tx| tx.try_send(msg).is_ok())
    }

    pub(crate) fn send_encoded(
        &self,
        cadence: FrameCadence,
        codec: UllCodec,
        encoded_payload: &[u8],
        prev_redundant_payload: Option<&[u8]>,
        capture_epoch: u16,
        now: Instant,
    ) -> UllSendOutcome {
        let udp_healthy = self.direct_udp.as_ref().is_some_and(|u| u.is_healthy());
        let dc_open = self.dc_open.load(Ordering::Acquire);
        let open = self.lifetime.is_alive()
            && self.active.load(Ordering::Acquire)
            && (udp_healthy || dc_open);
        let buffered = if !udp_healthy && dc_open {
            self.dc_buffered_bytes.load(Ordering::Acquire)
        } else {
            0
        };
        if !open {
            return UllSendOutcome {
                decision: CadenceDecision::FallbackToRtp,
                buffered_bytes: 0,
                via_udp: false,
            };
        }
        if !self.peer_confirmed_ull.load(Ordering::Acquire) {
            if dc_open {
                if let Ok(mut last) = self.last_hello_at.try_lock() {
                    if last.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_millis(250))
                    {
                        *last = Some(now);
                        let header = UltraVoiceHeader {
                            version: ULTRA_VOICE_VERSION,
                            cadence: FrameCadence::Ms2,
                            dtx_silence: true,
                            codec: UllCodec::Opus,
                            has_redundant_prev: false,
                            cap_adpcm: true,
                            seq: 0,
                            capture_epoch: 0,
                            timestamp_samples: 0,
                            rx_loss_pct: 0,
                        };
                        let mut raw_hdr = [0u8; zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN];
                        header.encode(&mut raw_hdr);
                        let _ = self.enqueue_dc(DcTxMsg::Bytes(raw_hdr.to_vec()));
                    }
                }
            }
            return UllSendOutcome {
                decision: CadenceDecision::FallbackToRtp,
                buffered_bytes: buffered,
                via_udp: false,
            };
        }
        let loss = self.peer_rx_loss_pct.load(Ordering::Acquire);
        let decision = {
            let Ok(mut ctrl) = self.cadence.lock() else {
                return UllSendOutcome {
                    decision: CadenceDecision::Drop,
                    buffered_bytes: buffered,
                    via_udp: false,
                };
            };
            if udp_healthy {
                ctrl.evaluate_udp(now, open, loss)
            } else {
                ctrl.evaluate(now, open, buffered, loss)
            }
        };
        let CadenceDecision::Send(_) = decision else {
            return UllSendOutcome {
                decision,
                buffered_bytes: buffered,
                via_udp: false,
            };
        };
        let local_loss = self.local_rx_loss_pct.load(Ordering::Acquire);
        let attach_prev = if codec == UllCodec::Adpcm && (loss > 0 || local_loss > 0) {
            prev_redundant_payload
        } else {
            None
        };
        let prev_len = attach_prev.map_or(0, |p| p.len());
        let total = zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN + encoded_payload.len() + prev_len;
        if total > 512 {
            return UllSendOutcome {
                decision: CadenceDecision::Drop,
                buffered_bytes: buffered,
                via_udp: false,
            };
        }
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let ts = self
            .timestamp_samples
            .fetch_add(cadence.samples_48k() as u32, Ordering::Relaxed);
        let header = UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence,
            dtx_silence: false,
            codec,
            has_redundant_prev: attach_prev.is_some(),
            cap_adpcm: true,
            seq,
            capture_epoch,
            timestamp_samples: ts,
            rx_loss_pct: local_loss,
        };
        let mut packet = [0u8; 512];
        let mut raw_hdr = [0u8; zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN];
        header.encode(&mut raw_hdr);
        let hdr_len = zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN;
        packet[..hdr_len].copy_from_slice(&raw_hdr);
        packet[hdr_len..hdr_len + encoded_payload.len()].copy_from_slice(encoded_payload);
        if let Some(prev) = attach_prev {
            packet[hdr_len + encoded_payload.len()..total].copy_from_slice(prev);
        }
        if let Some(udp) = &self.direct_udp {
            if udp.try_send_voice(&packet[..total]).is_some() {
                return UllSendOutcome {
                    decision: CadenceDecision::Send(cadence),
                    buffered_bytes: 0,
                    via_udp: true,
                };
            }
        }
        if !dc_open || !self.enqueue_dc(DcTxMsg::Voice { data: packet, len: total }) {
            return UllSendOutcome {
                decision: CadenceDecision::Drop,
                buffered_bytes: buffered,
                via_udp: false,
            };
        }
        if let Some(udp) = &self.direct_udp {
            if udp.needs_setup_resend()
                && self.udp_setup_resends.load(Ordering::Acquire) < 6
            {
                if let Ok(mut last_setup) = self.last_udp_setup_at.try_lock() {
                    if last_setup
                        .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1))
                    {
                        *last_setup = Some(now);
                        self.udp_setup_resends.fetch_add(1, Ordering::AcqRel);
                        let setup = udp.build_local_setup();
                        let _ = self.enqueue_dc(DcTxMsg::Bytes(setup));
                    }
                }
            }
        }
        if let Ok(mut last_ping) = self.last_ping_at.try_lock() {
            if last_ping.is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(1))
            {
                *last_ping = Some(now);
                let ping_id = self.ping_seq.fetch_add(1, Ordering::Relaxed);
                let tx_us = self.started_at.elapsed().as_micros() as u64;
                let ping_pkt = encode_ping_pong(ULTRA_CTRL_PING, ping_id, tx_us);
                let _ = self.enqueue_dc(DcTxMsg::Bytes(ping_pkt.to_vec()));
            }
        }
        UllSendOutcome {
            decision: CadenceDecision::Send(cadence),
            buffered_bytes: buffered,
            via_udp: false,
        }
    }

    pub(crate) fn send_dtx_pause(&self, cadence: FrameCadence, codec: UllCodec, capture_epoch: u16) {
        if !self.lifetime.is_alive()
            || !self.active.load(Ordering::Acquire)
            || !self.peer_confirmed_ull.load(Ordering::Acquire)
        {
            return;
        }
        let header = UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence,
            dtx_silence: true,
            codec,
            has_redundant_prev: false,
            cap_adpcm: true,
            seq: self.seq.load(Ordering::Relaxed),
            capture_epoch: capture_epoch.max(1),
            timestamp_samples: self.timestamp_samples.load(Ordering::Relaxed),
            rx_loss_pct: self.local_rx_loss_pct.load(Ordering::Acquire),
        };
        let mut raw_hdr = [0u8; zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN];
        header.encode(&mut raw_hdr);
        if let Some(udp) = &self.direct_udp {
            if udp.try_send_voice(&raw_hdr).is_some() {
                return;
            }
        }
        if self.dc_open.load(Ordering::Acquire) {
            let _ = self.enqueue_dc(DcTxMsg::Bytes(raw_hdr.to_vec()));
        }
    }

    pub(crate) fn current_cadence(&self) -> FrameCadence {
        self.cadence
            .lock()
            .map(|c| c.cadence())
            .unwrap_or(FrameCadence::Ms2_5)
    }

    pub(crate) fn supports_adpcm(&self) -> bool {
        self.peer_confirmed_ull.load(Ordering::Acquire)
            && self.peer_supports_adpcm.load(Ordering::Acquire)
    }
}

pub(super) struct UltraVoiceChannel {
    pub channel: DataChannel,
    pub active: Arc<AtomicBool>,
    pub dc_open: Arc<AtomicBool>,
    pub dc_buffered_bytes: Arc<AtomicU64>,
    pub peer_confirmed_ull: Arc<AtomicBool>,
    pub peer_supports_adpcm: Arc<AtomicBool>,
    pub cadence: Arc<Mutex<CadenceController>>,
    pub peer_rx_loss_pct: Arc<AtomicU8>,
    pub local_rx_loss_pct: Arc<AtomicU8>,
    pub direct_udp: Option<Arc<DirectUdpTransport>>,
    dc_tx: Arc<Mutex<Option<std::sync::mpsc::SyncSender<DcTxMsg>>>>,
    pub started_at: Instant,
    pub seq: u16,
    pub timestamp_samples: u32,
}

impl UltraVoiceChannel {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        connection: &PeerConnection,
        peer: &str,
        lifetime: &PeerLifetime,
        controls: Option<Arc<AudioControls>>,
        mixer: Arc<Mutex<Option<Arc<AudioMixer>>>>,
        relay_only: bool,
        stun_urls: Vec<String>,
        udp_identity: Option<Arc<DirectUdpIdentity>>,
    ) -> Result<Self, MediaError> {
        let channel = connection
            .create_data_channel(
                ULTRA_VOICE_LABEL,
                DataChannelInit {
                    ordered: false,
                    max_retransmit_time: None,
                    max_retransmits: Some(0),
                    protocol: String::new(),
                    negotiated: true,
                    id: ULTRA_VOICE_CHANNEL_ID,
                    priority: Some(libwebrtc::rtp_parameters::Priority::High),
                },
            )
            .map_err(|_| MediaError::Backend)?;
        let active = Arc::new(AtomicBool::new(true));
        let dc_open = Arc::new(AtomicBool::new(channel.state() == DataChannelState::Open));
        let dc_buffered_bytes = Arc::new(AtomicU64::new(0));
        let dc_tx: Arc<Mutex<Option<std::sync::mpsc::SyncSender<DcTxMsg>>>> =
            Arc::new(Mutex::new(None));
        let peer_confirmed_ull = Arc::new(AtomicBool::new(false));
        let peer_supports_adpcm = Arc::new(AtomicBool::new(false));
        let cadence = Arc::new(Mutex::new(CadenceController::new(Instant::now())));
        let peer_rx_loss_pct = Arc::new(AtomicU8::new(0));
        let local_rx_loss_pct = Arc::new(AtomicU8::new(0));
        let rx_lane: Arc<Mutex<Option<Arc<UllRxHandle>>>> = Arc::new(Mutex::new(None));
        let started_at = Instant::now();
        let setup_sent = Arc::new(AtomicBool::new(false));
        let direct_udp = if relay_only {
            None
        } else {
            let setup_channel = channel.clone();
            let setup_flag = setup_sent.clone();
            let on_local_setup: Arc<dyn Fn(Vec<u8>) + Send + Sync> = Arc::new(move |pkt| {
                if setup_channel.state() == DataChannelState::Open {
                    setup_flag.store(true, Ordering::Release);
                    let _ = setup_channel.send(&pkt, true);
                }
            });
            DirectUdpTransport::spawn(DirectUdpContext {
                peer: peer.to_owned(),
                identity: udp_identity,
                lifetime: lifetime.clone(),
                started_at,
                controls: controls.clone(),
                mixer: mixer.clone(),
                rx_lane: rx_lane.clone(),
                peer_confirmed_ull: peer_confirmed_ull.clone(),
                peer_supports_adpcm: peer_supports_adpcm.clone(),
                peer_rx_loss_pct: peer_rx_loss_pct.clone(),
                local_rx_loss_pct: local_rx_loss_pct.clone(),
                stun_urls,
                on_local_setup: Some(on_local_setup),
            })
        };
        let cb_active = active.clone();
        let cb_confirmed = peer_confirmed_ull.clone();
        let cb_adpcm = peer_supports_adpcm.clone();
        let cb_cadence = cadence.clone();
        let cb_channel = channel.clone();
        let cb_lifetime = lifetime.clone();
        let cb_peer_loss = peer_rx_loss_pct.clone();
        let cb_local_loss = local_rx_loss_pct.clone();
        let cb_rx_lane = rx_lane.clone();
        let cb_peer = peer.to_owned();
        let cb_mixer = mixer.clone();
        let cb_controls = controls;
        let cb_udp = direct_udp.clone();
        let cb_setup_sent = setup_sent.clone();
        let cb_started = started_at;
        channel.on_message(Some(Box::new(move |buffer| {
            if !buffer.binary || !cb_lifetime.is_alive() || !cb_active.load(Ordering::Acquire) {
                return;
            }
            if buffer.data.first() == Some(&ULTRA_VOICE_CTRL_VERSION) {
                if let Some((kind, ping_id, tx_us)) = decode_ping_pong(buffer.data) {
                    if kind == ULTRA_CTRL_PING {
                        let pong = encode_ping_pong(ULTRA_CTRL_PONG, ping_id, tx_us);
                        let _ = cb_channel.send(&pong, true);
                    } else if kind == ULTRA_CTRL_PONG {
                        let now_us = cb_started.elapsed().as_micros() as u64;
                        let rtt_us = now_us.saturating_sub(tx_us).clamp(1, 10_000_000) as u32;
                        let route = if relay_only { ROUTE_DC_RELAY } else { ROUTE_DC };
                        if let Some(controls) = &cb_controls {
                            update_rtt_metrics(controls, rtt_us, route, false);
                        }
                    }
                    return;
                }
                if matches!(
                    buffer.data.get(1),
                    Some(&ULTRA_CTRL_UDP_SETUP | &ULTRA_CTRL_UDP_SETUP_SIGNED)
                ) {
                    if let Some(udp) = &cb_udp {
                        let changed = udp.on_remote_setup(buffer.data);
                        if (changed || !cb_setup_sent.load(Ordering::Acquire))
                            && cb_channel.state() == DataChannelState::Open
                        {
                            cb_setup_sent.store(true, Ordering::Release);
                            let setup = udp.build_local_setup();
                            let _ = cb_channel.send(&setup, true);
                        }
                    }
                }
                return;
            }
            let Some(header) = UltraVoiceHeader::decode(buffer.data) else {
                return;
            };
            if header.cap_adpcm || header.codec == UllCodec::Adpcm {
                if !cb_adpcm.swap(true, Ordering::AcqRel) {
                    if let Ok(mut ctrl) = cb_cadence.lock() {
                        ctrl.enable_adpcm(true);
                    }
                }
            }
            if !cb_confirmed.swap(true, Ordering::AcqRel) {
                if let Ok(mut ctrl) = cb_cadence.lock() {
                    ctrl.recover_on_open(Instant::now());
                }
                send_ull_hello(&cb_channel);
            }
            if header.dtx_silence {
                if header.capture_epoch != 0 {
                    if let Ok(guard) = cb_rx_lane.try_lock() {
                        if let Some(handle) = guard.as_ref().filter(|h| h.is_active()) {
                            handle.push_dtx(header);
                        }
                    }
                }
                return;
            }
            let payload = &buffer.data[zabor_dsp::jitter::ULTRA_VOICE_HEADER_LEN..];
            if payload.is_empty() || payload.len() > 512 {
                return;
            }
            let active_mixer = cb_mixer.lock().ok().and_then(|g| g.clone());
            let Some(mixer) = active_mixer else {
                return;
            };
            let handle_opt = {
                let Ok(mut guard) = cb_rx_lane.try_lock() else {
                    return;
                };
                if guard.as_ref().is_none_or(|h| !h.is_active()) {
                    *guard = mixer.add_ull_rx_lane(
                        format!("ull:{cb_peer}"),
                        &cb_peer,
                        cb_lifetime.clone(),
                        cb_peer_loss.clone(),
                        cb_local_loss.clone(),
                    );
                }
                guard.clone()
            };
            if let Some(handle) = handle_opt {
                let arrival_us = cb_started.elapsed().as_micros() as u64;
                handle.push_packet(header, payload, arrival_us);
            }
        })));
        let cb_active = active.clone();
        let cb_dc_open = dc_open.clone();
        let cb_dc_buffered = dc_buffered_bytes.clone();
        let cb_dc_tx = dc_tx.clone();
        let cb_confirmed = peer_confirmed_ull.clone();
        let cb_adpcm = peer_supports_adpcm.clone();
        let cb_cadence = cadence.clone();
        let cb_channel = channel.clone();
        let cb_peer = peer.to_owned();
        let cb_mixer = mixer;
        let cb_udp = direct_udp.clone();
        let cb_setup_sent = setup_sent;
        channel.on_state_change(Some(Box::new(move |state| {
            match state {
                DataChannelState::Open => {
                    cb_dc_open.store(true, Ordering::Release);
                    cb_dc_buffered.store(0, Ordering::Release);
                    if let Ok(mut ctrl) = cb_cadence.lock() {
                        ctrl.recover_on_open(Instant::now());
                    }
                    send_ull_hello(&cb_channel);
                    if let Some(udp) = &cb_udp {
                        cb_setup_sent.store(true, Ordering::Release);
                        let setup = udp.build_local_setup();
                        let _ = cb_channel.send(&setup, true);
                    }
                }
                DataChannelState::Closed | DataChannelState::Closing => {
                    cb_dc_open.store(false, Ordering::Release);
                    cb_dc_buffered.store(0, Ordering::Release);
                    cb_active.store(false, Ordering::Release);
                    cb_confirmed.store(false, Ordering::Release);
                    cb_adpcm.store(false, Ordering::Release);
                    if let Ok(mut slot) = cb_dc_tx.try_lock() {
                        let _ = slot.take();
                    }
                    if let Some(mixer) = cb_mixer.lock().ok().and_then(|g| g.clone()) {
                        mixer.remove_ull_rx_lane(&format!("ull:{cb_peer}"));
                    }
                }
                _ => {
                    cb_dc_open.store(false, Ordering::Release);
                }
            }
        })));
        if channel.state() == DataChannelState::Open {
            dc_open.store(true, Ordering::Release);
            send_ull_hello(&channel);
            if let Some(udp) = &direct_udp {
                let setup = udp.build_local_setup();
                let _ = channel.send(&setup, true);
            }
        }
        let _ = ROUTE_UDP_HOST;
        Ok(Self {
            channel,
            active,
            dc_open,
            dc_buffered_bytes,
            peer_confirmed_ull,
            peer_supports_adpcm,
            cadence,
            peer_rx_loss_pct,
            local_rx_loss_pct,
            direct_udp,
            dc_tx,
            started_at,
            seq: 0,
            timestamp_samples: 0,
        })
    }

    pub(crate) fn tx_handle(&self, lifetime: &PeerLifetime) -> Arc<UllTxPeerHandle> {
        Arc::new(UllTxPeerHandle {
            lifetime: lifetime.clone(),
            channel: self.channel.clone(),
            active: self.active.clone(),
            dc_open: self.dc_open.clone(),
            dc_buffered_bytes: self.dc_buffered_bytes.clone(),
            peer_confirmed_ull: self.peer_confirmed_ull.clone(),
            peer_supports_adpcm: self.peer_supports_adpcm.clone(),
            cadence: self.cadence.clone(),
            peer_rx_loss_pct: self.peer_rx_loss_pct.clone(),
            local_rx_loss_pct: self.local_rx_loss_pct.clone(),
            direct_udp: self.direct_udp.clone(),
            dc_tx: self.dc_tx.clone(),
            started_at: self.started_at,
            last_ping_at: Mutex::new(None),
            last_udp_setup_at: Mutex::new(None),
            udp_setup_resends: std::sync::atomic::AtomicU8::new(0),
            ping_seq: std::sync::atomic::AtomicU32::new(1),
            last_hello_at: Mutex::new(None),
            seq: std::sync::atomic::AtomicU16::new(self.seq),
            timestamp_samples: std::sync::atomic::AtomicU32::new(self.timestamp_samples),
        })
    }
}

impl Drop for UltraVoiceChannel {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Ok(mut slot) = self.dc_tx.try_lock() {
            let _ = slot.take();
        }
        self.channel.on_message(None);
        self.channel.on_state_change(None);
        self.channel.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadence_controller_escalates_drops_recovers_and_falls_back_to_rtp() {
        let t0 = Instant::now();
        let mut ctrl = CadenceController::new(t0);
        assert_eq!(ctrl.cadence(), FrameCadence::Ms2_5);
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(100), true, 0, 0),
            CadenceDecision::Send(FrameCadence::Ms2_5)
        );
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(600), true, 5000, 0),
            CadenceDecision::Send(FrameCadence::Ms5)
        );
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(1200), true, 0, 12),
            CadenceDecision::Send(FrameCadence::Ms10)
        );
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(1300), true, 9000, 0),
            CadenceDecision::Drop
        );
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(2000), true, 512, 0),
            CadenceDecision::Send(FrameCadence::Ms10)
        );
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(5200), true, 512, 0),
            CadenceDecision::Send(FrameCadence::Ms5)
        );
        assert_eq!(
            ctrl.evaluate(t0 + Duration::from_millis(8400), true, 512, 0),
            CadenceDecision::Send(FrameCadence::Ms2_5)
        );

        let mut timeout_ctrl = CadenceController::new(t0);
        assert_eq!(
            timeout_ctrl.evaluate(t0 + Duration::from_millis(1600), false, 0, 0),
            CadenceDecision::FallbackToRtp
        );
        assert_eq!(timeout_ctrl.transport_mode(), TransportMode::Rtp10ms);
        timeout_ctrl.recover_on_open(t0 + Duration::from_millis(1700));
        assert_eq!(
            timeout_ctrl.evaluate(t0 + Duration::from_millis(1750), true, 0, 0),
            CadenceDecision::Send(FrameCadence::Ms2_5)
        );
        assert_eq!(timeout_ctrl.transport_mode(), TransportMode::DataChannel2_5ms);

        let mut loss_ctrl = CadenceController::new(t0);
        loss_ctrl.evaluate(t0 + Duration::from_millis(600), true, 5000, 10);
        loss_ctrl.evaluate(t0 + Duration::from_millis(1200), true, 5000, 10);
        assert_eq!(loss_ctrl.cadence(), FrameCadence::Ms10);
        loss_ctrl.evaluate(t0 + Duration::from_millis(1800), true, 0, 30);
        assert_eq!(
            loss_ctrl.evaluate(t0 + Duration::from_millis(5000), true, 0, 30),
            CadenceDecision::FallbackToRtp
        );
    }

    #[test]
    fn direct_udp_cadence_ignores_short_wifi_loss_spikes_and_recovers_to_2ms() {
        let t0 = Instant::now();
        let mut ctrl = CadenceController::new(t0);
        ctrl.enable_adpcm(true);
        assert_eq!(ctrl.cadence(), FrameCadence::Ms2);
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(600), true, 12),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(1200), true, 18),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(2000), true, 25),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(3500), true, 25),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(4000), true, 10),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(5000), true, 25),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(8100), true, 25),
            CadenceDecision::Send(FrameCadence::Ms2_5)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(8700), true, 0),
            CadenceDecision::Send(FrameCadence::Ms2_5)
        );
        assert_eq!(
            ctrl.evaluate_udp(t0 + Duration::from_millis(11800), true, 0),
            CadenceDecision::Send(FrameCadence::Ms2)
        );
    }

    #[test]
    fn bundled_opus_ull_codec_round_trips_and_generates_plc() {
        let encoder = OpusUllEncoder::new(48_000).expect("opus encoder must initialize");
        let decoder = OpusUllDecoder::new().expect("opus decoder must initialize");
        for cadence in [FrameCadence::Ms2_5, FrameCadence::Ms5, FrameCadence::Ms10] {
            let n = cadence.samples_48k();
            let input: Vec<f32> = (0..n)
                .map(|i| 0.3 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin())
                .collect();
            let mut packet = [0u8; 512];
            let encoded = encoder.encode(&input, cadence, &mut packet).unwrap();
            assert!(encoded > 0);
            let mut decoded = vec![0.0_f32; n];
            let out_n = decoder.decode(&packet[..encoded], n, &mut decoded).unwrap();
            assert_eq!(out_n, n);
            let mut plc = vec![0.0_f32; n];
            let plc_n = decoder.decode_plc(n, &mut plc).unwrap();
            assert_eq!(plc_n, n);
        }
    }
}
