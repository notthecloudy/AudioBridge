use anyhow::{Context, Result};
use bytes::Bytes;
use opus::{Application, Channels, Encoder};
use std::sync::Arc;
use std::time::Duration;
use webrtc::{
    api::media_engine::MIME_TYPE_OPUS,
    api::{APIBuilder, media_engine::MediaEngine},
    media::Sample,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::rtp_codec::RTCRtpCodecCapability,
    track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

pub type AudioTrack = Arc<TrackLocalStaticSample>;

const OPUS_COMPLEXITY: i32 = 10;

pub fn new_opus_for(mode: audiobridge_core::LatencyMode) -> Result<Encoder> {
    let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio)
        .context("create Opus encoder")?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(mode.bitrate()))
        .context("set Opus bitrate")?;
    encoder
        .set_complexity(OPUS_COMPLEXITY)
        .context("set Opus complexity")?;
    encoder
        .set_signal(if matches!(mode, audiobridge_core::LatencyMode::Music) {
            opus::Signal::Music
        } else {
            opus::Signal::Voice
        })
        .context("set Opus signal")?;
    encoder
        .set_packet_loss_perc(mode.packet_loss_percent())
        .context("set Opus packet-loss resilience")?;
    encoder
        .set_inband_fec(mode.forward_error_correction())
        .context("set Opus FEC")?;
    Ok(encoder)
}

pub fn encode_frame(encoder: &mut Encoder, pcm: &[f32], output: &mut [u8]) -> Result<usize> {
    encoder
        .encode_float(pcm, output)
        .context("encode Opus frame")
}

pub async fn create_peer() -> Result<Arc<RTCPeerConnection>> {
    let mut media = MediaEngine::default();
    media
        .register_default_codecs()
        .context("register WebRTC codecs")?;
    let api = APIBuilder::new().with_media_engine(media).build();
    Ok(Arc::new(
        api.new_peer_connection(RTCConfiguration::default())
            .await
            .context("create WebRTC peer")?,
    ))
}

pub fn audio_track() -> AudioTrack {
    Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: String::new(),
            rtcp_feedback: vec![],
        },
        "audio".to_owned(),
        "audiobridge".to_owned(),
    ))
}

pub async fn accept_offer(peer: &Arc<RTCPeerConnection>, offer: String) -> Result<String> {
    peer.set_remote_description(
        RTCSessionDescription::offer(offer).context("parse browser offer")?,
    )
    .await
    .context("set browser offer")?;
    let mut gather_complete = peer.gathering_complete_promise().await;
    let answer = peer
        .create_answer(None)
        .await
        .context("create WebRTC answer")?;
    peer.set_local_description(answer)
        .await
        .context("set local answer")?;
    let _ = tokio::time::timeout(Duration::from_secs(5), gather_complete.recv())
        .await
        .context("timed out gathering ICE candidates")?;
    peer.local_description()
        .await
        .map(|description| description.sdp)
        .ok_or_else(|| anyhow::anyhow!("WebRTC did not produce a local answer"))
}

pub fn encode_pcm(encoder: &mut Encoder, pcm: &[f32], frame_ms: u8) -> Result<Bytes> {
    let frame_samples = 48_000usize * frame_ms as usize / 1000 * 2;
    if pcm.len() != frame_samples {
        anyhow::bail!(
            "invalid PCM frame length: got {}, expected {}",
            pcm.len(),
            frame_samples
        );
    }
    let mut encoded = vec![0u8; 4000];
    let size = encode_frame(encoder, pcm, &mut encoded)?;
    Ok(Bytes::copy_from_slice(&encoded[..size]))
}

pub async fn write_encoded(track: &AudioTrack, encoded: &Bytes, frame_ms: u8) -> Result<()> {
    track
        .write_sample(&Sample {
            data: encoded.clone(),
            duration: Duration::from_millis(frame_ms as u64),
            ..Default::default()
        })
        .await
        .context("write WebRTC audio sample")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opus_encodes_a_ten_ms_silence_frame() {
        let mut encoder = new_opus_for(audiobridge_core::LatencyMode::Music).unwrap();
        let pcm = vec![0.0; 960];
        let mut output = vec![0; 4000];
        assert!(encode_frame(&mut encoder, &pcm, &mut output).unwrap() > 0);
    }
    #[test]
    fn low_latency_frame_is_ten_ms() {
        assert_eq!(audiobridge_core::LatencyMode::Low.frame_samples(), 480);
    }
    #[test]
    fn each_preset_configures_a_valid_encoder() {
        for mode in [
            audiobridge_core::LatencyMode::Low,
            audiobridge_core::LatencyMode::Balanced,
            audiobridge_core::LatencyMode::Music,
        ] {
            assert!(new_opus_for(mode).is_ok());
        }
    }
    #[test]
    #[ignore = "performance benchmark"]
    fn opus_throughput_benchmark() {
        let mut encoder = new_opus_for(audiobridge_core::LatencyMode::Music).unwrap();
        let pcm: Vec<f32> = (0..480)
            .flat_map(|index| {
                let sample =
                    (2.0 * std::f32::consts::PI * 440.0 * index as f32 / 48_000.0).sin() * 0.5;
                [sample, sample]
            })
            .collect();
        let mut output = vec![0u8; 4000];
        let iterations = 10_000;
        let started = std::time::Instant::now();
        let mut encoded_bytes = 0;
        for _ in 0..iterations {
            encoded_bytes += encode_frame(&mut encoder, &pcm, &mut output).unwrap();
        }
        let elapsed = started.elapsed();
        let audio_seconds = iterations as f64 * 0.01;
        let realtime_multiple = audio_seconds / elapsed.as_secs_f64();
        println!(
            "opus: {iterations} frames, {encoded_bytes} encoded bytes, {:.2}x realtime, {:.2} ms CPU",
            realtime_multiple,
            elapsed.as_secs_f64() * 1_000.0
        );
        assert!(encoded_bytes > 0);
    }

    #[test]
    fn opus_tone_round_trip_preserves_energy() {
        let mut encoder = new_opus_for(audiobridge_core::LatencyMode::Music).unwrap();
        let pcm: Vec<f32> = (0..480)
            .flat_map(|i| {
                let sample = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5;
                [sample, sample]
            })
            .collect();
        let mut encoded = vec![0u8; 4000];
        let size = encode_frame(&mut encoder, &pcm, &mut encoded).unwrap();
        let mut decoder = opus::Decoder::new(48_000, opus::Channels::Stereo).unwrap();
        let mut decoded = vec![0.0; 1920];
        let frames = decoder
            .decode_float(&encoded[..size], &mut decoded, false)
            .unwrap();
        assert_eq!(frames, 480);
        let energy = (decoded[..frames * 2]
            .iter()
            .map(|sample| sample * sample)
            .sum::<f32>()
            / (frames * 2) as f32)
            .sqrt();
        assert!(
            energy > 0.1,
            "decoded tone energy unexpectedly low: {energy}"
        );
    }
}
