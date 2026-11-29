use audiobridge_core::DEFAULT_CHANNELS;
#[cfg(not(target_os = "windows"))]
use audiobridge_core::DEFAULT_SAMPLE_RATE;
#[cfg(target_os = "macos")]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use serde::Serialize;
#[cfg(target_os = "windows")]
use std::thread;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
#[cfg(target_os = "linux")]
use std::{io::Cursor, sync::mpsc, thread};
use tokio::sync::Notify;

#[cfg(target_os = "windows")]
#[path = "capture_windows.rs"]
mod capture_windows;

// The pure conversion math is shared with the Windows backend but is also
// compiled under `cfg(test)` on every host, so it can be tested without WASAPI.
#[cfg(any(target_os = "windows", test))]
#[path = "capture_convert.rs"]
mod capture_convert;

// The Windows converter must target the same stereo contract as the pipeline.
#[cfg(any(target_os = "windows", test))]
const _: () = assert!(capture_convert::TARGET_CHANNELS == DEFAULT_CHANNELS as usize);

/// 150 ms of audio at 48 kHz, counted in per-channel frames. Bounding the
/// queue keeps a stalled consumer from accumulating a second of backlog; the
/// producer drops the oldest chunks when the budget is exceeded.
const MAX_QUEUED_FRAMES: usize = 7_200;
/// Sample buffers kept for reuse. The capture thread takes one per chunk and
/// the pipeline returns it after copying the samples out, so steady-state
/// capture performs no heap allocation.
const SPARE_BUFFERS: usize = 8;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CaptureStats {
    pub frames: u64,
    pub callbacks: u64,
    pub dropped_frames: u64,
    /// Capture callbacks that could not take the queue lock in time.
    pub queue_busy: u64,
    pub rms: f32,
    pub peak: f32,
    /// False until the backend negotiates a usable format.
    pub format_valid: bool,
}

impl Default for CaptureStats {
    fn default() -> Self {
        Self {
            frames: 0,
            callbacks: 0,
            dropped_frames: 0,
            queue_busy: 0,
            rms: 0.0,
            peak: 0.0,
            format_valid: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CapturedChunk {
    pub samples: Vec<f32>,
    pub frames: usize,
    /// Capture-clock time of the first sample, in microseconds since the
    /// backend started. This is the timestamp the pipeline carries forward.
    pub timestamp_us: u64,
}

#[derive(Debug)]
pub enum CaptureError {
    #[cfg(not(target_os = "linux"))]
    NoDevice,
    #[cfg(target_os = "macos")]
    Config(String),
    Stream(String),
    #[cfg(target_os = "macos")]
    PlatformUnavailable,
    #[cfg(target_os = "macos")]
    UnsupportedFormat,
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            #[cfg(not(target_os = "linux"))]
            Self::NoDevice => write!(f, "no system audio output device is available"),
            #[cfg(target_os = "macos")]
            Self::Config(e) => write!(f, "could not read audio device format: {e}"),
            Self::Stream(e) => write!(f, "could not start audio capture: {e}"),
            #[cfg(target_os = "macos")]
            Self::PlatformUnavailable => write!(
                f,
                "macOS Core Audio Tap capture requires the native macOS 14.4+ adapter and audio capture permission"
            ),
            #[cfg(target_os = "macos")]
            Self::UnsupportedFormat => write!(f, "the audio device format is not supported"),
        }
    }
}
impl std::error::Error for CaptureError {}

#[derive(Debug)]
struct Queue {
    chunks: VecDeque<CapturedChunk>,
    frames: usize,
    dropped: u64,
    /// Buffers returned by the consumer for reuse by the capture thread.
    spare: Vec<Vec<f32>>,
}

impl Queue {
    fn take_spare(&mut self) -> Vec<f32> {
        self.spare.pop().unwrap_or_default()
    }

    fn recycle(&mut self, mut samples: Vec<f32>) {
        if self.spare.len() >= SPARE_BUFFERS {
            return;
        }
        samples.clear();
        self.spare.push(samples);
    }
}

/// Capture backend boundary. The callback only performs a bounded copy and
/// never waits on async work; encoding and networking happen elsewhere.
enum CaptureBackend {
    #[cfg(target_os = "macos")]
    Cpal { _stream: cpal::Stream },
    #[cfg(target_os = "windows")]
    Windows { _thread: thread::JoinHandle<()> },
    #[cfg(target_os = "linux")]
    PipeWire { _thread: thread::JoinHandle<()> },
}

pub struct CaptureEngine {
    _backend: CaptureBackend,
    queue: Arc<Mutex<Queue>>,
    stats: Arc<Mutex<CaptureStats>>,
    data_ready: Arc<Notify>,
    sample_rate: u32,
    channels: u16,
    /// Monotonic microseconds at the same instant the backend created its
    /// `started` Instant. The ABP server uses it for `stream_epoch_server_us`.
    origin_us: Arc<AtomicU64>,
    /// Incremented on every backend (re)start; ABP sessions from an older
    /// generation are torn down.
    generation: Arc<AtomicU64>,
}

/// Process-wide monotonic clock in microseconds (§5.1). The capture origin and
/// every ABP handshake timestamp share this clock, so `stream_epoch_server_us`
/// and the offset samples are directly comparable.
static MONO_EPOCH: OnceLock<Instant> = OnceLock::new();

pub(crate) fn mono_now_us() -> u64 {
    MONO_EPOCH.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// Stamp a new backend start: refresh the origin and bump the generation.
fn mark_backend_start(origin: &AtomicU64, generation: &AtomicU64) {
    origin.store(mono_now_us(), Ordering::Relaxed);
    generation.fetch_add(1, Ordering::Relaxed);
}

impl CaptureEngine {
    pub fn start(
        #[cfg(target_os = "linux")] source_node: Option<u32>,
        #[cfg(not(target_os = "linux"))] _source_node: Option<u32>,
    ) -> Result<Self, CaptureError> {
        let queue = Arc::new(Mutex::new(Queue {
            chunks: VecDeque::new(),
            frames: 0,
            dropped: 0,
            spare: Vec::new(),
        }));
        let stats = Arc::new(Mutex::new(CaptureStats::default()));
        let data_ready = Arc::new(Notify::new());
        let origin_us = Arc::new(AtomicU64::new(mono_now_us()));
        let generation = Arc::new(AtomicU64::new(0));
        #[cfg(target_os = "macos")]
        return Err(CaptureError::PlatformUnavailable);
        #[cfg(target_os = "linux")]
        let backend = CaptureBackend::PipeWire {
            _thread: start_pipewire(
                Arc::clone(&queue),
                Arc::clone(&stats),
                Arc::clone(&data_ready),
                Arc::clone(&origin_us),
                Arc::clone(&generation),
                source_node,
            )?,
        };
        #[cfg(target_os = "windows")]
        let backend = capture_windows::start(
            Arc::clone(&queue),
            Arc::clone(&stats),
            Arc::clone(&data_ready),
            Arc::clone(&origin_us),
            Arc::clone(&generation),
        )?;
        #[cfg(target_os = "macos")]
        let (backend, sample_rate, channels) = start_cpal(
            Arc::clone(&queue),
            Arc::clone(&stats),
            Arc::clone(&data_ready),
            Arc::clone(&origin_us),
            Arc::clone(&generation),
        )?;
        #[cfg(target_os = "linux")]
        let (sample_rate, channels) = (DEFAULT_SAMPLE_RATE, DEFAULT_CHANNELS);
        #[cfg(target_os = "windows")]
        let (sample_rate, channels) = (capture_convert::TARGET_SAMPLE_RATE, DEFAULT_CHANNELS);
        Ok(Self {
            _backend: backend,
            queue,
            stats,
            data_ready,
            sample_rate,
            channels,
            origin_us,
            generation,
        })
    }
    /// Monotonic process-clock microseconds at the current backend's start.
    pub fn origin_us(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.origin_us)
    }
    /// Capture backend generation; changes on every restart.
    pub fn generation(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.generation)
    }
    pub async fn wait_for_data(&self) {
        self.data_ready.notified().await;
    }
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn channels(&self) -> u16 {
        self.channels
    }
    pub fn stats(&self) -> CaptureStats {
        let mut stats = self.stats.lock().map(|s| *s).unwrap_or_default();
        if let Ok(queue) = self.queue.lock() {
            stats.dropped_frames = stats.dropped_frames.saturating_add(queue.dropped);
        }
        stats
    }
    /// Publish the level meters from the pipeline thread. The realtime capture
    /// callback never computes or stores RMS/peak.
    pub fn update_levels(&self, rms: f32, peak: f32) {
        if let Ok(mut stats) = self.stats.try_lock() {
            stats.rms = rms;
            stats.peak = peak;
        }
    }
    pub fn drain(&self) -> Vec<CapturedChunk> {
        let Ok(mut queue) = self.queue.lock() else {
            return Vec::new();
        };
        let chunks: Vec<_> = queue.chunks.drain(..).collect();
        queue.frames = 0;
        chunks
    }
    /// Return a drained chunk's sample buffer so the capture thread can reuse
    /// it instead of allocating per packet.
    pub fn recycle_samples(&self, samples: Vec<f32>) {
        if let Ok(mut queue) = self.queue.try_lock() {
            queue.recycle(samples);
        }
    }
}

#[cfg(target_os = "macos")]
fn start_cpal(
    queue: Arc<Mutex<Queue>>,
    stats: Arc<Mutex<CaptureStats>>,
    data_ready: Arc<Notify>,
    origin_us: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
) -> Result<(CaptureBackend, u32, u16), CaptureError> {
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or(CaptureError::NoDevice)?;
    let supported = device
        .default_output_config()
        .map_err(|e| CaptureError::Config(e.to_string()))?;
    let config: cpal::StreamConfig = supported.clone().into();
    let sample_rate = config.sample_rate.0;
    let channels = config.channels;
    validate_realtime_format(sample_rate, channels)?;
    if let Ok(mut stats) = stats.lock() {
        stats.format_valid = true;
    }
    let q = Arc::clone(&queue);
    let s = Arc::clone(&stats);
    let ready = Arc::clone(&data_ready);
    let err_stats = Arc::clone(&stats);
    mark_backend_start(&origin_us, &generation);
    let started = std::time::Instant::now();
    let on_data = move |data: &[f32], _: &cpal::InputCallbackInfo| {
        record_chunk(&q, &s, &ready, data, started);
    };
    let on_error = move |error| {
        if let Ok(mut stats) = err_stats.lock() {
            stats.dropped_frames = stats.dropped_frames.saturating_add(1);
        }
        tracing::warn!(%error, "native audio capture callback failed");
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => device.build_input_stream(&config, on_data, on_error, None),
        _ => return Err(CaptureError::UnsupportedFormat),
    }
    .map_err(|e| CaptureError::Stream(e.to_string()))?;
    stream
        .play()
        .map_err(|e| CaptureError::Stream(e.to_string()))?;
    Ok((
        CaptureBackend::Cpal { _stream: stream },
        sample_rate,
        channels,
    ))
}

#[cfg(not(target_os = "windows"))]
fn record_chunk(
    queue: &Arc<Mutex<Queue>>,
    stats: &Arc<Mutex<CaptureStats>>,
    data_ready: &Arc<Notify>,
    data: &[f32],
    started: std::time::Instant,
) {
    let timestamp_us = started.elapsed().as_micros() as u64;
    record_chunk_at(queue, stats, data_ready, data, timestamp_us);
}

/// Record a chunk stamped with a caller-provided capture-clock timestamp. The
/// Windows backend derives it from the WASAPI device frame index instead of
/// the read time, so packets drained in a burst keep their true spacing.
fn record_chunk_at(
    queue: &Arc<Mutex<Queue>>,
    stats: &Arc<Mutex<CaptureStats>>,
    data_ready: &Arc<Notify>,
    data: &[f32],
    timestamp_us: u64,
) {
    let channels = DEFAULT_CHANNELS as usize;
    let frames = data.len() / channels;
    if let Ok(mut stats) = stats.try_lock() {
        stats.frames += frames as u64;
        stats.callbacks += 1;
    }
    let Ok(mut queue) = queue.try_lock() else {
        if let Ok(mut stats) = stats.try_lock() {
            stats.queue_busy = stats.queue_busy.saturating_add(1);
        }
        return;
    };
    if frames > MAX_QUEUED_FRAMES {
        queue.dropped += frames as u64;
        return;
    }
    while queue.frames + frames > MAX_QUEUED_FRAMES {
        let Some(old) = queue.chunks.pop_front() else {
            break;
        };
        queue.frames -= old.frames;
        queue.dropped += old.frames as u64;
        queue.recycle(old.samples);
    }
    let mut samples = queue.take_spare();
    // Drop any trailing partial frame so stereo interleave cannot shift.
    samples.extend_from_slice(&data[..frames * channels]);
    queue.frames += frames;
    queue.chunks.push_back(CapturedChunk {
        samples,
        frames,
        timestamp_us,
    });
    drop(queue);
    data_ready.notify_one();
}

#[cfg(target_os = "linux")]
fn start_pipewire(
    queue: Arc<Mutex<Queue>>,
    stats: Arc<Mutex<CaptureStats>>,
    data_ready: Arc<Notify>,
    origin_us: Arc<AtomicU64>,
    generation: Arc<AtomicU64>,
    source_node: Option<u32>,
) -> Result<thread::JoinHandle<()>, CaptureError> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let thread = thread::spawn(move || {
        let result = (|| -> Result<(), String> {
            mark_backend_start(&origin_us, &generation);
            let started = std::time::Instant::now();
            pipewire::init();
            let mainloop = pipewire::main_loop::MainLoopRc::new(None).map_err(|e| e.to_string())?;
            let context =
                pipewire::context::ContextRc::new(&mainloop, None).map_err(|e| e.to_string())?;
            let core = context.connect_rc(None).map_err(|e| e.to_string())?;
            let props = pipewire::properties::properties! {
                *pipewire::keys::MEDIA_TYPE => "Audio",
                *pipewire::keys::MEDIA_CATEGORY => "Capture",
                *pipewire::keys::MEDIA_ROLE => "Music",
                *pipewire::keys::STREAM_CAPTURE_SINK => "true",
                *pipewire::keys::NODE_LATENCY => "480/48000",
            };
            let stream =
                pipewire::stream::StreamBox::new(&core, "audiobridge-system-output", props)
                    .map_err(|e| e.to_string())?;
            let format_stats = Arc::clone(&stats);
            let mut scratch = Vec::with_capacity(4096);
            let listener = stream
                .add_local_listener_with_user_data(PipeWireUserData {
                    format: Default::default(),
                    valid_format: false,
                })
                .param_changed(move |_, user_data, id, param| {
                    let Some(param) = param else {
                        return;
                    };
                    if id != pipewire::spa::param::ParamType::Format.as_raw() {
                        return;
                    }
                    if user_data.format.parse(param).is_err() {
                        return;
                    }
                    user_data.valid_format = user_data.format.rate() == DEFAULT_SAMPLE_RATE
                        && user_data.format.channels() == u32::from(DEFAULT_CHANNELS);
                    // Format negotiation runs on the mainloop thread, not the
                    // realtime process callback, so a blocking lock is safe and
                    // avoids leaving the status stuck at "unavailable".
                    if let Ok(mut stats) = format_stats.lock() {
                        stats.format_valid = user_data.valid_format;
                    }
                    if !user_data.valid_format {
                        tracing::warn!(
                            rate = user_data.format.rate(),
                            channels = user_data.format.channels(),
                            "PipeWire negotiated a non-realtime audio format"
                        );
                    }
                })
                .process(move |stream, user_data| {
                    let Some(mut buffer) = stream.dequeue_buffer() else {
                        return;
                    };
                    if !user_data.valid_format {
                        return;
                    }
                    let Some(data) = buffer.datas_mut().first_mut() else {
                        return;
                    };
                    let (offset, size) = {
                        let chunk = data.chunk();
                        (chunk.offset() as usize, chunk.size() as usize)
                    };
                    let Some(raw) = data.data() else {
                        return;
                    };
                    if decode_pipewire_samples(raw, offset, size, &mut scratch).is_none() {
                        return;
                    }
                    record_chunk(&queue, &stats, &data_ready, &scratch, started);
                    let _ = user_data;
                })
                .register()
                .map_err(|e| e.to_string())?;
            let mut audio_info = pipewire::spa::param::audio::AudioInfoRaw::new();
            audio_info.set_format(pipewire::spa::param::audio::AudioFormat::F32LE);
            audio_info.set_rate(DEFAULT_SAMPLE_RATE);
            audio_info.set_channels(u32::from(DEFAULT_CHANNELS));
            let obj = pipewire::spa::pod::Object {
                type_: pipewire::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
                id: pipewire::spa::param::ParamType::EnumFormat.as_raw(),
                properties: audio_info.into(),
            };
            let values = pipewire::spa::pod::serialize::PodSerializer::serialize(
                Cursor::new(Vec::new()),
                &pipewire::spa::pod::Value::Object(obj),
            )
            .map_err(|e| e.to_string())?
            .0
            .into_inner();
            let pod = pipewire::spa::pod::Pod::from_bytes(&values)
                .ok_or_else(|| "could not build PipeWire format pod".to_owned())?;
            let mut params = [pod];
            stream
                .connect(
                    pipewire::spa::utils::Direction::Input,
                    source_node,
                    pipewire::stream::StreamFlags::AUTOCONNECT
                        | pipewire::stream::StreamFlags::MAP_BUFFERS
                        | pipewire::stream::StreamFlags::RT_PROCESS,
                    &mut params,
                )
                .map_err(|e| e.to_string())?;
            let _ = ready_tx.send(Ok(()));
            let _keep_listener_alive = listener;
            mainloop.run();
            Ok(())
        })();
        if let Err(error) = result {
            let _ = ready_tx.send(Err(error));
        }
    });
    match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
        Ok(Ok(())) => Ok(thread),
        Ok(Err(error)) => Err(CaptureError::Stream(format!(
            "PipeWire initialization failed: {error}"
        ))),
        Err(_) => Err(CaptureError::Stream(
            "timed out connecting to PipeWire".to_owned(),
        )),
    }
}

#[cfg(target_os = "linux")]
fn decode_pipewire_samples(
    raw: &[u8],
    offset: usize,
    size: usize,
    samples: &mut Vec<f32>,
) -> Option<()> {
    let end = offset.checked_add(size)?;
    let bytes = raw.get(offset..end)?;
    let (raw_samples, _) = bytes.as_chunks::<4>();
    samples.clear();
    samples.extend(raw_samples.iter().map(|chunk| f32::from_le_bytes(*chunk)));
    Some(())
}

#[cfg(target_os = "linux")]
struct PipeWireUserData {
    format: pipewire::spa::param::audio::AudioInfoRaw,
    valid_format: bool,
}

#[cfg(target_os = "macos")]
fn validate_realtime_format(sample_rate: u32, channels: u16) -> Result<(), CaptureError> {
    if sample_rate != DEFAULT_SAMPLE_RATE || channels != DEFAULT_CHANNELS {
        return Err(CaptureError::Config(format!(
            "system audio format must be {DEFAULT_SAMPLE_RATE} Hz stereo, got {sample_rate} Hz/{channels} channels"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_never_exceeds_latency_budget() {
        let mut q = Queue {
            chunks: VecDeque::new(),
            frames: 0,
            dropped: 0,
            spare: Vec::new(),
        };
        q.chunks.push_back(CapturedChunk {
            samples: vec![0.0; MAX_QUEUED_FRAMES],
            frames: MAX_QUEUED_FRAMES,
            timestamp_us: 0,
        });
        q.frames = MAX_QUEUED_FRAMES;
        while q.frames + 480 > MAX_QUEUED_FRAMES {
            let old = q.chunks.pop_front().unwrap();
            q.frames -= old.frames;
        }
        q.chunks.push_back(CapturedChunk {
            samples: vec![0.0; 480],
            frames: 480,
            timestamp_us: 0,
        });
        q.frames += 480;
        assert_eq!(q.frames, 480);
    }
    #[test]
    fn queue_budget_is_150_ms_at_48_khz() {
        assert_eq!(MAX_QUEUED_FRAMES, 7_200);
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn realtime_format_rejects_resampling() {
        assert!(validate_realtime_format(44_100, 2).is_err());
        assert!(validate_realtime_format(DEFAULT_SAMPLE_RATE, DEFAULT_CHANNELS).is_ok());
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn pipewire_decoder_uses_only_the_valid_chunk() {
        let mut raw = vec![0xaa, 0xbb];
        raw.extend_from_slice(&0.25_f32.to_le_bytes());
        raw.extend_from_slice(&(-0.5_f32).to_le_bytes());
        raw.extend_from_slice(&[0xcc, 0xdd]);
        let mut samples = vec![9.0; 8];
        decode_pipewire_samples(&raw, 2, 8, &mut samples).expect("valid chunk");
        assert_eq!(samples, vec![0.25, -0.5]);
        // The scratch buffer is reused, so stale samples must not survive.
        decode_pipewire_samples(&raw, 2, 4, &mut samples).expect("valid chunk");
        assert_eq!(samples, vec![0.25]);
    }
}
