//! ABP/1 — AudioBridge Protocol version 1.
//!
//! Pure framing, crypto, replay, handshake, packet, and session state. This
//! crate has no I/O and no async runtime; the daemon wires it to a tokio UDP
//! socket. `docs/abp1.md` is the normative specification.

pub mod crypto;
pub mod handshake;
pub mod header;
pub mod packet;
pub mod replay;
pub mod session;

pub use header::{Direction, Header, Kind};
