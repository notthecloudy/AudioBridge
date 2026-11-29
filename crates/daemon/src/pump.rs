use crate::{capture::CaptureEngine, metrics::PipelineMetrics, transport};
use audiobridge_core::LatencyMode;
use std::sync::Arc;
use tokio::sync::RwLock;
use transport::AudioTrack;

pub fn spawn(
    capture: Arc<CaptureEngine>,
    mode: Arc<RwLock<LatencyMode>>,
    tracks: Arc<RwLock<std::collections::HashMap<u64, AudioTrack>>>,
    metrics: Arc<PipelineMetrics>,
) {
    tokio::spawn(async move {
        let mut pcm = Vec::with_capacity(1920);
        let mut configured_mode = LatencyMode::Low;
        let mut encoder = match transport::new_opus_for(configured_mode) {
            Ok(encoder) => encoder,
            Err(error) => {
                tracing::error!(%error, "Opus initialization failed");
                return;
            }
        };
        let mut next_send = tokio::time::Instant::now();

        loop {
            capture.wait_for_data().await;
            for chunk in capture.drain() {
                pcm.extend(chunk.samples);
            }
            let selected_mode = *mode.read().await;
            if selected_mode != configured_mode {
                match transport::new_opus_for(selected_mode) {
                    Ok(new_encoder) => {
                        encoder = new_encoder;
                        configured_mode = selected_mode;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not switch audio preset");
                        continue;
                    }
                }
            }
            let frame_samples = selected_mode.frame_samples() * 2;
            let frame_duration = std::time::Duration::from_millis(selected_mode.frame_ms() as u64);
            while pcm.len() >= frame_samples {
                let frame: Vec<f32> = pcm.drain(..frame_samples).collect();
                let encoded =
                    match transport::encode_pcm(&mut encoder, &frame, selected_mode.frame_ms()) {
                        Ok(encoded) => {
                            metrics.frame_encoded(encoded.len());
                            encoded
                        }
                        Err(error) => {
                            metrics.encode_failed();
                            tracing::debug!(%error, "audio frame dropped during encoding");
                            continue;
                        }
                    };
                let now = tokio::time::Instant::now();
                if next_send < now {
                    next_send = now;
                }
                tokio::time::sleep_until(next_send).await;
                next_send += frame_duration;
                let connected_tracks: Vec<AudioTrack> =
                    tracks.read().await.values().cloned().collect();
                if connected_tracks.is_empty() {
                    metrics.underrun();
                    continue;
                }
                for track in connected_tracks {
                    if let Err(error) =
                        transport::write_encoded(&track, &encoded, selected_mode.frame_ms()).await
                    {
                        metrics.write_failed();
                        tracing::debug!(%error, "audio frame dropped");
                    }
                }
                metrics.frame_paced();
            }
            if pcm.is_empty() {
                next_send = tokio::time::Instant::now();
            }
        }
    });
}
