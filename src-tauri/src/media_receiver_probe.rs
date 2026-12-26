use futures_util::StreamExt;
use libwebrtc::desktop_capturer::{
    DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions,
};
use libwebrtc::media_stream_track::MediaStreamTrack;
use libwebrtc::peer_connection::PeerConnectionState;
use libwebrtc::peer_connection_factory::{native::PeerConnectionFactoryExt, PeerConnectionFactory};
use libwebrtc::video_stream::native::NativeVideoStream;
use serde::Serialize;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use zabor_native::media::{MediaEngine, MediaEvent};
use zabor_native::screen::{
    CaptureDiagnostics, CaptureTimings, ScreenCapture, ScreenSource, SourceKind,
};
use zabor_native::video::{VideoDelivery, VideoFrameStamp, VideoReceiver};

#[derive(Clone)]
pub struct Configuration {
    window: u64,
    title: String,
    streams: usize,
    width: u32,
    height: u32,
    quality: Option<&'static str>,
    observe_source: bool,
    capture_timing: bool,
}

impl Configuration {
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, &'static str> {
        let mut explicit = false;
        let mut window = None;
        let mut title = None;
        let mut streams = None;
        let mut dimensions = None;
        let mut quality = None;
        let mut observe_source = false;
        let mut capture_timing = false;
        for argument in arguments {
            if argument == "--media-benchmark" && !explicit {
                explicit = true;
            } else if let Some(value) = argument.strip_prefix("--fixture-window=") {
                if window.is_some() {
                    return Err("duplicate-window");
                }
                window = Some(value.parse::<u64>().map_err(|_| "invalid-window")?);
            } else if let Some(value) = argument.strip_prefix("--fixture-title=") {
                if title.is_some() {
                    return Err("duplicate-title");
                }
                let token = value
                    .strip_prefix("zabor-hybrid-capture-")
                    .ok_or("invalid-fixture-title")?;
                if token.len() != 32 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err("invalid-fixture-title");
                }
                title = Some(value.to_owned());
            } else if let Some(value) = argument.strip_prefix("--streams=") {
                if streams.is_some() {
                    return Err("duplicate-streams");
                }
                streams = Some(match value {
                    "1" => 1,
                    "3" => 3,
                    _ => return Err("invalid-stream-count"),
                });
            } else if let Some(value) = argument.strip_prefix("--size=") {
                if dimensions.is_some() {
                    return Err("duplicate-size");
                }
                dimensions = Some(match value {
                    "640x360" => (640, 360),
                    "1280x720" => (1280, 720),
                    "1920x1080" => (1920, 1080),
                    _ => return Err("invalid-video-size"),
                });
            } else if let Some(value) = argument.strip_prefix("--quality=") {
                if quality.is_some() {
                    return Err("duplicate-quality");
                }
                quality = Some(match value {
                    "default" => None,
                    "low" => Some("low"),
                    "medium" => Some("medium"),
                    "high" => Some("high"),
                    _ => return Err("invalid-video-quality"),
                });
            } else if argument == "--observe-source" && !observe_source {
                observe_source = true;
            } else if argument == "--capture-timing" && !capture_timing {
                capture_timing = true;
            } else {
                return Err("unknown-benchmark-argument");
            }
        }
        if !explicit {
            return Err("explicit-media-benchmark-required");
        }
        let window = window
            .filter(|window| *window != 0)
            .ok_or("fixture-window-required")?;
        let title = title.ok_or("fixture-title-required")?;
        let (width, height) = dimensions.unwrap_or((640, 360));
        Ok(Self {
            window,
            title,
            streams: streams.unwrap_or(1),
            width,
            height,
            quality: quality.flatten(),
            observe_source,
            capture_timing,
        })
    }

    pub fn receiver(arguments: impl IntoIterator<Item = String>) -> Result<Self, &'static str> {
        Self::parse(
            ["--media-benchmark".to_owned(), "--streams=3".to_owned()]
                .into_iter()
                .chain(arguments),
        )
    }

    pub fn with_dimensions(&self, width: u32, height: u32) -> Result<Self, &'static str> {
        if !matches!((width, height), (640, 360) | (1280, 720) | (1920, 1080)) {
            return Err("invalid-video-size");
        }
        Ok(Self {
            width,
            height,
            ..self.clone()
        })
    }

    pub fn source(&self) -> Result<ScreenSource, &'static str> {
        let capture = DesktopCapturer::new(DesktopCapturerOptions::new(
            DesktopCaptureSourceType::Window,
        ))
        .ok_or("window-capture-unavailable")?;
        if !capture
            .get_source_list()
            .iter()
            .any(|source| source.id() == self.window && source.title() == self.title)
        {
            return Err("owned-fixture-window-unavailable");
        }
        Ok(ScreenSource {
            id: self.window,
            title: self.title.clone(),
            kind: SourceKind::Window,
        })
    }
}

#[derive(Default)]
struct SourceCounters {
    received: u64,
    sizes: BTreeSet<(u32, u32)>,
}

struct SourceObservation {
    _factory: PeerConnectionFactory,
    counters: Arc<Mutex<SourceCounters>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl SourceObservation {
    fn start(source: libwebrtc::video_source::native::NativeVideoSource) -> Self {
        let factory = PeerConnectionFactory::default();
        let track = factory.create_video_track("benchmark-source-observer", source);
        let mut stream = NativeVideoStream::new(track);
        let counters = Arc::new(Mutex::new(SourceCounters::default()));
        let observed = counters.clone();
        let (stop, mut cancelled) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    biased;
                    _ = &mut cancelled => break,
                    frame = stream.next() => frame,
                };
                let Some(frame) = frame else {
                    break;
                };
                if let Ok(mut counters) = observed.lock() {
                    counters.received += 1;
                    if counters.sizes.len() < 16 {
                        counters
                            .sizes
                            .insert((frame.buffer.width(), frame.buffer.height()));
                    }
                }
            }
            stream.close();
        });
        Self {
            _factory: factory,
            counters,
            stop: Some(stop),
            task: Some(task),
        }
    }

    fn count(&self) -> Result<u64, &'static str> {
        self.counters
            .lock()
            .map(|counters| counters.received)
            .map_err(|_| "source-observer-unavailable")
    }

    async fn finish(mut self) -> Result<(), &'static str> {
        self.stop.take();
        let mut task = self.task.take().ok_or("source-observer-task-unavailable")?;
        match tokio::time::timeout(Duration::from_secs(5), &mut task).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err("source-observer-cleanup-failed"),
            Err(_) => {
                task.abort();
                let _ = task.await;
                Err("source-observer-cleanup-timeout")
            }
        }
    }
}

impl Drop for SourceObservation {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub struct Slot<T> {
    value: Option<T>,
    pub(crate) received: u64,
    pub(crate) replaced: u64,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            value: None,
            received: 0,
            replaced: 0,
        }
    }
}

impl<T> Slot<T> {
    fn publish(&mut self, value: T) {
        self.received += 1;
        self.replaced += u64::from(self.value.replace(value).is_some());
    }
    pub fn take(&mut self) -> Option<T> {
        self.value.take()
    }
}

pub struct Pair {
    publisher: MediaEngine,
    viewer: MediaEngine,
    publisher_events: mpsc::Receiver<MediaEvent>,
    viewer_events: mpsc::Receiver<MediaEvent>,
    publisher_id: String,
    viewer_id: String,
    receiver: Option<VideoReceiver>,
    slot: Arc<Mutex<Slot<VideoDelivery>>>,
    stamp: Option<VideoFrameStamp>,
    delivered: u64,
    peak_frame_bytes: usize,
    maximum_drain_age_us: u128,
    nonuniform: bool,
    sizes: BTreeSet<(u32, u32)>,
}

impl Pair {
    fn new(
        index: usize,
        source: libwebrtc::video_source::native::NativeVideoSource,
        quality: Option<&str>,
    ) -> Result<Self, &'static str> {
        Self::with_slot(
            index,
            source,
            quality,
            Arc::new(Mutex::new(Slot::default())),
        )
    }

    pub fn with_slot(
        index: usize,
        source: libwebrtc::video_source::native::NativeVideoSource,
        quality: Option<&str>,
        slot: Arc<Mutex<Slot<VideoDelivery>>>,
    ) -> Result<Self, &'static str> {
        let publisher_id = format!("benchmark-publisher-{index}");
        let viewer_id = format!("benchmark-viewer-{index}");
        let (mut publisher, publisher_events) = MediaEngine::new(publisher_id.clone());
        let (mut viewer, viewer_events) = MediaEngine::new(viewer_id.clone());
        publisher
            .configure_ice(Vec::new(), false)
            .map_err(|_| "publisher-ice-configuration-failed")?;
        viewer
            .configure_ice(Vec::new(), false)
            .map_err(|_| "viewer-ice-configuration-failed")?;
        publisher.authorize_peers([viewer_id.clone()]);
        viewer.authorize_peers([publisher_id.clone()]);
        if let Some(quality) = quality {
            publisher
                .set_video_with_quality(source, quality)
                .map_err(|_| "publisher-track-failed")?;
        } else {
            publisher
                .set_video(Some(source))
                .map_err(|_| "publisher-track-failed")?;
        }
        Ok(Self {
            publisher,
            viewer,
            publisher_events,
            viewer_events,
            publisher_id,
            viewer_id,
            receiver: None,
            slot,
            stamp: None,
            delivered: 0,
            peak_frame_bytes: 0,
            maximum_drain_age_us: 0,
            nonuniform: false,
            sizes: BTreeSet::new(),
        })
    }

    async fn event(&mut self, event: MediaEvent, from_publisher: bool) -> Result<(), &'static str> {
        if !event.is_alive() {
            return Ok(());
        }
        match event {
            MediaEvent::Ice { payload, .. } => {
                if from_publisher {
                    self.viewer
                        .receive_ice(&self.publisher_id, &payload)
                        .await
                        .map_err(|_| "viewer-ice-failed")?;
                } else {
                    self.publisher
                        .receive_ice(&self.viewer_id, &payload)
                        .await
                        .map_err(|_| "publisher-ice-failed")?;
                }
            }
            MediaEvent::Track {
                track: MediaStreamTrack::Video(track),
                lifetime,
                ..
            } if !from_publisher => {
                if self.receiver.is_some() {
                    return Err("unexpected-second-video-track");
                }
                let slot = self.slot.clone();
                let mut receiver = VideoReceiver::new(
                    track,
                    lifetime,
                    Arc::new(move |delivery| {
                        if delivery.lease.is_alive() {
                            if let Ok(mut slot) = slot.lock() {
                                slot.publish(delivery);
                            }
                        }
                    }),
                );
                receiver.start();
                self.receiver = Some(receiver);
            }
            MediaEvent::Connection {
                state: PeerConnectionState::Failed | PeerConnectionState::Closed,
                ..
            } => return Err("media-connection-failed"),
            _ => {}
        }
        Ok(())
    }

    pub async fn negotiate(&mut self) -> Result<(), &'static str> {
        let offer = self
            .publisher
            .offer(&self.viewer_id, false)
            .await
            .map_err(|_| "offer-failed")?;
        let answer = self
            .viewer
            .receive_offer(&self.publisher_id, &offer)
            .await
            .map_err(|_| "answer-failed")?
            .ok_or("offer-not-admitted")?;
        self.publisher
            .receive_answer(&self.viewer_id, &answer)
            .await
            .map_err(|_| "answer-not-admitted")?;
        loop {
            tokio::select! {
                event = self.publisher_events.recv() => self.event(event.ok_or("publisher-events-closed")?, true).await?,
                event = self.viewer_events.recv() => self.event(event.ok_or("viewer-events-closed")?, false).await?,
                _ = tokio::time::sleep(Duration::from_millis(10)) => {}
            }
            if self
                .receiver
                .as_ref()
                .is_some_and(VideoReceiver::is_playing)
                && self
                    .slot
                    .lock()
                    .map_err(|_| "frame-slot-unavailable")?
                    .received
                    > 0
            {
                return Ok(());
            }
        }
    }

    pub async fn pending_events(&mut self) -> Result<(), &'static str> {
        for _ in 0..16 {
            match self.publisher_events.try_recv() {
                Ok(event) => self.event(event, true).await?,
                Err(_) => break,
            }
        }
        for _ in 0..16 {
            match self.viewer_events.try_recv() {
                Ok(event) => self.event(event, false).await?,
                Err(_) => break,
            }
        }
        Ok(())
    }

    fn drain(&mut self) -> Result<(), &'static str> {
        let delivery = self
            .slot
            .lock()
            .map_err(|_| "frame-slot-unavailable")?
            .take();
        if let Some(delivery) = delivery {
            if !delivery.lease.is_alive() {
                return Err("stale-video-delivery");
            }
            let frame = &delivery.frame;
            if frame.width == 0
                || frame.height == 0
                || frame.width > 1920
                || frame.height > 1080
                || frame.rgba.len() != frame.width as usize * frame.height as usize * 4
            {
                return Err("invalid-native-frame");
            }
            self.peak_frame_bytes = self.peak_frame_bytes.max(frame.rgba.len());
            if self.sizes.len() < 16 {
                self.sizes.insert((frame.width, frame.height));
            }
            self.maximum_drain_age_us = self
                .maximum_drain_age_us
                .max(frame.decoded_at().elapsed().as_micros());
            let mut minimum = 255;
            let mut maximum = 0;
            for pixel in frame
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .step_by((frame.rgba.len() / 4096).max(1))
            {
                minimum = minimum.min(pixel[0].min(pixel[1]).min(pixel[2]));
                maximum = maximum.max(pixel[0].max(pixel[1]).max(pixel[2]));
            }
            self.nonuniform |= maximum.saturating_sub(minimum) > 16;
            self.stamp = Some(frame.stamp(&delivery.lease));
            self.delivered += 1;
        }
        Ok(())
    }

    pub fn is_playing(&self) -> bool {
        self.receiver
            .as_ref()
            .is_some_and(VideoReceiver::is_playing)
    }

    pub fn resume_receiver(&mut self) -> Result<(), &'static str> {
        self.receiver
            .as_mut()
            .ok_or("video-receiver-unavailable")?
            .start();
        Ok(())
    }

    pub fn close(&mut self) {
        self.publisher.close();
        self.viewer.close();
    }

    pub async fn stop_receiver(&mut self) -> Result<(), &'static str> {
        if let Some(receiver) = &mut self.receiver {
            receiver.stop();
            tokio::time::timeout(Duration::from_secs(5), receiver.wait_for_cleanup())
                .await
                .map_err(|_| "receiver-cleanup-timeout")?
                .map_err(|_| "receiver-cleanup-failed")?;
        }
        self.slot
            .lock()
            .map_err(|_| "frame-slot-unavailable")?
            .value = None;
        if self.stamp.as_ref().is_some_and(VideoFrameStamp::is_alive) {
            return Err("retired-frame-lease-still-alive");
        }
        Ok(())
    }
}

impl Drop for Pair {
    fn drop(&mut self) {
        self.publisher.close();
        self.viewer.close();
        if let Some(receiver) = &mut self.receiver {
            receiver.stop();
        }
        if let Ok(mut slot) = self.slot.lock() {
            slot.value = None;
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    profile: &'static str,
    streams: usize,
    requested_width: u32,
    requested_height: u32,
    observed_sizes: Vec<Vec<(u32, u32)>>,
    quality: &'static str,
    source_track_frames: Option<u64>,
    source_track_fps: Option<f64>,
    source_track_sizes: Option<Vec<(u32, u32)>>,
    capture_timings: Option<CaptureTimings>,
    first_native_frames_ms: u128,
    active_measurement_ms: u128,
    delivered: Vec<u64>,
    native_received: Vec<u64>,
    mailbox_replaced: Vec<u64>,
    drained_fps: Vec<f64>,
    maximum_decode_to_drain_age_us: Vec<u128>,
    peak_cached_rgba_bytes: usize,
    pause_receipts_unchanged: bool,
    resumed_all_streams: bool,
    cleanup_complete: bool,
    scope: &'static str,
}

async fn phase(
    configuration: &Configuration,
    capture: &ScreenCapture,
    pairs: &mut [Pair],
    duration: Duration,
) -> Result<Duration, &'static str> {
    let started = Instant::now();
    let mut last_source_check = started;
    let mut interval = tokio::time::interval(Duration::from_secs_f64(1.0 / 30.0));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    while started.elapsed() < duration {
        interval.tick().await;
        if capture.failed() {
            return Err("native-capture-failed");
        }
        if last_source_check.elapsed() >= Duration::from_millis(250) {
            configuration.source()?;
            last_source_check = Instant::now();
        }
        for pair in pairs.iter_mut() {
            pair.pending_events().await?;
            pair.drain()?;
        }
    }
    Ok(started.elapsed())
}

pub async fn run(configuration: Configuration) -> Result<Report, &'static str> {
    let selected = configuration.source()?;
    let width = configuration.width;
    let height = configuration.height;
    let diagnostics = configuration
        .capture_timing
        .then(|| Arc::new(CaptureDiagnostics::default()));
    let capture_diagnostics = diagnostics.clone();
    let capture = tokio::task::spawn_blocking(move || {
        if let Some(diagnostics) = capture_diagnostics {
            ScreenCapture::start_instrumented(selected, width, height, 30, false, diagnostics)
        } else {
            ScreenCapture::start(selected, width, height, 30, false)
        }
    })
    .await
    .map_err(|_| "capture-worker-failed")?
    .map_err(|_| "native-window-capture-failed")?;
    let mut pairs = Vec::with_capacity(configuration.streams);
    let observation = configuration
        .observe_source
        .then(|| SourceObservation::start(capture.source.clone()));
    let started = Instant::now();
    let result = async {
    for index in 0..configuration.streams {
        pairs.push(Pair::new(index, capture.source.clone(), configuration.quality)?);
        let pair = pairs.last_mut().unwrap();
        tokio::time::timeout(Duration::from_secs(12), pair.negotiate()).await.map_err(|_| "native-video-negotiation-timeout")??;
    }
    let first_native_frames_ms = started.elapsed().as_millis();
        let source_before = observation.as_ref().map(SourceObservation::count).transpose()?;
        let first = phase(&configuration, &capture, &mut pairs, Duration::from_secs(2)).await?;
        let source_first = observation.as_ref().map(SourceObservation::count).transpose()?;
        for pair in &mut pairs { pair.stop_receiver().await?; }
        let paused: Vec<_> = pairs.iter().map(|pair| pair.slot.lock().map(|slot| slot.received).map_err(|_| "frame-slot-unavailable")).collect::<Result<_, _>>()?;
        tokio::time::sleep(Duration::from_millis(350)).await;
        let mut pause_receipts_unchanged = true;
        for (pair, count) in pairs.iter_mut().zip(paused) {
            pause_receipts_unchanged &= pair.slot.lock().map_err(|_| "frame-slot-unavailable")?.received == count;
            pair.receiver.as_mut().ok_or("video-receiver-unavailable")?.start();
        }
        let delivered_before: Vec<_> = pairs.iter().map(|pair| pair.delivered).collect();
        let source_resumed = observation.as_ref().map(SourceObservation::count).transpose()?;
        let second = phase(&configuration, &capture, &mut pairs, Duration::from_secs(2)).await?;
        let resumed_all_streams = pairs.iter().zip(delivered_before).all(|(pair, previous)| pair.delivered > previous);
        if !pause_receipts_unchanged || !resumed_all_streams || pairs.iter().any(|pair| !pair.nonuniform) { return Err("native-video-lifecycle-or-pixels-failed"); }
        let elapsed = first + second;
        let source_after = observation.as_ref().map(SourceObservation::count).transpose()?;
        let source_track_frames = source_before.zip(source_first).zip(source_resumed.zip(source_after)).map(|((before, first), (resumed, after))| first - before + after - resumed);
        let counters: Vec<_> = pairs.iter().map(|pair| pair.slot.lock().map(|slot| (slot.received, slot.replaced)).map_err(|_| "frame-slot-unavailable")).collect::<Result<_, _>>()?;
        Ok(Report {
            profile: if cfg!(debug_assertions) { "debug" } else { "release" },
            streams: configuration.streams, requested_width: width, requested_height: height,
            observed_sizes: pairs.iter().map(|pair| pair.sizes.iter().copied().collect()).collect(),
            quality: configuration.quality.unwrap_or("default"),
            source_track_frames,
            source_track_fps: source_track_frames.map(|frames| frames as f64 / elapsed.as_secs_f64()),
            source_track_sizes: observation.as_ref().map(|observation| observation.counters.lock().map(|counters| counters.sizes.iter().copied().collect()).map_err(|_| "source-observer-unavailable")).transpose()?,
            capture_timings: diagnostics.as_ref().map(|diagnostics| diagnostics.snapshot().map_err(|_| "capture-diagnostics-unavailable")).transpose()?,
            first_native_frames_ms, active_measurement_ms: elapsed.as_millis(),
            delivered: pairs.iter().map(|pair| pair.delivered).collect(),
            native_received: counters.iter().map(|counts| counts.0).collect(),
            mailbox_replaced: counters.iter().map(|counts| counts.1).collect(),
            drained_fps: pairs.iter().map(|pair| pair.delivered as f64 / elapsed.as_secs_f64()).collect(),
            maximum_decode_to_drain_age_us: pairs.iter().map(|pair| pair.maximum_drain_age_us).collect(),
            peak_cached_rgba_bytes: pairs.iter().map(|pair| pair.peak_frame_bytes).sum(),
            pause_receipts_unchanged, resumed_all_streams, cleanup_complete: false,
            scope: "owned fixture window captured natively; same-machine native RTC pairs and original VideoReceiver; one latest RGBA slot per stream; not camera, UI IPC/paint, remote-network, full-app RSS/GPU or production acceptance; decode-to-drain age is not capture-to-paint latency",
        })
    }.await;
    let mut cleanup_complete = true;
    for pair in &mut pairs {
        pair.publisher.close();
        pair.viewer.close();
        cleanup_complete &= pair.stop_receiver().await.is_ok();
    }
    drop(pairs);
    if let Some(observation) = observation {
        cleanup_complete &= observation.finish().await.is_ok();
    }
    tokio::task::spawn_blocking(move || drop(capture))
        .await
        .map_err(|_| "capture-retirement-failed")?;
    if !cleanup_complete {
        return Err("media-cleanup-incomplete");
    }
    result.map(|mut report| {
        report.cleanup_complete = true;
        report
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_owned_window_and_bounded_modes_are_admitted() {
        let arguments = [
            "--media-benchmark",
            "--fixture-window=123",
            "--fixture-title=zabor-hybrid-capture-0123456789abcdef0123456789abcdef",
            "--streams=3",
            "--size=1280x720",
        ];
        assert!(Configuration::parse(arguments.map(str::to_owned)).is_ok());
        for extra in [
            "--streams=4",
            "--size=3840x2160",
            "--fixture-window=0",
            "--camera=default",
            "--screen=0",
            "--quality=camera",
            "--observe-source=unbounded",
        ] {
            assert!(Configuration::parse(
                arguments
                    .iter()
                    .map(|value| (*value).to_owned())
                    .chain([extra.to_owned()])
            )
            .is_err());
        }
        assert!(Configuration::parse(Vec::new()).is_err());
        let observed = Configuration::parse(
            arguments
                .iter()
                .map(|value| (*value).to_owned())
                .chain(["--observe-source".to_owned(), "--quality=low".to_owned()]),
        )
        .unwrap();
        assert!(observed.observe_source);
        assert_eq!(observed.quality, Some("low"));
        assert!(Configuration::parse(
            arguments
                .iter()
                .map(|value| (*value).to_owned())
                .chain(["--observe-source".to_owned(), "--observe-source".to_owned()])
        )
        .is_err());
        assert!(Configuration::parse(
            arguments
                .iter()
                .map(|value| (*value).to_owned())
                .chain(["--quality=default".to_owned(), "--quality=low".to_owned()])
        )
        .is_err());
        assert!(
            Configuration::parse(arguments[1..].iter().map(|value| (*value).to_owned())).is_err()
        );
    }

    #[test]
    fn latest_slot_is_bounded_and_counts_overwritten_frames() {
        let mut slot = Slot::default();
        slot.publish(1);
        slot.publish(2);
        slot.publish(3);
        assert_eq!(slot.received, 3);
        assert_eq!(slot.replaced, 2);
        assert_eq!(slot.take(), Some(3));
        assert_eq!(slot.take(), None);
        slot.publish(4);
        assert_eq!(slot.replaced, 2);
    }
}
