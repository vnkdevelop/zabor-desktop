use crate::frame_packet::FramePacket;
use crate::media_receiver_probe::{Configuration, Pair, Slot};
use crate::video_probe::{VideoContext, VideoRequest};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;
use zabor_native::audio_mix::AudioControls;
use zabor_native::audio_runtime::{AudioCleanupError, SharedAudio, SharedAudioDevice};
use zabor_native::audio_settings::AudioSettings;
use zabor_native::media::MediaError;
use zabor_native::screen::ScreenCapture;
use zabor_native::video::VideoDelivery;

type FrameSlot = Arc<Mutex<Slot<VideoDelivery>>>;
type Completion = watch::Receiver<Option<Result<(), &'static str>>>;

struct Run {
    context: VideoContext,
    stop: CancellationToken,
    slots: [FrameSlot; 3],
    last_read: Mutex<[Instant; 3]>,
    visible: AtomicBool,
    playing: [AtomicBool; 3],
}

impl Run {
    fn new(context: VideoContext) -> Self {
        Self {
            context,
            stop: CancellationToken::new(),
            slots: std::array::from_fn(|_| Arc::new(Mutex::new(Slot::default()))),
            last_read: Mutex::new([Instant::now(); 3]),
            visible: AtomicBool::new(true),
            playing: std::array::from_fn(|_| AtomicBool::new(false)),
        }
    }

    fn cancel(&self) {
        self.stop.cancel();
        for slot in &self.slots {
            if let Ok(mut slot) = slot.lock() {
                slot.take();
            }
        }
    }
}

struct Control {
    run: Arc<Run>,
    done: Completion,
    sequence: [u32; 3],
}

pub struct ReceiverSession {
    configuration: Configuration,
    control: Mutex<Option<Control>>,
    generation: AtomicU32,
    delivered: AtomicU64,
    visible: AtomicBool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiverStats {
    generation: Option<u32>,
    native_received: [u64; 3],
    mailbox_replaced: [u64; 3],
    active_receivers: [bool; 3],
}

impl ReceiverSession {
    pub fn new(configuration: Configuration) -> Self {
        Self {
            configuration,
            control: Mutex::new(None),
            generation: AtomicU32::new(0),
            delivered: AtomicU64::new(0),
            visible: AtomicBool::new(true),
        }
    }

    pub fn frames(&self) -> u64 {
        self.delivered.load(Ordering::Acquire)
    }

    pub fn stats(&self) -> Result<ReceiverStats, &'static str> {
        let control = self
            .control
            .lock()
            .map_err(|_| "receiver-state-unavailable")?;
        let mut stats = ReceiverStats {
            generation: None,
            native_received: [0; 3],
            mailbox_replaced: [0; 3],
            active_receivers: [false; 3],
        };
        if let Some(control) = control.as_ref() {
            stats.generation = Some(control.run.context.generation);
            for index in 0..3 {
                let slot = control.run.slots[index]
                    .lock()
                    .map_err(|_| "receiver-slot-unavailable")?;
                stats.native_received[index] = slot.received;
                stats.mailbox_replaced[index] = slot.replaced;
                stats.active_receivers[index] = control.run.playing[index].load(Ordering::Acquire);
            }
        }
        Ok(stats)
    }

    pub async fn start(&self, width: u32, height: u32) -> Result<VideoContext, &'static str> {
        let configuration = self.configuration.with_dimensions(width, height)?;
        let (ready, received) = oneshot::channel();
        let (completed, done) = watch::channel(None);
        let run = {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "receiver-state-unavailable")?;
            if let Some(current) = control.as_ref() {
                if !current.run.stop.is_cancelled() || *current.done.borrow() != Some(Ok(())) {
                    return Err("receiver-transition-in-progress");
                }
            }
            let generation = self
                .generation
                .load(Ordering::Acquire)
                .checked_add(1)
                .ok_or("receiver-generation-exhausted")?;
            self.generation.store(generation, Ordering::Release);
            let run = Arc::new(Run::new(VideoContext {
                generation,
                width,
                height,
            }));
            run.visible
                .store(self.visible.load(Ordering::Acquire), Ordering::Release);
            *control = Some(Control {
                run: run.clone(),
                done,
                sequence: [0; 3],
            });
            run
        };
        let context = run.context;
        tokio::spawn(worker(configuration, run.clone(), ready, completed));
        received
            .await
            .map_err(|_| "receiver-startup-worker-failed")??;
        if run.stop.is_cancelled() {
            return Err("receiver-startup-cancelled");
        }
        Ok(context)
    }

    pub fn frame(&self, request: VideoRequest) -> Result<Vec<u8>, &'static str> {
        let mut control = self
            .control
            .lock()
            .map_err(|_| "receiver-state-unavailable")?;
        let control = control.as_mut().ok_or("stale-video-context")?;
        let run = &control.run;
        if run.context.generation != request.generation || run.stop.is_cancelled() {
            return Err("stale-video-context");
        }
        let index = usize::from(request.stream);
        let slot = run.slots.get(index).ok_or("invalid-stream")?;
        if !run.visible.load(Ordering::Acquire) {
            return Ok(Vec::new());
        }
        run.last_read
            .lock()
            .map_err(|_| "receiver-demand-unavailable")?[index] = Instant::now();
        let delivery = slot.lock().map_err(|_| "receiver-slot-unavailable")?.take();
        let Some(delivery) = delivery.filter(|delivery| delivery.lease.is_alive()) else {
            return Ok(Vec::new());
        };
        let sequence = control.sequence[index]
            .checked_add(1)
            .ok_or("video-sequence-exhausted")?;
        let bytes = FramePacket {
            generation: request.generation,
            stream: request.stream,
            sequence,
            maximum_width: run.context.width,
            maximum_height: run.context.height,
        }
        .encode(delivery.frame)?;
        if run.stop.is_cancelled() || !delivery.lease.is_alive() {
            return Ok(Vec::new());
        }
        control.sequence[index] = sequence;
        self.delivered.fetch_add(1, Ordering::AcqRel);
        Ok(bytes)
    }

    pub fn set_visible(&self, visible: bool) {
        if let Ok(control) = self.control.lock() {
            self.visible.store(visible, Ordering::Release);
            if let Some(control) = control.as_ref() {
                control.run.visible.store(visible, Ordering::Release);
            }
        }
    }

    pub fn cancel(&self) {
        if let Ok(control) = self.control.lock() {
            if let Some(control) = control.as_ref() {
                control.run.cancel();
            }
        }
    }

    pub async fn stop(&self, generation: u32) -> Result<(), &'static str> {
        let mut done = {
            let control = self
                .control
                .lock()
                .map_err(|_| "receiver-state-unavailable")?;
            let control = control
                .as_ref()
                .filter(|control| control.run.context.generation == generation)
                .ok_or("stale-video-context")?;
            control.run.cancel();
            control.done.clone()
        };
        wait(&mut done).await?;
        let mut control = self
            .control
            .lock()
            .map_err(|_| "receiver-state-unavailable")?;
        if control
            .as_ref()
            .is_some_and(|control| control.run.context.generation == generation)
        {
            *control = None;
        }
        Ok(())
    }

    pub async fn shutdown(&self) -> Result<(), &'static str> {
        let generation = self
            .control
            .lock()
            .map_err(|_| "receiver-state-unavailable")?
            .as_ref()
            .map(|control| control.run.context.generation);
        if let Some(generation) = generation {
            self.stop(generation).await?;
        }
        Ok(())
    }
}

async fn wait(done: &mut Completion) -> Result<(), &'static str> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let result = *done.borrow_and_update();
            if let Some(result) = result {
                return result;
            }
            done.changed()
                .await
                .map_err(|_| "receiver-cleanup-worker-failed")?;
        }
    })
    .await
    .map_err(|_| "receiver-cleanup-timeout")?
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

async fn worker(
    configuration: Configuration,
    run: Arc<Run>,
    ready: oneshot::Sender<Result<(), &'static str>>,
    completed: watch::Sender<Option<Result<(), &'static str>>>,
) {
    let _guard = run.stop.clone().drop_guard();
    let owner = SharedAudio::<NoAudio>::new(
        Arc::new(AudioControls::new(AudioSettings::default())),
        CancellationToken::new(),
        |_, _, _| Box::pin(async { Err(MediaError::Microphone) }),
    );
    let mut capture = None;
    let mut pairs = Vec::with_capacity(3);
    let startup = async {
        let selected = configuration.source()?;
        capture = Some(
            ScreenCapture::start_with_audio_runtime(
                &owner,
                selected,
                run.context.width,
                run.context.height,
                30,
                false,
            )
            .await
            .map_err(|_| "receiver-capture-start-failed")?,
        );
        for index in 0..3 {
            pairs.push(Pair::with_slot(
                index,
                capture.as_ref().unwrap().source.clone(),
                None,
                run.slots[index].clone(),
            )?);
            pairs.last_mut().unwrap().negotiate().await?;
            run.playing[index].store(true, Ordering::Release);
        }
        Ok(())
    };
    let started = tokio::select! {
        biased;
        _ = run.stop.cancelled() => Err("receiver-startup-cancelled"),
        result = tokio::time::timeout(Duration::from_secs(15), startup) => result.unwrap_or(Err("receiver-startup-timeout")),
    };
    let failed = started.is_err();
    if ready.send(started).is_err() || failed {
        run.cancel();
    }
    let result = async {
        let mut interval = tokio::time::interval(Duration::from_millis(33));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !run.stop.is_cancelled() {
            tokio::select! { biased; _ = run.stop.cancelled() => break, _ = interval.tick() => {} }
            if capture.as_ref().is_none_or(ScreenCapture::failed) {
                return Err("receiver-capture-failed");
            }
            let last_read = *run
                .last_read
                .lock()
                .map_err(|_| "receiver-demand-unavailable")?;
            for (index, pair) in pairs.iter_mut().enumerate() {
                pair.pending_events().await?;
                let wanted = run.visible.load(Ordering::Acquire)
                    && last_read[index].elapsed() < Duration::from_millis(500);
                if wanted && !pair.is_playing() {
                    pair.resume_receiver()?;
                }
                if !wanted && pair.is_playing() {
                    pair.stop_receiver().await?;
                }
                run.playing[index].store(pair.is_playing(), Ordering::Release);
            }
        }
        Ok(())
    }
    .await;
    if result.is_err() {
        run.cancel();
    }
    let mut clean = true;
    for (index, pair) in pairs.iter_mut().enumerate() {
        pair.close();
        clean &= pair.stop_receiver().await.is_ok();
        run.playing[index].store(false, Ordering::Release);
    }
    drop(pairs);
    drop(capture);
    run.cancel();
    clean &= owner.seal_cleanup().is_ok();
    clean &= matches!(
        tokio::time::timeout(Duration::from_secs(10), owner.wait_for_cleanup()).await,
        Ok(Ok(()))
    );
    completed.send_replace(Some(if clean {
        Ok(())
    } else {
        Err("receiver-cleanup-incomplete")
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> ReceiverSession {
        ReceiverSession::new(
            Configuration::receiver([
                "--fixture-window=123".to_owned(),
                "--fixture-title=zabor-hybrid-capture-0123456789abcdef0123456789abcdef".to_owned(),
            ])
            .unwrap(),
        )
    }

    #[test]
    fn reads_require_the_current_generation_and_stream_and_empty_slots_do_not_count_as_frames() {
        let session = session();
        let run = Arc::new(Run::new(VideoContext {
            generation: 7,
            width: 640,
            height: 360,
        }));
        let (_done, received) = watch::channel(None);
        *session.control.lock().unwrap() = Some(Control {
            run: run.clone(),
            done: received,
            sequence: [0; 3],
        });
        assert!(session
            .frame(VideoRequest {
                generation: 6,
                stream: 0
            })
            .is_err());
        assert!(session
            .frame(VideoRequest {
                generation: 7,
                stream: 3
            })
            .is_err());
        assert!(session
            .frame(VideoRequest {
                generation: 7,
                stream: 0
            })
            .unwrap()
            .is_empty());
        assert_eq!(session.frames(), 0);
        session.set_visible(false);
        let before = run.last_read.lock().unwrap()[0];
        assert!(session
            .frame(VideoRequest {
                generation: 7,
                stream: 0
            })
            .unwrap()
            .is_empty());
        assert_eq!(run.last_read.lock().unwrap()[0], before);
        assert!(!session.visible.load(Ordering::Acquire));
        assert!(!run.visible.load(Ordering::Acquire));
        session.set_visible(true);
        assert!(run.visible.load(Ordering::Acquire));
        run.cancel();
        assert!(session
            .frame(VideoRequest {
                generation: 7,
                stream: 0
            })
            .is_err());
    }

    #[tokio::test]
    async fn stale_stop_never_cancels_a_replacement_and_cleanup_precedes_next_admission() {
        let session = session();
        let run = Arc::new(Run::new(VideoContext {
            generation: 7,
            width: 640,
            height: 360,
        }));
        let (completed, received) = watch::channel(None);
        *session.control.lock().unwrap() = Some(Control {
            run: run.clone(),
            done: received,
            sequence: [0; 3],
        });
        assert!(session.stop(6).await.is_err());
        assert!(!run.stop.is_cancelled());
        run.cancel();
        assert!(session.start(1280, 720).await.is_err());
        completed.send_replace(Some(Ok(())));
        session.stop(7).await.unwrap();
        assert!(session.control.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn generation_exhaustion_and_failed_cleanup_never_admit_another_worker() {
        let session = session();
        session.generation.store(u32::MAX, Ordering::Release);
        assert_eq!(
            session.start(640, 360).await.err(),
            Some("receiver-generation-exhausted")
        );
        assert!(session.control.lock().unwrap().is_none());
        session.generation.store(7, Ordering::Release);
        let run = Arc::new(Run::new(VideoContext {
            generation: 7,
            width: 640,
            height: 360,
        }));
        run.cancel();
        let (_completed, received) = watch::channel(Some(Err("receiver-cleanup-incomplete")));
        *session.control.lock().unwrap() = Some(Control {
            run,
            done: received,
            sequence: [0; 3],
        });
        assert_eq!(
            session.stop(7).await.unwrap_err(),
            "receiver-cleanup-incomplete"
        );
        assert_eq!(
            session.start(640, 360).await.err(),
            Some("receiver-transition-in-progress")
        );
        assert_eq!(session.generation.load(Ordering::Acquire), 7);
        assert!(session.control.lock().unwrap().is_some());
    }

    #[tokio::test]
    async fn closed_completion_channel_is_a_failure_not_a_cleanup_receipt() {
        let (completed, mut received) = watch::channel(None);
        drop(completed);
        assert_eq!(
            wait(&mut received).await.unwrap_err(),
            "receiver-cleanup-worker-failed"
        );
    }
}
