//! AudioBridge audio capture library.
//!
//! Phase 1 provides WASAPI loopback capture via cpal: an *input* stream is
//! opened on the default *output* device, which on Windows (WASAPI) captures
//! the audio currently being rendered through that device
//! (`AUDCLNT_STREAMFLAGS_LOOPBACK`).

pub mod analysis;
pub mod capture;
pub mod wav;

pub use capture::{
    AudioCapture, CaptureConfig, CaptureError, CaptureFormat, CaptureStats, CaptureStream,
    CaptureTimestamp, CapturedAudioChunk,
};
pub use wav::{
    SweepSegment, capture_to_wav, generate_sweep_wav, patch_wav_sizes, read_wav_f32,
    write_wav_header,
};
