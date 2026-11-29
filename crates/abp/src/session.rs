//! Per-session state with no I/O: keys, replay windows, sequence and
//! timestamp mapping, generation, and the 64-entry NACK retransmit ring.

use crate::{crypto::Keys, replay::ReplayWindow};
use std::net::SocketAddr;

/// Server retransmit cache size (§0).
pub const NACK_RING: usize = 64;

#[derive(Debug)]
struct NackEntry {
    seq: u16,
    datagram: Vec<u8>,
}

/// One established ABP session.
pub struct Session {
    pub session_id: u32,
    pub addr: SocketAddr,
    pub keys: Keys,
    /// Capture generation at establishment; a change tears the session down.
    pub generation: u64,
    /// 48 kHz media sample corresponding to wire timestamp zero.
    pub ts_base: u64,
    pub established_us: u64,
    pub last_seen_us: u64,
    /// Next audio sequence number. Retransmits reuse stored sequence numbers.
    pub next_seq: u16,
    /// Next S→C control counter. ACCEPT consumed counter 1.
    pub next_ctrl_counter: u32,
    /// C→S control replay window (KEEPALIVE/NACK/BYE).
    pub ctrl_window: ReplayWindow,
    /// S→C audio replay window, initialized on the first audio packet.
    pub audio_window: ReplayWindow,
    nack: Vec<Option<NackEntry>>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("session_id", &self.session_id)
            .field("addr", &self.addr)
            .field("generation", &self.generation)
            .field("ts_base", &self.ts_base)
            .finish_non_exhaustive()
    }
}

impl Session {
    pub fn new(
        session_id: u32,
        addr: SocketAddr,
        keys: Keys,
        generation: u64,
        ts_base: u64,
        now_us: u64,
    ) -> Self {
        Self {
            session_id,
            addr,
            keys,
            generation,
            ts_base,
            established_us: now_us,
            last_seen_us: now_us,
            next_seq: 0,
            next_ctrl_counter: 2,
            ctrl_window: ReplayWindow::new(),
            audio_window: ReplayWindow::new(),
            nack: (0..NACK_RING).map(|_| None).collect(),
        }
    }

    /// Wire timestamp for a media sample, or `None` when the frame predates the
    /// session base (skipped for this session).
    pub fn wire_timestamp(&self, media_ts: u64) -> Option<u32> {
        crate::packet::wire_timestamp(media_ts, self.ts_base)
    }

    /// Allocate the next audio sequence number.
    pub fn allocate_seq(&mut self) -> u16 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        seq
    }

    /// Allocate the next S→C control counter.
    pub fn next_ctrl(&mut self) -> u32 {
        let counter = self.next_ctrl_counter;
        self.next_ctrl_counter = self.next_ctrl_counter.wrapping_add(1);
        counter
    }

    /// Store an already-encrypted audio datagram for NACK retransmission.
    pub fn remember_audio(&mut self, seq: u16, datagram: &[u8]) {
        let slot = usize::from(seq) % NACK_RING;
        self.nack[slot] = Some(NackEntry {
            seq,
            datagram: datagram.to_vec(),
        });
    }

    /// Byte-identical retransmit for `seq`, if still in the ring.
    pub fn retransmit(&self, seq: u16) -> Option<&[u8]> {
        let entry = self.nack[usize::from(seq) % NACK_RING].as_ref()?;
        if entry.seq != seq {
            return None;
        }
        Some(&entry.datagram)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::token_bytes;
    use std::net::{IpAddr, Ipv4Addr};

    fn session() -> Session {
        let token = token_bytes("00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff")
            .unwrap();
        let keys = Keys::derive(&token, &[1u8; 16], &[2u8; 16]).unwrap();
        Session::new(
            7,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 9000),
            keys,
            3,
            480,
            1_000,
        )
    }

    #[test]
    fn sequence_numbers_increment_and_wrap() {
        let mut session = session();
        assert_eq!(session.allocate_seq(), 0);
        assert_eq!(session.allocate_seq(), 1);
        session.next_seq = u16::MAX;
        assert_eq!(session.allocate_seq(), u16::MAX);
        assert_eq!(session.allocate_seq(), 0);
    }

    #[test]
    fn control_counters_start_after_accept() {
        let mut session = session();
        assert_eq!(session.next_ctrl(), 2);
        assert_eq!(session.next_ctrl(), 3);
    }

    #[test]
    fn nack_ring_returns_byte_identical_datagrams() {
        let mut session = session();
        session.remember_audio(5, &[1, 2, 3]);
        assert_eq!(session.retransmit(5), Some(&[1u8, 2, 3][..]));
        assert_eq!(session.retransmit(6), None);
        // A colliding slot with a different sequence must not match.
        session.remember_audio(5 + NACK_RING as u16, &[9]);
        assert_eq!(session.retransmit(5), None);
        assert_eq!(session.retransmit(69), Some(&[9u8][..]));
    }

    #[test]
    fn timestamps_are_relative_to_the_session_base() {
        let session = session();
        assert_eq!(session.wire_timestamp(480), Some(0));
        assert_eq!(session.wire_timestamp(960), Some(480));
        assert_eq!(session.wire_timestamp(479), None);
    }
}
