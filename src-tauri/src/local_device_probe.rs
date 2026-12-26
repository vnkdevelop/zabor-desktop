use futures_util::StreamExt;
use libwebrtc::peer_connection_factory::{native::PeerConnectionFactoryExt, PeerConnectionFactory};
use libwebrtc::video_stream::native::NativeVideoStream;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use zabor_native::audio_device::DeviceStream;
use zabor_native::audio_mix::{AudioControls, AudioMixer};
use zabor_native::audio_runtime::{AudioCleanupError, SharedAudio, SharedAudioDevice};
use zabor_native::audio_settings::AudioSettings;
use zabor_native::camera::CameraCapture;
use zabor_native::media::MediaError;
use zabor_native::microphone::MicProcessor;
use zabor_native::video::decode_frame;

#[path = "local_mic_test_probe.rs"]
mod local_mic_test_probe;

pub enum Configuration {
    List,
    Camera(usize),
    Microphone,
    MicTest,
}

impl Configuration {
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, &'static str> {
        let arguments: Vec<_> = arguments.into_iter().collect();
        if arguments.len() != 2 || arguments[0] != "--local-device-probe" {
            return Err("explicit-local-device-probe-required");
        }
        match arguments[1].as_str() {
            "--list" => Ok(Self::List),
            "--microphone=default" => Ok(Self::Microphone),
            "--mic-test=default" => Ok(Self::MicTest),
            value => {
                let index = value
                    .strip_prefix("--camera-index=")
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|index| *index < 8)
                    .ok_or("invalid-local-device-selection")?;
                Ok(Self::Camera(index))
            }
        }
    }
}

struct NoAudio;

impl SharedAudioDevice for NoAudio {
    fn failed(&self) -> bool {
        false
    }
    fn cancel(&self) {}
    fn finish_shutdown(&self) -> Result<(), AudioCleanupError> {
        Ok(())
    }
}

fn cleanup_owner() -> Arc<SharedAudio<NoAudio>> {
    SharedAudio::new(
        Arc::new(AudioControls::new(AudioSettings::default())),
        CancellationToken::new(),
        |_, _, _| Box::pin(async { Err(MediaError::Microphone) }),
    )
}

pub async fn run(configuration: Configuration) -> Result<Value, &'static str> {
    match configuration {
        Configuration::List => {
            let runtime = cleanup_owner();
            let cameras =
                CameraCapture::devices_with_audio_runtime(&runtime, CancellationToken::new()).await;
            runtime
                .seal_cleanup()
                .map_err(|_| "camera-enumeration-cleanup-failed")?;
            tokio::time::timeout(Duration::from_secs(10), runtime.wait_for_cleanup())
                .await
                .map_err(|_| "camera-enumeration-cleanup-timeout")?
                .map_err(|_| "camera-enumeration-cleanup-failed")?;
            let cameras = cameras.map_err(|_| "camera-enumeration-failed")?;
            let audio = tokio::task::spawn_blocking(zabor_native::audio_device::devices)
                .await
                .map_err(|_| "audio-enumeration-worker-failed")?
                .map_err(|_| "audio-enumeration-failed")?;
            Ok(
                json!({"state":"local-device-enumeration-complete", "cameras":cameras.iter().take(8).enumerate().map(|(index, device)| json!({"index":index,"name":device.name})).collect::<Vec<_>>(), "microphones":audio.iter().filter(|device| device.input).map(|device| device.name.clone()).collect::<Vec<_>>(), "cleanupComplete":true, "scope":"enumeration only; no capture, profiles, servers or recordings; identifiers omitted"}),
            )
        }
        Configuration::Camera(index) => camera(index).await,
        Configuration::Microphone => microphone().await,
        Configuration::MicTest => local_mic_test_probe::run().await,
    }
}

async fn camera(index: usize) -> Result<Value, &'static str> {
    let runtime = cleanup_owner();
    let result = async {
        let devices = CameraCapture::devices_with_audio_runtime(&runtime, CancellationToken::new()).await.map_err(|_| "camera-enumeration-failed")?;
        let device = devices.get(index).ok_or("camera-index-unavailable")?;
        let mut cycles = Vec::with_capacity(3);
        for _ in 0..3 {
            let stop = CancellationToken::new();
            let guard = stop.clone().drop_guard();
            let capture = CameraCapture::start_with_audio_runtime(&runtime, device.id.clone(), stop).await.map_err(|_| "camera-capture-unavailable")?;
            let factory = PeerConnectionFactory::default();
            let track = factory.create_video_track("local-camera-probe", capture.source.clone());
            let mut frames = NativeVideoStream::new(track);
            let started = Instant::now();
            let sampled = async {
                let mut received = 0;
                let mut sizes = std::collections::BTreeSet::new();
                while started.elapsed() < Duration::from_secs(2) {
                    let frame = frames.next().await.ok_or("camera-stream-ended")?;
                    let frame = decode_frame(frame).map_err(|_| "camera-decode-failed")?;
                    if capture.failed() || frame.rgba.len() != frame.width as usize * frame.height as usize * 4 { return Err("camera-frame-invalid"); }
                    received += 1;
                    if sizes.len() < 16 { sizes.insert((frame.width, frame.height)); }
                }
                Ok(json!({"received":received,"sampleWallMs":started.elapsed().as_millis(),"observedSizes":sizes,"fps":received as f64 / started.elapsed().as_secs_f64()}))
            };
            let sample = tokio::time::timeout(Duration::from_secs(4), sampled).await.map_err(|_| "camera-frame-timeout").and_then(|result| result);
            frames.close();
            drop(frames);
            drop(factory);
            drop(capture);
            drop(guard);
            tokio::time::timeout(Duration::from_secs(10), runtime.wait_for_cleanup()).await.map_err(|_| "camera-cleanup-timeout")?.map_err(|_| "camera-cleanup-failed")?;
            cycles.push(sample?);
        }
        Ok(json!({"state":"local-camera-probe-complete","deviceName":device.name,"cycles":cycles,"cleanupComplete":true,"scope":"original CameraCapture and native decoder; three two-second local capture cycles; pixels discarded in memory; no RTC peers, audio, profiles, files or server; not remote-call or UI acceptance"}))
    }.await;
    runtime
        .seal_cleanup()
        .map_err(|_| "camera-cleanup-failed")?;
    tokio::time::timeout(Duration::from_secs(10), runtime.wait_for_cleanup())
        .await
        .map_err(|_| "camera-cleanup-timeout")?
        .map_err(|_| "camera-cleanup-failed")?;
    result
}

#[derive(Default)]
struct MicCounters {
    blocks: u64,
    samples: u64,
    gaps: u64,
    invalid: u64,
    maximum_absolute_sample: f32,
}

async fn microphone() -> Result<Value, &'static str> {
    let mut cycles = Vec::with_capacity(3);
    for _ in 0..3 {
        let counters = Arc::new(Mutex::new(MicCounters::default()));
        let observed = counters.clone();
        let capture = tokio::task::spawn_blocking(move || {
            let settings = AudioSettings {
                noise_suppression: false,
                speech_analyzer: false,
                echo_cancellation: false,
                ..AudioSettings::default()
            };
            let controls = Arc::new(AudioControls::new(settings));
            let mixer = Arc::new(AudioMixer::new(controls.clone()));
            DeviceStream::capture("default".into(), false, move |_| {
                let mut processor = MicProcessor::new(controls, mixer)
                    .map_err(|_| zabor_native::audio_device::DeviceError)?;
                Ok(move |samples: &[f32], channels: usize, gap: bool| {
                    let frame = processor.process_shared(samples, channels, gap, true, false);
                    if let Ok(mut counters) = observed.lock() {
                        counters.blocks += 1;
                        counters.samples += samples.len() as u64;
                        counters.gaps += u64::from(gap);
                        counters.invalid += u64::from(frame.local.is_none());
                        counters.maximum_absolute_sample = samples
                            .iter()
                            .fold(counters.maximum_absolute_sample, |peak, sample| {
                                peak.max(sample.abs())
                            });
                    }
                })
            })
        })
        .await
        .map_err(|_| "microphone-worker-failed")?
        .map_err(|_| "microphone-capture-unavailable")?;
        let started = Instant::now();
        tokio::time::sleep(Duration::from_secs(2)).await;
        let failed = capture.failed();
        tokio::task::spawn_blocking(move || capture.join_shutdown())
            .await
            .map_err(|_| "microphone-cleanup-worker-failed")?
            .map_err(|_| "microphone-cleanup-failed")?;
        let counters = counters
            .lock()
            .map_err(|_| "microphone-counters-unavailable")?;
        if failed || counters.blocks == 0 || counters.invalid > 0 {
            return Err("microphone-samples-unavailable");
        }
        cycles.push(json!({"blocks":counters.blocks,"samples":counters.samples,"gapBlocks":counters.gaps,"maximumAbsoluteSample":counters.maximum_absolute_sample,"sampleWallMs":started.elapsed().as_millis()}));
    }
    Ok(
        json!({"state":"local-microphone-probe-complete","cycles":cycles,"cleanupComplete":true,"scope":"default WASAPI microphone via original DeviceStream and MicProcessor process_shared(monitoring=true,network=false); no audio playback/submission/peers, neural DSP, profiles, recordings or server; aggregate counters only; not calibration, hotplug or call acceptance"}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_access_requires_one_explicit_bounded_action() {
        for action in [
            "--list",
            "--camera-index=0",
            "--camera-index=7",
            "--microphone=default",
            "--mic-test=default",
        ] {
            assert!(
                Configuration::parse(["--local-device-probe".to_owned(), action.to_owned()])
                    .is_ok()
            );
        }
        for arguments in [
            vec![],
            vec!["--list"],
            vec!["--local-device-probe", "--camera-index=8"],
            vec!["--local-device-probe", "--microphone=all"],
            vec!["--local-device-probe", "--mic-test=all"],
            vec!["--local-device-probe", "--list", "--microphone=default"],
        ] {
            assert!(Configuration::parse(arguments.into_iter().map(str::to_owned)).is_err());
        }
    }
}
