use super::{MediaEngine, MediaError, PeerLifetime};
use libwebrtc::stats::RtcStats;
use serde::Serialize;
use std::time::Duration;

#[derive(Default, Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AudioRtpEvidence {
    pub inbound_tracks: u32,
    pub outbound_tracks: u32,
    pub packets_received: u64,
    pub bytes_received: u64,
    pub samples_received: u64,
    pub concealed_samples: u64,
    pub jitter_buffer_emitted_samples: u64,
    pub packets_sent: u64,
    pub bytes_sent: u64,
}

fn add(total: &mut u64, value: u64) -> Result<(), MediaError> {
    *total = total
        .checked_add(value)
        .filter(|value| *value < 1 << 53)
        .ok_or(MediaError::Backend)?;
    Ok(())
}

impl AudioRtpEvidence {
    fn from_stats(stats: &[RtcStats]) -> Result<Self, MediaError> {
        if stats.len() > 512 {
            return Err(MediaError::Backend);
        }
        let mut evidence = Self::default();
        let mut ids = std::collections::BTreeSet::new();
        for stat in stats {
            match stat {
                RtcStats::InboundRtp(report) if report.stream.kind == "audio" => {
                    if !ids.insert(&report.rtc.id) {
                        return Err(MediaError::Backend);
                    }
                    evidence.inbound_tracks += 1;
                    add(
                        &mut evidence.packets_received,
                        report.received.packets_received,
                    )?;
                    add(&mut evidence.bytes_received, report.inbound.bytes_received)?;
                    add(
                        &mut evidence.samples_received,
                        report.inbound.total_samples_received,
                    )?;
                    add(
                        &mut evidence.concealed_samples,
                        report.inbound.concealed_samples,
                    )?;
                    add(
                        &mut evidence.jitter_buffer_emitted_samples,
                        report.inbound.jitter_buffer_emitted_count,
                    )?;
                }
                RtcStats::OutboundRtp(report) if report.stream.kind == "audio" => {
                    if !ids.insert(&report.rtc.id) {
                        return Err(MediaError::Backend);
                    }
                    evidence.outbound_tracks += 1;
                    add(&mut evidence.packets_sent, report.sent.packets_sent)?;
                    add(&mut evidence.bytes_sent, report.sent.bytes_sent)?;
                }
                _ => {}
            }
        }
        if evidence.inbound_tracks > 128 || evidence.outbound_tracks > 128 {
            return Err(MediaError::Backend);
        }
        Ok(evidence)
    }
}

impl MediaEngine {
    pub(crate) async fn peer_audio_evidence(
        &self,
        id: &str,
        lifetime: &PeerLifetime,
    ) -> Result<AudioRtpEvidence, MediaError> {
        let peer = self
            .peers
            .get(id)
            .filter(|peer| {
                self.allowed.contains(id) && peer.lifetime.is_same(lifetime) && lifetime.is_alive()
            })
            .ok_or(MediaError::UnauthorizedPeer)?;
        let stats = tokio::select! {
            biased;
            _ = lifetime.cancelled() => return Err(MediaError::UnauthorizedPeer),
            stats = tokio::time::timeout(Duration::from_millis(750), peer.connection.get_stats()) =>
                stats.map_err(|_| MediaError::Backend)?.map_err(|_| MediaError::Backend)?,
        };
        if !lifetime.is_alive() || !peer.lifetime.is_same(lifetime) {
            return Err(MediaError::UnauthorizedPeer);
        }
        AudioRtpEvidence::from_stats(&stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libwebrtc::stats::{InboundRtpStats, OutboundRtpStats};

    #[test]
    fn audio_stats_are_allowlisted_and_video_remote_reports_and_native_payloads_are_excluded() {
        let mut inbound = InboundRtpStats::default();
        inbound.rtc.id = "inbound-owned".into();
        inbound.stream.kind = "audio".into();
        inbound.stream.transport_id = "secret-transport".into();
        inbound.inbound.track_identifier = "native-track".into();
        inbound.received.packets_received = 12;
        inbound.inbound.bytes_received = 345;
        let mut outbound = OutboundRtpStats::default();
        outbound.rtc.id = "outbound-owned".into();
        outbound.stream.kind = "audio".into();
        outbound.sent.packets_sent = 23;
        outbound.sent.bytes_sent = 456;
        let mut video = inbound.clone();
        video.rtc.id = "video".into();
        video.stream.kind = "video".into();
        video.received.packets_received = u64::MAX;
        let evidence = AudioRtpEvidence::from_stats(&[
            RtcStats::InboundRtp(inbound),
            RtcStats::OutboundRtp(outbound),
            RtcStats::InboundRtp(video),
        ])
        .unwrap();
        assert_eq!(
            serde_json::to_value(evidence).unwrap(),
            serde_json::json!({"inboundTracks":1,"outboundTracks":1,"packetsReceived":12,"bytesReceived":345,"samplesReceived":0,"concealedSamples":0,"jitterBufferEmittedSamples":0,"packetsSent":23,"bytesSent":456})
        );
    }

    #[test]
    fn oversized_duplicate_and_non_safe_audio_counters_fail_instead_of_wrapping_or_inventing_evidence(
    ) {
        let mut report = InboundRtpStats::default();
        report.stream.kind = "audio".into();
        report.rtc.id = "owned".into();
        assert!(AudioRtpEvidence::from_stats(&[
            RtcStats::InboundRtp(report.clone()),
            RtcStats::InboundRtp(report.clone())
        ])
        .is_err());
        report.received.packets_received = 1 << 53;
        assert!(AudioRtpEvidence::from_stats(&[RtcStats::InboundRtp(report)]).is_err());
        assert!(AudioRtpEvidence::from_stats(&vec![RtcStats::Track; 513]).is_err());
    }

    #[tokio::test]
    async fn stats_never_create_a_peer_and_retirement_or_foreign_lifetime_rejects_the_original_read(
    ) {
        let (mut engine, _) = MediaEngine::new_data_only("local".into());
        engine.authorize_peers(["peer".into(), "other".into()]);
        engine
            .create_data_channel("peer", "evidence-fixture", Default::default())
            .unwrap();
        engine
            .create_data_channel("other", "foreign-fixture", Default::default())
            .unwrap();
        let original = engine.peer_lifetime("peer").unwrap();
        let foreign = engine.peer_lifetime("other").unwrap();
        assert!(engine.peer_audio_evidence("peer", &foreign).await.is_err());
        assert!(engine
            .peer_audio_evidence("missing", &original)
            .await
            .is_err());
        assert!(engine.peer_lifetime("missing").is_none());
        assert_eq!(
            engine.peer_audio_evidence("peer", &original).await.unwrap(),
            AudioRtpEvidence::default()
        );
        engine.disconnect_peer("peer");
        engine
            .create_data_channel("peer", "replacement", Default::default())
            .unwrap();
        assert!(engine.peer_audio_evidence("peer", &original).await.is_err());
        engine.close();
    }

    #[tokio::test]
    async fn ultra_switch_changes_voice_rtp_packet_cadence_on_the_existing_peer() {
        use crate::audio_mix::AudioControls;
        use crate::audio_settings::AudioSettings;
        use libwebrtc::audio_frame::AudioFrame;
        use std::sync::Arc;

        let (mut sender, mut sender_events) = MediaEngine::new("sender".into());
        let (mut receiver, mut receiver_events) = MediaEngine::new("receiver".into());
        let controls = Arc::new(AudioControls::new(AudioSettings::default()));
        sender.bind_voice_audio_controls(controls.clone());
        let source = crate::microphone::audio_source();
        sender.attach_audio_source(source.clone()).unwrap();
        sender.authorize_peers(["receiver".into()]);
        receiver.authorize_peers(["sender".into()]);
        let mut packet_counts = Vec::new();
        let mut audio_kbps = Vec::new();
        let mut original = None;
        for ultra_low_latency in [false, true, false] {
            assert!(controls.apply_settings(AudioSettings { ultra_low_latency, ..AudioSettings::default() }));
            assert_eq!(sender.peers_for_audio_mode_change().len(), usize::from(original.is_some()));
            let offer = sender.offer("receiver", false).await.unwrap();
            let answer = receiver.receive_offer("sender", &offer).await.unwrap().unwrap();
            sender.receive_answer("receiver", &answer).await.unwrap();
            let current = sender.peer_lifetime("receiver").unwrap();
            let original: &mut PeerLifetime = original.get_or_insert_with(|| current.clone());
            assert!(original.is_same(&current));
            let frame = AudioFrame {
                data: (0..480).map(|sample| ((f64::from(sample) * std::f64::consts::TAU / 48.0).sin() * 8192.0) as i16).collect::<Vec<_>>().into(),
                sample_rate: 48000,
                num_channels: 1,
                samples_per_channel: 480,
            };
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            let mut initial = AudioRtpEvidence::default();
            let mut sent = 0;
            while sent < 180 {
                tokio::select! {
                    event = sender_events.recv() => {
                        if let Some(super::super::MediaEvent::Ice { payload, .. }) = event { receiver.receive_ice("sender", &payload).await.unwrap(); }
                    }
                    event = receiver_events.recv() => {
                        if let Some(super::super::MediaEvent::Ice { payload, .. }) = event { sender.receive_ice("receiver", &payload).await.unwrap(); }
                    }
                    _ = tick.tick() => {
                        source.capture_frame(&frame).await.unwrap();
                        sent += 1;
                        if sent == 80 {
                            initial = sender.peer_audio_evidence("receiver", &current).await.unwrap();
                        }
                    }
                }
            }
            let final_stats = sender.peer_audio_evidence("receiver", &current).await.unwrap();
            assert!(initial.packets_sent > 0);
            packet_counts.push(final_stats.packets_sent.checked_sub(initial.packets_sent).unwrap());
            audio_kbps.push(final_stats.bytes_sent.checked_sub(initial.bytes_sent).unwrap() * 8 / 1_000);
        }
        eprintln!("voice RTP packets per 100 submitted capture blocks, normal/ultra/normal: {packet_counts:?}");
        eprintln!("voice RTP payload kbps over 100 submitted capture blocks, normal/ultra/normal: {audio_kbps:?}");
        assert!((45..=55).contains(&packet_counts[0]), "{packet_counts:?}");
        assert!((90..=105).contains(&packet_counts[1]), "{packet_counts:?}");
        assert!((45..=55).contains(&packet_counts[2]), "{packet_counts:?}");
        assert!(
            audio_kbps.iter().all(|rate| (80..=112).contains(rate)),
            "{audio_kbps:?}"
        );
        sender.close();
        receiver.close();
    }

    #[tokio::test]
    async fn original_audio_decoder_delivers_again_after_last_peer_retirement_without_physical_devices(
    ) {
        use crate::audio_mix::{AudioControls, AudioMixer};
        use crate::audio_playback::AudioPlayback;
        use crate::audio_settings::AudioSettings;
        use libwebrtc::audio_frame::AudioFrame;
        use libwebrtc::media_stream_track::MediaStreamTrack;
        use std::sync::Arc;
        let (mut left, mut left_events) = MediaEngine::new("left".into());
        let (mut right, mut right_events) = MediaEngine::new("right".into());
        let left_source = crate::microphone::audio_source();
        let right_source = crate::microphone::audio_source();
        left.attach_audio_source(left_source.clone()).unwrap();
        right.attach_audio_source(right_source.clone()).unwrap();
        left.authorize_peers(["right".into()]);
        right.authorize_peers(["left".into()]);
        let mixer = || {
            Arc::new(AudioMixer::new(Arc::new(AudioControls::new(
                AudioSettings::default(),
            ))))
        };
        let mut left_playback = AudioPlayback::new(mixer());
        let mut right_playback = AudioPlayback::new(mixer());
        for cycle in 0..5 {
            let offer = left.offer("right", false).await.unwrap();
            let answer = right.receive_offer("left", &offer).await.unwrap().unwrap();
            left.receive_answer("right", &answer).await.unwrap();
            let left_lifetime = left.peer_lifetime("right").unwrap();
            let right_lifetime = right.peer_lifetime("left").unwrap();
            let mut tick = tokio::time::interval(Duration::from_millis(10));
            let frame = AudioFrame {
                data: vec![8192; 480].into(),
                sample_rate: 48000,
                num_channels: 1,
                samples_per_channel: 480,
            };
            let completed = tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    if left_playback.voice_evidence("right", &left_lifetime).is_some_and(|evidence| evidence.decoded_samples > 0)
                        && right_playback.voice_evidence("left", &right_lifetime).is_some_and(|evidence| evidence.decoded_samples > 0) {
                        let left_stats = left.peer_audio_evidence("right", &left_lifetime).await.unwrap();
                        let right_stats = right.peer_audio_evidence("left", &right_lifetime).await.unwrap();
                        if left_stats.packets_received > 0 && right_stats.packets_received > 0 && left_stats.samples_received > 0 && right_stats.samples_received > 0 { break; }
                    }
                    tokio::select! {
                        event = left_events.recv() => match event {
                            Some(super::super::MediaEvent::Ice { payload, lifetime, .. }) if lifetime.is_alive() => { right.receive_ice("left", &payload).await.unwrap(); }
                            Some(super::super::MediaEvent::Track { peer, track: MediaStreamTrack::Audio(track), lifetime, stream }) if lifetime.is_alive() => { left_playback.attach(&peer, track, lifetime, stream).unwrap(); }
                            _ => {}
                        },
                        event = right_events.recv() => match event {
                            Some(super::super::MediaEvent::Ice { payload, lifetime, .. }) if lifetime.is_alive() => { left.receive_ice("right", &payload).await.unwrap(); }
                            Some(super::super::MediaEvent::Track { peer, track: MediaStreamTrack::Audio(track), lifetime, stream }) if lifetime.is_alive() => { right_playback.attach(&peer, track, lifetime, stream).unwrap(); }
                            _ => {}
                        },
                        _ = tick.tick() => {
                            left_source.capture_frame(&frame).await.unwrap();
                            right_source.capture_frame(&frame).await.unwrap();
                        }
                    }
                }
            }).await;
            let left_count = left_playback.voice_evidence("right", &left_lifetime);
            let right_count = right_playback.voice_evidence("left", &right_lifetime);
            let left_rtp = left
                .peer_audio_evidence("right", &left_lifetime)
                .await
                .unwrap();
            let right_rtp = right
                .peer_audio_evidence("left", &right_lifetime)
                .await
                .unwrap();
            left.disconnect_peer("right");
            right.disconnect_peer("left");
            assert!(!left_lifetime.is_alive() && !right_lifetime.is_alive());
            left_playback.clear();
            right_playback.clear();
            left_playback.wait_for_cleanup().await.unwrap();
            right_playback.wait_for_cleanup().await.unwrap();
            assert_eq!(left_playback.subscription_count(), 0);
            assert_eq!(right_playback.subscription_count(), 0);
            assert!(left_playback
                .voice_evidence("right", &left_lifetime)
                .is_none());
            assert!(right_playback
                .voice_evidence("left", &right_lifetime)
                .is_none());
            assert!(completed.is_ok(), "cycle {cycle}: left={left_count:?} right={right_count:?} left_rtp={left_rtp:?} right_rtp={right_rtp:?}");
            assert!(left_rtp.packets_received > 0 && right_rtp.packets_received > 0);
        }
        left.close();
        right.close();
    }
}
