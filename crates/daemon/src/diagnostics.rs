use anyhow::{Result, bail};

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u16 = 2;

pub fn tone_wav(frequency_hz: f32, duration_ms: u32) -> Result<Vec<u8>> {
    if !frequency_hz.is_finite() || !(20.0..=20_000.0).contains(&frequency_hz) {
        bail!("frequency must be between 20 and 20000 Hz");
    }
    if !(100..=10_000).contains(&duration_ms) {
        bail!("duration must be between 100 and 10000 ms");
    }
    let frames = SAMPLE_RATE as usize * duration_ms as usize / 1000;
    let data_len = frames * CHANNELS as usize * 2;
    let mut wav = Vec::with_capacity(44 + data_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36u32 + data_len as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&CHANNELS.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * CHANNELS as u32 * 2).to_le_bytes());
    wav.extend_from_slice(&(CHANNELS * 2).to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data_len as u32).to_le_bytes());
    for frame in 0..frames {
        let phase = frame as f32 * frequency_hz * std::f32::consts::TAU / SAMPLE_RATE as f32;
        let envelope = (1.0 - frame as f32 / frames as f32).sqrt();
        let sample = (phase.sin() * 0.5 * envelope * i16::MAX as f32) as i16;
        for _ in 0..CHANNELS {
            wav.extend_from_slice(&sample.to_le_bytes());
        }
    }
    Ok(wav)
}

#[cfg(test)]
mod tests {
    use super::tone_wav;

    #[test]
    fn generated_tone_has_valid_wave_header_and_duration() {
        let wav = tone_wav(440.0, 1000).unwrap();
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + 48_000 * 2 * 2);
    }

    #[test]
    fn tone_rejects_unsafe_parameters() {
        assert!(tone_wav(0.0, 1000).is_err());
        assert!(tone_wav(440.0, 10).is_err());
    }
}
