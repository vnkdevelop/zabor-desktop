# Native Rust Voice Pipeline: Speech Enhancement & Ultra-Low Latency Mode

*   **Author:** vnkdevelop
*   **Status:** Ready for Review
*   **Date:** 2026-12-13

--------------------------------------------------------------------------------

## Overview

This design restructures the native Rust voice pipeline across `zabor-dsp`, `zabor-native`, `zabor-desktop-platform`, and vendored `webrtc-sys-0.3.53` around two explicit operating modes and an offline audio evaluation harness:

1. **High-Quality Voice Mode:** Eliminates speech clipping on whispers, unvoiced consonants, word onsets, and tails; suppresses 50/60 Hz hum, steady room/fan noise, and non-speech bursts; removes the forced 240+ ms lookahead buffer in `SmartGate`; and isolates neural inference from real-time Windows WASAPI audio threads.
2. **Ultra-Low Latency (ULL) Mode:** Delivers minimal mouth-to-ear latency for headset calls without stealing audio devices from games or browsers. It pairs zero-lookahead minimum-phase IIR filtering with non-exclusive WASAPI Shared Low-Latency (`IAudioClient3` + best-effort `RAW` + MMCSS `"Pro Audio"`), lock-free SPSC queues, and sub-10 ms (2.5 / 5 ms) CELT-only Opus framing over an unordered `RTCDataChannel` while preserving TURN `relay_only` IP privacy and DTLS encryption.
3. **Offline WAV A/B Evaluation Harness:** Compiles the exact production `zabor-dsp` processing chain into a fast CLI binary so real user voice recordings and stress fixtures can be processed into delay-aligned, loudness-matched A/B outputs and removed-noise residual tracks for direct listening and automated timing/quality checks before shipping runtime changes.

Parity with the legacy Electron/WASM client and wire compatibility with pre-hybrid clients are explicitly dropped.

## The Problem

The current native Rust audio stack (`zabor-native`) suffers from three structural failure modes:

1. **Speech artifacts and excessive delay in High-Quality Voice Mode:**
   * `SmartGate` (`smart_gate.rs`) adds 240 ms of retroactive lookahead (`delay = 24` frames) plus 20 ms `output_delay` and denoiser frame latency (20–30 ms), holding live calls at 260–290+ ms before network transit.
   * Whispers and unvoiced consonants (`/s/`, `/f/`, `/sh/`, `/t/`, `/k/`) fail `VoicingEstimator`'s periodicity test, forcing Silero VAD thresholds up to `0.84–0.94` (`attack >= 2`, `window_rms >= 2.2 * noise_high`) and muting soft speech.
   * Sharp word onsets (`/p/`, `/t/`, `/k/`) trigger `transient_candidate` (blocking gate open for 50 ms), `veto_latched` cuts word tails, `Silero::infer` scales input by `6.5x` (+16.26 dB) with soft-clipping above `0.65`, and pre-model `engine_gain` (up to `31.62x`) modulates the denoiser's recurrent state across overlapping STFT frames.
   * Meanwhile, `TonalSuppressor` (8192-pt FFT) starves when noisy frames reset adaptation, overlaps male/low-female speech fundamentals (`50–300 Hz`), and resets on every unmute; `Engine::Rnnoise` ignores `suppression_strength`; and post-model `VoiceShaper` + `alc_gain` (up to `5x`) boost high-frequency residual noise.

2. **Real-time capture/render glitches and blind diagnostics:**
   * `zabor-capture` (`audio_device.rs`) executes `AudioProcessingModule` (AEC), `TonalSuppressor`, `DeepFilterNet3` (`tract-core`), `Silero` (`ort`), 500 ms COM endpoint scans, and `VecDeque` reallocations directly on the OS capture thread. CPU spikes during games overflow WASAPI (`queue.len() > bytes * 6`), forcing `MicProcessor::reset()` mid-word, or permanently mute the microphone via `processor_failed = true`.
   * `AudioMixer::mix_pcm` (`audio_mix.rs`) calls `try_lock()` on `Mutex<BTreeMap>` and `Mutex<VecDeque<f32>>` inside the WASAPI render callback, silently dropping peer audio on lock contention.
   * `RotatingLogger` (`logger.rs`) is unwired outside unit tests, and silent WASAPI fallbacks (`fallback_endpoint`) plus `AudioRtpEvidence`'s 512-entry stats cap hide actual latency and failure causes.

3. **Artificial latency floor in Ultra-Low Latency (ULL) Mode:**
   * `ultra_low_latency` today only disables `SmartGate` and AEC (replacing soft peak limiting with hard `.clamp(-1.0, 1.0)` while still running dead `webrtc-vad` calls) and restarts WASAPI endpoints.
   * `audio_device.rs` rejects `IAudioClient3` low-period streams whenever a device's native `mix_format` is not 48 kHz f32 (because `IAudioClient3` forbids `AUTOCONVERTPCM`), drops the negotiated `period` on capture, hardcodes 480-sample (10 ms) `drain_capture` blocks, omits `StreamOption::Raw` and MMCSS `"Pro Audio"`, and pads render to `2 * period`.
   * On the transport/receive path, prebuilt `webrtc.lib` (`webrtc-a545de4`) enforces 10 ms framing across `AudioFrame`, `AudioEncoder`, `NetEq`, and `NativeAudioSource`. `ZeroPlayoutDelayFieldTrials` (`peer_connection_factory.cpp`) only applies to video, leaving `SyntheticAudioDevice` (10 ms `Priority::NORMAL` timer), `NativeAudioStream` (40 ms queue + `Vec<i16>` allocations), Tokio task hops, `AudioLane` (`Mutex<VecDeque>`, >= 20 ms), and untuned NetEq buffering adding 45–150+ ms on receive.

## Goals

* **Artifact-free High-Quality speech with low algorithmic delay:** Eliminate `SmartGate`'s 240+20 ms pre-roll/output buffers, transient plosive suppression, `veto_latched` tail chopping, and pre-denoiser `Silero * 6.5` / `engine_gain` pumping; keep total High-Quality algorithmic lookahead <= 30 ms (10–30 ms depending on the A/B-selected causal denoiser) while preserving whispers (`-35 dBFS`) and unvoiced consonants without audible background hum or steady noise.
* **Real-time safe audio I/O and bounded DSP compute:** Achieve zero mutex locks and zero heap allocations on WASAPI capture/render callbacks using `rtrb` SPSC rings; isolate heavy neural/AEC work onto a dedicated `"zabor-dsp"` worker thread (`<= 3 ms` p99 per 10 ms frame, `<= 150 MB` RSS, `<= 500 ms` cold init) with crossfaded causal fallback on transient deadline misses instead of resetting or muting the microphone.
* **Sub-10 ms framing and non-blocking Windows WASAPI for ULL:** Support non-exclusive `IAudioClient3` at native device `mix_format` (with boundary `rubato` resampling where needed), best-effort `StreamOption::Raw` (without `AudioCategory_Communications` game ducking or BT HFP downgrade), MMCSS `"Pro Audio"` via `zabor-desktop-platform`, zero-lookahead minimal-phase IIR conditioning (< 1 ms delay), and 2.5 / 5 ms CELT-Opus framing over an isolated unordered `RTCDataChannel` with adaptive `7–120 ms` drift-resampling jitter ring and automatic RTP fallback.
* **Strict privacy and security invariants:** Preserve `IceTransportsType::Relay` (`relay_only`) IP hiding and WebRTC DTLS encryption across all modes; keep local-only sanitized diagnostics (`RotatingLogger`) with zero raw PCM or peer IP leakage and zero external telemetry; keep `PRIVACY.md`, `CRYPTO-NOTICE.md`, `TERMS.md`, `THIRD-PARTY-NOTICES.md`, and `docs/chat-data-flow.md` synchronized.
* **Reproducible offline A/B verification:** Provide a `zabor-dsp` CLI harness running the exact compiled production DSP graphs on user voice files, outputting delay-aligned loudness-matched A/B WAVs, a removed-noise residual WAV, and JSON latency/CPU/quality metrics.

## Non-Goals

* Backward compatibility with Electron (`zabor-dsp-wasm`) or older pre-hybrid clients.
* Windows WASAPI Exclusive Mode as default (or any capture/render mode that silences games, browsers, or screen recording).
* Acoustic Echo Cancellation (AEC) or speaker-bleed suppression inside ULL mode (ULL assumes headset usage).
* GPU / DirectML streaming neural inference or adding `burn` / `candle` inference frameworks.
* Custom raw UDP/QUIC transport or custom cryptographic handshake outside `PeerConnection` ICE/TURN/DTLS.
* Native macOS or Linux audio device backends in this phase (though `zabor-dsp` and lock-free rings must remain OS-agnostic).

## Open Questions

* **Question 1 (ML Runtime Consolidation) — [OPEN — Deferred to Stage 0]:** After Stage 0 offline A/B evaluation on user voice samples (`DeepFilterNet3` vs `DeepFilterNet3-LL` vs `RNNoise v0.2`), which single neural runtime (`tract-core` vs `ort`) will remain in production binaries so the redundant runtime and `Silero` gating overhead can be removed?
* **Question 2 (ULL User Sub-Controls & `AudioSettings` Schema) — [RESOLVED by Author]:** Inside ULL mode, the UI exposes a **single `ultraLowLatency` toggle with zero extra ULL sub-knobs** and a fixed zero-lookahead DSP chain (`DC blocker + 75 Hz HPF + 16 kHz LPF + soft peak limiter`). Internally, scattered boolean flags are replaced by a strict `VoiceProfile` domain enum (`HighQuality { ... } | UltraLowLatencyFixed`) with a boundary serialization adapter preserving wire compatibility with the server's 14-field `Settings` (`#[serde(deny_unknown_fields)]`) JSON.
* **Question 3 (`dcsctp` Congestion & Frame-Adaptation Thresholds for Path B) — [RESOLVED by Author]:** ULL starts at `2.5 ms` (`400 pps`) over unordered `RTCDataChannel` and uses adaptive stepping `2.5 ms -> 5 ms -> 10 ms` (coalescing when `bufferedAmount > 4 KB` or peer-reported loss `> 8%`; dropping newest/stale voice frames above `8 KB`; pacing `zabor-chat-files-v1` file transfers while active; recovering downward after `3 s` clean channel; falling back deterministically to `10 ms` WebRTC RTP if `DataChannel` fails to open or suffers persistent severe loss).

## Critical User Journeys (CUJs)

### CUJ 1: High-Quality Voice Call With Quiet Speech and Background Noise
*   **Given**: A user joins a voice channel or direct call in High-Quality Voice Mode using a noisy room/mic (50/60 Hz electrical hum, PC fan, mechanical keyboard) while running a game, and speaks at conversational volume, whispers, or starts words with soft fricatives/plosives.
*   **When**: Audio flows through native-format WASAPI capture -> `"zabor-dsp"` worker (causal neural denoiser + soft downward expander + post-model AGC/limiter) -> WebRTC RTP (`ptime: 20` or `10`), and decoded remote audio feeds directly to WASAPI render via `rtrb`.
*   **Then**: Onsets, whispers (`-35 dBFS`), and consonants pass without clipping or `transient` gating; hum and steady background noise are attenuated smoothly; total local capture+DSP algorithmic latency stays <= 30 ms (excluding network RTT); and any temporary CPU spike from the game triggers a smooth crossfaded causal bypass rather than a WASAPI buffer reset or permanent mic mute.

### CUJ 2: Ultra-Low Latency (ULL) Gaming Call Without Device Lockout
*   **Given**: A user wearing a headset enables Ultra-Low Latency Mode while playing a competitive game and optionally watching a peer's screen share with stereo audio, with `relay_only` enabled or disabled.
*   **When**: WASAPI opens shared `IAudioClient3` at `period.min` (with best-effort `StreamOption::Raw` without `AudioCategory_Communications` ducking, plus `Pro Audio` MMCSS), applies zero-lookahead IIR conditioning (DC blocker, 75–80 Hz HPF, optional LPF, `soft_limit_peak`), encodes 2.5 ms or 5 ms CELT-Opus frames in Rust, and sends them over an unordered `RTCDataChannel` on the existing `PeerConnection` (retaining TURN `relay_only` and DTLS).
*   **Then**: Game and browser audio continue playing uninterrupted at full volume; screen-share stereo playback uses its own jitter budget without starving; the peer decodes incoming ULL frames via a WASAPI-clocked `7–120 ms` adaptive jitter ring with PLC on packet loss (falling back to RTP if DataChannel fails to open); and the UI surfaces actual negotiated mode, period (ms), `RAW`/`MMCSS` status, or fallback reason.

### CUJ 3: Mid-Call Profile Switching and Device Hotplug Recovery
*   **Given**: A user is in an active call or `MicTest` session and switches between High-Quality and ULL profiles, or plugs/unplugs a headset (including a 44.1 kHz or 96 kHz USB DAC).
*   **When**: `AudioControls` updates the active profile epoch or `IMMNotificationClient` notifies of an endpoint/default-device change.
*   **Then**: Toggling between High-Quality and ULL switches DSP chains via a 10 ms crossfade and updates the in-band `DataChannel`/RTP sender state without dropping the call or tearing down `IAudioClient3`; new endpoints negotiate native `mix_format` + boundary `rubato` resampling via the non-exclusive fallback ladder (`IAudioClient3+RAW` -> `IAudioClient3` -> `EventsShared`), stamping every block with `(capture_epoch, device_epoch)` so pre-switch or pre-mute audio never leaks.

### CUJ 4: Early Offline A/B Listening & Regression Evaluation
*   **Given**: The developer/author supplies a real voice recording (WAV) or runs the adversarial test suite (whispers, plosives, 50/60 Hz hum, fans, keyboard clicks, simulated drop gaps).
*   **When**: The `zabor-dsp` offline A/B CLI harness processes the input through the current baseline (`SmartGate`) and candidate DSP graphs (e.g., `DeepFilterNet3` without `SmartGate`, `DeepFilterNet3-LL`, `RNNoise v0.2` + soft expander).
*   **Then**: The harness outputs delay-aligned, loudness-matched WAV pairs (with optional blind labels), a removed-noise residual WAV (`delayed_input - processed_output`) for auditing lost speech detail, and a JSON report containing per-frame `p50`/`p99`/`max` CPU microseconds, `RTF`, algorithmic delay (ms), and residual noise/onset energy metrics.

## Technical Plan (Architecture)

### 1. System Architecture & Crate Boundaries

The native audio stack is organized into five clean responsibilities so WASAPI real-time callbacks never block on locks, COM scans, or neural inference, while keeping `#![forbid(unsafe_code)]` enforced in `zabor-native` and `zabor-dsp`:

```text
+-----------------------------------------------------------------------------------+
| zabor-core (zero-dep leaf crate)                                                  |
|  - VoiceProfile (HighQuality(HqConfig) | UltraLowLatencyFixed)                    |
|  - Epoch & liveness tokens (CaptureEpoch, DeviceEpoch, SessionEpoch)              |
|  - Shared audio format descriptors & diagnostics structs (breaks mix<->media loop)|
+-----------------------------------------+-----------------------------------------+
                                          |
          +-------------------------------+-------------------------------+
          v                                                               v
+-----------------------------------+                       +-------------------------------+
| zabor-dsp (#![forbid(unsafe_code)])|                       | zabor-desktop-platform        |
|  - Pure-Rust DSP graph & traits   |                       |  - RAII MmcssGuard("Pro Audio"|
|  - DcBlocker, IIR HPF/LPF,        |                       |    AvSetMmThreadCharacteristicsW
|    AdaptiveNotchBank (50/60Hz)    |                       |    + AVRT_PRIORITY_CRITICAL)  |
|  - SoftExpander (replaces         |                       +---------------+---------------+
|    SmartGate), MakeupAgc,         |                                       |
|    SoftLimiter                    |                                       |
|  - VoiceDenoiser backends         |                                       |
|    (DeepFilterNet3 / -LL /        |                                       |
|     RNNoise v0.2 + mix / Null)    |                                       |
|  - Resampler48 (rubato)           |                                       |
|  - JitterRing (7-120ms drift/PLC) |                                       |
|  - examples/ab_harness (Stage 0)  |                                       |
+-----------------+-----------------+                                       |
                  |                                                         |
                  +----------------------------+----------------------------+
                                               v
+-----------------------------------------------------------------------------------+
| zabor-native (#![forbid(unsafe_code)])                                            |
|  - audio_device.rs / native_audio.rs: Non-exclusive WASAPI Shared IAudioClient3   |
|    + best-effort StreamOption::Raw + MMCSS + IMMNotificationClient hotplug        |
|  - audio_runtime.rs / microphone.rs: Dedicated "zabor-dsp" worker thread (HQ),    |
|    rtrb lock-free SPSC rings, 10 ms mode crossfade, CPU deadline guard            |
|  - audio_mix.rs: Separate per-lane rtrb rings (ULL voice, HQ voice, ScreenShare)  |
|  - media.rs / voice.rs: Path B "zabor-ultra-voice-v2" unordered RTCDataChannel    |
|    (2.5/5/10ms CELT-Opus + dcsctp pacer + RTP fallback) & HQ 10/20ms RTP          |
|  - shell/account/settings.rs: Single ULL toggle + server JSON adapter             |
+-----------------------------------------+-----------------------------------------+
                                          |
                                          v
+-----------------------------------------------------------------------------------+
| rust/vendor/webrtc-sys-0.3.53 (compiled C++ cxx bridge over webrtc.lib)           |
|  - Exposes unordered RTCDataChannel binary send/recv & peer RTT/loss stats        |
|  - Thin CELT-Opus encode/decode wrapper reusing bundled libopus inside webrtc.lib |
|    (avoids duplicate opus_* link symbols vs adding a second libopus dependency)   |
|  - Tuned SyntheticAudioDevice / NativeAudioStream queue bounds for HQ RTP         |
+-----------------------------------------------------------------------------------+
```

### 2. Data Flow Diagrams

#### 2A. High-Quality Mode (HQ) vs. Ultra-Low Latency Path B (ULL)

```text
[WASAPI Capture Thread (Shared IAudioClient3 + optional RAW + MmcssGuard "Pro Audio")]
  | native mix_format (e.g. 44.1/48/96 kHz) -> Resampler48 (rubato) -> 48 kHz mono f32
  | stamps every block with (capture_epoch, device_epoch)
  |
  +==[ If VoiceProfile::UltraLowLatencyFixed ]======================================+
  |   1. Inline zero-alloc, zero-lookahead IIR (<50 us, ZERO queue/model wait):      |
  |      DcBlocker -> Biquad HPF (75 Hz) -> Biquad LPF (16 kHz) -> SoftLimiter      |
  |   2. Profile quantum: 120 samples (2.5 ms) or 240/480 samples per cadence        |
  |   3. Push via lock-free rtrb::RingBuffer -> "zabor-ull-tx" sender                |
  |      -> CELT-Opus (lowdelay, mono 32-64 kbps) + 12B in-band header               |
  |      -> Unordered RTCDataChannel ("zabor-ultra-voice-v2", ordered=false,         |
  |         maxRetransmits=0) over PeerConnection (ICE / TURN relay_only / DTLS)     |
  +==================================================================================+
  |
  +==[ If VoiceProfile::HighQuality ]================================================+
      1. Push 480-sample (10 ms) blocks via lock-free rtrb::RingBuffer               |
      2. "zabor-dsp" worker thread (offloads ML from WASAPI thread):                 |
         DcBlocker -> Biquad HPF (75 Hz) -> AdaptiveNotchBank (50/60Hz+harmonics)    |
         -> Optional WebRTC AEC (only when enabled)                                  |
         -> Neural Denoiser (DeepFilterNet3 / -LL / RNNoise v0.2 + wet/dry strength) |
         -> SoftExpander (NO 240ms ring, NO VoicingEstimator whisper-mute)           |
         -> Gentle MakeupAgc + SoftLimiter (-1 dBFS)                                 |
         [Deadline Guard: nominal p99 <= 3 ms; if elapsed > 8 ms, 10 ms crossfade    |
          -> causal IIR fallback]                                                    |
      3. Push 480-sample gated frames via rtrb -> WebRTC RTP track (10/20 ms)        |
```

#### 2B. Receive & Render Isolation (`zabor-ultra-voice-v2` + Screen Share)

```text
Incoming Path B packets (RTCDataChannel)        Incoming Screen-Share / HQ RTP
  |                                               |
  v                                               v
[12B Header Parse & capture_epoch Check]        [NetEq / NativeAudioStream (min queue)]
  |                                               |
  v                                               v
[Per-Peer JitterRing (7.5-120 ms target)]       [Separate ScreenShare Lane (40-80 ms)]
  - Opus decode / 2.5-10 ms frame align           |
  - Loss -> Opus PLC (<=40 ms) -> cosine fade     |
  - Smooth +/-0.3% clock-drift resampling         |
  +-----------------------+-----------------------+
                          | (independent lock-free rtrb lanes)
                          v
        [WASAPI Render Callback (AudioMixer::mix_pcm, zero mutex)]
          -> Sums active lanes + limit_stereo -> boundary Resampler48 if != mix_format
          -> Shared IAudioClient3 render (game/browser audio untouched)
```

### 3. Component Responsibilities & Key Algorithms

1. **Zero-Artifact High-Quality DSP Pipeline (`zabor-dsp`):**
   * **Removing `SmartGate` causes of clipped speech:** Delete the 25-frame (`240 ms`) lookahead ring, the `20 ms` `output_delay`, `VoicingEstimator`'s unvoiced penalty, the `transient` plosive gate, and `veto_latched` tail truncation.
   * **Replacement — Causal `SoftExpander`:** Tracks signal RMS (`2 ms` attack, `90 ms` release) against an asymmetric slow-tracking background noise floor estimator (updates downward in `~150 ms`, upward in `~2.5 s` only when stationary). Below `floor + margin`, attenuation smoothly ramps at a soft ratio (`2.5:1` to max `-22 dB` floor instead of hard muting), leaving `-35 dBFS` whispers, fricatives (`/s/`, `/f/`, `/sh/`), and word tails intact.
   * **Hum & Steady Noise Elimination:** `AdaptiveNotchBank` places narrow high-Q biquad notches (`Q = 28-35`) at detected mains fundamental (`50 Hz` or `60 Hz`) and stationary harmonics (`100/150/200 Hz` or `120/180 Hz`) only when stationary narrowband energy exceeds broadband floor, avoiding `TonalSuppressor`'s 8192-pt FFT frame starvation and preserving vocal fundamentals (`85-250 Hz`).
   * **Denoiser & Leveling Order:** Run neural suppression on un-amplified normalized audio (removing `Silero` `6.5x` overdrive and pre-model `31.62x` `engine_gain`). Apply gentle `MakeupAgc` (capped max gain `<= 8 dB` only during confirmed active speech) + `SoftLimiter` **after** the denoiser so background noise is never boosted into the model. Honor `suppression_strength` via linear wet/dry crossfade on `RnnoiseV02` as well as `DeepFilterNet`.

2. **Non-Exclusive Low-Latency Windows WASAPI (`zabor-native` + `zabor-desktop-platform`):**
   * **No Exclusive Mode & No Ducking:** Never open WASAPI Exclusive Mode and never pass `StreamCategory::Communications`; use `StreamCategory::Media` so games, browsers, and OBS retain normal output and Bluetooth devices stay on stereo profiles when an external mic is used.
   * **Initialization Fallback Ladder:**
     1. Query `IAudioClient3::get_shared_mode_engine_period` for native `mix_format`.
     2. Request `AudioClient::set_properties` with `StreamOption::Raw` + `IAudioClient3::initialize_shared_audio_stream` at `period.min` (targeting `2.5–3 ms` when supported by HDA/USB driver).
     3. On failure, retry `IAudioClient3::initialize_shared_audio_stream` without `StreamOption::Raw`.
     4. On failure, fall back to `EventsShared` (`10 ms`, then `50 ms`).
   * **Boundary Resampling & Chunking:** Because `IAudioClient3` disallows `AUTOCONVERTPCM`, `Resampler48` (`rubato`) converts device-native sample rate (`44.1 / 48 / 96 kHz`, mono/stereo) to canonical `48 kHz mono f32` for capture and back to native `mix_format` on render.
   * **Underrun Watchdog & Event-Driven Hotplug:** Replace the 500 ms COM scan in `changed_with_inventory` with Windows `IMMNotificationClient` callbacks (+ 5 s fallback). Count consecutive render underruns/glitches (`>= 3` in 2 s steps WASAPI period one tier up instead of crackling silently). Pin WASAPI capture/render threads via `MmcssGuard("Pro Audio")`.

3. **Strict `VoiceProfile` & Server Compatibility (`zabor-core`, `shell/account/settings.rs`):**
   * `VoiceProfile` cleanly separates `HighQuality(HqConfig)` from `UltraLowLatencyFixed`, eliminating any possibility of HQ denoiser parameters leaking into ULL capture.
   * UI shows one `ultraLowLatency` toggle with zero ULL sub-knobs (greying out HQ denoiser sliders when ULL is on without overwriting the user's saved HQ config).
   * `SettingsAdapter` maps `VoiceProfile` losslessly to/from the existing 14-field flat `Settings` (`#[serde(deny_unknown_fields)]`) JSON at server sync boundaries (`shell/account/settings.rs`).

4. **Path B ULL `RTCDataChannel` Transport (`zabor-ultra-voice-v2`):**
   * **Packet Format (12-byte header + 1 CELT-Opus lowdelay frame):**
     `[ver: u8 (0x02)] [frame_ms_code: u8 (0=2.5ms, 1=5ms, 2=10ms) | flags] [seq: u16 LE] [capture_epoch: u16 LE] [timestamp_samples: u32 LE] [rx_loss_pct: u8] [reserved: u8] + payload`.
   * **Adaptive Frame-Size State Machine & `dcsctp` Isolation:**
     * Starts at `2.5 ms` (`400 pps`, `120` samples @ 48 kHz).
     * Coalesces `2.5 ms -> 5 ms` (`200 pps`), then `5 ms -> 10 ms` (`100 pps`) if `bufferedAmount > 4096 B` OR peer `rx_loss_pct > 8%` over a 500 ms evaluation window.
     * **Drop-on-congestion:** if `bufferedAmount > 8192 B`, drops the current queued/new ULL capture frame locally rather than building latency inside SCTP.
     * Steps back down (`10 ms -> 5 ms -> 2.5 ms`) only after `3.0 s` of `bufferedAmount <= 1024 B` and `rx_loss_pct < 2%`.
     * **Bulk Transfer Pacing:** while an active peer session uses `UltraLowLatencyFixed`, `zabor-chat-files-v1` chunk dispatcher pauses writes whenever shared transport `bufferedAmount > 2048 B` and caps chunk slice size (`<= 4 KB`) so file uploads do not spike voice RTT.
     * **RTP Fallback:** if `zabor-ultra-voice-v2` does not reach `Open` within `1500 ms` after peer connection, closes unexpectedly, or remains at `rx_loss_pct > 25%` on `10 ms` frames for `3 s`, sender/receiver atomically flip `capture_epoch` and fall back to the existing WebRTC `10 ms` RTP track without dropping `PeerConnection` or `relay_only` TURN guarantees.
   * **Receiver JitterRing & Epoch Guard:** Starts targeting `7.5 ms` (`3 x 2.5 ms`), dynamically tracks `RFC 3550` jitter EWMA + burst factor inside `[7.5 ms, 120 ms]`, synthesizes Opus PLC on lost `seq` up to `40 ms` followed by `20 ms` cosine fade, and applies smooth `+/-0.3%` fractional resampling for sender/receiver crystal clock drift. Any jump in `capture_epoch` or `device_epoch` flushes stale queued frames immediately.

5. **Stage 0 Offline WAV A/B Harness (`zabor-dsp/examples/ab_harness.rs`):**
   * Self-contained CLI accepting `--input <wav>` (with built-in zero-dep PCM/IEEE-float RIFF WAV I/O so no extra crates are needed in Stage 0) plus `--mode` (`baseline-smartgate`, `df3`, `df3-ll`, `rnnoise-v02`, `ull-fixed`) and optional `--blind`.
   * Outputs: delay-compensated LUFS/RMS-matched processed WAVs, removed-noise residual WAV (`time_aligned_input - processed_output`) so lost consonants/whispers are immediately audible, and JSON timing report (`frame_us p50/p99/max`, `RTF`, algorithmic delay ms, noise-floor attenuation dB, onset energy preservation ratio).

### 4. Error Handling, Observability & Privacy/Security Constraints

* **Crossfaded Failure Recovery:** Any DSP backend error, WASAPI device glitch, or HQ worker deadline miss (`> 8 ms`) performs a `10 ms` cosine crossfade to causal IIR bypass or next tier without locking WASAPI or dropping the call.
* **Privacy & No-Tracking Compliance:** No external telemetry or network diagnostics endpoints are added. TURN `relay_only` and DTLS encryption govern both RTP and `zabor-ultra-voice-v2` DataChannel identically. Any data-flow or STUN/TURN documentation impact triggers synchronous updates to `PRIVACY.md`, `CRYPTO-NOTICE.md`, `TERMS.md`, `THIRD-PARTY-NOTICES.md`, and `docs/chat-data-flow.md` (with updated revision dates) in the implementation PR.
* **Local Observability (`RotatingLogger` + UI Telemetry Pill):** Log compact `AudioPipelineDiagnostics` events locally on session start, mode switch, tier step, and 30 s intervals: `{ active_profile, transport_mode ("dc-2.5ms" | "dc-5ms" | "dc-10ms" | "rtp-10ms"), wasapi_period_ms, raw_enabled, mmcss_active, denoiser_p50_us, denoiser_p99_us, cpu_fallback_count, underrun_count, peer_loss_pct, jitter_target_ms }`. Expose transport/period/fallback state in the UI voice status pill (strict lowercase i18n keys in `ru.json` and `en.json`).

## Alternatives Considered

### Alternative 1: Path A — Tuning WebRTC 10 ms RTP Only (No DataChannel Voice)
*   **Pros:** Reuses `libwebrtc` SRTP media pipeline directly with zero custom framing headers or jitter ring code.
*   **Cons:** Prebuilt `webrtc.lib` hardcodes `10 ms` (`480` samples) across `AudioFrame`, `AudioMixer`, `NetEq`, and encoder interfaces, leaving a hard floor around `35–60 ms` end-to-end audio stack latency plus static jitter buffering.
*   **Reason for Rejection:** *Rejected by author:* User selected targeting Path B directly (`2.5 ms` / `5 ms` CELT-Opus over unordered `RTCDataChannel`) to eliminate the `10 ms` RTP floor. WebRTC `10 ms` RTP is kept strictly for HQ mode and deterministic fallback.

### Alternative 2: Custom Raw UDP/QUIC Socket Transport Outside WebRTC `PeerConnection`
*   **Pros:** Full control over packet pacing without SCTP/DTLS framing overhead.
*   **Cons:** Bypasses WebRTC ICE candidate negotiation, breaks TURN `relay_only` IP-hiding routing unless an entire parallel TURN relay client and custom cryptographic handshake are built and audited from scratch.
*   **Reason for Rejection:** Violates the unbreakable `relay_only` IP-privacy and DTLS security constraints within reasonable complexity; unordered `RTCDataChannel` inside the existing `PeerConnection` achieves sub-5 ms framing while preserving TURN `relay_only` and DTLS.

### Alternative 3: Rebuilding `webrtc.lib` From Source to Unlock Sub-10 ms RTP
*   **Pros:** Allows native WebRTC RTP `ptime < 10 ms` without DataChannel framing.
*   **Cons:** Requires maintaining a custom Chromium/libwebrtc C++ fork (`gn`/`ninja` toolchains, ~30 GB build tree, Windows/MSVC ABI tracking on every update), breaking `webrtc-sys-0.3.53` upgrade compatibility.
*   **Reason for Rejection:** Excessive toolchain and maintenance cost compared to reusing `webrtc.lib`'s `RTCDataChannel` and bundled `libopus` through the local C++ `cxx` bridge in `webrtc-sys-0.3.53`.

### Alternative 4: Windows WASAPI Exclusive Mode + `StreamCategory::Communications`
*   **Pros:** Lowest theoretical Windows audio hardware interrupt delay (`1–2 ms`) bypassing the OS mixer completely.
*   **Cons:** Exclusive mode silences audio from games, browsers, and screen capture across the OS; `AudioCategory_Communications` triggers automatic 80% Windows audio ducking and forces Bluetooth headsets from stereo A2DP into low-bandwidth mono HFP mode.
*   **Reason for Rejection:** *Rejected by author:* Games, browsers, and concurrent system audio must remain uninterrupted. Shared `IAudioClient3` (`period.min`) with `StreamCategory::Media` + best-effort `StreamOption::Raw` delivers near-minimal shared latency without locking devices.

### Alternative 5: Retuning `SmartGate` Thresholds Without Replacing the 240 ms Architecture
*   **Pros:** Small code diff in `smart_gate.rs` and `neural.rs`.
*   **Cons:** Retains the 25-frame (`240 ms`) lookahead ring, `20 ms` `output_delay`, `VoicingEstimator` muting of whispers/fricatives, `transient` plosive suppression, `Silero` `6.5x` input overdrive, and pre-model `engine_gain` noise pumping—all structural defects rather than threshold bugs.
*   **Reason for Rejection:** Does not resolve speech clipping or 240+ ms capture delay. Replacing `SmartGate` with causal `SoftExpander` + post-model leveling directly addresses all artifact sources.

### Alternative 6: Electron (`zabor-dsp-wasm`) Parity & Legacy-Client Backward Compatibility
*   **Pros:** Older Electron clients could participate in the new ULL protocol without upgrading.
*   **Cons:** Forces dual DSP maintenance (`Rust` + `WASM` / JS worklets) and caps framing/jitter behavior to legacy constraints.
*   **Reason for Rejection:** *Rejected by author:* All users are updating to the native Rust/hybrid client; dropping legacy/Electron parity allows a single native DSP and DataChannel v2 protocol.

### Alternative 7: Speaker AEC in ULL, Multi-Knob ULL Filters, and GPU (`DirectML` / `burn`) Denoising
*   **Pros:** Handles speaker echo inside ULL, gives power users manual ULL filter tuning, or uses GPU shaders for larger neural models.
*   **Cons:** AEC adds latency and CPU in ULL where users wear headsets; extra ULL filter knobs add misconfiguration risk; GPU inference contends with games (VRAM/shader queue stalls) and violates light footprint goals.
*   **Reason for Rejection:** *Rejected by author:* ULL assumes headsets (zero AEC), exposes a single one-click toggle (`UltraLowLatencyFixed` fixed zero-lookahead chain) backed by strict `VoiceProfile`, and keeps neural inference strictly CPU-resident in the HQ `"zabor-dsp"` worker thread.

### Alternative 8: Fixed 2.5 ms or Fixed 5 ms DataChannel Cadence Without Step Adaptation
*   **Pros:** Simpler sender state machine with constant packet rate.
*   **Cons:** Fixed `2.5 ms` (`400 pps`) overloads lossy Wi-Fi or TURN `relay_only` connections, while fixed `5 ms` (`200 pps`) leaves `2.5 ms` of avoidable latency on clean LAN/fiber links.
*   **Reason for Rejection:** *Rejected by author:* Author selected adaptive `2.5 ms -> 5 ms -> 10 ms` stepping with hysteresis and RTP fallback to combine minimal `2.5 ms` latency with congestion resilience.

## Non-Functional Requirements

### Privacy, Safety & Compliance
*   **IP Privacy (`relay_only`):** Path B (`zabor-ultra-voice-v2` `RTCDataChannel`) runs strictly over the existing WebRTC `PeerConnection`. When `relay_only` is enabled, all ICE traffic—including voice packets—transits TURN relays exclusively with zero peer IP disclosure.
*   **No-Tracking Telemetry Policy:** Zero external analytics, crash uploaders, or remote telemetry endpoints. All `AudioPipelineDiagnostics` metrics write strictly to local rotating log files (`RotatingLogger`).
*   **Memory Safety Boundary:** `#![forbid(unsafe_code)]` stays enabled in `zabor-native` and `zabor-dsp`. The sole new `unsafe` Windows API call (`AvSetMmThreadCharacteristicsW` / `AvRevertMmThreadCharacteristics`) is encapsulated inside an RAII `MmcssGuard` in `zabor-desktop-platform` under `#![deny(unsafe_op_in_unsafe_fn)]`.
*   **Legal & Technical Doc Sync (Stale-Docs Rule):** Any change affecting voice transport framing (`RTCDataChannel` voice), retention/buffers, or dependencies must synchronously update `PRIVACY.md`, `CRYPTO-NOTICE.md`, `TERMS.md`, `THIRD-PARTY-NOTICES.md`, and `docs/chat-data-flow.md` with updated revision dates in the implementation PR.

### Performance & Latency Budgets
*   **ULL Capture-to-Packet Budget:** Capture WASAPI read + boundary `rubato` resample + inline IIR conditioning (`DcBlocker` + `75 Hz HPF` + `16 kHz LPF` + `SoftLimiter`) completes in `< 0.15 ms` on a single core with **zero heap allocations**, `0 ms` lookahead delay, and zero lock/mutex wait on the WASAPI thread.
*   **WASAPI Shared Period Targets:** `IAudioClient3` `period.min` (`2.5–5 ms` hardware-dependent), falling back cleanly to `10 ms` `EventsShared` when drivers disallow smaller shared quanta.
*   **End-to-End Local Audio Stack Targets (excluding network RTT):**
    *   **ULL Path B (`2.5 ms` tier):** `<= 20–25 ms` total local pipeline (capture `2.5–3 ms` + frame `2.5 ms` + initial `7.5 ms` jitter ring + render `2.5–5 ms`), compared to `60–110+ ms` in baseline RTP.
    *   **HQ Mode:** `<= 30 ms` local algorithmic capture+DSP latency (eliminating the current `240 ms` `SmartGate` ring + `20 ms` `output_delay`).
*   **HQ Worker CPU Deadline:** `"zabor-dsp"` executes causal neural inference within a nominal `<= 3.0 ms` (`p99`) per `10 ms` frame (`RTF <= 0.30`), with a hard `> 8.0 ms` (`RTF < 0.8`) spike deadline guard triggering smooth `10 ms` cosine crossfade to causal IIR bypass so game CPU spikes never drop the call.

### UI Consistency & Localization
*   UI controls expose a single ULL toggle (`ultraLowLatency`) without extra ULL filter controls; HQ denoiser controls visually reflect disabled state during ULL without discarding saved HQ settings.
*   All status pills, fallback badges, and labels strictly follow the Zabor lowercase text convention across both `ru.json` and `en.json`, adhering to Deep Dark + Neon Magenta hairline glass styling without external `box-shadow`.

### Rollout, Testing & Fallback Strategy
*   **Stage 0 First (Listening Gate):** Build and verify `zabor-dsp` offline CLI WAV A/B harness before modifying live WASAPI/WebRTC plumbing so speech quality, whisper retention, and hum/noise suppression are proven directly by author listening on real voice recordings.
*   **Runtime Auto-Fallback:** Every performance optimization has a non-destructive fallback ladder (`IAudioClient3+RAW -> IAudioClient3 -> EventsShared`; `2.5 ms DC -> 5 ms DC -> 10 ms DC -> 10 ms RTP`; `Neural HQ -> 10 ms Crossfade Causal IIR`) ensuring active voice calls never go silent on heterogeneous Windows audio drivers or congested networks.

## Detailed Implementation Plan

All implementation work is organized into four sequential execution stages behind a single unified file and schema map. Stage 0 completes first so real voice recordings validate audio quality and model selection before any live WASAPI or WebRTC transport code changes.

### Unified File Change Map

#### Stage 0 — `zabor-dsp` Pure-Rust DSP & Offline WAV A/B Harness
*   **[MODIFY] `rust/crates/zabor-dsp/Cargo.toml` & `rust/crates/zabor-dsp/src/lib.rs`:** Add `rubato` and `rtrb` (already present in `rust/Cargo.lock`), preserve `#![forbid(unsafe_code)]`, and expose modular causal DSP primitives alongside `Decimator48To16`.
*   **[CREATE] `rust/crates/zabor-dsp/src/filters.rs`:** Causal `DcBlocker` (~20 Hz 1st-order), 2nd-order Butterworth `Biquad` HPF (`75 Hz`) / LPF (`16 kHz`), and `AdaptiveNotchBank` (`50 Hz` / `60 Hz` mains fundamental + harmonics gated on stationary narrowband detection).
*   **[CREATE] `rust/crates/zabor-dsp/src/expander.rs`:** Zero-lookahead `SoftExpander` (asymmetrical noise-floor follower, `2 ms` attack / `90 ms` release, `2.5:1` soft curve capped at `-22 dB` attenuation, no unvoiced/whisper gating or plosive muting), post-denoiser gentle `MakeupAgc` (`<= 8 dB` active-speech ceiling), and `SoftLimiter` (`-1 dBFS` peak cap).
*   **[CREATE] `rust/crates/zabor-dsp/src/denoiser.rs`:** `VoiceDenoiser` trait unifying `NullDenoiser` (ULL bypass), `RnnoiseV02` (`rnnoise2` with linear wet/dry `suppression_strength` crossfade), and `DeepFilterNet` (`df` crate supporting `DeepFilterNet3` and `DeepFilterNet3-LL` zero-lookahead).
*   **[CREATE] `rust/crates/zabor-dsp/src/jitter.rs`:** Pure-Rust `JitterRing` (`7.5–120 ms` adaptive target via RFC 3550 EWMA + loss burst window, `±0.3%` fractional clock-drift resampling, Opus PLC trigger hook up to `40 ms` + `20 ms` cosine fade, and epoch reset guard) and `Resampler48` (`rubato` boundary wrapper).
*   **[CREATE] `rust/crates/zabor-dsp/examples/ab_harness.rs`:** Self-contained Stage 0 CLI WAV A/B tool (zero-dep RIFF PCM/IEEE-float WAV reader/writer) running user voice files and synthetic stress clips through baseline `SmartGate` vs. candidate pipelines, outputting delay-compensated loudness-matched WAVs, `delayed_input - processed` noise residual WAVs, optional `--blind` mapping, and JSON CPU/delay/residual-energy metrics.

#### Stage 1 — `zabor-core`, `zabor-desktop-platform`, Strict `VoiceProfile`, and Single-Toggle UI
*   **[MODIFY] `rust/crates/zabor-core/src/lib.rs`:** Add `VoiceProfile` (`HighQuality(HqProfileConfig)` | `UltraLowLatencyFixed`), `CaptureEpoch`, `DeviceEpoch`, `AudioFormatSpec`, `TransportMode`, and `AudioPipelineDiagnostics` as zero-dep leaf types so `audio_mix`, `media`, and `adaptive` do not form dependency cycles.
*   **[MODIFY] `rust/crates/zabor-desktop-platform/Cargo.toml` & `src/lib.rs` / [CREATE] `src/mmcss.rs`:** Implement RAII `MmcssGuard` using `windows = "=0.62.2"` (`AvSetMmThreadCharacteristicsW("Pro Audio")` + `AVRT_PRIORITY_CRITICAL`, reverting cleanly on `Drop`), keeping all `unsafe` Windows FFI out of `zabor-native`.
*   **[MODIFY] `rust/crates/zabor-native/src/audio_settings.rs`, `audio_preferences.rs`, `shell/account/settings.rs`:** Replace raw runtime bool mixing with `VoiceProfile`; add `SettingsAdapter` converting between `VoiceProfile` and the server's 14-field flat `Settings` (`#[serde(deny_unknown_fields)]`) JSON.
*   **[MODIFY] `src/renderer/src/locales/ru.json`, `src/renderer/src/locales/en.json`:** Preserve the single `ultraLowLatency` UI toggle with zero ULL filter sub-knobs, dim HQ denoiser sliders when ULL is active without discarding HQ preferences, and add strictly lowercase status-pill localization keys (active transport/period/RAW/MMCSS/fallback indicator).

#### Stage 2 — Non-Exclusive `IAudioClient3` WASAPI, `rtrb` Rings, and Offloaded `"zabor-dsp"` Worker
*   **[MODIFY] `rust/crates/zabor-native/Cargo.toml` & `src/lib.rs`:** Wire `zabor-dsp`, `zabor-core`, `rtrb`, and `rubato`; remove redundant runtime per Stage 0 decision (once Stage 0 resolves Question 1).
*   **[MODIFY] `rust/crates/zabor-native/src/audio_device.rs` & `native_audio.rs`:**
    *   Enforce `StreamCategory::Media` (never `Communications`, never Exclusive Mode).
    *   Implement non-exclusive initialization ladder: `IAudioClient3` + `StreamOption::Raw` at `period.min` (`>= 2.5 ms`) -> `IAudioClient3` without `RAW` -> `EventsShared` (`10 ms`, then `50 ms`).
    *   Add native `mix_format` boundary `Resampler48`, profile-governed capture quantum (`120 / 240 / 480` samples), epoch stamping `(capture_epoch, device_epoch)`, render underrun watchdog stepping padding up one tier on repeated glitches, `MmcssGuard("Pro Audio")` thread registration, and `IMMNotificationClient` event-driven hotplug replacing 500 ms COM polling.
*   **[MODIFY] `rust/crates/zabor-native/src/microphone.rs` & `audio_runtime.rs`:** Split capture execution cleanly:
    *   **ULL:** inline zero-alloc IIR conditioning (`< 0.15 ms`, zero queue wait) feeding `rtrb` toward ULL sender.
    *   **HQ:** lock-free `rtrb` capture -> `"zabor-dsp"` worker thread running selected causal denoiser + `SoftExpander` + `AdaptiveNotchBank` + `MakeupAgc` -> `8 ms` CPU deadline guard (`p99 <= 3 ms` nominal) with `10 ms` cosine crossfade to causal IIR bypass on overrun -> `rtrb` to WebRTC sink.
    *   Handle mid-call HQ <-> ULL switches via `10 ms` cosine crossfade without tearing down `IAudioClient3`.
*   **[MODIFY] `rust/crates/zabor-native/src/audio_mix.rs` & `audio_playback.rs`:** Replace `Mutex<VecDeque<f32>>` / `try_lock()` lanes with lock-free per-lane `rtrb::RingBuffer` queues isolating ULL voice playback (`7.5–120 ms` ring) from screen-share stereo buffering (`40–80 ms`).
*   **[MODIFY / DEPRECATE] `rust/crates/zabor-native/src/neural.rs`, `smart_gate.rs`, `voice_filters.rs`, `voice_activity.rs`, `manual_gate.rs`, `mic_test.rs`, `mic_test_ui.rs`:** Migrate active paths onto `zabor-dsp` traits, remove `SmartGate` (240 ms ring, `VoicingEstimator` unvoiced penalty, `transient` cutoff, `Silero` `6.5x` overdrive) from live paths, and lower `MicTest` `PIPELINE_FLUSH` from `280 ms` to match the causal/ULL pipeline.

#### Stage 3 — Path B (`zabor-ultra-voice-v2` `RTCDataChannel`) & Documentation Sync
*   **[MODIFY] `rust/vendor/webrtc-sys-0.3.53/build.rs`, `src/peer_connection_factory.cpp`, `src/synthetic_audio_device.cpp`, `src/audio_track.cpp`, `src/rtp_receiver.cpp` & [CREATE] `include/livekit/opus_codec.h`, `src/opus_codec.cpp`:** Expose thin CELT-Opus (`OPUS_APPLICATION_RESTRICTED_LOWDELAY`, `2.5 / 5 / 10 ms` mono frames + `decode_plc`) reusing `webrtc.lib`'s bundled `libopus` (preventing duplicate `opus_*` symbol link errors), expose DataChannel binary send/receive hooks + `buffered_amount()` polling, and trim `NativeAudioStream` receive queue bounds for HQ RTP.
*   **[MODIFY] `rust/crates/zabor-native/src/media.rs`, `voice.rs`, `logger.rs`:**
    *   Negotiate/open unordered `RTCDataChannel` `"zabor-ultra-voice-v2"` (`ordered: false, maxRetransmits: 0`) on existing `PeerConnection` (keeping ICE, DTLS, and TURN `relay_only` unchanged).
    *   Implement 12-byte packet header + `"zabor-ull-tx"` encoder/sender + adaptive cadence state machine (`2.5 ms` start -> `5 ms` -> `10 ms` when `bufferedAmount > 4096 B` or `rx_loss_pct > 8%` over `500 ms`; local frame drop above `8192 B`; downward step after `3.0 s` clean; atomic `10 ms` RTP fallback on `1500 ms` open timeout or sustained `> 25%` loss on `10 ms`).
    *   Add bulk `zabor-chat-files-v1` DataChannel write pacing (`bufferedAmount <= 2048 B`, `<= 4 KB` slices) during active ULL calls.
    *   Wire per-peer `JitterRing` into WASAPI render via `AudioMixer`, plus periodic local `RotatingLogger` `AudioPipelineDiagnostics` emission.
*   **[MODIFY] `PRIVACY.md`, `CRYPTO-NOTICE.md`, `TERMS.md`, `THIRD-PARTY-NOTICES.md`, `docs/chat-data-flow.md`, `docs/compliance-checklist.md`:** Synchronize data-flow diagrams, transient jitter-buffer retention (`<= 120 ms` RAM only), `RTCDataChannel` voice DTLS/TURN `relay_only` coverage, third-party crate attributions, and revision header dates per the Stale-Docs Rule; run `graphify update .`.

### APIs & Packet Schemas (Specification)

```text
VoiceProfile (zabor-core):
  enum VoiceProfile {
    HighQuality(HqProfileConfig {
      denoiser: DenoiserKind,       // DeepFilterNet3 | DeepFilterNet3Ll | RnnoiseV02
      suppression_strength: f32,    // 0.0..=1.0
      expander_enabled: bool,
      echo_cancellation: bool,
      auto_gain: bool,
    }),
    UltraLowLatencyFixed,           // Fixed zero-lookahead IIR: DC + 75Hz HPF + 16kHz LPF + SoftLimiter
  }

Path B Packet Header (12 bytes + CELT-Opus payload, Little-Endian):
  byte 0:     version (0x02)
  byte 1:     flags & frame_ms_code (bits 0..1: 0=2.5ms, 1=5ms, 2=10ms; bit 2: dtx/silence_hint)
  bytes 2..3: seq (u16)
  bytes 4..5: capture_epoch (u16)
  bytes 6..9: timestamp_samples_48k (u32)
  byte 10:    rx_loss_pct (u8, 0..=100 piggybacked peer feedback)
  byte 11:    reserved (0x00)
  bytes 12..: single CELT-Opus lowdelay frame (120 / 240 / 480 samples @ 48 kHz mono)
```

## Verification Plan

### Stage 0 Gate — Offline DSP & Author Listening Verification
1. Build & run `cmd.exe /c cargo run --release -p zabor-dsp --example ab_harness -- --input <user_voice.wav> ...`.
2. Automated DSP checks in `cargo test -p zabor-dsp`:
   * Verify zero-lookahead algorithmic latency (`0` samples in ULL, `<= 30 ms` in HQ).
   * Verify whispered speech (`-35 dBFS` synthetic speech + `/s/` fricative + plosive bursts) preserves `>= 90%` syllable onset RMS vs. current `SmartGate` baseline.
   * Verify `50 Hz` / `60 Hz` mains hum + harmonics attenuation (`>= 18 dB`) without attenuating clean `120 Hz`–`250 Hz` vocal tones.
   * Verify `ab_harness` reports `RTF < 0.8` (`p99 <= 3 ms` nominal target, `<= 8 ms` worst-case cutoff per `10 ms` frame) on target desktop CPU.
3. **Author Gate:** Author listens to delay-aligned, level-matched `SmartGate` vs. candidate WAV pairs + `residual` WAVs to sign off on sound quality and lock Question 1 (`DeepFilterNet3` vs `DeepFilterNet3-LL` vs `RNNoise v0.2`).

### Stage 1–3 Automated Unit & Integration Tests
*   `zabor-core` / `zabor-native`: Round-trip property tests for `SettingsAdapter` (`VoiceProfile <-> Settings` preserving all 14 JSON keys under `#[serde(deny_unknown_fields)]`).
*   `zabor-dsp`: `JitterRing` fault-injection tests (3%–15% packet loss bursts, +/-200 ppm clock skew drift over 5 minutes, `capture_epoch` jump flush, `2.5 ms <-> 5 ms <-> 10 ms` mid-stream frame transitions).
*   `zabor-native`: `dcsctp` congestion simulation testing `bufferedAmount > 4096 B` escalation (`2.5 -> 5 -> 10 ms`), `> 8192 B` drop ceiling, `3 s` recovery, `zabor-chat-files-v1` pacing interaction, and `1500 ms` DataChannel timeout -> RTP fallback.
*   Workspace build & lint: `cmd.exe /c cargo test --workspace` confirming `#![forbid(unsafe_code)]` holds in `zabor-native` and `zabor-dsp`.

### Live Two-PC End-to-End Verification Checklist
1. **Concurrent Game & Browser Audio:** Run a fullscreen game + browser audio playback during an active ULL call -> confirm game/browser audio plays un-ducked and uninterrupted (verifying non-exclusive WASAPI + `StreamCategory::Media`).
2. **Heterogeneous Devices & Hotplug:** Test 44.1 kHz / 48 kHz / 96 kHz USB DACs and Bluetooth stereo headphones + external mic -> confirm `Resampler48` + `IMMNotificationClient` recovery without BT HFP downgrade.
3. **TURN `relay_only` & Concurrent File Upload:** Enable `relay_only` on both PCs, start ULL call (`2.5 ms` / `5 ms`), and transfer a large file via `zabor-chat-files-v1` -> confirm TURN-only ICE candidates, zero crashes, smooth tier step (`2.5 -> 5 ms`) without audio stall, and automatic recovery after upload completes.
4. **Local Diagnostics & Stale-Docs Audit:** Confirm `RotatingLogger` captures `AudioPipelineDiagnostics` locally with zero external network telemetry, verify UI lowercase `ru.json`/`en.json` status pills, verify updated revision dates across all legal/data-flow docs, and run `graphify update .`.
