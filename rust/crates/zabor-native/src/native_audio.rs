use crate::audio_device::{DeviceError, DeviceStream};
use crate::audio_mix::{AudioControls, AudioMixer};
use crate::audio_runtime::{
    AudioCleanupError, AudioDemand, AudioFlow, CaptureInput, ProcessorRetry, SharedAudio,
    SharedAudioDevice,
};
use crate::logger::RotatingLogger;
use crate::media::MediaError;
use crate::mic_test::MicTest;
use crate::microphone::{audio_source, MicProcessor, MicSubmission};
use libwebrtc::audio_source::native::NativeAudioSource;
use rtrb::RingBuffer;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

struct DspWorkItem {
    samples: [f32; 960],
    len: usize,
    channels: usize,
    gap: bool,
    at: Instant,
}

pub struct NativeAudio {
    pub source: NativeAudioSource,
    pub mixer: Arc<AudioMixer>,
    demand: Arc<AudioDemand>,
    legacy_generation: Option<u64>,
    stop: CancellationToken,
    capture: DeviceStream,
    render: DeviceStream,
    dsp_worker: Mutex<Option<JoinHandle<()>>>,
    controls: Arc<AudioControls>,
    processor_retry: Arc<ProcessorRetry>,
}

impl NativeAudio {
    pub async fn start(
        controls: Arc<AudioControls>,
        stop: CancellationToken,
    ) -> Result<Self, MediaError> {
        let demand = Arc::new(AudioDemand::new(controls.clone()));
        let generation = demand.reserve().ok_or(MediaError::Microphone)?;
        let mut audio =
            Self::start_shared(controls, demand, Arc::new(MicTest::default()), stop).await?;
        audio.legacy_generation = Some(generation);
        Ok(audio)
    }

    pub async fn start_shared(
        controls: Arc<AudioControls>,
        demand: Arc<AudioDemand>,
        mic_test: Arc<MicTest>,
        stop: CancellationToken,
    ) -> Result<Self, MediaError> {
        let guard = stop.clone().drop_guard();
        let worker_stop = stop.clone();
        let audio = tokio::task::spawn_blocking(move || {
            if worker_stop.is_cancelled() {
                return Err(MediaError::Microphone);
            }
            controls.processor_failed.store(false, Ordering::Release);
            let source = audio_source();
            let mixer = Arc::new(AudioMixer::new(controls.clone()));
            let flow = Arc::new(AudioFlow {
                controls: controls.clone(),
                demand: demand.clone(),
                mic_test,
                mixer: mixer.clone(),
                output_session: AtomicU64::new(0),
                capture_voice: AtomicU64::new(0),
                stop: worker_stop.clone(),
            });
            let (mut hq_tx, mut hq_rx) = RingBuffer::<DspWorkItem>::new(16);
            let microphone_controls = controls.clone();
            let processor_retry = Arc::new(ProcessorRetry::new(worker_stop.clone()));
            let dsp_retry = processor_retry.clone();
            let microphone_mix = mixer.clone();
            let microphone_source = source.clone();
            let dsp_flow = flow.clone();
            let dsp_stop = worker_stop.clone();
            let log_dir = std::env::var_os("LOCALAPPDATA")
                .map(|p| std::path::PathBuf::from(p).join("zabor-desktop-hybrid").join("logs"))
                .unwrap_or_else(|| std::env::temp_dir().join("zabor-audio-diagnostics"));
            let logger = RotatingLogger::new(log_dir.join("audio_pipeline.log")).ok();
            let (dsp_ready_tx, dsp_ready_rx) = std::sync::mpsc::sync_channel(1);
            let dsp_thread = std::thread::Builder::new()
                .name("zabor-dsp".into())
                .stack_size(16 * 1024 * 1024)
                .spawn(move || {
                    let _mmcss = zabor_desktop_platform::mmcss::MmcssGuard::pro_audio();
                    let mut dsp_processor =
                        match MicProcessor::new(microphone_controls.clone(), microphone_mix.clone())
                        {
                            Ok(processor) => processor,
                            Err(_) => {
                                let _ = dsp_ready_tx.send(false);
                                return;
                            }
                        };
                    let dsp_submit = MicSubmission::new(
                        microphone_source.clone(),
                        microphone_controls.clone(),
                        dsp_stop.clone(),
                    );
                    let _ = dsp_ready_tx.send(true);
                    let mut last_log = Instant::now();
                    if let Some(log) = &logger {
                        let _ = log.log(&format!(
                            "audio_session_start {:?}",
                            microphone_controls.diagnostics_snapshot()
                        ));
                    }
                    while !dsp_stop.is_cancelled() {
                        let recovery = dsp_retry.take();
                        if let Some(ready) = &recovery {
                            let ok = dsp_processor.rebuild().is_ok() && !dsp_stop.is_cancelled();
                            ready.send_replace(Some(
                                ok && !microphone_controls
                                    .processor_failed
                                    .load(Ordering::Acquire),
                            ));
                        }
                        let mut dropped_backlog = false;
                        while hq_rx.slots() > 4 {
                            if hq_rx.pop().is_ok() {
                                dropped_backlog = true;
                            } else {
                                break;
                            }
                        }
                        if let Ok(mut item) = hq_rx.pop() {
                            if dropped_backlog {
                                item.gap = true;
                            }
                            let wait_us = item
                                .at
                                .elapsed()
                                .as_micros()
                                .min(u128::from(u32::MAX)) as u32;
                            microphone_controls
                                .diagnostics_dsp_queue_wait_us
                                .store(wait_us, Ordering::Release);
                            if dsp_flow
                                .capture(
                                    &mut dsp_processor,
                                    &dsp_submit,
                                    CaptureInput {
                                        samples: &item.samples[..item.len],
                                        channels: item.channels,
                                        gap: item.gap,
                                    },
                                    item.at,
                                )
                                .is_err()
                            {
                                dsp_stop.cancel();
                                break;
                            }
                        } else {
                            std::thread::park_timeout(Duration::from_millis(10));
                        }
                        if last_log.elapsed() >= Duration::from_secs(30) {
                            last_log = Instant::now();
                            if let Some(log) = &logger {
                                let _ = log.log(&format!(
                                    "audio_diag {:?}",
                                    microphone_controls.diagnostics_snapshot()
                                ));
                            }
                        }
                    }
                })
                .map_err(|_| MediaError::Microphone)?;
            struct DspThreadGuard {
                handle: Option<JoinHandle<()>>,
                stop: CancellationToken,
            }
            impl Drop for DspThreadGuard {
                fn drop(&mut self) {
                    if let Some(handle) = self.handle.take() {
                        self.stop.cancel();
                        handle.thread().unpark();
                        let _ = handle.join();
                    }
                }
            }
            let dsp_thread_handle = dsp_thread.thread().clone();
            let mut dsp_guard = DspThreadGuard {
                handle: Some(dsp_thread),
                stop: worker_stop.clone(),
            };
            let render_mix = mixer.clone();
            let render_controls = controls.clone();
            let render_flow = flow.clone();
            let played_flow = flow.clone();
            let output_flow = flow.clone();
            let output_selection = controls.clone();
            let output_mode = controls.clone();
            let output_restarting = controls.clone();
            let output_mix = mixer.clone();
            let mut render_revision = controls.settings_revision.load(Ordering::Acquire);
            let mut global_gain = (controls
                .settings
                .lock()
                .map_err(|_| MediaError::Microphone)?
                .output_volume
                / 100.0)
                .clamp(0.0, 2.0);
            let mut remote = vec![0.0; 96000];
            let mut local = vec![0.0; 96000];
            let pending = Arc::new(Mutex::new(None));
            let render_pending = pending.clone();
            let render_diag = controls.clone();
            let render = DeviceStream::render_managed(
                move || {
                    output_selection
                        .settings
                        .lock()
                        .map(|settings| settings.selected_output.clone())
                        .map_err(|_| DeviceError)
                },
                move || output_mode.ultra_low_latency(),
                move || {
                    output_flow.output_session.fetch_add(1, Ordering::AcqRel);
                    output_mix.restart_output();
                    output_restarting.output_route_epoch.store(
                        output_restarting
                            .output_device_epoch
                            .load(Ordering::Acquire),
                        Ordering::Release,
                    );
                },
                move |samples| {
                    let revision = render_controls.settings_revision.load(Ordering::Acquire);
                    if revision != render_revision {
                        if let Ok(settings) = render_controls.settings.try_lock() {
                            render_mix.update_gains(&settings);
                            global_gain = (settings.output_volume / 100.0).clamp(0.0, 2.0);
                            render_revision = revision;
                        }
                    }
                    if samples.len() > remote.len() {
                        samples.fill(0.0);
                        return;
                    }
                    let route = render_flow.output_session.load(Ordering::Acquire);
                    let ticket = render_flow.render(
                        &mut remote[..samples.len()],
                        &mut local[..samples.len()],
                        samples,
                        global_gain,
                    );
                    if let Ok(mut pending) = render_pending.lock() {
                        *pending = Some((route, ticket));
                    } else {
                        samples.fill(0.0);
                    }
                },
                move |samples, delay| {
                    if let Ok(mut pending) = pending.lock() {
                        if let Some((route, ticket)) = pending.take() {
                            played_flow.played(samples, delay, route, ticket);
                        }
                    }
                },
                move |stats| {
                    render_diag
                        .diagnostics_render_category
                        .store(stats.category_code, Ordering::Release);
                    render_diag
                        .diagnostics_period_us
                        .store(stats.period_us, Ordering::Release);
                    render_diag
                        .diagnostics_render_min_period_us
                        .store(stats.min_period_us, Ordering::Release);
                    render_diag
                        .diagnostics_render_padding_us
                        .store(stats.target_padding_us, Ordering::Release);
                    render_diag
                        .diagnostics_render_late_write_us
                        .store(stats.late_write_us, Ordering::Release);
                    render_diag
                        .diagnostics_render_sample_rate
                        .store(stats.sample_rate, Ordering::Release);
                    render_diag
                        .diagnostics_render_resampling
                        .store(stats.resampling, Ordering::Release);
                    render_diag
                        .diagnostics_raw
                        .store(stats.raw_enabled, Ordering::Release);
                    render_diag
                        .diagnostics_mmcss
                        .store(stats.mmcss_active, Ordering::Release);
                    if stats.underruns > 0 {
                        render_diag
                            .diagnostics_underruns
                            .fetch_add(stats.underruns, Ordering::Relaxed);
                    }
                },
                worker_stop.child_token(),
            )
            .map_err(|_| MediaError::Microphone)?;
            let capture_controls = controls.clone();
            let capture_mix = mixer.clone();
            let capture_source = source.clone();
            let capture_flow = flow;
            let capture_stop = worker_stop.clone();
            let input_selection = controls.clone();
            let input_mode = controls.clone();
            let input_restarting = controls.clone();
            let capture_diag = controls.clone();
            let capture = DeviceStream::capture_managed_with_stats(
                move || {
                    input_selection
                        .settings
                        .lock()
                        .map(|settings| settings.selected_input.clone())
                        .map_err(|_| DeviceError)
                },
                move || input_mode.ultra_low_latency(),
                move || {
                    input_restarting.capture_restarting();
                    input_restarting.input_route_epoch.store(
                        input_restarting.input_device_epoch.load(Ordering::Acquire),
                        Ordering::Release,
                    );
                },
                move |device_stop| {
                    let mut ull_processor =
                        MicProcessor::new_ull_only(capture_controls.clone(), capture_mix)
                            .map_err(|_| DeviceError)?;
                    if capture_stop.is_cancelled() {
                        device_stop.cancel();
                        return Err(DeviceError);
                    }
                    let ull_submit = MicSubmission::new(
                        capture_source,
                        capture_controls.clone(),
                        device_stop.clone(),
                    );
                    let mut was_ull = false;
                    Ok(move |samples: &[f32], channels: usize, gap: bool| {
                        if capture_stop.is_cancelled() {
                            device_stop.cancel();
                            return;
                        }
                        if capture_controls.ultra_low_latency() {
                            was_ull = true;
                            capture_controls
                                .diagnostics_dsp_queue_wait_us
                                .store(0, Ordering::Release);
                            if let Some(mut frame) =
                                ull_processor.process_ull_quantum(samples, channels, gap)
                            {
                                if let (Some(token), Some(local)) =
                                    (capture_flow.mic_test.capture_token(), frame.local)
                                {
                                    capture_flow.mic_test.record_frame(
                                        token,
                                        &local,
                                        frame.local_metrics.db,
                                        Instant::now(),
                                    );
                                }
                                let voice = capture_flow.demand.active();
                                if voice != 0
                                    && !capture_controls
                                        .ull_tx_all_peers_ready
                                        .load(Ordering::Acquire)
                                {
                                    let _ = ull_submit.submit(&mut frame.pcm, frame.epoch);
                                }
                            }
                            return;
                        }
                        if was_ull {
                            ull_processor.on_exit_ull();
                            was_ull = false;
                        }
                        if samples.len() > 960 {
                            return;
                        }
                        let mut buf = [0.0_f32; 960];
                        buf[..samples.len()].copy_from_slice(samples);
                        if hq_tx
                            .push(DspWorkItem {
                                samples: buf,
                                len: samples.len(),
                                channels,
                                gap,
                                at: Instant::now(),
                            })
                            .is_err()
                        {
                            capture_controls
                                .diagnostics_capture_overruns
                                .fetch_add(1, Ordering::Relaxed);
                        } else {
                            dsp_thread_handle.unpark();
                        }
                    })
                },
                move |stats| {
                    capture_diag
                        .diagnostics_capture_category
                        .store(stats.category_code, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_period_us
                        .store(stats.period_us, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_min_period_us
                        .store(stats.min_period_us, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_quantum_samples
                        .store(stats.quantum_samples, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_sample_rate
                        .store(stats.sample_rate, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_resampling
                        .store(stats.resampling, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_raw
                        .store(stats.raw_enabled, Ordering::Release);
                    capture_diag
                        .diagnostics_capture_mmcss
                        .store(stats.mmcss_active, Ordering::Release);
                    if stats.discontinuities > 0 {
                        capture_diag
                            .diagnostics_capture_discontinuities
                            .fetch_add(stats.discontinuities, Ordering::Relaxed);
                    }
                    if stats.overruns > 0 {
                        capture_diag
                            .diagnostics_capture_overruns
                            .fetch_add(stats.overruns, Ordering::Relaxed);
                    }
                },
                worker_stop.child_token(),
            )
            .map_err(|_| MediaError::Microphone)?;
            if !matches!(dsp_ready_rx.recv_timeout(Duration::from_secs(15)), Ok(true)) {
                return Err(MediaError::Microphone);
            }
            if worker_stop.is_cancelled() {
                return Err(MediaError::Microphone);
            }
            let dsp_thread = dsp_guard.handle.take().ok_or(MediaError::Microphone)?;
            Ok(Self {
                source,
                mixer,
                demand,
                legacy_generation: None,
                stop: worker_stop,
                capture,
                render,
                dsp_worker: Mutex::new(Some(dsp_thread)),
                controls,
                processor_retry,
            })
        })
        .await
        .map_err(|_| MediaError::Microphone)??;
        guard.disarm();
        Ok(audio)
    }
    pub fn activate(&self) {
        if let Some(generation) = self.legacy_generation.filter(|_| !self.stop.is_cancelled()) {
            self.demand.activate(generation);
        }
    }
    pub fn failed(&self) -> bool {
        self.runtime_failed() || self.controls.processor_failed.load(Ordering::Acquire)
    }
    fn runtime_failed(&self) -> bool {
        self.stop.is_cancelled()
            || self.capture.failed()
            || self.capture.is_cancelled()
            || self.render.failed()
            || self.render.is_cancelled()
    }
    pub fn cancel(&self) {
        if let Some(generation) = self.legacy_generation {
            self.demand.revoke(generation);
        }
        self.stop.cancel();
        self.processor_retry.cancel();
        self.capture.cancel();
        self.render.cancel();
        self.mixer.clear();
    }
}

impl Drop for NativeAudio {
    fn drop(&mut self) {
        self.cancel();
        if let Ok(mut worker) = self.dsp_worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
    }
}

impl SharedAudioDevice for NativeAudio {
    fn failed(&self) -> bool {
        NativeAudio::failed(self)
    }

    fn cancel(&self) {
        NativeAudio::cancel(self)
    }

    fn runtime_failed(&self) -> bool {
        NativeAudio::runtime_failed(self)
    }

    fn retry_processor(&self) -> Option<watch::Receiver<Option<bool>>> {
        if self.runtime_failed() {
            None
        } else {
            self.processor_retry.request()
        }
    }

    fn processor_recovering(&self) -> bool {
        self.processor_retry.recovering()
    }

    fn finish_shutdown(&self) -> Result<(), AudioCleanupError> {
        let capture = self.capture.join_shutdown();
        let render = self.render.join_shutdown();
        if let Ok(mut worker) = self.dsp_worker.lock() {
            if let Some(handle) = worker.take() {
                let _ = handle.join();
            }
        }
        capture
            .and(render)
            .map_err(|_| AudioCleanupError::Incomplete)
    }
}

impl SharedAudio<NativeAudio> {
    pub fn native(controls: Arc<AudioControls>, stop: CancellationToken) -> Arc<Self> {
        let shared = controls.clone();
        Self::new(controls, stop, move |demand, mic_test, stop| {
            Box::pin(NativeAudio::start_shared(
                shared.clone(),
                demand,
                mic_test,
                stop,
            ))
        })
    }
}
