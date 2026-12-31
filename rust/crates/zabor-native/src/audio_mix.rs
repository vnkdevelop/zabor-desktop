use crate::audio_settings::AudioSettings;
use crate::media::direct_udp::route_kind_str;
use crate::media::ultra_voice::{OpusUllDecoder, UllTxPeerHandle};
use crate::media::PeerLifetime;
use rtrb::{Consumer, Producer, RingBuffer};
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
pub use zabor_core::AudioPipelineDiagnostics;
use zabor_core::{TransportMode, VoiceProfile};
use zabor_dsp::jitter::{JitterRing, PopAction, UltraVoiceHeader};
use zabor_dsp::lpc::LpcExtrapolator;

const VOICE_QUEUE_SAMPLES: usize = 9600;
const ULTRA_VOICE_QUEUE_SAMPLES: usize = 960;
const STREAM_QUEUE_SAMPLES: usize = 19200;
const REVERSE_CAPACITY: usize = 4800;
const LANE_CMD_CAPACITY: usize = 256;
const ULL_RX_PACKET_CAPACITY: usize = 128;
const ULL_RX_WATCHDOG: Duration = Duration::from_millis(150);

type UllTxPeersSource = (Arc<Mutex<Vec<Arc<UllTxPeerHandle>>>>, Arc<AtomicU64>);

pub(crate) fn soft_limit_peak(peak: f32, knee: f32, ceiling: f32) -> f32 {
    if peak <= knee {
        return peak;
    }
    let excess = peak - knee;
    let headroom = ceiling - knee;
    knee + headroom * (excess / (excess + headroom))
}

pub(crate) fn limit_stereo(stereo: &mut [f32]) {
    for frame in stereo.chunks_mut(2) {
        let peak = frame.iter().map(|sample| sample.abs()).fold(0.0, f32::max);
        if peak > 0.85 {
            let gain = soft_limit_peak(peak, 0.85, 0.995) / peak;
            for sample in frame {
                *sample *= gain;
            }
        }
    }
}

pub struct AudioControls {
    pub settings: Mutex<AudioSettings>,
    state: AtomicU32,
    ultra_low_latency: AtomicBool,
    pub mic_db: AtomicU32,
    pub speaking: AtomicBool,
    pub processor_failed: AtomicBool,
    pub settings_revision: AtomicU64,
    pub capture_epoch: AtomicU64,
    pub playback_epoch: AtomicU64,
    pub render_delay_ms: AtomicU32,
    pub input_device_epoch: AtomicU64,
    pub input_route_epoch: AtomicU64,
    pub output_device_epoch: AtomicU64,
    pub output_route_epoch: AtomicU64,
    pub voice_session_active: AtomicBool,
    pub ull_tx_active: AtomicBool,
    pub ull_tx_all_peers_ready: AtomicBool,
    pub diagnostics_ull_rx_active: AtomicBool,
    pub diagnostics_transport: AtomicU8,
    pub diagnostics_denoiser_kind: AtomicU8,
    pub diagnostics_aec_enabled: AtomicBool,
    pub diagnostics_capture_category: AtomicU8,
    pub diagnostics_capture_period_us: AtomicU32,
    pub diagnostics_capture_min_period_us: AtomicU32,
    pub diagnostics_capture_quantum_samples: AtomicU32,
    pub diagnostics_capture_sample_rate: AtomicU32,
    pub diagnostics_capture_resampling: AtomicBool,
    pub diagnostics_capture_raw: AtomicBool,
    pub diagnostics_capture_mmcss: AtomicBool,
    pub diagnostics_capture_discontinuities: AtomicU64,
    pub diagnostics_capture_overruns: AtomicU64,
    pub diagnostics_dsp_queue_wait_us: AtomicU32,
    pub diagnostics_dsp_algo_delay_samples: AtomicU32,
    pub diagnostics_denoiser_p50_us: AtomicU32,
    pub diagnostics_denoiser_p99_us: AtomicU32,
    pub diagnostics_denoiser_last_us: AtomicU32,
    pub diagnostics_denoiser_max_us: AtomicU32,
    pub diagnostics_cpu_fallbacks: AtomicU64,
    pub diagnostics_ull_tx_frame_samples: AtomicU32,
    pub diagnostics_ull_tx_encode_us: AtomicU32,
    pub diagnostics_ull_tx_queue_samples: AtomicU32,
    pub diagnostics_ull_tx_buffered_bytes: AtomicU64,
    pub diagnostics_ull_tx_packets_sent: AtomicU64,
    pub diagnostics_ull_tx_packets_dropped: AtomicU64,
    pub diagnostics_ull_rx_packets: AtomicU64,
    pub diagnostics_ull_rx_plc_frames: AtomicU64,
    pub diagnostics_ull_rx_fec_recovered: AtomicU64,
    pub diagnostics_ull_rx_decode_us: AtomicU32,
    pub diagnostics_ull_p2p_rtt_us: AtomicU32,
    pub diagnostics_ull_p2p_jitter_us: AtomicU32,
    pub diagnostics_ull_route_kind: AtomicU8,
    pub diagnostics_peer_loss_pct: AtomicU8,
    pub diagnostics_local_rx_loss_pct: AtomicU8,
    pub diagnostics_jitter_target_ms_x10: AtomicU32,
    pub diagnostics_jitter_buffered_samples: AtomicU32,
    pub diagnostics_mixer_queue_samples: AtomicU32,
    pub diagnostics_active_voice_lanes: AtomicU32,
    pub diagnostics_render_category: AtomicU8,
    pub diagnostics_period_us: AtomicU32,
    pub diagnostics_render_min_period_us: AtomicU32,
    pub diagnostics_render_padding_us: AtomicU32,
    pub diagnostics_render_late_write_us: AtomicU32,
    pub diagnostics_render_sample_rate: AtomicU32,
    pub diagnostics_render_resampling: AtomicBool,
    pub diagnostics_raw: AtomicBool,
    pub diagnostics_mmcss: AtomicBool,
    pub diagnostics_underruns: AtomicU64,
    ull_tx_peers_source: Mutex<Option<UllTxPeersSource>>,
    ull_tx_peers_slot_rev: AtomicU64,
}

impl AudioControls {
    pub fn new(settings: AudioSettings) -> Self {
        Self {
            ultra_low_latency: AtomicBool::new(settings.ultra_low_latency),
            settings: Mutex::new(settings),
            state: AtomicU32::new(0),
            mic_db: AtomicU32::new((-100.0_f32).to_bits()),
            speaking: AtomicBool::new(false),
            processor_failed: AtomicBool::new(false),
            settings_revision: AtomicU64::new(0),
            capture_epoch: AtomicU64::new(0),
            playback_epoch: AtomicU64::new(0),
            render_delay_ms: AtomicU32::new(0),
            input_device_epoch: AtomicU64::new(0),
            input_route_epoch: AtomicU64::new(0),
            output_device_epoch: AtomicU64::new(0),
            output_route_epoch: AtomicU64::new(0),
            voice_session_active: AtomicBool::new(false),
            ull_tx_active: AtomicBool::new(false),
            ull_tx_all_peers_ready: AtomicBool::new(false),
            diagnostics_ull_rx_active: AtomicBool::new(false),
            diagnostics_transport: AtomicU8::new(3),
            diagnostics_denoiser_kind: AtomicU8::new(0),
            diagnostics_aec_enabled: AtomicBool::new(false),
            diagnostics_capture_category: AtomicU8::new(0),
            diagnostics_capture_period_us: AtomicU32::new(0),
            diagnostics_capture_min_period_us: AtomicU32::new(0),
            diagnostics_capture_quantum_samples: AtomicU32::new(0),
            diagnostics_capture_sample_rate: AtomicU32::new(0),
            diagnostics_capture_resampling: AtomicBool::new(false),
            diagnostics_capture_raw: AtomicBool::new(false),
            diagnostics_capture_mmcss: AtomicBool::new(false),
            diagnostics_capture_discontinuities: AtomicU64::new(0),
            diagnostics_capture_overruns: AtomicU64::new(0),
            diagnostics_dsp_queue_wait_us: AtomicU32::new(0),
            diagnostics_dsp_algo_delay_samples: AtomicU32::new(0),
            diagnostics_denoiser_p50_us: AtomicU32::new(0),
            diagnostics_denoiser_p99_us: AtomicU32::new(0),
            diagnostics_denoiser_last_us: AtomicU32::new(0),
            diagnostics_denoiser_max_us: AtomicU32::new(0),
            diagnostics_cpu_fallbacks: AtomicU64::new(0),
            diagnostics_ull_tx_frame_samples: AtomicU32::new(0),
            diagnostics_ull_tx_encode_us: AtomicU32::new(0),
            diagnostics_ull_tx_queue_samples: AtomicU32::new(0),
            diagnostics_ull_tx_buffered_bytes: AtomicU64::new(0),
            diagnostics_ull_tx_packets_sent: AtomicU64::new(0),
            diagnostics_ull_tx_packets_dropped: AtomicU64::new(0),
            diagnostics_ull_rx_packets: AtomicU64::new(0),
            diagnostics_ull_rx_plc_frames: AtomicU64::new(0),
            diagnostics_ull_rx_fec_recovered: AtomicU64::new(0),
            diagnostics_ull_rx_decode_us: AtomicU32::new(0),
            diagnostics_ull_p2p_rtt_us: AtomicU32::new(0),
            diagnostics_ull_p2p_jitter_us: AtomicU32::new(0),
            diagnostics_ull_route_kind: AtomicU8::new(0),
            diagnostics_peer_loss_pct: AtomicU8::new(0),
            diagnostics_local_rx_loss_pct: AtomicU8::new(0),
            diagnostics_jitter_target_ms_x10: AtomicU32::new(75),
            diagnostics_jitter_buffered_samples: AtomicU32::new(0),
            diagnostics_mixer_queue_samples: AtomicU32::new(0),
            diagnostics_active_voice_lanes: AtomicU32::new(0),
            diagnostics_render_category: AtomicU8::new(0),
            diagnostics_period_us: AtomicU32::new(0),
            diagnostics_render_min_period_us: AtomicU32::new(0),
            diagnostics_render_padding_us: AtomicU32::new(0),
            diagnostics_render_late_write_us: AtomicU32::new(0),
            diagnostics_render_sample_rate: AtomicU32::new(0),
            diagnostics_render_resampling: AtomicBool::new(false),
            diagnostics_raw: AtomicBool::new(false),
            diagnostics_mmcss: AtomicBool::new(false),
            diagnostics_underruns: AtomicU64::new(0),
            ull_tx_peers_source: Mutex::new(None),
            ull_tx_peers_slot_rev: AtomicU64::new(1),
        }
    }

    pub(crate) fn install_ull_tx_peers(&self, source: Option<UllTxPeersSource>) {
        if let Ok(mut slot) = self.ull_tx_peers_source.lock() {
            *slot = source;
        }
        self.ull_tx_peers_slot_rev.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn ull_tx_peers_slot_rev(&self) -> u64 {
        self.ull_tx_peers_slot_rev.load(Ordering::Acquire)
    }

    pub(crate) fn refresh_ull_tx_peers(
        &self,
        seen_slot_rev: &mut u64,
        seen_peer_rev: &mut u64,
        rev_atom_out: &mut Option<Arc<AtomicU64>>,
        out: &mut Vec<Arc<UllTxPeerHandle>>,
    ) {
        if let Ok(slot) = self.ull_tx_peers_source.try_lock() {
            *seen_slot_rev = self.ull_tx_peers_slot_rev.load(Ordering::Acquire);
            out.clear();
            if let Some((peers_arc, rev_atom)) = slot.as_ref() {
                *rev_atom_out = Some(rev_atom.clone());
                *seen_peer_rev = rev_atom.load(Ordering::Acquire);
                if let Ok(mut list) = peers_arc.try_lock() {
                    list.retain(|h| h.lifetime.is_alive());
                    out.extend(list.iter().cloned());
                }
            } else {
                *rev_atom_out = None;
                *seen_peer_rev = 0;
            }
        }
    }

    pub fn set_transport_mode(&self, mode: TransportMode) {
        let code = match mode {
            TransportMode::DataChannel2_5ms => 0,
            TransportMode::DataChannel5ms => 1,
            TransportMode::DataChannel10ms => 2,
            TransportMode::Rtp10ms => 3,
            TransportMode::DataChannelAdpcm2ms => 4,
            TransportMode::UdpAdpcm2ms => 5,
        };
        self.diagnostics_transport.store(code, Ordering::Release);
    }

    pub fn diagnostics_snapshot(&self) -> AudioPipelineDiagnostics {
        let transport_mode = match self.diagnostics_transport.load(Ordering::Acquire) {
            0 => TransportMode::DataChannel2_5ms,
            1 => TransportMode::DataChannel5ms,
            2 => TransportMode::DataChannel10ms,
            4 => TransportMode::DataChannelAdpcm2ms,
            5 => TransportMode::UdpAdpcm2ms,
            _ => TransportMode::Rtp10ms,
        };
        let denoiser_name = match self.diagnostics_denoiser_kind.load(Ordering::Acquire) {
            1 => "ull-fixed",
            2 => "rnnoise-v02",
            3 => "deepfilter-ll-ort",
            4 => "null",
            5 => "silero-vad",
            6 => "rnnoise-v02+silero",
            7 => "deepfilter-ll-ort+silero",
            _ => "off",
        };
        let category_str = |code: u8| match code {
            1 => "gamechat",
            2 => "comms",
            3 => "gameeffects",
            4 => "speech",
            5 => "other",
            _ => "media",
        };
        AudioPipelineDiagnostics {
            active_profile_ull: self.ultra_low_latency(),
            denoiser_name,
            transport_mode,
            aec_enabled: self.diagnostics_aec_enabled.load(Ordering::Acquire),
            muted: self.effectively_muted(),
            deafened: self.effectively_deafened(),
            ull_tx_active: self.ull_tx_active.load(Ordering::Acquire),
            ull_rx_active: self.diagnostics_ull_rx_active.load(Ordering::Acquire),
            capture_category: category_str(
                self.diagnostics_capture_category.load(Ordering::Acquire),
            ),
            capture_period_ms: self.diagnostics_capture_period_us.load(Ordering::Acquire) as f32
                / 1000.0,
            capture_min_period_ms: self
                .diagnostics_capture_min_period_us
                .load(Ordering::Acquire) as f32
                / 1000.0,
            capture_quantum_ms: self
                .diagnostics_capture_quantum_samples
                .load(Ordering::Acquire) as f32
                / 48.0,
            capture_sample_rate: self
                .diagnostics_capture_sample_rate
                .load(Ordering::Acquire),
            capture_resampling: self.diagnostics_capture_resampling.load(Ordering::Acquire),
            capture_raw: self.diagnostics_capture_raw.load(Ordering::Acquire),
            capture_mmcss: self.diagnostics_capture_mmcss.load(Ordering::Acquire),
            capture_discontinuities: self
                .diagnostics_capture_discontinuities
                .load(Ordering::Acquire),
            capture_overruns: self.diagnostics_capture_overruns.load(Ordering::Acquire),
            dsp_queue_wait_us: self.diagnostics_dsp_queue_wait_us.load(Ordering::Acquire),
            dsp_algo_delay_ms: self
                .diagnostics_dsp_algo_delay_samples
                .load(Ordering::Acquire) as f32
                / 48.0,
            denoiser_p50_us: self.diagnostics_denoiser_p50_us.load(Ordering::Acquire),
            denoiser_p99_us: self.diagnostics_denoiser_p99_us.load(Ordering::Acquire),
            denoiser_last_us: self.diagnostics_denoiser_last_us.load(Ordering::Acquire),
            denoiser_max_us: self.diagnostics_denoiser_max_us.load(Ordering::Acquire),
            cpu_fallback_count: self.diagnostics_cpu_fallbacks.load(Ordering::Acquire),
            ull_tx_frame_ms: self
                .diagnostics_ull_tx_frame_samples
                .load(Ordering::Acquire) as f32
                / 48.0,
            ull_tx_encode_us: self.diagnostics_ull_tx_encode_us.load(Ordering::Acquire),
            ull_tx_queue_ms: self
                .diagnostics_ull_tx_queue_samples
                .load(Ordering::Acquire) as f32
                / 48.0,
            ull_tx_buffered_bytes: self
                .diagnostics_ull_tx_buffered_bytes
                .load(Ordering::Acquire),
            ull_tx_packets_sent: self
                .diagnostics_ull_tx_packets_sent
                .load(Ordering::Acquire),
            ull_tx_packets_dropped: self
                .diagnostics_ull_tx_packets_dropped
                .load(Ordering::Acquire),
            ull_rx_packets: self.diagnostics_ull_rx_packets.load(Ordering::Acquire),
            ull_rx_plc_frames: self.diagnostics_ull_rx_plc_frames.load(Ordering::Acquire),
            ull_rx_fec_recovered: self.diagnostics_ull_rx_fec_recovered.load(Ordering::Acquire),
            ull_rx_decode_us: self.diagnostics_ull_rx_decode_us.load(Ordering::Acquire),
            ull_p2p_rtt_ms: self.diagnostics_ull_p2p_rtt_us.load(Ordering::Acquire) as f32 / 1000.0,
            ull_p2p_jitter_ms: self
                .diagnostics_ull_p2p_jitter_us
                .load(Ordering::Acquire) as f32
                / 1000.0,
            ull_route_kind: route_kind_str(
                self.diagnostics_ull_route_kind.load(Ordering::Acquire),
            ),
            peer_loss_pct: self.diagnostics_peer_loss_pct.load(Ordering::Acquire),
            local_rx_loss_pct: self.diagnostics_local_rx_loss_pct.load(Ordering::Acquire),
            jitter_target_ms: self
                .diagnostics_jitter_target_ms_x10
                .load(Ordering::Acquire) as f32
                / 10.0,
            jitter_buffered_ms: self
                .diagnostics_jitter_buffered_samples
                .load(Ordering::Acquire) as f32
                / 48.0,
            mixer_queue_ms: self
                .diagnostics_mixer_queue_samples
                .load(Ordering::Acquire) as f32
                / 48.0,
            active_voice_lanes: self
                .diagnostics_active_voice_lanes
                .load(Ordering::Acquire),
            render_category: category_str(
                self.diagnostics_render_category.load(Ordering::Acquire),
            ),
            wasapi_period_ms: self.diagnostics_period_us.load(Ordering::Acquire) as f32 / 1000.0,
            render_min_period_ms: self
                .diagnostics_render_min_period_us
                .load(Ordering::Acquire) as f32
                / 1000.0,
            render_padding_ms: self
                .diagnostics_render_padding_us
                .load(Ordering::Acquire) as f32
                / 1000.0,
            render_late_write_ms: self
                .diagnostics_render_late_write_us
                .load(Ordering::Acquire) as f32
                / 1000.0,
            render_delay_ms: self.render_delay_ms.load(Ordering::Acquire),
            render_sample_rate: self.diagnostics_render_sample_rate.load(Ordering::Acquire),
            render_resampling: self.diagnostics_render_resampling.load(Ordering::Acquire),
            raw_enabled: self.diagnostics_raw.load(Ordering::Acquire),
            mmcss_active: self.diagnostics_mmcss.load(Ordering::Acquire),
            underrun_count: self.diagnostics_underruns.load(Ordering::Acquire),
        }
    }

    pub fn voice_profile(&self) -> VoiceProfile {
        self.settings
            .lock()
            .map(|s| s.voice_profile())
            .unwrap_or_else(|_| {
                if self.ultra_low_latency() {
                    VoiceProfile::UltraLowLatencyFixed
                } else {
                    VoiceProfile::HighQuality(Default::default())
                }
            })
    }

    pub fn effectively_muted(&self) -> bool {
        self.state.load(Ordering::Acquire) != 0
    }
    pub fn effectively_deafened(&self) -> bool {
        self.state.load(Ordering::Acquire) & 0b1010 != 0
    }
    pub(crate) fn ultra_low_latency(&self) -> bool {
        self.ultra_low_latency.load(Ordering::Acquire)
    }
    pub fn set_user_state(&self, muted: bool, deafened: bool) {
        self.set_state(u32::from(muted) | (u32::from(deafened) << 1), 0b0011);
    }
    pub fn set_server_state(&self, muted: bool, deafened: bool) {
        self.set_state((u32::from(muted) << 2) | (u32::from(deafened) << 3), 0b1100);
    }
    fn set_state(&self, bits: u32, mask: u32) {
        let mut state = self.state.load(Ordering::Acquire);
        let previous = loop {
            match self.state.compare_exchange_weak(
                state,
                (state & !mask) | bits,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(previous) => break previous,
                Err(current) => state = current,
            }
        };
        let changed = (previous & mask) ^ bits;
        if changed != 0 {
            self.capture_epoch.fetch_add(1, Ordering::AcqRel);
        }
        if changed & 0b1010 != 0 {
            self.playback_epoch.fetch_add(1, Ordering::AcqRel);
        }
        if self.effectively_muted() {
            self.speaking.store(false, Ordering::Release);
        }
    }
    pub fn user_state(&self) -> (bool, bool) {
        let state = self.state.load(Ordering::Acquire);
        (state & 1 != 0, state & 2 != 0)
    }
    pub fn server_state(&self) -> (bool, bool) {
        let state = self.state.load(Ordering::Acquire);
        (state & 4 != 0, state & 8 != 0)
    }
    pub fn apply_settings(&self, settings: AudioSettings) -> bool {
        if let Ok(mut current) = self.settings.lock() {
            if *current != settings {
                if current.selected_input != settings.selected_input {
                    self.input_device_epoch.fetch_add(1, Ordering::AcqRel);
                    self.capture_restarting();
                }
                if current.selected_output != settings.selected_output {
                    self.output_device_epoch.fetch_add(1, Ordering::AcqRel);
                    self.playback_epoch.fetch_add(1, Ordering::AcqRel);
                }
                let mode_changed = current.ultra_low_latency != settings.ultra_low_latency;
                self.ultra_low_latency
                    .store(settings.ultra_low_latency, Ordering::Release);
                if mode_changed {
                    self.capture_epoch.fetch_add(1, Ordering::AcqRel);
                }
                *current = settings;
                self.settings_revision.fetch_add(1, Ordering::Release);
            }
            true
        } else {
            false
        }
    }
    pub fn capture_restarting(&self) {
        self.capture_epoch.fetch_add(1, Ordering::AcqRel);
        self.speaking.store(false, Ordering::Release);
        self.mic_db.store((-100.0_f32).to_bits(), Ordering::Release);
    }
}

pub struct AudioLane {
    producer: Mutex<Producer<f32>>,
    active: AtomicBool,
    ull_receiving: AtomicBool,
    lifetime: PeerLifetime,
    stream: bool,
    is_ull_lane: bool,
    gain: AtomicU32,
    stream_gain: AtomicU32,
    stream_master_gain: AtomicU32,
    stream_volume_set: AtomicBool,
    peer: String,
    controls: Arc<AudioControls>,
    playback_epoch: AtomicU64,
    pushed_samples: AtomicU64,
    clear_to_samples: AtomicU64,
    decoded_samples: AtomicU64,
    decoded_nonzero_samples: AtomicU64,
    mixed_samples: AtomicU64,
}

#[derive(Default, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AudioLaneEvidence {
    pub decoded_samples: u64,
    pub decoded_nonzero_samples: u64,
    pub mixed_samples: u64,
}

#[derive(Default, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputEvidence {
    pub submitted_frames: u64,
    pub submitted_nonzero_frames: u64,
}

fn count(counter: &AtomicU64, amount: usize) {
    let mut value = counter.load(Ordering::Acquire);
    loop {
        let next = value.saturating_add(amount as u64).min((1 << 53) - 1);
        match counter.compare_exchange_weak(value, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return,
            Err(current) => value = current,
        }
    }
}

fn drain_ring_f32(consumer: &mut Consumer<f32>, count_to_drop: usize) -> usize {
    let mut dropped = 0usize;
    while dropped < count_to_drop {
        if consumer.pop().is_err() {
            break;
        }
        dropped += 1;
    }
    dropped
}

impl AudioLane {
    fn new(
        peer: String,
        lifetime: PeerLifetime,
        stream: bool,
        is_ull_lane: bool,
        gain: f32,
        master_gain: f32,
        controls: Arc<AudioControls>,
    ) -> (Self, Consumer<f32>) {
        let capacity = if stream {
            STREAM_QUEUE_SAMPLES
        } else {
            VOICE_QUEUE_SAMPLES
        };
        let (producer, consumer) = RingBuffer::new(capacity);
        let lane = Self {
            producer: Mutex::new(producer),
            active: AtomicBool::new(true),
            ull_receiving: AtomicBool::new(false),
            lifetime,
            stream,
            is_ull_lane,
            gain: AtomicU32::new(gain.to_bits()),
            stream_gain: AtomicU32::new(1.0_f32.to_bits()),
            stream_master_gain: AtomicU32::new(master_gain.to_bits()),
            stream_volume_set: AtomicBool::new(false),
            peer,
            playback_epoch: AtomicU64::new(controls.playback_epoch.load(Ordering::Acquire)),
            pushed_samples: AtomicU64::new(0),
            clear_to_samples: AtomicU64::new(0),
            controls,
            decoded_samples: AtomicU64::new(0),
            decoded_nonzero_samples: AtomicU64::new(0),
            mixed_samples: AtomicU64::new(0),
        };
        (lane, consumer)
    }

    pub fn set_ull_receiving(&self, active: bool) {
        self.ull_receiving.store(active, Ordering::Release);
    }

    pub(crate) fn decoded(&self, samples: &[i16]) {
        if self.is_active() && !samples.is_empty() && samples.len() <= 19200 {
            count(&self.decoded_samples, samples.len());
            count(
                &self.decoded_nonzero_samples,
                samples.iter().filter(|sample| **sample != 0).count(),
            );
        }
    }

    pub(crate) fn evidence(&self, lifetime: &PeerLifetime) -> Option<AudioLaneEvidence> {
        (self.is_active() && self.lifetime.is_same(lifetime)).then(|| {
            let mixed_samples = self.mixed_samples.load(Ordering::Acquire);
            let decoded_nonzero_samples = self.decoded_nonzero_samples.load(Ordering::Acquire);
            AudioLaneEvidence {
                decoded_samples: self.decoded_samples.load(Ordering::Acquire),
                decoded_nonzero_samples,
                mixed_samples,
            }
        })
    }

    pub fn push(&self, samples: &[i16]) {
        self.push_channels(samples, 1);
    }

    pub fn push_stereo(&self, samples: &[i16]) {
        if self.stream {
            self.push_channels(samples, 2);
        }
    }

    pub fn push_f32_mono(&self, samples: &[f32]) {
        if !self.active.load(Ordering::Acquire)
            || !self.lifetime.is_alive()
            || samples.len() > VOICE_QUEUE_SAMPLES
        {
            return;
        }
        if let Ok(mut prod) = self.producer.lock() {
            let epoch = self.controls.playback_epoch.load(Ordering::Acquire);
            if self.playback_epoch.swap(epoch, Ordering::AcqRel) != epoch {
                self.clear_to_samples
                    .store(self.pushed_samples.load(Ordering::Acquire), Ordering::Release);
            }
            if !self.is_active() || self.controls.effectively_deafened() {
                self.clear_to_samples
                    .store(self.pushed_samples.load(Ordering::Acquire), Ordering::Release);
                return;
            }
            let mut pushed = 0u64;
            for &sample in samples {
                if prod.push(if sample.is_finite() { sample } else { 0.0 }).is_ok() {
                    pushed += 1;
                }
            }
            if pushed > 0 {
                self.pushed_samples.fetch_add(pushed, Ordering::Release);
            }
        }
    }

    fn voice_queue_limit(&self) -> usize {
        if self.controls.ultra_low_latency() {
            let device_samples =
                (self.controls.render_delay_ms.load(Ordering::Relaxed) as usize).saturating_mul(48);
            device_samples.clamp(ULTRA_VOICE_QUEUE_SAMPLES, VOICE_QUEUE_SAMPLES)
        } else {
            VOICE_QUEUE_SAMPLES
        }
    }

    fn push_channels(&self, samples: &[i16], channels: usize) {
        if !self.active.load(Ordering::Acquire)
            || !self.lifetime.is_alive()
            || samples.len() > 9600 * channels
            || !samples.len().is_multiple_of(channels)
        {
            return;
        }
        if let Ok(mut prod) = self.producer.lock() {
            let epoch = self.controls.playback_epoch.load(Ordering::Acquire);
            if self.playback_epoch.swap(epoch, Ordering::AcqRel) != epoch {
                self.clear_to_samples
                    .store(self.pushed_samples.load(Ordering::Acquire), Ordering::Release);
            }
            if !self.is_active() || self.controls.effectively_deafened() {
                self.clear_to_samples
                    .store(self.pushed_samples.load(Ordering::Acquire), Ordering::Release);
                return;
            }
            let expand_mono = self.stream && channels == 1;
            let limit = if self.stream {
                STREAM_QUEUE_SAMPLES
            } else {
                VOICE_QUEUE_SAMPLES
            };
            let slice = if self.stream {
                samples
            } else {
                &samples[samples.len().saturating_sub(limit)..]
            };
            let mut pushed = 0u64;
            if expand_mono {
                for &sample in slice {
                    let v = f32::from(sample) / 32768.0;
                    if prod.push(v).is_ok() {
                        pushed += 1;
                    }
                    if prod.push(v).is_ok() {
                        pushed += 1;
                    }
                }
            } else {
                for &sample in slice {
                    if prod.push(f32::from(sample) / 32768.0).is_ok() {
                        pushed += 1;
                    }
                }
            }
            if pushed > 0 {
                self.pushed_samples.fetch_add(pushed, Ordering::Release);
            }
        }
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::Release);
        self.clear_to_samples
            .store(self.pushed_samples.load(Ordering::Acquire), Ordering::Release);
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire) && self.lifetime.is_alive()
    }

    pub(crate) fn set_stream_volume(&self, lifetime: &PeerLifetime, volume: u16) -> bool {
        if !self.stream || !self.is_active() || !self.lifetime.is_same(lifetime) || volume > 200 {
            return false;
        }
        self.stream_gain
            .store((f32::from(volume) / 100.0).to_bits(), Ordering::Release);
        self.stream_volume_set.store(true, Ordering::Release);
        true
    }

    #[cfg(any(windows, test))]
    pub(crate) fn belongs_to(&self, lifetime: &PeerLifetime) -> bool {
        self.is_active() && self.lifetime.is_same(lifetime)
    }
}

pub struct UllRxPacket {
    pub header: UltraVoiceHeader,
    pub payload: [u8; 512],
    pub payload_len: usize,
    pub arrival_us: u64,
}

pub struct UllRxHandle {
    producer: Mutex<Producer<UllRxPacket>>,
    active: AtomicBool,
    lifetime: PeerLifetime,
    peer: String,
    gain: AtomicU32,
    peer_rx_loss_pct: Arc<AtomicU8>,
    local_rx_loss_pct: Arc<AtomicU8>,
    controls: Arc<AudioControls>,
}

impl UllRxHandle {
    pub fn push_packet(&self, header: UltraVoiceHeader, payload: &[u8], arrival_us: u64) {
        if !self.is_active() || payload.is_empty() || payload.len() > 512 {
            return;
        }
        self.peer_rx_loss_pct
            .store(header.rx_loss_pct, Ordering::Release);
        self.controls
            .diagnostics_peer_loss_pct
            .store(header.rx_loss_pct, Ordering::Release);
        let mut buf = [0u8; 512];
        buf[..payload.len()].copy_from_slice(payload);
        if let Ok(mut prod) = self.producer.try_lock() {
            let _ = prod.push(UllRxPacket {
                header,
                payload: buf,
                payload_len: payload.len(),
                arrival_us,
            });
        }
    }

    pub fn push_dtx(&self, header: UltraVoiceHeader) {
        if !self.is_active() {
            return;
        }
        self.peer_rx_loss_pct
            .store(header.rx_loss_pct, Ordering::Release);
        self.controls
            .diagnostics_peer_loss_pct
            .store(header.rx_loss_pct, Ordering::Release);
        if let Ok(mut prod) = self.producer.try_lock() {
            let _ = prod.push(UllRxPacket {
                header,
                payload: [0u8; 512],
                payload_len: 0,
                arrival_us: 0,
            });
        }
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::Release);
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire) && self.lifetime.is_alive()
    }
}

struct RenderUllLane {
    id: String,
    peer: String,
    handle: Arc<UllRxHandle>,
    consumer: Consumer<UllRxPacket>,
    jitter: JitterRing,
    decoder: OpusUllDecoder,
    last_codec: zabor_dsp::jitter::UllCodec,
    lpc: LpcExtrapolator,
    was_plc: bool,
    dtx_paused: bool,
    last_voice_epoch: u16,
    last_voice_seq: Option<u16>,
    fade_in_pos: usize,
    seen_playback_epoch: u64,
    last_rx_at: Option<Instant>,
}

struct RenderLane {
    id: String,
    lane: Arc<AudioLane>,
    consumer: Consumer<f32>,
    consumed_samples: u64,
    seen_playback_epoch: u64,
}

enum RenderCmd {
    Add(RenderLane),
    AddUll(RenderUllLane),
    Focus(Option<String>),
}

struct RenderState {
    cmd_rx: Consumer<RenderCmd>,
    lanes: Vec<RenderLane>,
    ull_lanes: Vec<RenderUllLane>,
    focused_stream: Option<String>,
}

pub struct AudioMixer {
    registry: Mutex<BTreeMap<String, Arc<AudioLane>>>,
    ull_registry: Mutex<BTreeMap<String, Arc<UllRxHandle>>>,
    cmd_tx: Mutex<Producer<RenderCmd>>,
    render_state: Mutex<RenderState>,
    reverse_tx: Mutex<Producer<i16>>,
    reverse_rx: Mutex<Consumer<i16>>,
    reverse_clear_epoch: AtomicU64,
    reverse_seen_clear: AtomicU64,
    last_focused: Mutex<Option<String>>,
    controls: Arc<AudioControls>,
    submitted_frames: AtomicU64,
    submitted_nonzero_frames: AtomicU64,
}

impl AudioMixer {
    pub fn new(controls: Arc<AudioControls>) -> Self {
        let (cmd_tx, cmd_rx) = RingBuffer::new(LANE_CMD_CAPACITY);
        let (reverse_tx, reverse_rx) = RingBuffer::new(REVERSE_CAPACITY);
        Self {
            registry: Mutex::new(BTreeMap::new()),
            ull_registry: Mutex::new(BTreeMap::new()),
            cmd_tx: Mutex::new(cmd_tx),
            render_state: Mutex::new(RenderState {
                cmd_rx,
                lanes: Vec::with_capacity(16),
                ull_lanes: Vec::with_capacity(8),
                focused_stream: None,
            }),
            reverse_tx: Mutex::new(reverse_tx),
            reverse_rx: Mutex::new(reverse_rx),
            reverse_clear_epoch: AtomicU64::new(0),
            reverse_seen_clear: AtomicU64::new(0),
            last_focused: Mutex::new(None),
            controls,
            submitted_frames: AtomicU64::new(0),
            submitted_nonzero_frames: AtomicU64::new(0),
        }
    }

    pub fn drain_reverse_frame(&self, out: &mut [i16; 480]) -> bool {
        let Ok(mut rx) = self.reverse_rx.try_lock() else {
            return false;
        };
        let clear = self.reverse_clear_epoch.load(Ordering::Acquire);
        if self.reverse_seen_clear.swap(clear, Ordering::AcqRel) != clear {
            while rx.pop().is_ok() {}
            return false;
        }
        if rx.slots() < 480 {
            return false;
        }
        for sample in out.iter_mut() {
            *sample = rx.pop().unwrap_or(0);
        }
        true
    }

    pub fn reverse_len(&self) -> usize {
        self.reverse_rx
            .lock()
            .map(|rx| rx.slots())
            .unwrap_or(0)
    }

    pub fn clear_reverse(&self) {
        self.reverse_clear_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn add(
        &self,
        id: String,
        peer: &str,
        lifetime: PeerLifetime,
        stream: bool,
    ) -> Option<Arc<AudioLane>> {
        self.add_inner(id, peer, lifetime, stream, false)
    }

    pub fn add_ull_rx_lane(
        &self,
        id: String,
        peer: &str,
        lifetime: PeerLifetime,
        peer_rx_loss_pct: Arc<AtomicU8>,
        local_rx_loss_pct: Arc<AtomicU8>,
    ) -> Option<Arc<UllRxHandle>> {
        let decoder = OpusUllDecoder::new()?;
        let settings = self.controls.settings.lock().ok()?;
        let gain = settings.peer_gain(peer);
        drop(settings);
        let mut registry = self.ull_registry.lock().ok()?;
        if registry.len() >= 128 && !registry.contains_key(&id) {
            return None;
        }
        let (producer, consumer) = RingBuffer::new(ULL_RX_PACKET_CAPACITY);
        let handle = Arc::new(UllRxHandle {
            producer: Mutex::new(producer),
            active: AtomicBool::new(true),
            lifetime,
            peer: peer.into(),
            gain: AtomicU32::new(gain.to_bits()),
            peer_rx_loss_pct,
            local_rx_loss_pct,
            controls: self.controls.clone(),
        });
        let render_lane = RenderUllLane {
            id: id.clone(),
            peer: peer.into(),
            handle: handle.clone(),
            consumer,
            jitter: JitterRing::new(),
            decoder,
            last_codec: zabor_dsp::jitter::UllCodec::Opus,
            lpc: LpcExtrapolator::new(),
            was_plc: false,
            dtx_paused: false,
            last_voice_epoch: 0,
            last_voice_seq: None,
            fade_in_pos: 0,
            seen_playback_epoch: self.controls.playback_epoch.load(Ordering::Acquire),
            last_rx_at: None,
        };
        if let Ok(mut tx) = self.cmd_tx.lock() {
            let _ = tx.push(RenderCmd::AddUll(render_lane));
        }
        if let Some(previous) = registry.insert(id, handle.clone()) {
            previous.stop();
        }
        Some(handle)
    }

    pub fn remove_ull_rx_lane(&self, id: &str) {
        if let Ok(mut registry) = self.ull_registry.lock() {
            if let Some(handle) = registry.remove(id) {
                handle.stop();
            }
        }
    }

    fn add_inner(
        &self,
        id: String,
        peer: &str,
        lifetime: PeerLifetime,
        stream: bool,
        is_ull_lane: bool,
    ) -> Option<Arc<AudioLane>> {
        let settings = self.controls.settings.lock().ok()?;
        let gain = settings.peer_gain(peer);
        let master = (settings.output_volume / 100.0).clamp(0.0, 2.0);
        drop(settings);
        let mut registry = self.registry.lock().ok()?;
        if registry.len() >= 128 && !registry.contains_key(&id) {
            return None;
        }
        let (lane, consumer) = AudioLane::new(
            peer.into(),
            lifetime,
            stream,
            is_ull_lane,
            gain,
            master,
            self.controls.clone(),
        );
        let lane = Arc::new(lane);
        let render_lane = RenderLane {
            id: id.clone(),
            lane: lane.clone(),
            consumer,
            consumed_samples: 0,
            seen_playback_epoch: self.controls.playback_epoch.load(Ordering::Acquire),
        };
        if let Ok(mut tx) = self.cmd_tx.lock() {
            let _ = tx.push(RenderCmd::Add(render_lane));
        }
        if let Some(previous) = registry.insert(id, lane.clone()) {
            previous.stop();
        }
        Some(lane)
    }

    pub fn set_peer_ull_receiving(&self, peer: &str, active: bool) {
        if let Ok(registry) = self.registry.lock() {
            for lane in registry.values() {
                if !lane.stream && !lane.is_ull_lane && lane.peer == peer {
                    lane.set_ull_receiving(active);
                }
            }
        }
    }

    pub fn remove(&self, id: &str) {
        if let Ok(mut registry) = self.registry.lock() {
            if let Some(lane) = registry.remove(id) {
                lane.stop();
            }
        }
    }

    pub fn remove_lane(&self, id: &str, expected: &Arc<AudioLane>) {
        if let Ok(mut registry) = self.registry.lock() {
            if registry
                .get(id)
                .is_some_and(|lane| Arc::ptr_eq(lane, expected))
            {
                if let Some(lane) = registry.remove(id) {
                    lane.stop();
                }
            }
        }
        expected.stop();
    }

    pub fn focus(&self, peer: Option<String>) {
        let changed = if let Ok(mut last) = self.last_focused.lock() {
            if *last != peer {
                *last = peer.clone();
                true
            } else {
                false
            }
        } else {
            false
        };
        if changed {
            if let Ok(registry) = self.registry.lock() {
                for lane in registry.values() {
                    if lane.stream {
                        lane.clear_to_samples
                            .store(lane.pushed_samples.load(Ordering::Acquire), Ordering::Release);
                    }
                }
            }
        }
        if let Ok(mut tx) = self.cmd_tx.lock() {
            let _ = tx.push(RenderCmd::Focus(peer));
        }
    }

    pub fn update_gains(&self, settings: &AudioSettings) {
        if let Ok(registry) = self.registry.lock() {
            for lane in registry.values() {
                lane.gain
                    .store(settings.peer_gain(&lane.peer).to_bits(), Ordering::Release);
                lane.stream_master_gain.store(
                    (settings.output_volume / 100.0).clamp(0.0, 2.0).to_bits(),
                    Ordering::Release,
                );
            }
        }
        if let Ok(ull_registry) = self.ull_registry.lock() {
            for lane in ull_registry.values() {
                lane.gain
                    .store(settings.peer_gain(&lane.peer).to_bits(), Ordering::Release);
            }
        }
    }

    pub fn render(&self, stereo: &mut [f32]) {
        self.render_pcm(stereo);
        self.played(stereo);
    }

    pub fn render_pcm(&self, stereo: &mut [f32]) {
        self.mix_pcm(stereo);
        limit_stereo(stereo);
    }

    pub(crate) fn mix_pcm(&self, stereo: &mut [f32]) {
        stereo.fill(0.0);
        let epoch = self.controls.playback_epoch.load(Ordering::Acquire);
        let muted = self.controls.effectively_deafened();
        if let Ok(mut state) = self.render_state.try_lock() {
            while let Ok(cmd) = state.cmd_rx.pop() {
                match cmd {
                    RenderCmd::Add(entry) => {
                        state.lanes.retain(|existing| existing.id != entry.id);
                        state.lanes.push(entry);
                    }
                    RenderCmd::AddUll(entry) => {
                        state.ull_lanes.retain(|existing| existing.id != entry.id);
                        state.ull_lanes.push(entry);
                    }
                    RenderCmd::Focus(peer) => {
                        state.focused_stream = peer;
                    }
                }
            }
            let focused = state.focused_stream.clone();
            state.lanes.retain(|entry| entry.lane.is_active());
            state.ull_lanes.retain(|entry| entry.handle.is_active());
            let now = Instant::now();
            let mut max_voice_queue_samples = 0usize;
            let mut max_jitter_buffered_samples = 0usize;
            let mut active_voice_lanes = 0u32;
            let mut any_ull_rx_active = false;
            let total_frames = stereo.len() / 2;
            let RenderState {
                lanes, ull_lanes, ..
            } = &mut *state;
            for ull in ull_lanes.iter_mut() {
                if ull.seen_playback_epoch != epoch {
                    ull.seen_playback_epoch = epoch;
                    while ull.consumer.pop().is_ok() {}
                    ull.jitter.reset();
                    ull.lpc.reset();
                    ull.was_plc = false;
                    ull.dtx_paused = false;
                    ull.last_voice_epoch = 0;
                    ull.last_voice_seq = None;
                    ull.fade_in_pos = 0;
                    ull.last_rx_at = None;
                }
                let mut pcm = [0.0_f32; 480];
                let mut prev_pcm = [0.0_f32; 480];
                let mut got_packet = false;
                while let Ok(pkt) = ull.consumer.pop() {
                    if pkt.header.dtx_silence {
                        let stale = ull.last_voice_seq.is_some_and(|last_seq| {
                            (ull.last_voice_epoch != 0
                                && pkt.header.capture_epoch != ull.last_voice_epoch)
                                || (pkt.header.seq.wrapping_sub(last_seq.wrapping_add(1)) as i16)
                                    < 0
                        });
                        if !stale {
                            ull.dtx_paused = true;
                        }
                        continue;
                    }
                    ull.dtx_paused = false;
                    if ull.last_voice_epoch != pkt.header.capture_epoch {
                        ull.last_voice_epoch = pkt.header.capture_epoch;
                        ull.last_voice_seq = Some(pkt.header.seq);
                    } else {
                        let newer = ull.last_voice_seq.is_none_or(|prev| {
                            (pkt.header.seq.wrapping_sub(prev) as i16) >= 0
                        });
                        if newer {
                            ull.last_voice_seq = Some(pkt.header.seq);
                        }
                    }
                    let frame_len = pkt.header.cadence.samples_48k().min(480);
                    let decode_started = Instant::now();
                    let decoded_len = match pkt.header.codec {
                        zabor_dsp::jitter::UllCodec::Adpcm => {
                            let block_len = zabor_dsp::adpcm::AdpcmEncoder::encoded_len(frame_len);
                            if pkt.header.has_redundant_prev
                                && pkt.payload_len >= block_len.saturating_mul(2)
                                && ull.jitter.needs_previous_seq(&pkt.header)
                            {
                                if let Some(prev_n) = zabor_dsp::adpcm::decode_adpcm_block(
                                    &pkt.payload[block_len..block_len * 2],
                                    frame_len,
                                    &mut prev_pcm[..frame_len],
                                ) {
                                    if ull.jitter.push_recovered_previous(
                                        pkt.header.seq.wrapping_sub(1),
                                        &prev_pcm[..prev_n],
                                    ) {
                                        self.controls
                                            .diagnostics_ull_rx_fec_recovered
                                            .fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            }
                            if pkt.payload_len >= block_len {
                                zabor_dsp::adpcm::decode_adpcm_block(
                                    &pkt.payload[..block_len],
                                    frame_len,
                                    &mut pcm[..frame_len],
                                )
                            } else {
                                None
                            }
                        }
                        zabor_dsp::jitter::UllCodec::Opus => ull.decoder.decode(
                            &pkt.payload[..pkt.payload_len],
                            frame_len,
                            &mut pcm[..frame_len],
                        ),
                    };
                    if let Some(decoded_len) = decoded_len {
                        ull.last_codec = pkt.header.codec;
                        let decode_us = decode_started
                            .elapsed()
                            .as_micros()
                            .min(u128::from(u32::MAX)) as u32;
                        ull.jitter
                            .push_packet(&pkt.header, &pcm[..decoded_len], pkt.arrival_us);
                        let loss = ull.jitter.reported_loss_pct();
                        let target_ms = ull.jitter.target_delay_ms();
                        ull.handle.local_rx_loss_pct.store(loss, Ordering::Release);
                        self.controls
                            .diagnostics_ull_rx_packets
                            .fetch_add(1, Ordering::Relaxed);
                        self.controls
                            .diagnostics_ull_rx_decode_us
                            .store(decode_us, Ordering::Release);
                        self.controls
                            .diagnostics_local_rx_loss_pct
                            .store(loss, Ordering::Release);
                        self.controls
                            .diagnostics_jitter_target_ms_x10
                            .store((target_ms * 10.0).round() as u32, Ordering::Release);
                        got_packet = true;
                    }
                }
                if got_packet {
                    ull.last_rx_at = Some(now);
                }
                if ull.dtx_paused && ull.jitter.buffered_samples() == 0 {
                    ull.jitter.reset();
                    ull.lpc.reset();
                    ull.was_plc = false;
                    ull.last_voice_epoch = 0;
                    ull.last_voice_seq = None;
                    ull.fade_in_pos = 0;
                    ull.last_rx_at = None;
                    continue;
                }
                let ull_active = ull
                    .last_rx_at
                    .is_some_and(|t| now.saturating_duration_since(t) < ULL_RX_WATCHDOG);
                if !ull_active {
                    if ull.jitter.buffered_samples() > 0 {
                        ull.jitter.reset();
                    }
                    ull.lpc.reset();
                    ull.was_plc = false;
                    ull.dtx_paused = false;
                    ull.last_voice_epoch = 0;
                    ull.last_voice_seq = None;
                    ull.fade_in_pos = 0;
                    continue;
                }
                any_ull_rx_active = true;
                if muted {
                    ull.jitter.reset();
                    ull.lpc.reset();
                    ull.was_plc = false;
                    ull.dtx_paused = false;
                    ull.last_voice_epoch = 0;
                    ull.last_voice_seq = None;
                    ull.fade_in_pos = 0;
                    continue;
                }
                active_voice_lanes = active_voice_lanes.saturating_add(1);
                let gain = f32::from_bits(ull.handle.gain.load(Ordering::Acquire));
                let mut offset = 0usize;
                let mut out_chunk = [0.0_f32; 480];
                let mut plc_chunk = [0.0_f32; 480];
                while offset < total_frames {
                    let take = (total_frames - offset).min(480);
                    match ull.jitter.pop_into(&mut out_chunk[..take]) {
                        PopAction::Samples(n) if n > 0 => {
                            if ull.was_plc {
                                ull.lpc.apply_recovery_crossfade(&mut out_chunk[..n]);
                                ull.was_plc = false;
                            }
                            ull.lpc.push_clean(&out_chunk[..n]);
                            const ULL_LANE_FADE_IN: usize = 240;
                            let frames_slice = &mut stereo[offset * 2..(offset + n) * 2];
                            for (frame, &sample) in
                                frames_slice.as_chunks_mut::<2>().0.iter_mut().zip(&out_chunk[..n])
                            {
                                let ramp = if ull.fade_in_pos < ULL_LANE_FADE_IN {
                                    let t = ull.fade_in_pos as f32 / ULL_LANE_FADE_IN as f32;
                                    ull.fade_in_pos += 1;
                                    0.5 * (1.0 - (std::f32::consts::PI * t).cos())
                                } else {
                                    1.0
                                };
                                let s = sample * gain * ramp;
                                frame[0] += s;
                                frame[1] += s;
                            }
                            offset += n;
                        }
                        PopAction::Plc {
                            samples,
                            gain: plc_gain,
                        } => {
                            if ull.dtx_paused {
                                ull.jitter.reset();
                                ull.lpc.reset();
                                ull.was_plc = false;
                                ull.last_voice_epoch = 0;
                                ull.last_voice_seq = None;
                                ull.fade_in_pos = 0;
                                ull.last_rx_at = None;
                                break;
                            }
                            ull.was_plc = true;
                            self.controls
                                .diagnostics_ull_rx_plc_frames
                                .fetch_add(1, Ordering::Relaxed);
                            let n = samples.min(take);
                            let decoded_plc = if ull.last_codec == zabor_dsp::jitter::UllCodec::Opus
                                && matches!(n, 120 | 240 | 480)
                            {
                                ull.decoder.decode_plc(n, &mut plc_chunk[..n])
                            } else if n > 0 {
                                ull.lpc.synthesize(&mut plc_chunk[..n], 1.0);
                                Some(n)
                            } else {
                                None
                            };
                            if let Some(decoded_plc) = decoded_plc {
                                let frames_slice =
                                    &mut stereo[offset * 2..(offset + decoded_plc) * 2];
                                let total_gain = gain * plc_gain;
                                for (frame, &sample) in frames_slice
                                    .as_chunks_mut::<2>()
                                    .0
                                    .iter_mut()
                                    .zip(&plc_chunk[..decoded_plc])
                                {
                                    let s = sample * total_gain;
                                    frame[0] += s;
                                    frame[1] += s;
                                }
                                offset += decoded_plc.max(n).max(1);
                            } else {
                                offset += n.max(1);
                            }
                        }
                        PopAction::Silence(n) => {
                            offset += n.min(take).max(1);
                        }
                        _ => {
                            offset += take;
                        }
                    }
                }
                max_jitter_buffered_samples =
                    max_jitter_buffered_samples.max(ull.jitter.buffered_samples());
            }
            for entry in lanes.iter_mut() {
                let clear_to = entry.lane.clear_to_samples.load(Ordering::Acquire);
                if clear_to > entry.consumed_samples {
                    let drop_n = (clear_to - entry.consumed_samples) as usize;
                    entry.consumed_samples += drain_ring_f32(&mut entry.consumer, drop_n) as u64;
                }
                if entry.seen_playback_epoch != epoch {
                    entry.seen_playback_epoch = epoch;
                    let avail = entry.consumer.slots();
                    if avail > 0 {
                        entry.consumed_samples += drain_ring_f32(&mut entry.consumer, avail) as u64;
                    }
                }
                let suppressed_by_ull = !entry.lane.stream
                    && !entry.lane.is_ull_lane
                    && (entry.lane.ull_receiving.load(Ordering::Acquire)
                        || ull_lanes.iter().any(|u| {
                            u.peer == entry.lane.peer
                                && u.last_rx_at.is_some_and(|t| {
                                    now.saturating_duration_since(t) < ULL_RX_WATCHDOG
                                })
                        }));
                let audible = !muted
                    && !suppressed_by_ull
                    && (!entry.lane.stream || focused.as_deref() == Some(entry.lane.peer.as_str()));
                if !audible || !entry.lane.is_active() {
                    let avail = entry.consumer.slots();
                    if avail > 0 {
                        entry.consumed_samples += drain_ring_f32(&mut entry.consumer, avail) as u64;
                    }
                    continue;
                }
                if !entry.lane.stream {
                    active_voice_lanes = active_voice_lanes.saturating_add(1);
                    let limit = entry.lane.voice_queue_limit().max(stereo.len() / 2);
                    let avail = entry.consumer.slots();
                    if avail > limit {
                        entry.consumed_samples += drain_ring_f32(&mut entry.consumer, avail - limit) as u64;
                    }
                }
                let gain = if entry.lane.stream && entry.lane.stream_volume_set.load(Ordering::Acquire) {
                    f32::from_bits(entry.lane.stream_gain.load(Ordering::Acquire))
                        * f32::from_bits(entry.lane.stream_master_gain.load(Ordering::Acquire))
                } else {
                    f32::from_bits(entry.lane.gain.load(Ordering::Acquire))
                };
                let needed = stereo.len() / 2 * if entry.lane.stream { 2 } else { 1 };
                let consumed = entry.consumer.slots().min(needed);
                for frame in stereo.as_chunks_mut::<2>().0 {
                    let sample = match entry.consumer.pop() {
                        Ok(v) => {
                            entry.consumed_samples += 1;
                            v * gain
                        }
                        Err(_) => 0.0,
                    };
                    frame[0] += sample;
                    frame[1] += if entry.lane.stream {
                        match entry.consumer.pop() {
                            Ok(v) => {
                                entry.consumed_samples += 1;
                                v * gain
                            }
                            Err(_) => 0.0,
                        }
                    } else {
                        sample
                    };
                }
                if !entry.lane.stream {
                    max_voice_queue_samples = max_voice_queue_samples.max(entry.consumer.slots());
                }
                count(&entry.lane.mixed_samples, consumed);
            }
            self.controls
                .diagnostics_ull_rx_active
                .store(any_ull_rx_active, Ordering::Release);
            self.controls
                .diagnostics_jitter_buffered_samples
                .store(max_jitter_buffered_samples.min(u32::MAX as usize) as u32, Ordering::Release);
            self.controls
                .diagnostics_mixer_queue_samples
                .store(max_voice_queue_samples.min(u32::MAX as usize) as u32, Ordering::Release);
            self.controls
                .diagnostics_active_voice_lanes
                .store(active_voice_lanes, Ordering::Release);
        }
        if self.controls.effectively_deafened()
            || self.controls.playback_epoch.load(Ordering::Acquire) != epoch
        {
            stereo.fill(0.0);
        }
    }

    pub fn played(&self, stereo: &[f32]) {
        if let Ok(mut tx) = self.reverse_tx.try_lock() {
            let frames = stereo.as_chunks::<2>().0;
            let start = frames.len().saturating_sub(REVERSE_CAPACITY);
            for frame in &frames[start..] {
                let sample = ((frame[0] + frame[1]) * 0.5 * 32767.0).clamp(-32768.0, 32767.0) as i16;
                let _ = tx.push(sample);
            }
        }
    }

    pub(crate) fn device_submitted(&self, stereo: &[f32]) {
        let frames = stereo.as_chunks::<2>().0;
        count(&self.submitted_frames, frames.len());
        count(
            &self.submitted_nonzero_frames,
            frames
                .iter()
                .filter(|frame| {
                    frame
                        .iter()
                        .any(|sample| sample.is_finite() && *sample != 0.0)
                })
                .count(),
        );
    }

    pub(crate) fn output_evidence(&self) -> AudioOutputEvidence {
        let submitted_nonzero_frames = self.submitted_nonzero_frames.load(Ordering::Acquire);
        AudioOutputEvidence {
            submitted_frames: self.submitted_frames.load(Ordering::Acquire),
            submitted_nonzero_frames,
        }
    }

    pub fn restart_output(&self) {
        self.controls.playback_epoch.fetch_add(1, Ordering::AcqRel);
        self.controls.capture_restarting();
        self.controls.render_delay_ms.store(0, Ordering::Release);
        self.reverse_clear_epoch.fetch_add(1, Ordering::AcqRel);
    }

    pub fn clear(&self) {
        if let Ok(mut registry) = self.registry.lock() {
            for lane in registry.values() {
                lane.stop();
            }
            registry.clear();
        }
        if let Ok(mut ull_registry) = self.ull_registry.lock() {
            for lane in ull_registry.values() {
                lane.stop();
            }
            ull_registry.clear();
        }
        self.reverse_clear_epoch.fetch_add(1, Ordering::AcqRel);
    }
}

impl Drop for AudioMixer {
    fn drop(&mut self) {
        if let Ok(registry) = self.registry.lock() {
            for lane in registry.values() {
                lane.stop();
            }
        }
        if let Ok(ull_registry) = self.ull_registry.lock() {
            for lane in ull_registry.values() {
                lane.stop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zabor_dsp::adpcm::AdpcmEncoder;
    use zabor_dsp::jitter::{FrameCadence, UllCodec, ULTRA_VOICE_VERSION};

    #[test]
    fn partial_ull_render_block_conceals_tail_with_lpc_instead_of_silence() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = AudioMixer::new(controls.clone());
        let (mut eng, _ev) = crate::media::MediaEngine::new_data_only("local".into());
        eng.authorize_peers(vec!["peer".into()]);
        let lifetime = crate::media::PeerLifetime::test_alive();
        let peer_loss = Arc::new(AtomicU8::new(0));
        let local_loss = Arc::new(AtomicU8::new(0));
        let handle = mixer
            .add_ull_rx_lane("ull:peer".into(), "peer", lifetime, peer_loss, local_loss)
            .unwrap();

        let mut enc = AdpcmEncoder::new();
        let mut buf = [0u8; 64];
        for seq in 0..8u16 {
            let pcm: Vec<f32> = (0..96)
                .map(|i| {
                    let t = (usize::from(seq) * 96 + i) as f32 / 48_000.0;
                    0.35 * (std::f32::consts::TAU * 180.0 * t).sin()
                })
                .collect();
            let len = enc.encode_block(&pcm, &mut buf).unwrap();
            let hdr = UltraVoiceHeader {
                version: ULTRA_VOICE_VERSION,
                cadence: FrameCadence::Ms2,
                dtx_silence: false,
                codec: UllCodec::Adpcm,
                has_redundant_prev: false,
                cap_adpcm: true,
                seq,
                capture_epoch: 1,
                timestamp_samples: u32::from(seq) * 96,
                rx_loss_pct: 0,
            };
            handle.push_packet(hdr, &buf[..len], u64::from(seq) * 2_000);
        }

        let mut out = [0.0_f32; 480 * 2];
        mixer.render_pcm(&mut out);
        assert_eq!(controls.diagnostics_ull_rx_packets.load(Ordering::Acquire), 8);

        let mut out_partial = [0.0_f32; 480 * 2];
        mixer.render_pcm(&mut out_partial);
        assert!(controls.diagnostics_ull_rx_plc_frames.load(Ordering::Acquire) >= 1);
        let tail_energy: f32 = out_partial[280 * 2..460 * 2]
            .iter()
            .map(|s| s * s)
            .sum();
        assert!(
            tail_energy > 1e-4,
            "partial block tail must be filled by LPC concealment, not zeros: {tail_energy}"
        );
    }

    #[test]
    fn ull_dtx_pause_drains_cleanly_without_false_plc() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = AudioMixer::new(controls.clone());
        let (mut eng, _ev) = crate::media::MediaEngine::new_data_only("local".into());
        eng.authorize_peers(vec!["peer".into()]);
        let lifetime = crate::media::PeerLifetime::test_alive();
        let peer_loss = Arc::new(AtomicU8::new(0));
        let local_loss = Arc::new(AtomicU8::new(0));
        let handle = mixer
            .add_ull_rx_lane("ull:peer".into(), "peer", lifetime, peer_loss, local_loss)
            .unwrap();

        let mut enc = AdpcmEncoder::new();
        let mut buf = [0u8; 64];
        for seq in 0..8u16 {
            let pcm: Vec<f32> = (0..96)
                .map(|i| {
                    let t = (usize::from(seq) * 96 + i) as f32 / 48_000.0;
                    0.35 * (std::f32::consts::TAU * 180.0 * t).sin()
                })
                .collect();
            let len = enc.encode_block(&pcm, &mut buf).unwrap();
            let hdr = UltraVoiceHeader {
                version: ULTRA_VOICE_VERSION,
                cadence: FrameCadence::Ms2,
                dtx_silence: false,
                codec: UllCodec::Adpcm,
                has_redundant_prev: false,
                cap_adpcm: true,
                seq,
                capture_epoch: 1,
                timestamp_samples: u32::from(seq) * 96,
                rx_loss_pct: 0,
            };
            handle.push_packet(hdr, &buf[..len], u64::from(seq) * 2_000);
        }
        handle.push_dtx(UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2,
            dtx_silence: true,
            codec: UllCodec::Adpcm,
            has_redundant_prev: false,
            cap_adpcm: true,
            seq: 8,
            capture_epoch: 1,
            timestamp_samples: 8 * 96,
            rx_loss_pct: 0,
        });

        let mut out = [0.0_f32; 480 * 2];
        mixer.render_pcm(&mut out);
        mixer.render_pcm(&mut out);
        mixer.render_pcm(&mut out);
        assert_eq!(controls.diagnostics_ull_rx_packets.load(Ordering::Acquire), 8);
        assert_eq!(controls.diagnostics_ull_rx_plc_frames.load(Ordering::Acquire), 0);
    }

    #[test]
    fn reordered_stale_dtx_pause_does_not_wipe_new_speech() {
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        let mixer = AudioMixer::new(controls.clone());
        let (mut eng, _ev) = crate::media::MediaEngine::new_data_only("local".into());
        eng.authorize_peers(vec!["peer".into()]);
        let lifetime = crate::media::PeerLifetime::test_alive();
        let peer_loss = Arc::new(AtomicU8::new(0));
        let local_loss = Arc::new(AtomicU8::new(0));
        let handle = mixer
            .add_ull_rx_lane("ull:peer".into(), "peer", lifetime, peer_loss, local_loss)
            .unwrap();

        let mut enc = AdpcmEncoder::new();
        let mut buf = [0u8; 64];
        for seq in 0..6u16 {
            let pcm: Vec<f32> = (0..96)
                .map(|i| {
                    let t = (usize::from(seq) * 96 + i) as f32 / 48_000.0;
                    0.35 * (std::f32::consts::TAU * 220.0 * t).sin()
                })
                .collect();
            let len = enc.encode_block(&pcm, &mut buf).unwrap();
            handle.push_packet(
                UltraVoiceHeader {
                    version: ULTRA_VOICE_VERSION,
                    cadence: FrameCadence::Ms2,
                    dtx_silence: false,
                    codec: UllCodec::Adpcm,
                    has_redundant_prev: false,
                    cap_adpcm: true,
                    seq,
                    capture_epoch: 1,
                    timestamp_samples: u32::from(seq) * 96,
                    rx_loss_pct: 0,
                },
                &buf[..len],
                u64::from(seq) * 2_000,
            );
        }
        handle.push_dtx(UltraVoiceHeader {
            version: ULTRA_VOICE_VERSION,
            cadence: FrameCadence::Ms2,
            dtx_silence: true,
            codec: UllCodec::Adpcm,
            has_redundant_prev: false,
            cap_adpcm: true,
            seq: 2,
            capture_epoch: 1,
            timestamp_samples: 2 * 96,
            rx_loss_pct: 0,
        });

        let mut out = [0.0_f32; 480 * 2];
        mixer.render_pcm(&mut out);
        let energy: f32 = out.iter().map(|s| s * s).sum();
        assert!(energy > 1e-3, "first render must play speech, energy={energy}");
        let mut out2 = [0.0_f32; 480 * 2];
        mixer.render_pcm(&mut out2);
        let mut out3 = [0.0_f32; 480 * 2];
        mixer.render_pcm(&mut out3);
        assert!(
            controls.diagnostics_ull_rx_active.load(Ordering::Acquire),
            "stale reordered DTX must not deactivate ULL RX lane"
        );
    }
}
