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
    rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType},
    track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

pub type AudioTrack = Arc<TrackLocalStaticSample>;

const OPUS_COMPLEXITY_LOW: i32 = 8;
const OPUS_COMPLEXITY_DEFAULT: i32 = 10;
const OPUS_PAYLOAD_TYPE: u8 = 111;
/// Stereo is declared in the fmtp so the browser decodes both channels. The
/// Opus TOC also carries the channel count, but browsers rely on this line.
const OPUS_FMTP: &str = "minptime=10;useinbandfec=1;stereo=1;sprop-stereo=1";

pub fn new_opus_for(mode: audiobridge_core::LatencyMode) -> Result<Encoder> {
    let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Audio)
        .context("create Opus encoder")?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(mode.bitrate()))
        .context("set Opus bitrate")?;
    let complexity = if matches!(mode, audiobridge_core::LatencyMode::Low) {
        OPUS_COMPLEXITY_LOW
    } else {
        OPUS_COMPLEXITY_DEFAULT
    };
    encoder
        .set_complexity(complexity)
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
    // Register stereo Opus first so `register_default_codecs` cannot replace
    // the fmtp with its mono default (same mime type and payload type).
    media
        .register_codec(opus_codec(OPUS_PAYLOAD_TYPE), RTPCodecType::Audio)
        .context("register stereo Opus codec")?;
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

fn opus_codec(payload_type: u8) -> RTCRtpCodecParameters {
    RTCRtpCodecParameters {
        capability: RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: OPUS_FMTP.to_owned(),
            rtcp_feedback: vec![],
        },
        payload_type,
        ..Default::default()
    }
}

pub fn audio_track() -> AudioTrack {
    Arc::new(TrackLocalStaticSample::new(
        RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.to_owned(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: OPUS_FMTP.to_owned(),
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
    // The stereo fmtp in the answer comes from the local MediaEngine
    // registration above; this call only prunes the transceiver's codec list
    // to that local Opus entry (and guards unsupported codecs) instead of
    // letting the remote's fmtp win. Payload type 0 is filled in from the
    // negotiated remote codec.
    for transceiver in peer.get_transceivers().await {
        if transceiver.kind() == RTPCodecType::Audio {
            transceiver
                .set_codec_preferences(vec![opus_codec(0)])
                .await
                .context("prefer stereo Opus for the answer")?;
        }
    }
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

pub fn encode_pcm_into(
    encoder: &mut Encoder,
    pcm: &[f32],
    frame_ms: u8,
    output: &mut [u8],
) -> Result<usize> {
    let frame_samples = 48_000usize * frame_ms as usize / 1000 * 2;
    if pcm.len() != frame_samples {
        anyhow::bail!(
            "invalid PCM frame length: got {}, expected {}",
            pcm.len(),
            frame_samples
        );
    }
    encode_frame(encoder, pcm, output)
}

pub async fn write_encoded(track: &AudioTrack, encoded: &Bytes, frame_ms: u8) -> Result<()> {
    // webrtc-media 0.8 (used by webrtc 0.11) models `Sample.timestamp` as a
    // wall-clock `SystemTime`, not a `Duration`, and `write_sample` ignores it
    // when packetizing. RTP timestamps come from `duration` plus the packetizer.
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

    /// A peer whose MediaEngine carries the library's default mono Opus fmtp,
    /// standing in for a browser offer.
    async fn mono_peer() -> Arc<RTCPeerConnection> {
        let mut media = MediaEngine::default();
        media
            .register_default_codecs()
            .expect("register default codecs");
        let api = APIBuilder::new().with_media_engine(media).build();
        Arc::new(
            api.new_peer_connection(RTCConfiguration::default())
                .await
                .expect("create mono peer"),
        )
    }

    #[tokio::test]
    async fn answer_advertises_stereo_opus() {
        // The offer carries the default mono fmtp; the answer must still
        // declare stereo so the remote decodes both channels.
        let offerer = mono_peer().await;
        offerer
            .add_track(audio_track())
            .await
            .expect("add audio track");
        let offer = offerer.create_offer(None).await.expect("create offer");
        let answerer = create_peer().await.expect("create answer peer");
        let answer = accept_offer(&answerer, offer.sdp)
            .await
            .expect("accept offer");
        assert!(
            answer.contains(";stereo=1"),
            "answer SDP lacks stereo: {answer}"
        );
        offerer.close().await.expect("close offerer");
        answerer.close().await.expect("close answerer");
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
