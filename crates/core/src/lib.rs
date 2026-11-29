//! Small, platform-neutral primitives shared by capture backends and clients.
//! The crate deliberately has no runtime, networking, or UI dependencies.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::time::Duration;

pub const PROTOCOL_VERSION: u8 = 1;
pub const DEFAULT_SAMPLE_RATE: u32 = 48_000;
pub const DEFAULT_CHANNELS: u16 = 2;
pub const MIN_FRAME_MS: u8 = 10;
pub const MAX_FRAME_MS: u8 = 20;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LatencyMode {
    #[default]
    Low,
    Balanced,
    Music,
}

impl LatencyMode {
    pub const fn frame_ms(self) -> u8 {
        match self {
            Self::Low => 10,
            Self::Balanced | Self::Music => 20,
        }
    }

    pub const fn bitrate(self) -> i32 {
        match self {
            Self::Low => 128_000,
            Self::Balanced => 192_000,
            Self::Music => 256_000,
        }
    }

    pub const fn packet_loss_percent(self) -> i32 {
        match self {
            Self::Low => 5,
            Self::Balanced | Self::Music => 2,
        }
    }

    pub const fn forward_error_correction(self) -> bool {
        matches!(self, Self::Low | Self::Balanced)
    }

    pub const fn frame_samples(self) -> usize {
        DEFAULT_SAMPLE_RATE as usize * self.frame_ms() as usize / 1000
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub frame_ms: u8,
}

impl Default for AudioFormat {
    fn default() -> Self {
        Self {
            sample_rate: DEFAULT_SAMPLE_RATE,
            channels: DEFAULT_CHANNELS,
            frame_ms: MIN_FRAME_MS,
        }
    }
}

impl AudioFormat {
    pub fn validate(self) -> Result<Self, &'static str> {
        if self.sample_rate != DEFAULT_SAMPLE_RATE {
            return Err("only 48 kHz is supported by the realtime path");
        }
        if !(self.channels == 1 || self.channels == 2) {
            return Err("audio must be mono or stereo");
        }
        if !(self.frame_ms == MIN_FRAME_MS || self.frame_ms == MAX_FRAME_MS) {
            return Err("frame size must be 10 or 20 ms");
        }
        Ok(self)
    }
    pub const fn frame_samples(self) -> usize {
        self.sample_rate as usize * self.frame_ms as usize / 1000
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPacket {
    pub sequence: u32,
    pub timestamp: u64,
    pub payload: Vec<u8>,
}

impl AudioPacket {
    /// Fixed header: version, sequence, timestamp, payload length, payload.
    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        if self.payload.len() > u16::MAX as usize {
            return Err("audio packet payload exceeds protocol limit");
        }
        let mut out = Vec::with_capacity(15 + self.payload.len());
        out.push(PROTOCOL_VERSION);
        out.extend_from_slice(&self.sequence.to_be_bytes());
        out.extend_from_slice(&self.timestamp.to_be_bytes());
        out.extend_from_slice(&(self.payload.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        if bytes.len() < 15 {
            return Err("packet is shorter than its header");
        }
        if bytes[0] != PROTOCOL_VERSION {
            return Err("unsupported packet version");
        }
        let len = u16::from_be_bytes([bytes[13], bytes[14]]) as usize;
        if bytes.len() != 15 + len {
            return Err("packet payload length does not match header");
        }
        let mut sequence_bytes = [0; 4];
        sequence_bytes.copy_from_slice(&bytes[1..5]);
        let mut timestamp_bytes = [0; 8];
        timestamp_bytes.copy_from_slice(&bytes[5..13]);
        Ok(Self {
            sequence: u32::from_be_bytes(sequence_bytes),
            timestamp: u64::from_be_bytes(timestamp_bytes),
            payload: bytes[15..].to_vec(),
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BufferStats {
    pub inserted: u64,
    pub played: u64,
    pub late: u64,
    pub dropped: u64,
}

/// A tiny bounded sequence-aware buffer. It never allocates in `pop` and drops
/// the oldest packet when a slow receiver threatens the latency budget.
#[derive(Debug)]
pub struct JitterBuffer {
    queue: VecDeque<AudioPacket>,
    max_packets: usize,
    stats: BufferStats,
}

impl JitterBuffer {
    pub fn new(max_delay: Duration, frame_ms: u8) -> Self {
        let frame = Duration::from_millis(frame_ms.max(1) as u64);
        let max_packets = (max_delay.as_millis() / frame.as_millis()).max(1) as usize;
        Self {
            queue: VecDeque::with_capacity(max_packets),
            max_packets,
            stats: BufferStats::default(),
        }
    }
    pub fn push(&mut self, packet: AudioPacket) {
        self.stats.inserted += 1;
        let pos = self
            .queue
            .iter()
            .position(|p| p.sequence > packet.sequence)
            .unwrap_or(self.queue.len());
        if self.queue.iter().any(|p| p.sequence == packet.sequence) {
            self.stats.dropped += 1;
            return;
        }
        self.queue.insert(pos, packet);
        while self.queue.len() > self.max_packets {
            self.queue.pop_front();
            self.stats.dropped += 1;
        }
    }
    pub fn pop(&mut self) -> Option<AudioPacket> {
        let packet = self.queue.pop_front();
        if packet.is_some() {
            self.stats.played += 1;
        }
        packet
    }
    pub fn mark_late(&mut self) {
        self.stats.late += 1;
    }
    pub fn len(&self) -> usize {
        self.queue.len()
    }
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
    pub fn stats(&self) -> BufferStats {
        self.stats
    }
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn format_rejects_unhandled_rates() {
        assert!(
            AudioFormat {
                sample_rate: 44_100,
                ..Default::default()
            }
            .validate()
            .is_err()
        );
    }
    #[test]
    fn packet_round_trip() {
        let p = AudioPacket {
            sequence: 7,
            timestamp: 99,
            payload: vec![1, 2, 3],
        };
        assert_eq!(AudioPacket::decode(&p.encode().unwrap()).unwrap(), p);
    }
    #[test]
    fn packet_rejects_oversized_payload() {
        let p = AudioPacket {
            sequence: 1,
            timestamp: 2,
            payload: vec![0; u16::MAX as usize + 1],
        };
        assert!(p.encode().is_err());
    }
    #[test]
    fn packet_rejects_truncation() {
        let p = AudioPacket {
            sequence: 1,
            timestamp: 2,
            payload: vec![9],
        };
        let mut bytes = p.encode().unwrap();
        bytes.pop();
        assert!(AudioPacket::decode(&bytes).is_err());
    }
    #[test]
    fn jitter_buffer_orders_and_bounds() {
        let mut b = JitterBuffer::new(Duration::from_millis(20), 10);
        for n in [2, 1, 3] {
            b.push(AudioPacket {
                sequence: n,
                timestamp: n as u64,
                payload: vec![],
            });
        }
        assert_eq!(b.pop().unwrap().sequence, 2);
        assert_eq!(b.len(), 1);
    }
    #[test]
    fn duplicate_packets_are_ignored() {
        let mut b = JitterBuffer::new(Duration::from_millis(100), 10);
        let p = AudioPacket {
            sequence: 1,
            timestamp: 1,
            payload: vec![],
        };
        b.push(p.clone());
        b.push(p);
        assert_eq!(b.len(), 1);
        assert_eq!(b.stats().dropped, 1);
    }
    #[test]
    fn jitter_buffer_reports_empty_state() {
        let mut b = JitterBuffer::new(Duration::from_millis(20), 10);
        assert!(b.is_empty());
        b.push(AudioPacket {
            sequence: 1,
            timestamp: 1,
            payload: vec![],
        });
        assert!(!b.is_empty());
    }
    #[test]
    fn rms_is_stable() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[1.0, -1.0]) - 1.0).abs() < 1e-6);
    }
    #[test]
    fn presets_have_explicit_quality_contracts() {
        assert_eq!(LatencyMode::Low.frame_ms(), 10);
        assert!(LatencyMode::Low.forward_error_correction());
        assert_eq!(LatencyMode::Music.bitrate(), 256_000);
        assert_eq!(LatencyMode::Music.frame_ms(), 20);
    }
}
