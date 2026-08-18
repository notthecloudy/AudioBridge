//! AudioBridge audio capture library.
//!
//! Phase 1 provides WASAPI loopback capture via cpal: an *input* stream is
//! opened on the default *output* device, which on Windows (WASAPI) captures
//! the audio currently being rendered through that device
//! (`AUDCLNT_STREAMFLAGS_LOOPBACK`).

pub mod capture;

pub use capture::{CaptureConfig, CaptureError, CaptureStats, CaptureStream};
