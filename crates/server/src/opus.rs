//! Opus encoding helpers for the WebRTC audio transport.
//!
//! The encoder is configured for 48 kHz stereo. Three modes are supported:
//! stable (20 ms frames, 128 kbps, inband FEC), low-latency (10 ms frames,
//! 96 kbps, no FEC), and ultra (5 ms frames, 64 kbps, no FEC, no DTX).

use anyhow::Result;

/// Audio encoding modes. The numeric value is what `AppState.mode` stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Mode {
    /// 20 ms frames at 128 kbps, complexity 10, inband FEC on.
    Stable = 0,
    /// 10 ms frames at 96 kbps, complexity 5, inband FEC off.
    LowLatency = 1,
    /// 5 ms frames at 64 kbps, complexity 1, inband FEC off, DTX off.
    Ultra = 2,
}

impl Mode {
    /// The mode for a raw `u8` value (0=stable, 1=low_latency, 2=ultra).
    /// Unknown values fall back to stable.
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::LowLatency,
            2 => Self::Ultra,
            _ => Self::Stable,
        }
    }

    /// The mode for an API string (`"stable"`, `"low_latency"`, `"ultra"`).
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "stable" => Some(Self::Stable),
            "low_latency" => Some(Self::LowLatency),
            "ultra" => Some(Self::Ultra),
            _ => None,
        }
    }

    /// The API string name of this mode.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::LowLatency => "low_latency",
            Self::Ultra => "ultra",
        }
    }

    /// Frame duration in milliseconds.
    pub fn ptime_ms(self) -> u64 {
        match self {
            Self::Stable => 20,
            Self::LowLatency => 10,
            Self::Ultra => 5,
        }
    }

    /// Interleaved stereo samples per frame at 48 kHz (samples per channel × 2).
    pub fn frame_samples(self) -> usize {
        match self {
            Self::Stable => 960 * 2,
            Self::LowLatency => 480 * 2,
            Self::Ultra => 240 * 2,
        }
    }

    /// Target bitrate in bits per second.
    pub fn bitrate(self) -> i32 {
        match self {
            Self::Stable => 128_000,
            Self::LowLatency => 96_000,
            Self::Ultra => 64_000,
        }
    }

    /// Encoder complexity (1..=10).
    pub fn complexity(self) -> i32 {
        match self {
            Self::Stable => 10,
            Self::LowLatency => 5,
            Self::Ultra => 1,
        }
    }

    /// Whether inband FEC is enabled.
    pub fn inband_fec(self) -> bool {
        matches!(self, Self::Stable)
    }

    /// Expected packet loss percentage.
    pub fn packet_loss_perc(self) -> i32 {
        match self {
            Self::Stable => 10,
            Self::LowLatency | Self::Ultra => 0,
        }
    }
}

/// Opus encoder configured for 48 kHz stereo.
pub struct OpusEncoder {
    enc: opus::Encoder,
}

impl OpusEncoder {
    pub fn new() -> Result<Self> {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)?;
        enc.set_bitrate(opus::Bitrate::Bits(Mode::Stable.bitrate()))?;
        enc.set_complexity(Mode::Stable.complexity())?;
        enc.set_signal(opus::Signal::Music)?;
        enc.set_max_bandwidth(opus::Bandwidth::Fullband)?;
        enc.set_force_channels(Some(opus::Channels::Stereo))?;
        enc.set_inband_fec(Mode::Stable.inband_fec())?;
        enc.set_packet_loss_perc(Mode::Stable.packet_loss_perc())?;
        enc.set_dtx(false)?;
        Ok(Self { enc })
    }

    /// Encode one stereo frame (interleaved samples) into `out`, returning the
    /// number of bytes written. The frame length is implied by the slice
    /// length; libopus accepts 2.5/5/10/20/40/60 ms frames at 48 kHz.
    pub fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize> {
        Ok(self.enc.encode_float(pcm, out)?)
    }

    /// Reconfigure the encoder for the given mode. Stable: 128 kbps,
    /// complexity 10, inband FEC on, 10% packet loss. Low-latency: 96 kbps,
    /// complexity 5, inband FEC off. Ultra: 64 kbps, complexity 1, inband FEC
    /// off. DTX is always off.
    pub fn set_mode(&mut self, mode: Mode) -> Result<()> {
        self.enc.set_bitrate(opus::Bitrate::Bits(mode.bitrate()))?;
        self.enc.set_complexity(mode.complexity())?;
        self.enc.set_signal(opus::Signal::Music)?;
        self.enc.set_max_bandwidth(opus::Bandwidth::Fullband)?;
        self.enc.set_force_channels(Some(opus::Channels::Stereo))?;
        self.enc.set_inband_fec(mode.inband_fec())?;
        self.enc.set_packet_loss_perc(mode.packet_loss_perc())?;
        self.enc.set_dtx(false)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_encode_decode_roundtrip() {
        // 20 ms of a 440 Hz sine at 48 kHz, stereo, amplitude 0.5.
        let mut pcm = Vec::with_capacity(960 * 2);
        for i in 0..960 {
            let t = i as f32 / 48_000.0;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5;
            pcm.push(s);
            pcm.push(s);
        }

        let mut enc = OpusEncoder::new().unwrap();
        let mut out = vec![0u8; 4000];
        let n = enc.encode(&pcm, &mut out).unwrap();
        assert!(n > 0, "encoded frame must not be empty");

        let mut dec = opus::Decoder::new(48_000, opus::Channels::Stereo).unwrap();
        let mut decoded = vec![0f32; 960 * 2];
        let frames = dec.decode_float(&out[..n], &mut decoded, false).unwrap();
        assert_eq!(frames, 960, "decoded frame length must match");

        let rms = (decoded.iter().map(|s| s * s).sum::<f32>() / decoded.len() as f32).sqrt();
        assert!(rms > 0.1, "decoded rms {rms} should be above 0.1");
    }

    #[test]
    fn opus_accepts_5ms_frames() {
        // 5 ms at 48 kHz stereo = 240 samples per channel = 480 interleaved.
        let mut pcm = Vec::with_capacity(240 * 2);
        for i in 0..240 {
            let t = i as f32 / 48_000.0;
            let s = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5;
            pcm.push(s);
            pcm.push(s);
        }

        let mut enc = OpusEncoder::new().unwrap();
        enc.set_mode(Mode::Ultra).unwrap();
        let mut out = vec![0u8; 4000];
        let n = enc.encode(&pcm, &mut out).unwrap();
        assert!(n > 0, "5 ms frame must encode to a non-empty packet");

        // The packet must decode back to exactly 240 samples per channel.
        let mut dec = opus::Decoder::new(48_000, opus::Channels::Stereo).unwrap();
        let mut decoded = vec![0f32; 240 * 2];
        let frames = dec.decode_float(&out[..n], &mut decoded, false).unwrap();
        assert_eq!(frames, 240, "decoded 5 ms frame length must match");
    }

    #[test]
    fn set_mode_ultra_configures_encoder() {
        let mut enc = OpusEncoder::new().unwrap();
        enc.set_mode(Mode::Ultra).unwrap();
        assert_eq!(enc.enc.get_bitrate().unwrap(), opus::Bitrate::Bits(64_000));
        assert_eq!(enc.enc.get_complexity().unwrap(), 1);
        assert!(!enc.enc.get_inband_fec().unwrap(), "ultra must disable FEC");
        assert!(!enc.enc.get_dtx().unwrap(), "ultra must disable DTX");
        assert_eq!(enc.enc.get_packet_loss_perc().unwrap(), 0);
    }

    #[test]
    fn set_mode_stable_and_low_latency_configures_encoder() {
        let mut enc = OpusEncoder::new().unwrap();

        enc.set_mode(Mode::Stable).unwrap();
        assert_eq!(enc.enc.get_bitrate().unwrap(), opus::Bitrate::Bits(128_000));
        assert_eq!(enc.enc.get_complexity().unwrap(), 10);
        assert!(enc.enc.get_inband_fec().unwrap(), "stable must enable FEC");
        assert!(!enc.enc.get_dtx().unwrap());
        assert_eq!(enc.enc.get_packet_loss_perc().unwrap(), 10);

        enc.set_mode(Mode::LowLatency).unwrap();
        assert_eq!(enc.enc.get_bitrate().unwrap(), opus::Bitrate::Bits(96_000));
        assert_eq!(enc.enc.get_complexity().unwrap(), 5);
        assert!(
            !enc.enc.get_inband_fec().unwrap(),
            "low_latency must disable FEC"
        );
        assert!(!enc.enc.get_dtx().unwrap());
        assert_eq!(enc.enc.get_packet_loss_perc().unwrap(), 0);
    }

    #[test]
    fn mode_helpers_map_all_three_modes() {
        assert_eq!(Mode::from_u8(0), Mode::Stable);
        assert_eq!(Mode::from_u8(1), Mode::LowLatency);
        assert_eq!(Mode::from_u8(2), Mode::Ultra);
        // Unknown values fall back to stable.
        assert_eq!(Mode::from_u8(7), Mode::Stable);

        assert_eq!(Mode::from_name("stable"), Some(Mode::Stable));
        assert_eq!(Mode::from_name("low_latency"), Some(Mode::LowLatency));
        assert_eq!(Mode::from_name("ultra"), Some(Mode::Ultra));
        assert_eq!(Mode::from_name("bogus"), None);

        assert_eq!(Mode::Stable.name(), "stable");
        assert_eq!(Mode::LowLatency.name(), "low_latency");
        assert_eq!(Mode::Ultra.name(), "ultra");

        assert_eq!(Mode::Stable.ptime_ms(), 20);
        assert_eq!(Mode::LowLatency.ptime_ms(), 10);
        assert_eq!(Mode::Ultra.ptime_ms(), 5);

        assert_eq!(Mode::Stable.frame_samples(), 960 * 2);
        assert_eq!(Mode::LowLatency.frame_samples(), 480 * 2);
        assert_eq!(Mode::Ultra.frame_samples(), 240 * 2);

        assert_eq!(Mode::Stable.bitrate(), 128_000);
        assert_eq!(Mode::LowLatency.bitrate(), 96_000);
        assert_eq!(Mode::Ultra.bitrate(), 64_000);
    }
}
