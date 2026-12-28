pub const MAX_JS_SAFE_INTEGER: u64 = (1_u64 << 53) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SessionEpoch(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureEpoch(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceEpoch(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EpochError {
    OutsideJavaScriptRange,
    Exhausted,
}

impl SessionEpoch {
    pub fn new(value: u64) -> Result<Self, EpochError> {
        if value > MAX_JS_SAFE_INTEGER {
            return Err(EpochError::OutsideJavaScriptRange);
        }
        Ok(Self(value))
    }

    pub fn value(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Result<Self, EpochError> {
        if self.0 == MAX_JS_SAFE_INTEGER {
            return Err(EpochError::Exhausted);
        }
        Ok(Self(self.0 + 1))
    }

    pub fn accepts(self, completion: Self) -> bool {
        self == completion
    }
}

impl CaptureEpoch {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

impl DeviceEpoch {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }

    pub fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DenoiserKind {
    #[default]
    RnnoiseV02,
    DeepFilterNet3,
    DeepFilterNet3Ll,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HqProfileConfig {
    pub denoiser: DenoiserKind,
    pub suppression_strength: f32,
    pub expander_enabled: bool,
    pub speech_analyzer: bool,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub manual_threshold_db: Option<f32>,
}

impl Default for HqProfileConfig {
    fn default() -> Self {
        Self {
            denoiser: DenoiserKind::RnnoiseV02,
            suppression_strength: 15.0,
            expander_enabled: true,
            speech_analyzer: true,
            echo_cancellation: false,
            auto_gain: true,
            manual_threshold_db: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VoiceProfile {
    HighQuality(HqProfileConfig),
    UltraLowLatencyFixed,
}

impl VoiceProfile {
    pub const fn is_ultra_low_latency(self) -> bool {
        matches!(self, Self::UltraLowLatencyFixed)
    }

    pub const fn echo_cancellation_enabled(self) -> bool {
        match self {
            Self::HighQuality(cfg) => cfg.echo_cancellation,
            Self::UltraLowLatencyFixed => false,
        }
    }

    pub const fn denoiser_enabled(self) -> bool {
        match self {
            Self::HighQuality(cfg) => cfg.expander_enabled,
            Self::UltraLowLatencyFixed => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioFormatSpec {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub is_float: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TransportMode {
    DataChannelAdpcm2ms,
    UdpAdpcm2ms,
    DataChannel2_5ms,
    DataChannel5ms,
    DataChannel10ms,
    #[default]
    Rtp10ms,
}

impl TransportMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DataChannelAdpcm2ms => "dc-adpcm-2ms",
            Self::UdpAdpcm2ms => "udp-adpcm-2ms",
            Self::DataChannel2_5ms => "dc-2.5ms",
            Self::DataChannel5ms => "dc-5ms",
            Self::DataChannel10ms => "dc-10ms",
            Self::Rtp10ms => "rtp-10ms",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AudioPipelineDiagnostics {
    pub active_profile_ull: bool,
    pub denoiser_name: &'static str,
    pub transport_mode: TransportMode,
    pub aec_enabled: bool,
    pub muted: bool,
    pub deafened: bool,
    pub ull_tx_active: bool,
    pub ull_rx_active: bool,
    pub capture_category: &'static str,
    pub capture_period_ms: f32,
    pub capture_min_period_ms: f32,
    pub capture_quantum_ms: f32,
    pub capture_sample_rate: u32,
    pub capture_resampling: bool,
    pub capture_raw: bool,
    pub capture_mmcss: bool,
    pub capture_discontinuities: u64,
    pub capture_overruns: u64,
    pub dsp_queue_wait_us: u32,
    pub dsp_algo_delay_ms: f32,
    pub denoiser_p50_us: u32,
    pub denoiser_p99_us: u32,
    pub denoiser_last_us: u32,
    pub denoiser_max_us: u32,
    pub cpu_fallback_count: u64,
    pub ull_tx_frame_ms: f32,
    pub ull_tx_encode_us: u32,
    pub ull_tx_queue_ms: f32,
    pub ull_tx_buffered_bytes: u64,
    pub ull_tx_packets_sent: u64,
    pub ull_tx_packets_dropped: u64,
    pub ull_rx_packets: u64,
    pub ull_rx_plc_frames: u64,
    pub ull_rx_fec_recovered: u64,
    pub ull_rx_decode_us: u32,
    pub ull_p2p_rtt_ms: f32,
    pub ull_p2p_jitter_ms: f32,
    pub ull_route_kind: &'static str,
    pub peer_loss_pct: u8,
    pub local_rx_loss_pct: u8,
    pub jitter_target_ms: f32,
    pub jitter_buffered_ms: f32,
    pub mixer_queue_ms: f32,
    pub active_voice_lanes: u32,
    pub render_category: &'static str,
    pub wasapi_period_ms: f32,
    pub render_min_period_ms: f32,
    pub render_padding_ms: f32,
    pub render_late_write_ms: f32,
    pub render_delay_ms: u32,
    pub render_sample_rate: u32,
    pub render_resampling: bool,
    pub raw_enabled: bool,
    pub mmcss_active: bool,
    pub underrun_count: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_completion_does_not_match_after_stop_or_restart() {
        let original = SessionEpoch::new(0).unwrap();
        let stopped = original.next().unwrap();
        let restarted = stopped.next().unwrap();
        assert!(!restarted.accepts(original));
        assert!(!restarted.accepts(stopped));
        assert!(restarted.accepts(restarted));
    }

    #[test]
    fn js_integer_boundary_never_wraps_or_loses_precision() {
        let last = SessionEpoch::new(MAX_JS_SAFE_INTEGER).unwrap();
        assert_eq!(last.value(), MAX_JS_SAFE_INTEGER);
        assert_eq!(last.next(), Err(EpochError::Exhausted));
        assert_eq!(
            SessionEpoch::new(MAX_JS_SAFE_INTEGER + 1),
            Err(EpochError::OutsideJavaScriptRange)
        );
    }

    #[test]
    fn voice_profile_ull_disables_hq_flags_and_epochs_advance() {
        let ull = VoiceProfile::UltraLowLatencyFixed;
        assert!(ull.is_ultra_low_latency());
        assert!(!ull.echo_cancellation_enabled());
        assert!(!ull.denoiser_enabled());
        let hq = VoiceProfile::HighQuality(HqProfileConfig {
            echo_cancellation: true,
            ..HqProfileConfig::default()
        });
        assert!(!hq.is_ultra_low_latency());
        assert!(hq.echo_cancellation_enabled());
        assert_eq!(CaptureEpoch::new(3).next().value(), 4);
        assert_eq!(DeviceEpoch::new(9).next().value(), 10);
        assert_eq!(TransportMode::DataChannel2_5ms.as_str(), "dc-2.5ms");
    }
}
