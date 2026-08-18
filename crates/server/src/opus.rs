//! Opus encoding helpers for the WebRTC audio transport.
//!
//! The encoder is configured for 48 kHz stereo at 128 kbps with inband FEC
//! enabled and a 10% packet-loss assumption, per the Phase 3 architecture.

use anyhow::Result;

/// Opus encoder configured for 48 kHz stereo at 128 kbps with inband FEC.
pub struct OpusEncoder {
    enc: opus::Encoder,
}

impl OpusEncoder {
    pub fn new() -> Result<Self> {
        let mut enc = opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)?;
        enc.set_bitrate(opus::Bitrate::Bits(128_000))?;
        enc.set_complexity(10)?;
        enc.set_inband_fec(true)?;
        enc.set_packet_loss_perc(10)?;
        Ok(Self { enc })
    }

    /// Encode one 20 ms stereo frame (960 samples per channel, interleaved)
    /// into `out`, returning the number of bytes written.
    pub fn encode(&mut self, pcm: &[f32], out: &mut [u8]) -> Result<usize> {
        Ok(self.enc.encode_float(pcm, out)?)
    }

    /// Reconfigure the encoder for the given mode. Stable: 128 kbps,
    /// complexity 10, inband FEC on, 10% packet loss. Low-latency: 96 kbps,
    /// complexity 5, inband FEC off, no packet-loss compensation.
    pub fn set_mode(&mut self, low_latency: bool) -> Result<()> {
        if low_latency {
            self.enc.set_bitrate(opus::Bitrate::Bits(96_000))?;
            self.enc.set_complexity(5)?;
            self.enc.set_inband_fec(false)?;
            self.enc.set_packet_loss_perc(0)?;
        } else {
            self.enc.set_bitrate(opus::Bitrate::Bits(128_000))?;
            self.enc.set_complexity(10)?;
            self.enc.set_inband_fec(true)?;
            self.enc.set_packet_loss_perc(10)?;
        }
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
}