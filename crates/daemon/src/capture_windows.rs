//! WASAPI loopback capture for Windows.
//!
//! The backend opens the default render endpoint in shared mode and captures
//! the loopback stream with an event-driven client. Device audio is converted
//! to the pipeline contract (48 kHz stereo f32) before it reaches the shared
//! capture queue.
//!
//! A watchdog thread polls the default render endpoint every second and bumps
//! a generation counter when it changes. The capture thread notices the bump
//! between waits, tears the client down, and reopens it. Stream errors and a
//! long stall (sleep/resume) follow the same restart path. Both loops block on
//! the WASAPI event or a timed sleep, so neither spins.
//!
//! Chunk timestamps come from the WASAPI device frame index rather than the
//! read time, so a burst of queued packets keeps its true spacing. The capture
//! thread registers with MMCSS "Pro Audio" and reuses preallocated buffers.

use super::capture_convert::{
    DeviceClock, SampleEncoding, SourceFormat, StereoConverter, TARGET_CHANNELS,
    TARGET_SAMPLE_RATE, validate_channel_mask,
};
use super::{CaptureBackend, CaptureError, CaptureStats, Queue, record_chunk_at};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use wasapi::{
    AudioCaptureClient, AudioClient, DeviceEnumerator, Direction, Handle, SampleType, StreamMode,
    WasapiError, WaveFormat,
};

/// ~10 ms device buffer, raised to the driver's minimum when it is larger.
const REQUESTED_BUFFER_HNS: i64 = 100_000;
/// Event wait slice. Also bounds how quickly a device change is noticed.
const WAIT_TIMEOUT_MS: u32 = 100;
/// How long to wait for the first client. Bluetooth endpoints can take
/// several seconds to initialize, so a short timeout would permanently
/// disable capture on a slow headset.
const READY_TIMEOUT: Duration = Duration::from_secs(10);
/// A gap this large means the machine slept and the stream is stale.
const RESUME_GAP: Duration = Duration::from_secs(5);
/// First retry delay when no endpoint can be opened.
const MIN_RETRY_DELAY: Duration = Duration::from_millis(500);
/// Cap for the endpoint retry backoff.
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Delay after a live stream stops before reopening.
const RETRY_DELAY: Duration = Duration::from_millis(500);
/// Polling fallback sleep. Ten milliseconds keeps the capture cadence near
/// the device period without busy-waiting.
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// A format that this converter rejects will not change on every retry.
const UNSUPPORTED_RETRY_DELAY: Duration = Duration::from_secs(5);
/// Device-change poll interval (the 1-2 s requirement).
const WATCH_INTERVAL: Duration = Duration::from_millis(1_000);

/// Start the Windows capture thread and wait until the first client is open
/// (or its format is known to be unsupported).
pub(super) fn start(
    queue: Arc<Mutex<Queue>>,
    stats: Arc<Mutex<CaptureStats>>,
    data_ready: Arc<Notify>,
    origin_us: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
) -> Result<CaptureBackend, CaptureError> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let thread = thread::Builder::new()
        .name("wasapi-loopback".to_owned())
        .spawn(move || {
            if let Err(error) = supervise(
                queue,
                stats,
                data_ready,
                origin_us,
                generation,
                ready_tx.clone(),
            ) {
                let _ = ready_tx.send(Err(error));
            }
        })
        .map_err(|error| {
            CaptureError::Stream(format!("could not start WASAPI capture thread: {error}"))
        })?;
    match ready_rx.recv_timeout(READY_TIMEOUT) {
        Ok(Ok(())) => Ok(CaptureBackend::Windows { _thread: thread }),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(CaptureError::Stream(
            "timed out opening WASAPI loopback".to_owned(),
        )),
    }
}

/// Initialization result for one endpoint attempt.
enum OpenOutcome {
    Ready(Box<Session>),
    Unsupported(String),
}

/// A live WASAPI loopback client plus its preallocated conversion buffers.
struct Session {
    /// Keeps the endpoint enumerator alive for the lifetime of the client.
    _enumerator: DeviceEnumerator,
    device_id: String,
    client: AudioClient,
    capture: AudioCaptureClient,
    timing: Timing,
    converter: StereoConverter,
    /// Maps device frame indices to capture-clock microseconds.
    clock: DeviceClock,
    /// Capture timestamp of the first frame waiting in the converter.
    pending_ts_us: u64,
    sample_rate: u32,
    raw: Vec<u8>,
    out: Vec<f32>,
    block_align: usize,
    description: String,
}

enum Timing {
    Event(Handle),
    Poll,
}

/// Exponential delay for endpoint retries: 500 ms doubling to 5 s.
struct RetryBackoff {
    delay: Duration,
    failing: bool,
}

impl RetryBackoff {
    fn new() -> Self {
        Self {
            delay: MIN_RETRY_DELAY,
            failing: false,
        }
    }

    fn reset(&mut self) {
        self.delay = MIN_RETRY_DELAY;
        self.failing = false;
    }

    /// Log only when the endpoint becomes unavailable, then wait before the
    /// next attempt.
    fn wait(&mut self, error: &CaptureError) {
        if self.failing {
            tracing::debug!(%error, "WASAPI loopback is still unavailable; retrying");
        } else {
            tracing::warn!(%error, "WASAPI loopback is unavailable; retrying with backoff");
            self.failing = true;
        }
        thread::sleep(self.delay);
        self.delay = (self.delay * 2).min(MAX_RETRY_DELAY);
    }
}

fn supervise(
    queue: Arc<Mutex<Queue>>,
    stats: Arc<Mutex<CaptureStats>>,
    data_ready: Arc<Notify>,
    origin_us: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
    ready_tx: mpsc::SyncSender<Result<(), CaptureError>>,
) -> Result<(), CaptureError> {
    // Audio work runs on this thread, so ask MMCSS to schedule it with the
    // Pro Audio class. The guard is a hint; capture still works without it.
    let _mmcss = MmcssGuard::new();
    let _com = ComGuard::new()?;
    let stop = Arc::new(AtomicBool::new(false));
    let current_device: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let watchdog = {
        let generation = Arc::clone(&generation);
        let stop = Arc::clone(&stop);
        let current_device = Arc::clone(&current_device);
        thread::Builder::new()
            .name("wasapi-watchdog".to_owned())
            .spawn(move || watch_default_render_device(generation, stop, current_device))
            .map_err(|error| {
                CaptureError::Stream(format!("could not start WASAPI watchdog: {error}"))
            })?
    };
    let mut backoff = RetryBackoff::new();
    let mut first = true;
    let result = loop {
        let outcome = match open_session() {
            Ok(outcome) => {
                backoff.reset();
                outcome
            }
            Err(error) => {
                set_format_valid(&stats, false);
                if first {
                    break Err(error);
                }
                backoff.wait(&error);
                continue;
            }
        };
        match outcome {
            OpenOutcome::Unsupported(reason) => {
                tracing::warn!(%reason, "WASAPI loopback format is not supported");
                set_format_valid(&stats, false);
                if first {
                    if ready_tx.send(Ok(())).is_err() {
                        break Ok(());
                    }
                    first = false;
                }
                thread::sleep(UNSUPPORTED_RETRY_DELAY);
            }
            OpenOutcome::Ready(mut session) => {
                tracing::info!(
                    format = %session.description,
                    "WASAPI loopback capture started"
                );
                set_format_valid(&stats, true);
                if let Ok(mut current) = current_device.lock() {
                    *current = Some(session.device_id.clone());
                }
                // Publish the new origin and generation before the first
                // ready signal, so the engine returned to the caller already
                // carries this session's identity.
                super::mark_backend_start(&origin_us, &generation);
                if first {
                    if ready_tx.send(Ok(())).is_err() {
                        break Ok(());
                    }
                    first = false;
                }
                let session_generation = generation.load(Ordering::Relaxed);
                let outcome = run_session(
                    &mut session,
                    &queue,
                    &stats,
                    &data_ready,
                    &generation,
                    session_generation,
                );
                set_format_valid(&stats, false);
                match outcome {
                    Ok(()) => tracing::info!("restarting WASAPI loopback capture"),
                    Err(error) => {
                        tracing::warn!(%error, "WASAPI loopback stream stopped; restarting")
                    }
                }
                thread::sleep(RETRY_DELAY);
            }
        }
    };
    stop.store(true, Ordering::Relaxed);
    let _ = watchdog.join();
    result
}

fn run_session(
    session: &mut Session,
    queue: &Arc<Mutex<Queue>>,
    stats: &Arc<Mutex<CaptureStats>>,
    data_ready: &Arc<Notify>,
    generation: &AtomicU64,
    session_generation: u64,
) -> Result<(), CaptureError> {
    let mut last_tick = Instant::now();
    let result = loop {
        if generation.load(Ordering::Relaxed) != session_generation {
            break Ok(());
        }
        if let Err(error) = drain_packets(session, queue, stats, data_ready) {
            break Err(error);
        }
        match &session.timing {
            Timing::Event(handle) => match handle.wait_for_event(WAIT_TIMEOUT_MS) {
                Ok(()) => {}
                Err(WasapiError::EventTimeout) => {}
                Err(error) => break Err(wasapi_error(error)),
            },
            Timing::Poll => thread::sleep(POLL_INTERVAL),
        }
        if last_tick.elapsed() > RESUME_GAP {
            tracing::warn!("WASAPI loopback stalled across sleep/resume; restarting");
            break Ok(());
        }
        last_tick = Instant::now();
    };
    let _ = session.client.stop_stream();
    result
}

fn drain_packets(
    session: &mut Session,
    queue: &Arc<Mutex<Queue>>,
    stats: &Arc<Mutex<CaptureStats>>,
    data_ready: &Arc<Notify>,
) -> Result<(), CaptureError> {
    while let Some(frames) = session
        .capture
        .get_next_packet_size()
        .map_err(wasapi_error)?
    {
        let frames = frames as usize;
        if frames == 0 {
            break;
        }
        let max_frames = session.raw.len() / session.block_align;
        if frames > max_frames {
            return Err(CaptureError::Stream(format!(
                "WASAPI packet of {frames} frames exceeds the {max_frames}-frame buffer"
            )));
        }
        let bytes = frames * session.block_align;
        let (read, info) = session
            .capture
            .read_from_device(&mut session.raw[..bytes])
            .map_err(wasapi_error)?;
        if read == 0 {
            break;
        }
        // The device frame index is the only clock that survives a burst of
        // queued packets; read time would stamp every packet in the burst with
        // nearly the same value.
        let timestamp_us = session.clock.timestamp_us(
            info.index,
            info.flags.data_discontinuity,
            session.sample_rate,
        );
        // A packet that only completes a buffered resampler chunk must not
        // restamp the audio that is already waiting.
        if !session.converter.has_pending() {
            session.pending_ts_us = timestamp_us;
        }
        // Conversion still runs on the capture thread; moving it to a
        // dedicated converter thread is Phase 1B.
        let produced = session
            .converter
            .process_into(
                &session.raw[..read as usize * session.block_align],
                &mut session.out,
            )
            .map_err(|error| {
                CaptureError::Stream(format!("WASAPI format conversion failed: {error}"))
            })?;
        if produced > 0 {
            record_chunk_at(
                queue,
                stats,
                data_ready,
                &session.out,
                session.pending_ts_us,
            );
            session.pending_ts_us += (produced as u64) * 1_000_000 / u64::from(TARGET_SAMPLE_RATE);
        }
    }
    Ok(())
}

fn open_session() -> Result<OpenOutcome, CaptureError> {
    match try_open(true) {
        Ok(outcome) => Ok(outcome),
        Err(event_error) => {
            tracing::warn!(
                %event_error,
                "event-driven WASAPI loopback failed; retrying with polling"
            );
            try_open(false)
        }
    }
}

fn try_open(event_driven: bool) -> Result<OpenOutcome, CaptureError> {
    let enumerator = DeviceEnumerator::new().map_err(wasapi_error)?;
    let device = enumerator
        .get_default_device(Direction::Render)
        .map_err(|error| {
            tracing::debug!(%error, "no default WASAPI render endpoint");
            CaptureError::NoDevice
        })?;
    let device_id = device.get_id().map_err(wasapi_error)?;
    let mut client = device.get_iaudioclient().map_err(wasapi_error)?;
    let mix_format = client.get_mixformat().map_err(wasapi_error)?;
    let description = describe_format(&mix_format);
    let encoding = match encoding_from_wave_format(&mix_format) {
        Ok(encoding) => encoding,
        Err(reason) => return Ok(OpenOutcome::Unsupported(format!("{description}: {reason}"))),
    };
    let format = match SourceFormat::new(
        mix_format.get_samplespersec(),
        mix_format.get_nchannels(),
        encoding,
    ) {
        Ok(format) => format,
        Err(error) => return Ok(OpenOutcome::Unsupported(format!("{description}: {error}"))),
    };
    if let Err(error) = validate_channel_mask(format.channels, mix_format.get_dwchannelmask()) {
        return Ok(OpenOutcome::Unsupported(format!("{description}: {error}")));
    }
    let (default_period, min_period) = client.get_device_period().map_err(wasapi_error)?;
    let buffer_duration_hns = default_period.max(min_period).max(REQUESTED_BUFFER_HNS);
    let mode = if event_driven {
        StreamMode::EventsShared {
            autoconvert: false,
            buffer_duration_hns,
        }
    } else {
        StreamMode::PollingShared {
            autoconvert: false,
            buffer_duration_hns,
        }
    };
    client
        .initialize_client(&mix_format, Direction::Capture, mode, None)
        .map_err(wasapi_error)?;
    let timing = if event_driven {
        Timing::Event(client.set_get_eventhandle().map_err(wasapi_error)?)
    } else {
        Timing::Poll
    };
    let capture = client.get_audiocaptureclient().map_err(wasapi_error)?;
    let buffer_frames = client.get_buffer_size().map_err(wasapi_error)?.max(1) as usize;
    let converter = StereoConverter::new(format, buffer_frames).map_err(|error| {
        CaptureError::Stream(format!("could not initialize WASAPI converter: {error}"))
    })?;
    client.start_stream().map_err(wasapi_error)?;
    let block_align = format.block_align();
    let max_output_frames = (buffer_frames as u64 * u64::from(TARGET_SAMPLE_RATE)
        / u64::from(format.sample_rate)
        + buffer_frames as u64) as usize;
    Ok(OpenOutcome::Ready(Box::new(Session {
        _enumerator: enumerator,
        device_id,
        client,
        capture,
        timing,
        converter,
        clock: DeviceClock::new(),
        pending_ts_us: 0,
        sample_rate: format.sample_rate,
        raw: vec![0; buffer_frames * block_align],
        out: Vec::with_capacity(max_output_frames * TARGET_CHANNELS),
        block_align,
        description,
    })))
}

fn encoding_from_wave_format(format: &WaveFormat) -> Result<SampleEncoding, String> {
    let stored_bits = format.get_bitspersample();
    let valid_bits = format.get_validbitspersample();
    match format.get_subformat() {
        Ok(SampleType::Float) if stored_bits == 32 => Ok(SampleEncoding::F32),
        Ok(SampleType::Float) => Err(format!("unsupported {stored_bits}-bit float samples")),
        Ok(SampleType::Int) => match (stored_bits, valid_bits) {
            (16, 16) => Ok(SampleEncoding::I16),
            (24, 24) => Ok(SampleEncoding::I24),
            (32, 24) => Ok(SampleEncoding::I24In32),
            (32, 32) => Ok(SampleEncoding::I32),
            _ => Err(format!(
                "unsupported {stored_bits}-bit integer samples with {valid_bits} valid bits"
            )),
        },
        Err(_) => Err("unknown WASAPI sample subformat".to_owned()),
    }
}

fn describe_format(format: &WaveFormat) -> String {
    let sample_type = match format.get_subformat() {
        Ok(SampleType::Float) => "f32",
        Ok(SampleType::Int) => "int",
        Err(_) => "unknown",
    };
    format!(
        "{} Hz, {} ch, {sample_type} {} bits ({} valid)",
        format.get_samplespersec(),
        format.get_nchannels(),
        format.get_bitspersample(),
        format.get_validbitspersample()
    )
}

/// Poll the default render endpoint and bump the generation when it no longer
/// matches the endpoint the capture session is using. The session's device id
/// seeds the comparison, so a change that happens between the session opening
/// and the first poll is not missed. COM is initialized on this thread only.
fn watch_default_render_device(
    generation: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    current_device: Arc<Mutex<Option<String>>>,
) {
    let Ok(_com) = ComGuard::new() else {
        return;
    };
    // The last default we already asked the capture thread to move to, so a
    // slow reopen does not bump the generation once per second.
    let mut last_bump: Option<String> = None;
    while !stop.load(Ordering::Relaxed) {
        let session_device = current_device.lock().ok().and_then(|device| device.clone());
        if let Some(session_device) = session_device
            && let Ok(enumerator) = DeviceEnumerator::new()
            && let Ok(device) = enumerator.get_default_device(Direction::Render)
            && let Ok(device_id) = device.get_id()
        {
            if device_id == session_device {
                last_bump = None;
            } else if last_bump.as_deref() != Some(device_id.as_str()) {
                tracing::info!("default render endpoint changed; restarting WASAPI loopback");
                last_bump = Some(device_id);
                generation.fetch_add(1, Ordering::Relaxed);
            }
        }
        thread::sleep(WATCH_INTERVAL);
    }
}

fn set_format_valid(stats: &Arc<Mutex<CaptureStats>>, valid: bool) {
    // This runs on the supervisor thread, never in the realtime callback, so a
    // blocking lock cannot glitch audio.
    if let Ok(mut stats) = stats.lock() {
        stats.format_valid = valid;
    }
}

fn wasapi_error(error: WasapiError) -> CaptureError {
    CaptureError::Stream(format!("WASAPI: {error}"))
}

/// Registers the calling thread with the MMCSS "Pro Audio" class and
/// unregisters it on drop. This is a scheduling hint: when the audio service
/// is unavailable the stream still runs at normal priority.
struct MmcssGuard(*mut std::ffi::c_void);

impl MmcssGuard {
    fn new() -> Option<Self> {
        let mut task_index = 0u32;
        let name: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
        let handle = unsafe { AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut task_index) };
        if handle.is_null() {
            tracing::debug!("could not register the WASAPI thread with MMCSS");
            None
        } else {
            Some(Self(handle))
        }
    }
}

impl Drop for MmcssGuard {
    fn drop(&mut self) {
        unsafe {
            AvRevertMmThreadCharacteristics(self.0);
        }
    }
}

// avrt is part of the Windows SDK and mingw-w64, so no extra crate is needed
// for the two MMCSS entry points.
#[link(name = "avrt")]
unsafe extern "system" {
    fn AvSetMmThreadCharacteristicsW(
        task_name: *const u16,
        task_index: *mut u32,
    ) -> *mut std::ffi::c_void;
    fn AvRevertMmThreadCharacteristics(task_handle: *mut std::ffi::c_void) -> i32;
}

/// Initializes COM for the current thread and balances it on drop.
struct ComGuard;

impl ComGuard {
    fn new() -> Result<Self, CaptureError> {
        let result = wasapi::initialize_mta();
        if result.is_err() {
            return Err(CaptureError::Stream(format!(
                "COM initialization failed: {result:?}"
            )));
        }
        Ok(Self)
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        wasapi::deinitialize();
    }
}
