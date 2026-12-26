# ZABOR local patch: synthetic audio-device restart

This directory is the published `webrtc-sys` 0.3.53 source archive, with the local
modifications listed below. It is not an upstream release or a libwebrtc upgrade.

- Upstream: https://github.com/livekit/rust-sdks/tree/88705b15086ecbe2c26ee91ede6203f974a0fc62/webrtc-sys
- Published crate SHA-256: `dbfe2c11c98bfd4839242abf9a4b8ddb16a7ff3cbf87416f40928a06886eb5c7`
- License: Apache-2.0; original source headers and `NOTICE.md` are retained.
- The upstream agent-configuration files are omitted; they are not build inputs.
- Cargo registry files and upstream prebuilt libwebrtc artifacts are unchanged.

## Modified source files

`src/rtp_transceiver.cpp` is locally modified:

1. `current_direction()` returns `Stopped` instead of dereferencing an empty
   `std::optional` when libwebrtc has not negotiated a direction yet, avoiding
   an abort under `-fno-exceptions` during early `on_track` callbacks.

`src/synthetic_audio_device.cpp` is locally modified on 2026-11-15:

1. `Terminate()` clears the playing flag before retiring the synthetic task queue.
2. `StartPlayout()` calls the existing idempotent `Init()` before enabling playback,
   propagating initialization failure instead of reporting successful playback without
   the queue that pumps `NeedMorePlayData`.

The upstream ADM proxy initializes the synthetic device at construction but its own
`Init()` remains a no-op. The last peer retirement terminates the synthetic queue;
reusing the same factory previously started playback without recreating that queue.
The patch changes neither platform-device acquisition nor audio-source ownership.

The hardware-free regression in
`crates/zabor-native/src/media/audio_evidence.rs` requires actual RTP receive samples
and decoded output before and after last-peer retirement. The separately admitted
two-client `--voice-media` fixture also tests Leave/rejoin with the original application
worker and physical WASAPI output at gain zero. Verification results are recorded in
`docs/migration/hybrid-native-audio-evidence-2026-11-15.md` at the repository root.
