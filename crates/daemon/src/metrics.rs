use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug)]
pub struct PipelineMetrics {
    started: Instant,
    encoded_frames: AtomicU64,
    encoded_bytes: AtomicU64,
    encode_errors: AtomicU64,
    write_errors: AtomicU64,
    paced_frames: AtomicU64,
    underruns: AtomicU64,
    dropped_frames: AtomicU64,
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricsSnapshot {
    pub uptime_seconds: u64,
    pub encoded_frames: u64,
    pub encoded_bytes: u64,
    pub encode_errors: u64,
    pub write_errors: u64,
    pub paced_frames: u64,
    pub underruns: u64,
    pub dropped_frames: u64,
}

impl PipelineMetrics {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            encoded_frames: AtomicU64::new(0),
            encoded_bytes: AtomicU64::new(0),
            encode_errors: AtomicU64::new(0),
            write_errors: AtomicU64::new(0),
            paced_frames: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
        }
    }

    pub fn frame_encoded(&self, bytes: usize) {
        self.encoded_frames.fetch_add(1, Ordering::Relaxed);
        self.encoded_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn encode_failed(&self) {
        self.encode_errors.fetch_add(1, Ordering::Relaxed);
    }
    pub fn write_failed(&self) {
        self.write_errors.fetch_add(1, Ordering::Relaxed);
    }
    pub fn frame_paced(&self) {
        self.paced_frames.fetch_add(1, Ordering::Relaxed);
    }
    pub fn underrun(&self) {
        self.underruns.fetch_add(1, Ordering::Relaxed);
    }
    pub fn frame_dropped(&self) {
        self.dropped_frames.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            uptime_seconds: self.started.elapsed().as_secs(),
            encoded_frames: self.encoded_frames.load(Ordering::Relaxed),
            encoded_bytes: self.encoded_bytes.load(Ordering::Relaxed),
            encode_errors: self.encode_errors.load(Ordering::Relaxed),
            write_errors: self.write_errors.load(Ordering::Relaxed),
            paced_frames: self.paced_frames.load(Ordering::Relaxed),
            underruns: self.underruns.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
        }
    }
}

impl Default for PipelineMetrics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::PipelineMetrics;

    #[test]
    fn snapshot_counts_pipeline_events() {
        let metrics = PipelineMetrics::new();
        metrics.frame_encoded(42);
        metrics.frame_paced();
        metrics.encode_failed();
        metrics.write_failed();
        metrics.underrun();
        metrics.frame_dropped();
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.encoded_frames, 1);
        assert_eq!(snapshot.encoded_bytes, 42);
        assert_eq!(snapshot.paced_frames, 1);
        assert_eq!(snapshot.encode_errors, 1);
        assert_eq!(snapshot.write_errors, 1);
        assert_eq!(snapshot.underruns, 1);
        assert_eq!(snapshot.dropped_frames, 1);
    }
}
