use serde::Serialize;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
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

/// ABP/1 UDP server counters. Kept separate from the WebRTC pipeline so the
/// `/api/status` and `/api/metrics` JSON stays additive.
#[derive(Debug, Default)]
pub struct AbpMetrics {
    sessions: AtomicU64,
    handshakes: AtomicU64,
    auth_failures: AtomicU64,
    packets_sent: AtomicU64,
    bytes_sent: AtomicU64,
    nacks_received: AtomicU64,
    retransmits: AtomicU64,
    dropped_frames: AtomicU64,
    last_error: Mutex<Option<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AbpSnapshot {
    pub sessions: u64,
    pub handshakes: u64,
    pub auth_failures: u64,
    pub packets_sent: u64,
    pub bytes_sent: u64,
    pub nacks_received: u64,
    pub retransmits: u64,
    pub dropped_frames: u64,
    pub last_error: Option<String>,
}

impl AbpMetrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_sessions(&self, sessions: u64) {
        self.sessions.store(sessions, Ordering::Relaxed);
    }

    pub fn handshake(&self) {
        self.handshakes.fetch_add(1, Ordering::Relaxed);
    }

    pub fn auth_failure(&self) {
        self.auth_failures.fetch_add(1, Ordering::Relaxed);
    }

    pub fn packet_sent(&self, bytes: usize) {
        self.packets_sent.fetch_add(1, Ordering::Relaxed);
        self.bytes_sent.fetch_add(bytes as u64, Ordering::Relaxed);
    }

    pub fn nack(&self) {
        self.nacks_received.fetch_add(1, Ordering::Relaxed);
    }

    pub fn retransmits(&self, count: u64) {
        self.retransmits.fetch_add(count, Ordering::Relaxed);
    }

    pub fn dropped_frame(&self) {
        self.dropped_frames.fetch_add(1, Ordering::Relaxed);
    }

    pub fn last_error(&self, message: &str) {
        if let Ok(mut last) = self.last_error.lock() {
            *last = Some(message.to_owned());
        }
    }

    pub fn snapshot(&self) -> AbpSnapshot {
        AbpSnapshot {
            sessions: self.sessions.load(Ordering::Relaxed),
            handshakes: self.handshakes.load(Ordering::Relaxed),
            auth_failures: self.auth_failures.load(Ordering::Relaxed),
            packets_sent: self.packets_sent.load(Ordering::Relaxed),
            bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            nacks_received: self.nacks_received.load(Ordering::Relaxed),
            retransmits: self.retransmits.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            last_error: self.last_error.lock().ok().and_then(|last| last.clone()),
        }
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

    #[test]
    fn abp_snapshot_counts_udp_events() {
        let metrics = super::AbpMetrics::new();
        metrics.set_sessions(2);
        metrics.handshake();
        metrics.auth_failure();
        metrics.packet_sent(100);
        metrics.nack();
        metrics.retransmits(3);
        metrics.dropped_frame();
        metrics.last_error("boom");
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.sessions, 2);
        assert_eq!(snapshot.handshakes, 1);
        assert_eq!(snapshot.auth_failures, 1);
        assert_eq!(snapshot.packets_sent, 1);
        assert_eq!(snapshot.bytes_sent, 100);
        assert_eq!(snapshot.nacks_received, 1);
        assert_eq!(snapshot.retransmits, 3);
        assert_eq!(snapshot.dropped_frames, 1);
        assert_eq!(snapshot.last_error.as_deref(), Some("boom"));
    }
}
