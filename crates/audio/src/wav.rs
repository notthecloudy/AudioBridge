//! WAV file capture for fidelity inspection.
//!
//! This module provides a test-mode capture that writes the raw WASAPI
//! loopback stream to a standard RIFF/WAVE file so it can be inspected
//! independently of the WebRTC pipeline — any WAV reader (e.g. Python's
//! `wave` module) can open it.
//!
//! Samples are written as 32-bit IEEE float (`WAVE_FORMAT_IEEE_FLOAT = 3`),
//! interleaved, exactly as the cpal callback delivers them: no conversion, no
//! resampling, no dithering. The header declares the device's actual mix
//! format (typically 48 kHz stereo on Windows), which is what loopback
//! actually delivers.

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::capture::CaptureError;

/// Write a RIFF/WAVE header for interleaved samples.
///
/// `bits_per_sample` selects the format tag: 32/64 → IEEE float (3),
/// anything else → PCM (1). The RIFF size (offset 4) and `data` chunk size
/// (offset 40) are written as placeholders (0) and must be patched with
/// [`patch_wav_sizes`] once the sample data has been written.
pub fn write_wav_header(
    file: &mut impl Write,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
) -> std::io::Result<()> {
    let format_tag: u16 = match bits_per_sample {
        32 | 64 => 3, // WAVE_FORMAT_IEEE_FLOAT
        _ => 1,       // WAVE_FORMAT_PCM
    };
    let block_align = channels * bits_per_sample / 8;
    let byte_rate = sample_rate * u32::from(block_align);

    file.write_all(b"RIFF")?;
    file.write_all(&0u32.to_le_bytes())?; // RIFF size placeholder
    file.write_all(b"WAVE")?;
    file.write_all(b"fmt ")?;
    file.write_all(&16u32.to_le_bytes())?; // fmt chunk size (PCM / IEEE float)
    file.write_all(&format_tag.to_le_bytes())?;
    file.write_all(&channels.to_le_bytes())?;
    file.write_all(&sample_rate.to_le_bytes())?;
    file.write_all(&byte_rate.to_le_bytes())?;
    file.write_all(&block_align.to_le_bytes())?;
    file.write_all(&bits_per_sample.to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&0u32.to_le_bytes())?; // data chunk size placeholder
    Ok(())
}

/// Patch the RIFF size (offset 4) and `data` chunk size (offset 40) after the
/// sample data has been written. `data_len` is the byte length of the sample
/// data; the RIFF size becomes `data_len + 36` (file size minus 8).
pub fn patch_wav_sizes(file: &mut (impl Write + Seek), data_len: u32) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(4))?;
    file.write_all(&(data_len + 36).to_le_bytes())?;
    file.seek(SeekFrom::Start(40))?;
    file.write_all(&data_len.to_le_bytes())?;
    Ok(())
}

/// Read a WAV file into interleaved f32 samples.
///
/// Supports the 32-bit IEEE float format (tag 3) this module writes, plus
/// 16-bit PCM (tag 1). Returns `(sample_rate, channels, samples)`. Errors
/// clearly on unsupported formats (e.g. 8-bit PCM, WAVEFORMATEXTENSIBLE).
pub fn read_wav_f32(path: &Path) -> std::io::Result<(u32, u16, Vec<f32>)> {
    let bytes = std::fs::read(path)?;
    if bytes.len() < 44 {
        return Err(invalid("file too small to be a WAV file"));
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(invalid("not a RIFF/WAVE file"));
    }

    let mut offset = 12usize;
    let mut format_tag = None;
    let mut channels = None;
    let mut sample_rate = None;
    let mut bits_per_sample = None;
    let mut data = None;

    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = offset + 8;
        match id {
            b"fmt " => {
                if body + 16 > bytes.len() {
                    return Err(invalid("truncated fmt chunk"));
                }
                format_tag = Some(u16::from_le_bytes(
                    bytes[body..body + 2].try_into().unwrap(),
                ));
                channels = Some(u16::from_le_bytes(
                    bytes[body + 2..body + 4].try_into().unwrap(),
                ));
                sample_rate = Some(u32::from_le_bytes(
                    bytes[body + 4..body + 8].try_into().unwrap(),
                ));
                bits_per_sample = Some(u16::from_le_bytes(
                    bytes[body + 14..body + 16].try_into().unwrap(),
                ));
            }
            b"data" => {
                let end = (body + size).min(bytes.len());
                data = Some(&bytes[body..end]);
            }
            _ => {}
        }
        // Chunks are word-aligned (padded to an even length).
        offset = body + size + (size & 1);
    }

    let format_tag = format_tag.ok_or_else(|| invalid("missing fmt chunk"))?;
    let channels = channels.ok_or_else(|| invalid("missing fmt chunk"))?;
    let sample_rate = sample_rate.ok_or_else(|| invalid("missing fmt chunk"))?;
    let bits_per_sample = bits_per_sample.ok_or_else(|| invalid("missing fmt chunk"))?;
    let data = data.ok_or_else(|| invalid("missing data chunk"))?;

    let samples = match (format_tag, bits_per_sample) {
        (3, 32) => data
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes(c.try_into().unwrap()))
            .collect(),
        (1, 16) => data
            .chunks_exact(2)
            .map(|c| f32::from(i16::from_le_bytes(c.try_into().unwrap())) / 32768.0)
            .collect(),
        (tag, bits) => {
            return Err(invalid(&format!(
                "unsupported WAV format: tag {tag}, {bits} bits per sample \
                 (supported: 32-bit IEEE float, 16-bit PCM)"
            )));
        }
    };

    Ok((sample_rate, channels, samples))
}

fn invalid(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg)
}

/// Timing of one tone segment in a generated sweep WAV.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SweepSegment {
    /// Tone frequency in Hz.
    pub frequency_hz: f32,
    /// Frame index (per channel) where the tone starts.
    pub start_frame: usize,
    /// Frames (per channel) of tone in this segment.
    pub tone_frames: usize,
}

/// Generate a frequency-sweep WAV file (16-bit PCM, stereo) with silence gaps
/// between tone segments, and return the segment layout plus the exact f32
/// samples (pre-quantization) for playback.
///
/// Each tone is `tone_seconds` long at `amplitude` (both channels identical),
/// followed by `silence_seconds` of silence. The file is 16-bit PCM (format
/// tag 1) so any player can open it.
pub fn generate_sweep_wav(
    path: &Path,
    sample_rate: u32,
    frequencies: &[f32],
    tone_seconds: f32,
    silence_seconds: f32,
    amplitude: f32,
) -> std::io::Result<(Vec<SweepSegment>, Vec<f32>)> {
    let tone_frames = (sample_rate as f32 * tone_seconds).round().max(1.0) as usize;
    let silence_frames = (sample_rate as f32 * silence_seconds).round().max(0.0) as usize;
    let mut segments = Vec::with_capacity(frequencies.len());
    let mut samples = Vec::new();
    let mut frame = 0usize;
    for &freq in frequencies {
        segments.push(SweepSegment {
            frequency_hz: freq,
            start_frame: frame,
            tone_frames,
        });
        for i in 0..tone_frames {
            let t = i as f32 / sample_rate as f32;
            let s = (2.0 * std::f32::consts::PI * freq * t).sin() * amplitude;
            samples.push(s);
            samples.push(s);
        }
        frame += tone_frames;
        samples.resize(samples.len() + silence_frames * 2, 0.0);
        frame += silence_frames;
    }

    let mut file = File::create(path)?;
    write_wav_header(&mut file, sample_rate, 2, 16)?;
    for s in &samples {
        let v = (s * 32767.0).round() as i16;
        file.write_all(&v.to_le_bytes())?;
    }
    patch_wav_sizes(&mut file, (samples.len() * 2) as u32)?;
    Ok((segments, samples))
}

/// Capture the default loopback stream to a WAV file.
///
/// Opens the default output device (WASAPI loopback via cpal — the same
/// device/config selection logic as [`crate::capture::CaptureStream::start`]),
/// writes a 32-bit IEEE float WAV header declaring the device's mix format,
/// then streams f32 samples straight to the file. Runs for `duration` if
/// given; otherwise until the stream errors. Returns the number of frames
/// written.
pub fn capture_to_wav(path: &Path, duration: Option<Duration>) -> Result<u64, CaptureError> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or(CaptureError::NoOutputDevice)?;

    let device_description = device
        .description()
        .map(|d| d.to_string())
        .unwrap_or_else(|_| "unknown device".to_string());

    let supported = device
        .default_output_config()
        .map_err(CaptureError::BuildStream)?;
    let stream_config: cpal::StreamConfig = supported.into();
    let sample_rate = stream_config.sample_rate;
    let channels = stream_config.channels;
    let bits_per_sample = 32u16;

    tracing::info!(
        device = %device_description,
        sample_rate,
        channels,
        bits_per_sample,
        "capturing loopback to WAV"
    );

    let mut file = File::create(path).map_err(CaptureError::Io)?;
    write_wav_header(&mut file, sample_rate, channels, bits_per_sample)
        .map_err(CaptureError::Io)?;

    let buffer: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
    let frames: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
    let stop: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));

    let buffer_cb = Arc::clone(&buffer);
    let frames_cb = Arc::clone(&frames);
    let channels_cb = channels as usize;
    let data_cb = move |data: &[f32], _info: &cpal::InputCallbackInfo| {
        let mut buf = buffer_cb.lock().unwrap_or_else(|e| e.into_inner());
        buf.extend_from_slice(data);
        frames_cb.fetch_add((data.len() / channels_cb) as u64, Ordering::Relaxed);
    };

    let stop_err = Arc::clone(&stop);
    let err_cb = move |err: cpal::Error| {
        tracing::warn!(error = %err, kind = ?err.kind(), "capture stream error");
        stop_err.store(true, Ordering::Relaxed);
    };

    let stream = device
        .build_input_stream::<f32, _, _>(stream_config, data_cb, err_cb, None)
        .map_err(CaptureError::BuildStream)?;
    stream.play().map_err(CaptureError::Play)?;

    // Writer thread: drain the shared buffer to the file. It checks the buffer
    // before the stop flag, so everything captured before the stop is flushed.
    let writer_buffer = Arc::clone(&buffer);
    let writer_stop = Arc::clone(&stop);
    let writer = std::thread::spawn(move || -> (std::io::Result<()>, File) {
        let mut file = file;
        loop {
            let chunk: Option<Vec<f32>> = {
                let mut buf = writer_buffer.lock().unwrap_or_else(|e| e.into_inner());
                if buf.is_empty() {
                    None
                } else {
                    Some(std::mem::take(&mut *buf))
                }
            };
            match chunk {
                Some(chunk) => {
                    if let Err(e) = file.write_all(&f32_to_le_bytes(&chunk)) {
                        return (Err(e), file);
                    }
                }
                None if writer_stop.load(Ordering::Relaxed) => break,
                None => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        (Ok(()), file)
    });

    if let Some(d) = duration {
        std::thread::sleep(d);
    } else {
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    // Stop the callback before signalling the writer so nothing is lost.
    let _ = stream.pause();
    stop.store(true, Ordering::Relaxed);

    let (write_result, mut file) = writer
        .join()
        .map_err(|_| CaptureError::Io(std::io::Error::other("WAV writer thread panicked")))?;
    write_result.map_err(CaptureError::Io)?;

    // Final drain for any samples appended between the writer's last check and
    // the stream pause completing.
    {
        let buf = buffer.lock().unwrap_or_else(|e| e.into_inner());
        if !buf.is_empty() {
            file.write_all(&f32_to_le_bytes(&buf))
                .map_err(CaptureError::Io)?;
        }
    }

    let data_len = file
        .stream_position()
        .map_err(CaptureError::Io)?
        .saturating_sub(44) as u32;
    patch_wav_sizes(&mut file, data_len).map_err(CaptureError::Io)?;
    file.flush().map_err(CaptureError::Io)?;

    Ok(frames.load(Ordering::Relaxed))
}

/// Convert interleaved f32 samples to little-endian bytes (WAV is LE).
fn f32_to_le_bytes(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 4);
    for s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse the fixed 44-byte header, asserting the magic and chunk IDs.
    /// Returns (riff_size, format_tag, channels, bits, sample_rate, data_size).
    fn parse_header(bytes: &[u8]) -> (u32, u16, u16, u16, u32, u32) {
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[12..16], b"fmt ");
        assert_eq!(&bytes[36..40], b"data");
        let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        let format_tag = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
        let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
        let sample_rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
        let bits = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
        let data_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap());
        (
            riff_size,
            format_tag,
            channels,
            bits,
            sample_rate,
            data_size,
        )
    }

    #[test]
    fn header_writes_ieee_float_48k_stereo() {
        let mut buf = Vec::new();
        write_wav_header(&mut buf, 48_000, 2, 32).unwrap();
        assert_eq!(buf.len(), 44);
        let (riff_size, format_tag, channels, bits, sample_rate, data_size) = parse_header(&buf);
        assert_eq!(riff_size, 0); // placeholder until patched
        assert_eq!(format_tag, 3); // WAVE_FORMAT_IEEE_FLOAT
        assert_eq!(channels, 2);
        assert_eq!(bits, 32);
        assert_eq!(sample_rate, 48_000);
        assert_eq!(data_size, 0); // placeholder until patched
        // fmt chunk size
        assert_eq!(u32::from_le_bytes(buf[16..20].try_into().unwrap()), 16);
        // byte rate = 48000 * 2 * 4
        assert_eq!(u32::from_le_bytes(buf[28..32].try_into().unwrap()), 384_000);
        // block align = 2 * 4
        assert_eq!(u16::from_le_bytes(buf[32..34].try_into().unwrap()), 8);
    }

    #[test]
    fn header_writes_pcm_16bit_mono() {
        let mut buf = Vec::new();
        write_wav_header(&mut buf, 44_100, 1, 16).unwrap();
        let (_, format_tag, channels, bits, sample_rate, _) = parse_header(&buf);
        assert_eq!(format_tag, 1); // WAVE_FORMAT_PCM
        assert_eq!(channels, 1);
        assert_eq!(bits, 16);
        assert_eq!(sample_rate, 44_100);
        // byte rate = 44100 * 1 * 2
        assert_eq!(u32::from_le_bytes(buf[28..32].try_into().unwrap()), 88_200);
        // block align = 1 * 2
        assert_eq!(u16::from_le_bytes(buf[32..34].try_into().unwrap()), 2);
    }

    #[test]
    fn patch_sizes_fixes_riff_and_data_chunks() {
        let mut buf = std::io::Cursor::new(Vec::new());
        write_wav_header(&mut buf, 48_000, 2, 32).unwrap();
        // 100 frames of stereo float = 100 * 2 * 4 = 800 bytes.
        let data_len = 800u32;
        buf.write_all(&[0u8; 800]).unwrap();
        patch_wav_sizes(&mut buf, data_len).unwrap();
        let bytes = buf.into_inner();
        let (riff_size, _, _, _, _, data_size) = parse_header(&bytes);
        assert_eq!(data_size, 800);
        assert_eq!(riff_size, 800 + 36);
        assert_eq!(bytes.len(), 44 + 800);
    }

    #[test]
    fn round_trip_matches_python_wave_layout() {
        // Layout Python's `wave` module expects: RIFF/WAVE, fmt(16), data.
        let mut buf = std::io::Cursor::new(Vec::new());
        write_wav_header(&mut buf, 48_000, 2, 32).unwrap();
        let data: Vec<f32> = vec![0.5, -0.5, 0.25, -0.25];
        let data_bytes = f32_to_le_bytes(&data);
        let data_len = data_bytes.len() as u32;
        buf.write_all(&data_bytes).unwrap();
        patch_wav_sizes(&mut buf, data_len).unwrap();
        let bytes = buf.into_inner();
        assert_eq!(bytes.len(), 44 + data_bytes.len());
        // The f32 samples must round-trip byte-for-byte.
        let mut samples = Vec::new();
        for chunk in bytes[44..].chunks_exact(4) {
            samples.push(f32::from_le_bytes(chunk.try_into().unwrap()));
        }
        assert_eq!(samples, data);
    }

    #[test]
    fn read_wav_f32_round_trips_written_file() {
        let path = std::env::temp_dir().join(format!(
            "audiobridge_wav_roundtrip_{}.wav",
            std::process::id()
        ));
        let samples: Vec<f32> = vec![0.5, -0.5, 0.25, -0.25, 1.0, -1.0];
        {
            let mut file = File::create(&path).unwrap();
            write_wav_header(&mut file, 48_000, 2, 32).unwrap();
            file.write_all(&f32_to_le_bytes(&samples)).unwrap();
            patch_wav_sizes(&mut file, (samples.len() * 4) as u32).unwrap();
        }
        let (rate, channels, read) = read_wav_f32(&path).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(channels, 2);
        assert_eq!(read, samples);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn read_wav_f32_rejects_unsupported_format() {
        let path =
            std::env::temp_dir().join(format!("audiobridge_wav_badfmt_{}.wav", std::process::id()));
        {
            // 8-bit PCM (tag 1, 8 bits) is not supported by the reader.
            let mut file = File::create(&path).unwrap();
            write_wav_header(&mut file, 48_000, 2, 8).unwrap();
            file.write_all(&[0u8; 16]).unwrap();
            patch_wav_sizes(&mut file, 16).unwrap();
        }
        let err = read_wav_f32(&path).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(
            err.to_string().contains("unsupported WAV format"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn read_wav_f32_rejects_non_wav() {
        let path =
            std::env::temp_dir().join(format!("audiobridge_wav_notwav_{}.wav", std::process::id()));
        std::fs::write(&path, b"this is definitely not a wav file").unwrap();
        let err = read_wav_f32(&path).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn generate_sweep_wav_writes_expected_layout() {
        let path =
            std::env::temp_dir().join(format!("audiobridge_sweep_{}.wav", std::process::id()));
        let freqs = [20.0, 1_000.0, 20_000.0];
        let (segments, samples) =
            generate_sweep_wav(&path, 48_000, &freqs, 0.4, 0.15, 0.5).unwrap();

        // Segment layout: 0.4 s tone + 0.15 s silence at 48 kHz.
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].frequency_hz, 20.0);
        assert_eq!(segments[0].start_frame, 0);
        assert_eq!(segments[0].tone_frames, 19_200);
        assert_eq!(segments[1].frequency_hz, 1_000.0);
        assert_eq!(segments[1].start_frame, 19_200 + 7_200);
        assert_eq!(segments[1].tone_frames, 19_200);
        assert_eq!(segments[2].frequency_hz, 20_000.0);
        assert_eq!(segments[2].start_frame, 2 * (19_200 + 7_200));

        // Samples: stereo interleaved, 3 segments of (tone + silence).
        assert_eq!(samples.len(), 2 * 3 * (19_200 + 7_200));

        // First tone RMS ≈ 0.5 / √2.
        let tone = &samples[..19_200 * 2];
        let rms = (tone.iter().map(|s| s * s).sum::<f32>() / tone.len() as f32).sqrt();
        assert!((rms - 0.3536).abs() < 0.01, "tone RMS {rms}");

        // Silence gap is near zero.
        let gap = &samples[19_200 * 2..(19_200 + 7_200) * 2];
        let gap_rms = (gap.iter().map(|s| s * s).sum::<f32>() / gap.len() as f32).sqrt();
        assert!(gap_rms < 0.001, "gap RMS {gap_rms}");

        // File round-trips through the reader: 48 kHz stereo, 16-bit PCM.
        let (rate, channels, read) = read_wav_f32(&path).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(channels, 2);
        assert_eq!(read.len(), samples.len());
        // Quantized values match the source within 1 LSB.
        for (a, b) in read.iter().zip(&samples) {
            assert!((a - b).abs() < 1.0 / 32767.0 + 1e-6);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn generate_sweep_wav_header_is_16bit_pcm() {
        let path =
            std::env::temp_dir().join(format!("audiobridge_sweep_hdr_{}.wav", std::process::id()));
        generate_sweep_wav(&path, 48_000, &[440.0], 0.1, 0.05, 0.5).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        // format tag at offset 20 = 1 (PCM), bits per sample at offset 34 = 16.
        assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(bytes[34..36].try_into().unwrap()), 16);
        // byte rate = 48000 * 2 * 2 = 192000.
        assert_eq!(
            u32::from_le_bytes(bytes[28..32].try_into().unwrap()),
            192_000
        );
        let _ = std::fs::remove_file(&path);
    }
}
