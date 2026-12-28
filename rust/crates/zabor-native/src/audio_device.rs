use crate::audio_route::{DeviceInventory, DeviceRecovery};
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use wasapi::{
    AudioClient, AudioClientProperties, Device, DeviceEnumerator, DeviceState, Direction,
    SampleType, ShareMode, StreamCategory, StreamMode, StreamOption, TimingMode, WasapiError,
    WaveFormat,
};
use zabor_dsp::jitter::Resampler48;

#[derive(Clone)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub input: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("native audio device is unavailable")]
pub struct DeviceError;

struct Com;
impl Com {
    fn initialize() -> Result<Self, DeviceError> {
        wasapi::initialize_mta().ok().map_err(|_| DeviceError)?;
        Ok(Self)
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        wasapi::deinitialize();
    }
}

pub fn devices() -> Result<Vec<AudioDevice>, DeviceError> {
    let _com = Com::initialize()?;
    let enumerator = DeviceEnumerator::new().map_err(|_| DeviceError)?;
    let mut devices = Vec::new();
    for (direction, input) in [(Direction::Capture, true), (Direction::Render, false)] {
        for device in &enumerator
            .get_device_collection(&direction)
            .map_err(|_| DeviceError)?
        {
            let device = device.map_err(|_| DeviceError)?;
            if device.get_state().ok() != Some(DeviceState::Active) {
                continue;
            }
            devices.push(AudioDevice {
                id: device.get_id().map_err(|_| DeviceError)?,
                name: device.get_friendlyname().map_err(|_| DeviceError)?,
                input,
            });
        }
    }
    Ok(devices)
}

fn select(id: &str, direction: &Direction) -> Result<Device, DeviceError> {
    let enumerator = DeviceEnumerator::new().map_err(|_| DeviceError)?;
    if id.is_empty() || id == "default" {
        enumerator
            .get_default_device(direction)
            .map_err(|_| DeviceError)
    } else {
        let device = enumerator.get_device(id).map_err(|_| DeviceError)?;
        if device.get_state().ok() != Some(DeviceState::Active)
            || device.get_direction() != *direction
        {
            return Err(DeviceError);
        }
        Ok(device)
    }
}

fn inventory(direction: &Direction) -> Result<DeviceInventory, DeviceError> {
    let enumerator = DeviceEnumerator::new().map_err(|_| DeviceError)?;
    let mut endpoints = Vec::new();
    for device in &enumerator
        .get_device_collection(direction)
        .map_err(|_| DeviceError)?
    {
        let Ok(device) = device else { continue };
        if device.get_state().ok() == Some(DeviceState::Active) {
            if let Ok(id) = device.get_id() {
                endpoints.push(id);
            }
        }
    }
    let default = enumerator
        .get_default_device(direction)
        .ok()
        .and_then(|device| device.get_id().ok());
    Ok(DeviceInventory { endpoints, default })
}

type InventoryReader = Box<dyn FnMut(&Direction) -> Result<DeviceInventory, DeviceError> + Send>;

struct ManagedRoute {
    select: Box<dyn Fn() -> Result<String, DeviceError> + Send>,
    low_latency: Box<dyn Fn() -> bool + Send>,
    restarting: Box<dyn FnMut() + Send>,
    direction: Direction,
    checked_at: Instant,
    active: Option<String>,
    requested: String,
    requested_low_latency: bool,
    inventory: InventoryReader,
}

impl ManagedRoute {
    fn new<S, R>(
        select: S,
        low_latency: impl Fn() -> bool + Send + 'static,
        restarting: R,
        direction: Direction,
    ) -> Self
    where
        S: Fn() -> Result<String, DeviceError> + Send + 'static,
        R: FnMut() + Send + 'static,
    {
        Self {
            select: Box::new(select),
            low_latency: Box::new(low_latency),
            restarting: Box::new(restarting),
            direction,
            checked_at: Instant::now(),
            active: None,
            requested: String::new(),
            requested_low_latency: false,
            inventory: Box::new(inventory),
        }
    }

    fn target(&mut self) -> Result<String, DeviceError> {
        (self.inventory)(&self.direction)?
            .resolve(&self.requested)
            .ok_or(DeviceError)
    }

    fn selection_changed(&self) -> bool {
        (self.low_latency)() != self.requested_low_latency
            || (self.select)()
                .map(|requested| requested != self.requested)
                .unwrap_or(true)
    }

    #[cfg(test)]
    fn changed(&mut self) -> bool {
        self.changed_with_inventory(true)
    }

    fn changed_with_inventory(&mut self, check_inventory: bool) -> bool {
        if self.selection_changed() {
            return true;
        }
        if !check_inventory || self.checked_at.elapsed() < Duration::from_millis(2000) {
            return false;
        }
        self.checked_at = Instant::now();
        match (self.inventory)(&self.direction) {
            Ok(devices) => devices.resolve(&self.requested) != self.active,
            Err(_) => false,
        }
    }
}

fn stream_buffer_duration_hns(direction: &Direction, minimum: i64, low_latency: bool) -> i64 {
    if !low_latency && matches!(direction, Direction::Capture) {
        minimum.max(500_000)
    } else {
        minimum.max(100_000)
    }
}

#[cfg(test)]
fn run_sessions<F>(
    id: &str,
    stop: &CancellationToken,
    ready: &mpsc::SyncSender<Result<(), DeviceError>>,
    route: Option<ManagedRoute>,
    mut run: F,
) -> Result<(), DeviceError>
where
    F: FnMut(&str, bool, &mut dyn FnMut() -> bool, &dyn Fn()) -> Result<(), DeviceError>,
{
    run_sessions_checked(id, stop, ready, route, |id, low_latency, changed, started| {
        run(id, low_latency, &mut || changed(true), started)
    })
}

fn run_sessions_checked<F>(
    id: &str,
    stop: &CancellationToken,
    ready: &mpsc::SyncSender<Result<(), DeviceError>>,
    mut route: Option<ManagedRoute>,
    mut run: F,
) -> Result<(), DeviceError>
where
    F: FnMut(&str, bool, &mut dyn FnMut(bool) -> bool, &dyn Fn()) -> Result<(), DeviceError>,
{
    let notified = std::cell::Cell::new(false);
    let mut recovery = DeviceRecovery::default();
    let mut fallback_endpoint = None;
    loop {
        if stop.is_cancelled() {
            return Ok(());
        }
        if recovery.expired(Instant::now()) {
            return Err(DeviceError);
        }
        if !recovery.can_retry(Instant::now()) {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        let target = match &mut route {
            Some(route) => (route.select)().and_then(|requested| {
                route.requested = requested;
                route.requested_low_latency = (route.low_latency)();
                route.target()
            }),
            None => Ok(id.to_owned()),
        };
        if stop.is_cancelled() {
            return Ok(());
        }
        let started_at = std::cell::Cell::new(None);
        let result = match target {
            Ok(target) => {
                let mut low_latency = false;
                if let Some(route) = &mut route {
                    (route.restarting)();
                    route.active = Some(target.clone());
                    route.checked_at = Instant::now();
                    if !route.requested_low_latency || fallback_endpoint.as_ref() != Some(&target) {
                        fallback_endpoint = None;
                    }
                    low_latency = route.requested_low_latency && fallback_endpoint.is_none();
                }
                let result = run(
                    &target,
                    low_latency,
                    &mut |check_inventory| {
                        stop.is_cancelled()
                            || route
                                .as_mut()
                                .is_some_and(|route| route.changed_with_inventory(check_inventory))
                    },
                    &|| {
                        started_at.set(Some(Instant::now()));
                        if !notified.replace(true) {
                            let _ = ready.send(Ok(()));
                        }
                    },
                );
                if low_latency && result.is_err() {
                    fallback_endpoint = Some(target);
                }
                result
            }
            Err(error) => Err(error),
        };
        if stop.is_cancelled() {
            return Ok(());
        }
        let Some(route) = &mut route else {
            return result;
        };
        (route.restarting)();
        if result.is_ok() && (route.low_latency)() != route.requested_low_latency {
            recovery.recovered();
            continue;
        }
        if started_at
            .get()
            .is_some_and(|start| start.elapsed() >= Duration::from_millis(500))
        {
            recovery.recovered();
        }
        recovery.lost(Instant::now());
        if result.is_err() {
            recovery.failed(Instant::now());
        }
    }
}

fn decode_native_sample(bytes: &[u8], bits: u16, sample_type: SampleType) -> f32 {
    match (sample_type, bits) {
        (SampleType::Float, 32) if bytes.len() >= 4 => {
            let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            if v.is_finite() { v } else { 0.0 }
        }
        (SampleType::Int, 16) if bytes.len() >= 2 => {
            f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32768.0
        }
        (SampleType::Int, 32) if bytes.len() >= 4 => {
            i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32 / 2_147_483_648.0
        }
        _ => 0.0,
    }
}

fn encode_native_sample(sample: f32, dst: &mut [u8], bits: u16, sample_type: SampleType) {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    match (sample_type, bits) {
        (SampleType::Float, 32) if dst.len() >= 4 => {
            dst[..4].copy_from_slice(&clamped.to_le_bytes());
        }
        (SampleType::Int, 16) if dst.len() >= 2 => {
            let v = (clamped * 32767.0).round() as i16;
            dst[..2].copy_from_slice(&v.to_le_bytes());
        }
        (SampleType::Int, 32) if dst.len() >= 4 => {
            let v = (f64::from(clamped) * 2_147_483_647.0).round() as i32;
            dst[..4].copy_from_slice(&v.to_le_bytes());
        }
        _ => {}
    }
}

fn category_code(cat: StreamCategory) -> u8 {
    match cat {
        StreamCategory::GameChat => 1,
        StreamCategory::Communications => 2,
        StreamCategory::GameEffects => 3,
        StreamCategory::Speech => 4,
        StreamCategory::Other => 5,
        _ => 0,
    }
}

fn period_to_us(frames: u32, sample_rate: u32) -> u32 {
    ((u64::from(frames) * 1_000_000) / u64::from(sample_rate.max(1))) as u32
}

fn effective_period_us(period_us: u32, sample_rate: u32) -> u32 {
    period_us.saturating_add(if sample_rate != 48_000 { 2_670 } else { 0 })
}

fn initialize(
    device: &Device,
    direction: &Direction,
    channels: usize,
    low_latency: bool,
) -> Result<(AudioClient, wasapi::Handle, Option<usize>, WaveFormat, bool, u8, u32), DeviceError> {
    let format = WaveFormat::new(32, 32, &SampleType::Float, 48000, channels, None);
    if low_latency {
        let candidates = [
            (StreamCategory::GameChat, true),
            (StreamCategory::GameEffects, true),
            (StreamCategory::Media, true),
            (StreamCategory::Communications, true),
            (StreamCategory::Speech, true),
            (StreamCategory::Other, true),
            (StreamCategory::GameChat, false),
            (StreamCategory::GameEffects, false),
            (StreamCategory::Media, false),
            (StreamCategory::Communications, false),
            (StreamCategory::Speech, false),
            (StreamCategory::Other, false),
        ];
        let mut best: Option<(StreamCategory, bool, WaveFormat, u32, u32, u32)> = None;
        let mut best_min_period_us: u32 = u32::MAX;
        for (cat, attempt_raw) in candidates {
            let Ok(client) = device.get_iaudioclient() else {
                continue;
            };
            let props = if attempt_raw {
                AudioClientProperties::new()
                    .set_category(cat)
                    .set_option(StreamOption::Raw)
            } else {
                AudioClientProperties::new().set_category(cat)
            };
            if attempt_raw {
                if client.set_properties(props).is_err() {
                    continue;
                }
            } else {
                let _ = client.set_properties(props);
            }
            let Ok(mix_format) = client.get_mixformat() else {
                continue;
            };
            let sample_type_ok = matches!(
                (mix_format.get_subformat(), mix_format.get_bitspersample()),
                (Ok(SampleType::Float), 32) | (Ok(SampleType::Int), 16 | 32)
            );
            if !sample_type_ok || mix_format.get_nchannels() == 0 {
                continue;
            }
            let mut fmt_candidates: Vec<WaveFormat> = vec![mix_format.clone()];
            if matches!(direction, Direction::Render) {
                let mix_rate = mix_format.get_samplespersec();
                let mix_ch = mix_format.get_nchannels();
                let extras = [
                    WaveFormat::new(32, 32, &SampleType::Float, 48_000, 2, None),
                    WaveFormat::new(32, 32, &SampleType::Float, mix_rate as usize, 1, None),
                    WaveFormat::new(32, 32, &SampleType::Float, 48_000, 1, None),
                ];
                for cand in extras {
                    let cand_rate = cand.get_samplespersec();
                    let cand_ch = cand.get_nchannels();
                    let same_as_mix = cand_rate == mix_rate
                        && cand_ch == mix_ch
                        && matches!(mix_format.get_subformat(), Ok(SampleType::Float))
                        && mix_format.get_bitspersample() == 32;
                    if same_as_mix {
                        continue;
                    }
                    let already = fmt_candidates.iter().any(|existing| {
                        existing.get_samplespersec() == cand_rate
                            && existing.get_nchannels() == cand_ch
                            && matches!(existing.get_subformat(), Ok(SampleType::Float))
                            && existing.get_bitspersample() == 32
                    });
                    if !already && matches!(client.is_supported(&cand, &ShareMode::Shared), Ok(None))
                    {
                        fmt_candidates.push(cand);
                    }
                }
            }
            let mut hit_floor = false;
            for cand in fmt_candidates {
                let rate = cand.get_samplespersec();
                let nch = cand.get_nchannels();
                if let Ok(period) = client.get_shared_mode_engine_period(&cand) {
                    if period.min == 0 {
                        continue;
                    }
                    let p_us = period_to_us(period.min, rate);
                    let eff_us = effective_period_us(p_us, rate);
                    if p_us < best_min_period_us {
                        best_min_period_us = p_us;
                    }
                    let better = match &best {
                        None => true,
                        Some((best_cat, best_raw, best_fmt, _, _, best_eff)) => {
                            if eff_us != *best_eff {
                                eff_us < *best_eff
                            } else if attempt_raw != *best_raw {
                                attempt_raw
                            } else if (rate == 48_000) != (best_fmt.get_samplespersec() == 48_000)
                            {
                                rate == 48_000
                            } else if (nch >= 2) != (best_fmt.get_nchannels() >= 2) {
                                nch >= 2
                            } else {
                                matches!(cat, StreamCategory::GameChat)
                                    && !matches!(best_cat, StreamCategory::GameChat)
                            }
                        }
                    };
                    if better {
                        best = Some((cat, attempt_raw, cand, period.min, p_us, eff_us));
                    }
                    if attempt_raw && rate == 48_000 && period.min <= 48 && nch >= 2 {
                        hit_floor = true;
                        break;
                    }
                }
            }
            if hit_floor {
                break;
            }
        }
        let discovered_min_us = if best_min_period_us == u32::MAX {
            0
        } else {
            best_min_period_us
        };
        let mut order: Vec<(StreamCategory, bool, Option<WaveFormat>)> =
            Vec::with_capacity(candidates.len() + 1);
        if let Some((cat, raw, fmt, _, _, _)) = best {
            order.push((cat, raw, Some(fmt)));
        }
        for (cat, raw) in candidates {
            if !order
                .iter()
                .any(|(c, r, f)| *c == cat && *r == raw && f.is_none())
            {
                order.push((cat, raw, None));
            }
        }
        for (cat, attempt_raw, forced_fmt) in order {
            let Ok(mut client) = device.get_iaudioclient() else {
                continue;
            };
            let props = if attempt_raw {
                AudioClientProperties::new()
                    .set_category(cat)
                    .set_option(StreamOption::Raw)
            } else {
                AudioClientProperties::new().set_category(cat)
            };
            if attempt_raw {
                if client.set_properties(props).is_err() {
                    continue;
                }
            } else {
                let _ = client.set_properties(props);
            }
            let fmt = match forced_fmt {
                Some(f) => f,
                None => {
                    let Ok(mix_format) = client.get_mixformat() else {
                        continue;
                    };
                    let sample_type_ok = matches!(
                        (mix_format.get_subformat(), mix_format.get_bitspersample()),
                        (Ok(SampleType::Float), 32) | (Ok(SampleType::Int), 16 | 32)
                    );
                    if !sample_type_ok || mix_format.get_nchannels() == 0 {
                        continue;
                    }
                    mix_format
                }
            };
            if let Ok(period) = client.get_shared_mode_engine_period(&fmt) {
                if period.min > 0
                    && client
                        .initialize_shared_audio_stream(&fmt, TimingMode::Events, period.min)
                        .is_ok()
                {
                    if let Ok(event) = client.set_get_eventhandle() {
                        let p_us = period_to_us(period.min, fmt.get_samplespersec());
                        let min_us = if discovered_min_us > 0 {
                            discovered_min_us.min(p_us)
                        } else {
                            p_us
                        };
                        return Ok((
                            client,
                            event,
                            Some(period.min as usize),
                            fmt,
                            attempt_raw,
                            category_code(cat),
                            min_us,
                        ));
                    }
                }
            }
        }
    }
    let mut client = device.get_iaudioclient().map_err(|_| DeviceError)?;
    let _ = client.set_properties(AudioClientProperties::new().set_category(StreamCategory::Media));
    let (default, minimum) = client.get_device_period().map_err(|_| DeviceError)?;
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: stream_buffer_duration_hns(direction, minimum, low_latency),
    };
    client
        .initialize_client(&format, direction, &mode)
        .map_err(|_| DeviceError)?;
    let event = client.set_get_eventhandle().map_err(|_| DeviceError)?;
    let period = (default > 0 && low_latency)
        .then(|| (default as u64 * 48).div_ceil(10_000) as usize);
    let min_us = if minimum > 0 {
        (minimum as u64 / 10) as u32
    } else {
        0
    };
    Ok((client, event, period, format, false, 0, min_us))
}

#[cfg(test)]
fn drain_capture<C>(
    queue: &mut VecDeque<u8>,
    samples: &mut [f32; 960],
    channels: usize,
    gap: &mut bool,
    process: &mut C,
    changed: &mut dyn FnMut() -> bool,
) -> bool
where
    C: FnMut(&[f32], usize, bool),
{
    let bytes = 480 * channels * 4;
    while queue.len() >= bytes {
        if changed() {
            return true;
        }
        let data = queue.make_contiguous();
        for (sample, data) in samples[..480 * channels]
            .iter_mut()
            .zip(data[..bytes].as_chunks::<4>().0)
        {
            let value = f32::from_le_bytes(*data);
            *sample = if value.is_finite() { value } else { 0.0 };
        }
        queue.drain(..bytes);
        process(&samples[..480 * channels], channels, *gap);
        *gap = false;
    }
    false
}

fn drain_capture_quantum<C>(
    queue: &mut Vec<f32>,
    channels: usize,
    quantum: usize,
    gap: &mut bool,
    process: &mut C,
    changed: &mut dyn FnMut() -> bool,
) -> bool
where
    C: FnMut(&[f32], usize, bool),
{
    let step = quantum * channels;
    while queue.len() >= step {
        if changed() {
            return true;
        }
        process(&queue[..step], channels, *gap);
        queue.drain(..step);
        *gap = false;
    }
    false
}

pub struct DeviceStream {
    stop: CancellationToken,
    failed: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    worker: Mutex<DeviceWorker>,
}

struct DeviceWorker {
    thread: Option<JoinHandle<()>>,
    join_failed: bool,
}

struct DeviceWorkerFinished(Arc<AtomicBool>);

impl Drop for DeviceWorkerFinished {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CaptureStreamStats {
    pub category_code: u8,
    pub period_us: u32,
    pub min_period_us: u32,
    pub quantum_samples: u32,
    pub sample_rate: u32,
    pub resampling: bool,
    pub raw_enabled: bool,
    pub mmcss_active: bool,
    pub discontinuities: u64,
    pub overruns: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderStreamStats {
    pub category_code: u8,
    pub period_us: u32,
    pub min_period_us: u32,
    pub target_padding_us: u32,
    pub late_write_us: u32,
    pub sample_rate: u32,
    pub resampling: bool,
    pub raw_enabled: bool,
    pub mmcss_active: bool,
    pub underruns: u64,
}

impl DeviceStream {
    pub fn capture<F, C>(id: String, loopback: bool, make_processor: F) -> Result<Self, DeviceError>
    where
        F: FnOnce(CancellationToken) -> Result<C, DeviceError> + Send + 'static,
        C: FnMut(&[f32], usize, bool) + 'static,
    {
        Self::capture_routed(
            id,
            loopback,
            make_processor,
            |_| {},
            CancellationToken::new(),
            None,
        )
    }

    pub fn capture_managed<S, R, F, C>(
        select: S,
        low_latency: impl Fn() -> bool + Send + 'static,
        restarting: R,
        make_processor: F,
        stop: CancellationToken,
    ) -> Result<Self, DeviceError>
    where
        S: Fn() -> Result<String, DeviceError> + Send + 'static,
        R: FnMut() + Send + 'static,
        F: FnOnce(CancellationToken) -> Result<C, DeviceError> + Send + 'static,
        C: FnMut(&[f32], usize, bool) + 'static,
    {
        Self::capture_managed_with_stats(
            select,
            low_latency,
            restarting,
            make_processor,
            |_| {},
            stop,
        )
    }

    pub fn capture_managed_with_stats<S, R, F, C, D>(
        select: S,
        low_latency: impl Fn() -> bool + Send + 'static,
        restarting: R,
        make_processor: F,
        stats: D,
        stop: CancellationToken,
    ) -> Result<Self, DeviceError>
    where
        S: Fn() -> Result<String, DeviceError> + Send + 'static,
        R: FnMut() + Send + 'static,
        F: FnOnce(CancellationToken) -> Result<C, DeviceError> + Send + 'static,
        C: FnMut(&[f32], usize, bool) + 'static,
        D: FnMut(CaptureStreamStats) + Send + 'static,
    {
        Self::capture_routed(
            String::new(),
            false,
            make_processor,
            stats,
            stop,
            Some(ManagedRoute::new(select, low_latency, restarting, Direction::Capture)),
        )
    }

    fn capture_routed<F, C, D>(
        id: String,
        loopback: bool,
        make_processor: F,
        mut stats: D,
        stop: CancellationToken,
        route: Option<ManagedRoute>,
    ) -> Result<Self, DeviceError>
    where
        F: FnOnce(CancellationToken) -> Result<C, DeviceError> + Send + 'static,
        C: FnMut(&[f32], usize, bool) + 'static,
        D: FnMut(CaptureStreamStats) + Send + 'static,
    {
        let watch_stall = route.is_some();
        Self::spawn("zabor-capture", stop, move |stop, ready| {
            let _com = Com::initialize()?;
            let _mmcss = zabor_desktop_platform::mmcss::MmcssGuard::pro_audio();
            let mmcss_active = _mmcss.is_some();
            if stop.is_cancelled() {
                return Ok(());
            }
            let mut process = make_processor(stop.clone())?;
            if stop.is_cancelled() {
                return Err(DeviceError);
            }
            run_sessions_checked(&id, &stop, &ready, route, |id, low_latency, changed, started| {
                if changed(true) {
                    return Ok(());
                }
                let device = select(
                    id,
                    &if loopback {
                        Direction::Render
                    } else {
                        Direction::Capture
                    },
                )?;
                let channels = if loopback {
                    2
                } else {
                    usize::from(
                        device
                            .get_iaudioclient()
                            .map_err(|_| DeviceError)?
                            .get_mixformat()
                            .map_err(|_| DeviceError)?
                            .get_nchannels(),
                    )
                    .clamp(1, 2)
                };
                let (client, event, period, active_fmt, raw_enabled, cat_code, min_period_us) =
                    initialize(&device, &Direction::Capture, channels, low_latency)?;
                let capture = client.get_audiocaptureclient().map_err(|_| DeviceError)?;
                let native_rate = active_fmt.get_samplespersec();
                let native_ch = usize::from(active_fmt.get_nchannels()).max(1);
                let out_ch = native_ch.min(2);
                let native_bits = active_fmt.get_bitspersample();
                let native_bps = usize::from(native_bits / 8).max(1);
                let native_type = active_fmt.get_subformat().unwrap_or(SampleType::Float);
                let block_align = (active_fmt.get_blockalign() as usize).max(native_ch * native_bps);
                let mut resampler = Resampler48::new(native_rate, 48_000, out_ch, 128);
                let resampling = resampler.as_ref().is_some_and(|r| !r.is_passthrough());
                let period_frames = period.unwrap_or(480).max(1);
                let period_48k = ((period_frames as u64 * 48_000) / u64::from(native_rate.max(1)))
                    .clamp(48, 480) as usize;
                let period_us =
                    ((period_frames as u64 * 1_000_000) / u64::from(native_rate.max(1))) as u32;
                let quantum = if low_latency && period.is_some_and(|p| p <= 240) {
                    period_48k.min(120)
                } else if low_latency && period.is_some_and(|p| p < 480) {
                    period_48k.min(240)
                } else {
                    480
                };
                let base_stats = CaptureStreamStats {
                    category_code: cat_code,
                    period_us,
                    min_period_us,
                    quantum_samples: quantum as u32,
                    sample_rate: native_rate,
                    resampling,
                    raw_enabled,
                    mmcss_active,
                    discontinuities: 0,
                    overruns: 0,
                };
                stats(base_stats);
                let mut raw_queue = VecDeque::with_capacity(block_align * 960 * 4);
                let mut decoded = Vec::with_capacity(1920);
                let mut pcm48 = Vec::with_capacity(1920);
                let max_pcm = 480 * out_ch * 6;
                if changed(false) {
                    return Ok(());
                }
                client.start_stream().map_err(|_| DeviceError)?;
                started();
                let result = (|| {
                    let mut gap = true;
                    let mut last_event = Instant::now();
                    while !stop.is_cancelled() {
                        if changed(true) {
                            return Ok(());
                        }
                        match event.wait_for_event(50) {
                            Ok(()) => {
                                last_event = Instant::now();
                            }
                            Err(WasapiError::EventTimeout)
                                if !watch_stall
                                    || last_event.elapsed() < Duration::from_secs(2) =>
                            {
                                continue
                            }
                            Err(_) => return Err(DeviceError),
                        }
                        while capture
                            .get_next_packet_size()
                            .map_err(|_| DeviceError)?
                            .is_some_and(|frames| frames > 0)
                        {
                            if changed(false) {
                                return Ok(());
                            }
                            let old = raw_queue.len();
                            let info = capture
                                .read_from_device_to_deque(&mut raw_queue)
                                .map_err(|_| DeviceError)?;
                            if info.flags.data_discontinuity {
                                raw_queue.drain(..old);
                                decoded.clear();
                                pcm48.clear();
                                if let Some(r) = &mut resampler {
                                    r.reset();
                                }
                                gap = true;
                                stats(CaptureStreamStats {
                                    discontinuities: 1,
                                    ..base_stats
                                });
                            }
                            let available_frames = raw_queue.len() / block_align;
                            if available_frames > 0 {
                                let take_bytes = available_frames * block_align;
                                let data = raw_queue.make_contiguous();
                                decoded.clear();
                                for frame in data[..take_bytes].chunks_exact(block_align) {
                                    for c in 0..out_ch {
                                        let offset = c * native_bps;
                                        decoded.push(decode_native_sample(
                                            &frame[offset..offset + native_bps],
                                            native_bits,
                                            native_type,
                                        ));
                                    }
                                }
                                raw_queue.drain(..take_bytes);
                                if let Some(r) = &mut resampler {
                                    r.process_interleaved(&decoded, &mut pcm48);
                                } else {
                                    pcm48.extend_from_slice(&decoded);
                                }
                            }
                            if pcm48.len() > max_pcm {
                                pcm48.clear();
                                gap = true;
                                stats(CaptureStreamStats {
                                    overruns: 1,
                                    ..base_stats
                                });
                            }
                            if drain_capture_quantum(
                                &mut pcm48,
                                out_ch,
                                quantum,
                                &mut gap,
                                &mut process,
                                &mut || changed(false),
                            ) {
                                return Ok(());
                            }
                        }
                    }
                    Ok(())
                })();
                let _ = client.stop_stream();
                result
            })
        })
    }

    pub fn render<F>(id: String, mut render: F) -> Result<Self, DeviceError>
    where
        F: FnMut(&mut [f32]) + Send + 'static,
    {
        Self::render_with_feedback(id, move |samples| render(samples), |_, _| {})
    }

    pub fn render_with_feedback<F, P>(id: String, render: F, played: P) -> Result<Self, DeviceError>
    where
        F: FnMut(&mut [f32]) + Send + 'static,
        P: FnMut(&[f32], u32) + Send + 'static,
    {
        Self::render_routed(id, render, played, |_| {}, CancellationToken::new(), None)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_managed<S, R, F, P, D>(
        select: S,
        low_latency: impl Fn() -> bool + Send + 'static,
        restarting: R,
        render: F,
        played: P,
        stats: D,
        stop: CancellationToken,
    ) -> Result<Self, DeviceError>
    where
        S: Fn() -> Result<String, DeviceError> + Send + 'static,
        R: FnMut() + Send + 'static,
        F: FnMut(&mut [f32]) + Send + 'static,
        P: FnMut(&[f32], u32) + Send + 'static,
        D: FnMut(RenderStreamStats) + Send + 'static,
    {
        Self::render_routed(
            String::new(),
            render,
            played,
            stats,
            stop,
            Some(ManagedRoute::new(select, low_latency, restarting, Direction::Render)),
        )
    }

    fn render_routed<F, P, D>(
        id: String,
        mut render: F,
        mut played: P,
        mut stats: D,
        stop: CancellationToken,
        route: Option<ManagedRoute>,
    ) -> Result<Self, DeviceError>
    where
        F: FnMut(&mut [f32]) + Send + 'static,
        P: FnMut(&[f32], u32) + Send + 'static,
        D: FnMut(RenderStreamStats) + Send + 'static,
    {
        let watch_stall = route.is_some();
        Self::spawn("zabor-playback", stop, move |stop, ready| {
            let _com = Com::initialize()?;
            let _mmcss = zabor_desktop_platform::mmcss::MmcssGuard::pro_audio();
            let mmcss_active = _mmcss.is_some();
            run_sessions_checked(&id, &stop, &ready, route, |id, low_latency, changed, started| {
                if changed(true) {
                    return Ok(());
                }
                let device = select(id, &Direction::Render)?;
                let (client, event, period, active_fmt, raw_enabled, cat_code, min_period_us) =
                    initialize(&device, &Direction::Render, 2, low_latency)?;
                let output = client.get_audiorenderclient().map_err(|_| DeviceError)?;
                let capacity = client.get_buffer_size().map_err(|_| DeviceError)? as usize;
                if capacity == 0 || capacity > 48000 {
                    return Err(DeviceError);
                }
                let native_rate = active_fmt.get_samplespersec();
                let native_ch = usize::from(active_fmt.get_nchannels()).max(1);
                let native_bits = active_fmt.get_bitspersample();
                let native_bps = usize::from(native_bits / 8).max(1);
                let native_type = active_fmt.get_subformat().unwrap_or(SampleType::Float);
                let block_align = (active_fmt.get_blockalign() as usize).max(native_ch * native_bps);
                let period_frames = period.unwrap_or(480).max(1);
                let mut target_padding = if low_latency {
                    capacity.min(period_frames.saturating_add(24))
                } else {
                    capacity.min(period_frames.saturating_add(period_frames / 2).max(480))
                };
                let period_us =
                    ((period_frames as u64 * 1_000_000) / u64::from(native_rate.max(1))) as u32;
                let late_timer = if low_latency && period_us >= 3_000 {
                    zabor_desktop_platform::mmcss::HighResWaitableTimer::new()
                } else {
                    None
                };
                let max_late_write_us = period_us.saturating_sub(1_200);
                let mut adaptive_ceiling_us = max_late_write_us;
                let mut late_write_us = if late_timer.is_some() {
                    period_us.saturating_sub(2_000).min(max_late_write_us)
                } else {
                    0
                };
                let mut last_underrun_at = Instant::now();
                let mut last_ramp_at = Instant::now();
                let mut recent_underrun_at: Option<Instant> = None;
                let mut resampler = Resampler48::new(48_000, native_rate, 2, 128);
                let resampling = resampler.as_ref().is_some_and(|r| !r.is_passthrough());
                let target_padding_us =
                    ((target_padding as u64 * 1_000_000) / u64::from(native_rate.max(1))) as u32;
                stats(RenderStreamStats {
                    category_code: cat_code,
                    period_us,
                    min_period_us,
                    target_padding_us,
                    late_write_us,
                    sample_rate: native_rate,
                    resampling,
                    raw_enabled,
                    mmcss_active,
                    underruns: 0,
                });
                let mut samples = vec![0.0_f32; capacity * 2];
                let mut out_resampled = Vec::with_capacity(capacity * 2);
                let mut bytes = vec![0_u8; capacity * block_align];
                let mut underrun_window: VecDeque<Instant> = VecDeque::with_capacity(8);
                if changed(false) {
                    return Ok(());
                }
                output
                    .write_to_device(target_padding, &bytes[..target_padding * block_align], None)
                    .map_err(|_| DeviceError)?;
                client.start_stream().map_err(|_| DeviceError)?;
                started();
                let result = (|| {
                    const RENDER_FADE_IN_FRAMES: usize = 480;
                    let mut fade_in_pos = 0usize;
                    let mut last_stereo = [0.0_f32; 2];
                    let mut last_event = Instant::now();
                    let fade_out_and_drain = |last: [f32; 2],
                                              bytes_buf: &mut [u8],
                                              out_client: &wasapi::AudioRenderClient,
                                              audio_client: &wasapi::AudioClient| {
                        if last[0].abs() < 1e-4 && last[1].abs() < 1e-4 {
                            return;
                        }
                        if let Ok(cur_pad) = audio_client.get_current_padding() {
                            let cur_pad = cur_pad as usize;
                            let avail = capacity.saturating_sub(cur_pad);
                            let n = avail.min(240);
                            if n >= 16 && cur_pad <= 240 {
                                bytes_buf[..n * block_align].fill(0);
                                for i in 0..n {
                                    let t = (i + 1) as f32 / n as f32;
                                    let w = 0.5 * (1.0 + (std::f32::consts::PI * t).cos());
                                    let base = i * block_align;
                                    for c in 0..native_ch.min(2) {
                                        encode_native_sample(
                                            last[c] * w,
                                            &mut bytes_buf
                                                [base + c * native_bps..base + (c + 1) * native_bps],
                                            native_bits,
                                            native_type,
                                        );
                                    }
                                }
                                let _ = out_client.write_to_device(
                                    n,
                                    &bytes_buf[..n * block_align],
                                    None,
                                );
                                std::thread::sleep(Duration::from_millis(6));
                            }
                        }
                    };
                    while !stop.is_cancelled() {
                        if changed(true) {
                            fade_out_and_drain(last_stereo, &mut bytes, &output, &client);
                            return Ok(());
                        }
                        match event.wait_for_event(50) {
                            Ok(()) => {
                                last_event = Instant::now();
                            }
                            Err(WasapiError::EventTimeout)
                                if !watch_stall
                                    || last_event.elapsed() < Duration::from_secs(2) =>
                            {
                                continue
                            }
                            Err(_) => return Err(DeviceError),
                        }
                        let mut padding = client.get_current_padding().map_err(|_| DeviceError)? as usize;
                        if padding > capacity {
                            return Err(DeviceError);
                        }
                        if padding == 0 && target_padding > period_frames {
                            let now = Instant::now();
                            while underrun_window
                                .front()
                                .is_some_and(|t| now.saturating_duration_since(*t) > Duration::from_secs(2))
                            {
                                underrun_window.pop_front();
                            }
                            underrun_window.push_back(now);
                            if late_write_us > 0 && underrun_window.len() >= 2 {
                                underrun_window.clear();
                                if recent_underrun_at
                                    .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(20))
                                {
                                    adaptive_ceiling_us =
                                        late_write_us.saturating_sub(400).max(period_us / 2);
                                }
                                recent_underrun_at = Some(now);
                                last_underrun_at = now;
                                late_write_us = late_write_us.saturating_sub(1_250);
                                let target_padding_us = ((target_padding as u64 * 1_000_000)
                                    / u64::from(native_rate.max(1))) as u32;
                                stats(RenderStreamStats {
                                    category_code: cat_code,
                                    period_us,
                                    min_period_us,
                                    target_padding_us,
                                    late_write_us,
                                    sample_rate: native_rate,
                                    resampling,
                                    raw_enabled,
                                    mmcss_active,
                                    underruns: 1,
                                });
                            } else if late_write_us == 0 && underrun_window.len() >= 3 {
                                underrun_window.clear();
                                target_padding = (target_padding + period_frames).min(capacity);
                                let target_padding_us = ((target_padding as u64 * 1_000_000)
                                    / u64::from(native_rate.max(1))) as u32;
                                stats(RenderStreamStats {
                                    category_code: cat_code,
                                    period_us,
                                    min_period_us,
                                    target_padding_us,
                                    late_write_us,
                                    sample_rate: native_rate,
                                    resampling,
                                    raw_enabled,
                                    mmcss_active,
                                    underruns: 1,
                                });
                            }
                        }
                        if target_padding.saturating_sub(padding) == 0 {
                            continue;
                        }
                        if late_write_us > 0 {
                            if let Some(timer) = &late_timer {
                                timer.wait_us_precise(late_write_us, 300);
                            }
                            if stop.is_cancelled() || changed(false) {
                                fade_out_and_drain(last_stereo, &mut bytes, &output, &client);
                                return Ok(());
                            }
                            let after_padding =
                                client.get_current_padding().map_err(|_| DeviceError)? as usize;
                            if after_padding > capacity {
                                return Err(DeviceError);
                            }
                            let now = Instant::now();
                            if after_padding == 0 && target_padding > period_frames {
                                if recent_underrun_at
                                    .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_secs(20))
                                {
                                    adaptive_ceiling_us =
                                        late_write_us.saturating_sub(400).max(period_us / 2);
                                }
                                recent_underrun_at = Some(now);
                                last_underrun_at = now;
                                late_write_us = late_write_us.saturating_sub(1_250);
                                let target_padding_us = ((target_padding as u64 * 1_000_000)
                                    / u64::from(native_rate.max(1))) as u32;
                                stats(RenderStreamStats {
                                    category_code: cat_code,
                                    period_us,
                                    min_period_us,
                                    target_padding_us,
                                    late_write_us,
                                    sample_rate: native_rate,
                                    resampling,
                                    raw_enabled,
                                    mmcss_active,
                                    underruns: 1,
                                });
                            }
                            padding = after_padding;
                        }
                        if late_timer.is_some() && padding > 0 {
                            let now = Instant::now();
                            if now.saturating_duration_since(last_underrun_at)
                                >= Duration::from_secs(60)
                            {
                                adaptive_ceiling_us = max_late_write_us;
                            }
                            if late_write_us < adaptive_ceiling_us
                                && now.saturating_duration_since(last_underrun_at)
                                    >= Duration::from_secs(5)
                                && now.saturating_duration_since(last_ramp_at)
                                    >= Duration::from_secs(2)
                            {
                                late_write_us = (late_write_us + 250).min(adaptive_ceiling_us);
                                last_ramp_at = now;
                                let target_padding_us = ((target_padding as u64 * 1_000_000)
                                    / u64::from(native_rate.max(1))) as u32;
                                stats(RenderStreamStats {
                                    category_code: cat_code,
                                    period_us,
                                    min_period_us,
                                    target_padding_us,
                                    late_write_us,
                                    sample_rate: native_rate,
                                    resampling,
                                    raw_enabled,
                                    mmcss_active,
                                    underruns: 0,
                                });
                            }
                        }
                        let count = target_padding
                            .saturating_sub(padding)
                            .min(capacity.saturating_sub(padding));
                        if count == 0 {
                            continue;
                        }
                        let need_48k = if native_rate == 48_000 {
                            count
                        } else {
                            ((count as u64 * 48_000) / u64::from(native_rate)) as usize
                        }
                        .clamp(1, capacity);
                        samples[..need_48k * 2].fill(0.0);
                        render(&mut samples[..need_48k * 2]);
                        if fade_in_pos < RENDER_FADE_IN_FRAMES {
                            for frame in samples[..need_48k * 2].chunks_exact_mut(2) {
                                if fade_in_pos >= RENDER_FADE_IN_FRAMES {
                                    break;
                                }
                                let t = fade_in_pos as f32 / RENDER_FADE_IN_FRAMES as f32;
                                let w = 0.5 * (1.0 - (std::f32::consts::PI * t).cos());
                                frame[0] *= w;
                                frame[1] *= w;
                                fade_in_pos += 1;
                            }
                        }
                        if need_48k > 0 {
                            last_stereo = [samples[(need_48k - 1) * 2], samples[(need_48k - 1) * 2 + 1]];
                        }
                        if changed(false) {
                            fade_out_and_drain(last_stereo, &mut bytes, &output, &client);
                            return Ok(());
                        }
                        let mut drained_resampled = 0usize;
                        let write_src = if let Some(r) = &mut resampler {
                            if r.is_passthrough() {
                                &samples[..count * 2]
                            } else {
                                r.process_interleaved(&samples[..need_48k * 2], &mut out_resampled);
                                let avail = (out_resampled.len() / 2).min(count);
                                if avail == 0 {
                                    continue;
                                }
                                drained_resampled = avail * 2;
                                &out_resampled[..drained_resampled]
                            }
                        } else {
                            &samples[..count * 2]
                        };
                        let write_frames = write_src.len() / 2;
                        bytes[..write_frames * block_align].fill(0);
                        for (i, frame) in write_src.chunks_exact(2).enumerate() {
                            let base = i * block_align;
                            if native_ch == 1 {
                                encode_native_sample(
                                    0.5 * (frame[0] + frame[1]),
                                    &mut bytes[base..base + native_bps],
                                    native_bits,
                                    native_type,
                                );
                            } else {
                                for c in 0..native_ch.min(2) {
                                    encode_native_sample(
                                        frame[c],
                                        &mut bytes[base + c * native_bps..base + (c + 1) * native_bps],
                                        native_bits,
                                        native_type,
                                    );
                                }
                            }
                        }
                        if drained_resampled > 0 {
                            out_resampled.drain(..drained_resampled);
                        }
                        output
                            .write_to_device(
                                write_frames,
                                &bytes[..write_frames * block_align],
                                None,
                            )
                            .map_err(|_| DeviceError)?;
                        played(
                            &samples[..need_48k * 2],
                            ((target_padding as u64 * 1000 / u64::from(native_rate.max(1))) as u32)
                                .saturating_sub(late_write_us / 1000),
                        );
                    }
                    Ok(())
                })();
                let _ = client.stop_stream();
                result
            })
        })
    }

    fn spawn<F>(name: &str, stop: CancellationToken, run: F) -> Result<Self, DeviceError>
    where
        F: FnOnce(
                CancellationToken,
                mpsc::SyncSender<Result<(), DeviceError>>,
            ) -> Result<(), DeviceError>
            + Send
            + 'static,
    {
        let worker_stop = stop.clone();
        let failed = Arc::new(AtomicBool::new(false));
        let worker_failed = failed.clone();
        let finished = Arc::new(AtomicBool::new(false));
        let worker_finished = finished.clone();
        let (ready, status) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name(name.into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let _finished = DeviceWorkerFinished(worker_finished);
                if run(worker_stop, ready).is_err() {
                    worker_failed.store(true, Ordering::Release);
                }
            })
            .map_err(|_| DeviceError)?;
        let stream = Self {
            stop,
            failed,
            finished,
            worker: Mutex::new(DeviceWorker {
                thread: Some(thread),
                join_failed: false,
            }),
        };
        match status.recv_timeout(Duration::from_secs(30)) {
            Ok(Ok(())) => Ok(stream),
            _ => Err(DeviceError),
        }
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
            || (self.finished.load(Ordering::Acquire) && !self.stop.is_cancelled())
    }
    pub fn is_cancelled(&self) -> bool {
        self.stop.is_cancelled()
    }
    pub fn cancel(&self) {
        self.stop.cancel();
    }

    pub fn join_shutdown(&self) -> Result<(), DeviceError> {
        self.cancel();
        self.join()
    }

    fn join(&self) -> Result<(), DeviceError> {
        let mut worker = self.worker.lock().map_err(|_| DeviceError)?;
        if let Some(thread) = worker.thread.take() {
            worker.join_failed = thread.join().is_err();
        }
        if worker.join_failed {
            Err(DeviceError)
        } else {
            Ok(())
        }
    }

    #[cfg(any(test, feature = "audio-test-source"))]
    pub(crate) fn test_worker(
        stop: CancellationToken,
        run: impl FnOnce(
                CancellationToken,
                mpsc::SyncSender<Result<(), DeviceError>>,
            ) -> Result<(), DeviceError>
            + Send
            + 'static,
    ) -> Result<Self, DeviceError> {
        Self::spawn("zabor-join-fixture", stop, run)
    }
}

impl Drop for DeviceStream {
    fn drop(&mut self) {
        let _ = self.join_shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OwnerDrop {
        owner: std::thread::ThreadId,
        entered: mpsc::Sender<std::thread::ThreadId>,
        release: mpsc::Receiver<()>,
        state: std::rc::Rc<std::cell::Cell<bool>>,
    }

    impl Drop for OwnerDrop {
        fn drop(&mut self) {
            assert_eq!(std::thread::current().id(), self.owner);
            self.state.set(true);
            self.entered.send(self.owner).unwrap();
            self.release.recv_timeout(Duration::from_secs(3)).unwrap();
        }
    }

    #[test]
    fn shared_shutdown_join_waits_for_owner_destruction_and_all_concurrent_joiners() {
        let parent = CancellationToken::new();
        let (owner_entered, owner_waiting) = mpsc::channel();
        let (owner_release, owner_blocked) = mpsc::channel();
        let (run_release, run_blocked) = mpsc::channel();
        let stream = Arc::new(
            DeviceStream::test_worker(parent.child_token(), move |_, ready| {
                let _owner = OwnerDrop {
                    owner: std::thread::current().id(),
                    entered: owner_entered,
                    release: owner_blocked,
                    state: std::rc::Rc::new(std::cell::Cell::new(false)),
                };
                ready.send(Ok(())).unwrap();
                run_blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(())
            })
            .unwrap(),
        );
        let (started, waiting) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let stream = stream.clone();
                let started = started.clone();
                let done = done.clone();
                scope.spawn(move || {
                    started.send(()).unwrap();
                    done.send(stream.join_shutdown().is_ok()).unwrap();
                });
            }
            waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            run_release.send(()).unwrap();
            let owner = owner_waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_ne!(owner, std::thread::current().id());
            assert!(stream.is_cancelled());
            assert!(!parent.is_cancelled());
            assert!(!stream.failed());
            assert_eq!(
                finished.recv_timeout(Duration::from_millis(30)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            assert!(!stream.finished.load(Ordering::Acquire));
            owner_release.send(()).unwrap();
            assert!(finished.recv_timeout(Duration::from_secs(1)).unwrap());
            assert!(finished.recv_timeout(Duration::from_secs(1)).unwrap());
        });
        assert!(stream.finished.load(Ordering::Acquire));
        assert!(stream.join_shutdown().is_ok());
        assert!(stream.worker.lock().unwrap().thread.is_none());
        println!("device shutdown live_arc=true concurrent_joiners=2 owner_drop_held=true joined_after_owner_drop=true health_nonblocking=true parent_unchanged=true physical_audio=false");
    }

    #[test]
    fn shutdown_join_failure_is_sticky_and_runtime_failure_is_not_a_join_failure() {
        for panics in [false, true] {
            let (release, blocked) = mpsc::channel();
            let stream = DeviceStream::test_worker(CancellationToken::new(), move |_, ready| {
                ready.send(Ok(())).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                if panics {
                    panic!("Expected owning device worker panic");
                }
                Err(DeviceError)
            })
            .unwrap();
            release.send(()).unwrap();
            assert_eq!(stream.join_shutdown().is_err(), panics);
            assert_eq!(stream.join_shutdown().is_err(), panics);
            assert!(stream.finished.load(Ordering::Acquire));
            assert_eq!(stream.failed.load(Ordering::Acquire), !panics);
            assert!(!stream.worker.is_poisoned());
            println!("device shutdown worker_panics={panics} repeated_join_sticky=true runtime_error_distinct=true poison_not_recovered=true physical_audio=false");
        }
        let stream = DeviceStream::test_worker(CancellationToken::new(), |stop, ready| {
            ready.send(Ok(())).unwrap();
            stop.cancel();
            Ok(())
        })
        .unwrap();
        stream.join().unwrap();
        assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _worker = stream.worker.lock().unwrap();
            panic!("Expected joined worker fixture poison");
        }))
        .is_err());
        assert!(stream.join_shutdown().is_err());
        assert!(stream.worker.is_poisoned());
        println!("device shutdown poisoned_worker=true joined_before_poison=true failure_reported=true poison_retained=true physical_audio=false");
    }

    #[test]
    fn failed_startup_does_not_return_before_owning_worker_destruction() {
        let (owner_entered, owner_waiting) = mpsc::channel();
        let (owner_release, owner_blocked) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                let result =
                    DeviceStream::test_worker(CancellationToken::new(), move |_, ready| {
                        let _owner = OwnerDrop {
                            owner: std::thread::current().id(),
                            entered: owner_entered,
                            release: owner_blocked,
                            state: std::rc::Rc::new(std::cell::Cell::new(false)),
                        };
                        ready.send(Err(DeviceError)).unwrap();
                        Err(DeviceError)
                    });
                done.send(result.is_err()).unwrap();
            });
            owner_waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            assert_eq!(
                finished.recv_timeout(Duration::from_millis(30)),
                Err(mpsc::RecvTimeoutError::Timeout)
            );
            owner_release.send(()).unwrap();
            assert!(finished.recv_timeout(Duration::from_secs(1)).unwrap());
        });
        println!("device shutdown failed_startup=true owner_drop_held=true returned_after_owner_join=true physical_audio=false");
    }

    #[test]
    fn owning_processing_stop_is_visible_even_without_os_failure_or_parent_cancellation() {
        let parent = CancellationToken::new();
        let child = parent.child_token();
        let stream = DeviceStream::spawn("zabor-stop-fixture", child, |stop, ready| {
            ready.send(Ok(())).map_err(|_| DeviceError)?;
            stop.cancel();
            Ok(())
        })
        .unwrap();
        stream.join().unwrap();
        assert!(!parent.is_cancelled());
        assert!(!stream.failed());
        assert!(stream.is_cancelled());
    }

    fn fake_route(selected: Arc<Mutex<String>>) -> ManagedRoute {
        let mut route = ManagedRoute::new(
            move || Ok(selected.lock().unwrap().clone()),
            || false,
            || {},
            Direction::Capture,
        );
        route.inventory = Box::new(|_| {
            Ok(DeviceInventory {
                endpoints: vec!["usb".into(), "builtin".into()],
                default: Some("builtin".into()),
            })
        });
        route
    }

    #[test]
    fn managed_route_changes_selection_immediately_without_waiting_for_inventory_refresh() {
        let selected = Arc::new(Mutex::new("usb".into()));
        let mut route = fake_route(selected.clone());
        route.requested = "usb".into();
        route.active = Some("usb".into());
        assert!(!route.changed());
        *selected.lock().unwrap() = "default".into();
        assert!(route.changed());
        route.requested = "default".into();
        assert_eq!(route.target().unwrap(), "builtin");
    }

    #[test]
    fn managed_sessions_reopen_the_same_endpoint_for_each_latency_mode() {
        let stop = CancellationToken::new();
        let (ready, received) = mpsc::sync_channel(1);
        let mode = Arc::new(AtomicBool::new(false));
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        let requested = mode.clone();
        route.low_latency = Box::new(move || requested.load(Ordering::Acquire));
        let mut observed = Vec::new();
        run_sessions("", &stop, &ready, Some(route), |id, low_latency, changed, started| {
            assert_eq!(id, "usb");
            assert!(!changed());
            observed.push(low_latency);
            started();
            if observed.len() == 3 {
                stop.cancel();
            } else {
                mode.store(!low_latency, Ordering::Release);
                assert!(changed());
            }
            Ok(())
        }).unwrap();
        assert_eq!(observed, [false, true, false]);
        assert!(received.try_recv().unwrap().is_ok());
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn failed_low_latency_device_session_retries_with_standard_timing() {
        let stop = CancellationToken::new();
        let (ready, received) = mpsc::sync_channel(1);
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        route.low_latency = Box::new(|| true);
        let mut observed = Vec::new();
        run_sessions("", &stop, &ready, Some(route), |id, low_latency, changed, started| {
            assert_eq!(id, "usb");
            assert!(!changed());
            observed.push(low_latency);
            if low_latency {
                return Err(DeviceError);
            }
            started();
            stop.cancel();
            Ok(())
        }).unwrap();
        assert_eq!(observed, [true, false]);
        assert!(received.try_recv().unwrap().is_ok());
    }

    #[test]
    fn inventory_failure_keeps_the_existing_route_but_missing_devices_restart_it() {
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        route.requested = "usb".into();
        route.active = Some("usb".into());
        route.checked_at = Instant::now() - Duration::from_secs(5);
        route.inventory = Box::new(|_| Err(DeviceError));
        assert!(!route.changed());
        route.checked_at = Instant::now() - Duration::from_secs(5);
        route.inventory = Box::new(|_| Ok(DeviceInventory::default()));
        assert!(route.changed());
    }

    #[test]
    fn default_hotplug_and_preferred_device_return_are_detected_without_an_id_rewrite() {
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        route.requested = "usb".into();
        route.active = Some("usb".into());
        route.checked_at = Instant::now() - Duration::from_secs(5);
        route.inventory = Box::new(|_| {
            Ok(DeviceInventory {
                endpoints: vec!["builtin".into()],
                default: Some("builtin".into()),
            })
        });
        assert!(route.changed());
        assert_eq!(route.target().unwrap(), "builtin");
        route.active = Some("builtin".into());
        route.checked_at = Instant::now() - Duration::from_secs(5);
        route.inventory = Box::new(|_| {
            Ok(DeviceInventory {
                endpoints: vec!["usb".into(), "builtin".into()],
                default: Some("builtin".into()),
            })
        });
        assert!(route.changed());
        assert_eq!(route.requested, "usb");
        route.requested = "default".into();
        route.select = Box::new(|| Ok("default".into()));
        route.checked_at = Instant::now() - Duration::from_secs(5);
        route.inventory = Box::new(|_| {
            Ok(DeviceInventory {
                endpoints: vec!["usb".into()],
                default: Some("usb".into()),
            })
        });
        assert!(route.changed());
    }

    #[test]
    fn managed_sessions_reuse_non_send_owner_state_and_notify_ready_only_once() {
        let selected = Arc::new(Mutex::new("usb".into()));
        let observed = Arc::new(Mutex::new(Vec::new()));
        let output = observed.clone();
        let stop = CancellationToken::new();
        let stream = DeviceStream::spawn("zabor-route-fixture", stop, move |stop, ready| {
            let owner = std::rc::Rc::new(std::cell::Cell::new(0));
            let selection = selected.clone();
            let route = fake_route(selected);
            run_sessions("", &stop, &ready, Some(route), |id, _, changed, started| {
                owner.set(owner.get() + 1);
                output.lock().unwrap().push((
                    std::thread::current().id(),
                    owner.get(),
                    id.to_owned(),
                ));
                started();
                if owner.get() == 3 {
                    stop.cancel();
                } else {
                    *selection.lock().unwrap() = if id == "usb" { "default" } else { "usb" }.into();
                    assert!(changed());
                }
                Ok(())
            })
        })
        .unwrap();
        stream.join().unwrap();
        assert!(!stream.failed());
        let observed = observed.lock().unwrap();
        assert_eq!(observed.len(), 3);
        assert!(observed
            .iter()
            .all(|(thread, _, _)| *thread == observed[0].0));
        assert_eq!(
            observed
                .iter()
                .map(|(_, count, id)| (*count, id.as_str()))
                .collect::<Vec<_>>(),
            [(1, "usb"), (2, "builtin"), (3, "usb")]
        );
    }

    #[test]
    fn cancellation_before_session_start_does_not_inspect_or_open_devices() {
        let stop = CancellationToken::new();
        stop.cancel();
        let (ready, received) = mpsc::sync_channel(1);
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        route.inventory = Box::new(|_| panic!("cancelled session inspected devices"));
        run_sessions("", &stop, &ready, Some(route), |_, _, _, _| {
            panic!("cancelled session opened a device")
        })
        .unwrap();
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn cancellation_interrupts_missing_device_recovery_without_a_ready_notification() {
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let (ready, received) = mpsc::sync_channel(1);
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        route.inventory = Box::new(move |_| {
            cancel.cancel();
            Ok(DeviceInventory::default())
        });
        run_sessions("", &stop, &ready, Some(route), |_, _, _, _| {
            panic!("missing endpoint was opened")
        })
        .unwrap();
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn cancellation_after_inventory_resolution_prevents_device_initialization() {
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        let (ready, received) = mpsc::sync_channel(1);
        let mut route = fake_route(Arc::new(Mutex::new("usb".into())));
        route.inventory = Box::new(move |_| {
            cancel.cancel();
            Ok(DeviceInventory {
                endpoints: vec!["usb".into()],
                default: Some("usb".into()),
            })
        });
        run_sessions("", &stop, &ready, Some(route), |_, _, _, _| {
            panic!("cancelled endpoint was opened")
        })
        .unwrap();
        assert!(received.try_recv().is_err());
    }

    #[test]
    fn continuous_capture_backlog_stops_between_frames_after_a_device_switch() {
        let mut queue: VecDeque<u8> = (0..480 * 4).flat_map(|_| 0.1_f32.to_le_bytes()).collect();
        let frames = std::cell::Cell::new(0);
        let mut samples = [0.0; 960];
        let mut gap = true;
        let changed = drain_capture(
            &mut queue,
            &mut samples,
            1,
            &mut gap,
            &mut |samples: &[f32], channels, gap| {
                assert_eq!(samples, [0.1; 480]);
                assert_eq!(channels, 1);
                assert!(gap);
                frames.set(frames.get() + 1);
            },
            &mut || frames.get() >= 1,
        );
        assert!(changed);
        assert_eq!(frames.get(), 1);
        assert_eq!(queue.len(), 480 * 4 * 3);
        assert!(!gap);
    }

    #[test]
    fn capture_drain_keeps_stereo_frames_and_reports_a_gap_only_on_the_first_frame() {
        let mut queue: VecDeque<u8> = (0..480 * 2 * 2)
            .flat_map(|_| 0.2_f32.to_le_bytes())
            .collect();
        let mut samples = [0.0; 960];
        let mut gap = true;
        let mut observed = Vec::new();
        assert!(!drain_capture(
            &mut queue,
            &mut samples,
            2,
            &mut gap,
            &mut |samples: &[f32], channels, gap| {
                assert_eq!(samples, [0.2; 960]);
                assert_eq!(channels, 2);
                observed.push(gap);
            },
            &mut || false
        ));
        assert_eq!(observed, [true, false]);
        assert!(queue.is_empty());
    }

    #[test]
    fn standard_capture_requests_buffer_headroom_and_hot_path_check_skips_inventory() {
        assert_eq!(stream_buffer_duration_hns(&Direction::Capture, 100_000, false), 500_000);
        assert_eq!(stream_buffer_duration_hns(&Direction::Capture, 100_000, true), 100_000);
        assert_eq!(stream_buffer_duration_hns(&Direction::Render, 100_000, false), 100_000);
        let selected = Arc::new(Mutex::new("usb".into()));
        let mut route = fake_route(selected.clone());
        route.requested = "usb".into();
        route.active = Some("usb".into());
        route.checked_at = Instant::now() - Duration::from_secs(5);
        route.inventory = Box::new(|_| panic!("hot path must not enumerate COM inventory"));
        assert!(!route.changed_with_inventory(false));
        *selected.lock().unwrap() = "default".into();
        assert!(route.changed_with_inventory(false));
    }
}
