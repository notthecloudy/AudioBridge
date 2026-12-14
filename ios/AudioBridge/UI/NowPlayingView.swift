import SwiftUI
import MediaPlayer

struct NowPlayingView: View {
    @EnvironmentObject private var model: AppModel
    let bridge: BridgeRecord

    var body: some View {
        Group {
            if let session = model.activeSession, session.bridge.id == bridge.id {
                NowPlayingContent(session: session)
            } else {
                ZStack {
                    ABTheme.background.ignoresSafeArea()
                    ProgressView()
                        .tint(ABTheme.text)
                }
            }
        }
        .onAppear {
            if model.activeSession?.bridge.id != bridge.id {
                model.connect(bridge)
            }
        }
    }
}

private struct NowPlayingContent: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @ObservedObject var session: BridgeSession

    private var metrics: ABPSessionMetrics { session.metrics }

    var body: some View {
        ZStack {
            ABTheme.background.ignoresSafeArea()
            ScrollView {
                VStack(alignment: .leading, spacing: 18) {
                    header
                    statusCard
                    metricsCard
                    diagnosticsCard
                    controlsCard
                    if let detail = metrics.state.detail {
                        Text(detail)
                            .font(.system(size: 12))
                            .foregroundStyle(ABTheme.muted)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.horizontal, 4)
                    }
                    Button("Disconnect") {
                        model.disconnect()
                        dismiss()
                    }
                    .buttonStyle(ABSecondaryButtonStyle())
                }
                .padding(.horizontal, 20)
                .padding(.top, 18)
                .padding(.bottom, 40)
            }
        }
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .navigationBarTrailing) {
                Button("Done") { dismiss() }
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(ABTheme.text)
            }
        }
        .onAppear {
            NowPlayingCenter.shared.activate()
            updateNowPlaying()
        }
        .onChange(of: metrics) { _ in
            updateNowPlaying()
        }
        .onDisappear {
            model.disconnect()
            NowPlayingCenter.shared.deactivate()
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 7) {
            ABKicker(text: "Now playing")
            Text(session.bridge.name)
                .font(.system(size: 30, weight: .semibold, design: .rounded))
                .foregroundStyle(ABTheme.text)
                .lineLimit(2)
            Text(session.bridge.endpointLabel)
                .font(.system(size: 12, design: .monospaced))
                .foregroundStyle(ABTheme.muted)
        }
        .padding(.top, 6)
    }

    private var statusCard: some View {
        ABCard {
            HStack(spacing: 10) {
                ABStatusDot(live: metrics.state.isLive)
                Text(metrics.state.label)
                    .font(.system(size: 15, weight: .medium))
                    .foregroundStyle(ABTheme.text)
                Spacer()
                Text(profileLabel)
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(ABTheme.muted)
            }
        }
    }

    private var metricsCard: some View {
        ABCard {
            VStack(spacing: 18) {
                HStack(spacing: 16) {
                    ABMetric(label: "Latency p50", value: latency(metrics.latencyP50MS))
                    ABMetric(label: "Latency p95", value: latency(metrics.latencyP95MS))
                }
                ABDivider()
                HStack(spacing: 16) {
                    ABMetric(label: "Buffer", value: bufferLabel)
                    ABMetric(label: "Frame", value: "\(metrics.frameMS) ms")
                }
                ABDivider()
                HStack(spacing: 16) {
                    ABMetric(label: "NACK", value: metrics.nackEnabled ? "on" : "off")
                    ABMetric(label: "FEC", value: metrics.fecEnabled ? "on" : "off")
                }
            }
        }
    }

    private var diagnosticsCard: some View {
        ABCard {
            VStack(spacing: 18) {
                ABKicker(text: "Diagnostics")
                HStack(spacing: 16) {
                    ABMetric(label: "Sent", value: "\(metrics.packetsSent)")
                    ABMetric(label: "HELLO sent", value: "\(metrics.helloSent)")
                }
                ABDivider()
                HStack(spacing: 16) {
                    ABMetric(label: "Received", value: "\(metrics.packetsReceived)")
                    ABMetric(label: "CHALLENGE rx", value: "\(metrics.challengeReceived)")
                }
                ABDivider()
                HStack(spacing: 16) {
                    ABMetric(label: "AUTH sent", value: "\(metrics.authSent)")
                    ABMetric(label: "Dropped", value: "\(metrics.packetsDropped)")
                }
                ABDivider()
                HStack(spacing: 16) {
                    ABMetric(label: "Send failures", value: "\(metrics.sendFailures)")
                    ABMetric(label: "Handshake", value: metrics.handshakeState)
                }
                ABDivider()
                HStack(spacing: 16) {
                    ABMetric(label: "Path", value: metrics.pathStatus.isEmpty ? "—" : metrics.pathStatus)
                    ABMetric(label: "ERROR pkts", value: "\(metrics.errorPacketsReceived)")
                }
                ABDivider()
                ABMetric(label: "Endpoint",
                         value: metrics.endpoint.isEmpty ? session.bridge.endpointLabel : metrics.endpoint)
                if let lastError = metrics.lastError {
                    Text(lastError)
                        .font(.system(size: 12))
                        .foregroundStyle(ABTheme.text)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !metrics.state.isLive {
                    Text("Sent counts packets the OS accepted. If HELLO rises but CHALLENGE stays at 0, check the bridge address/port and allow Local Network access for LiveContainer in Settings.")
                        .font(.system(size: 11))
                        .foregroundStyle(ABTheme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
    }

    private var controlsCard: some View {
        ABCard {
            VStack(alignment: .leading, spacing: 10) {
                HStack {
                    Text("Volume")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(ABTheme.muted)
                    Spacer()
                    Text("\(Int((session.volume * 100).rounded()))%")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(ABTheme.faint)
                }
                Slider(value: $session.volume, in: 0...1)
                    .tint(ABTheme.text)
            }
        }
    }

    private var profileLabel: String {
        switch metrics.frameMS {
        case 10: return "Low · 10 ms"
        default: return "Balanced · 20 ms"
        }
    }

    private var bufferLabel: String {
        guard metrics.bufferMS > 0 else { return "—" }
        return String(format: "%.0f ms", metrics.bufferMS)
    }

    private func latency(_ value: Double?) -> String {
        guard let value else { return "—" }
        return String(format: "%.0f ms", value)
    }

    private func updateNowPlaying() {
        NowPlayingCenter.shared.update(
            title: session.bridge.name,
            detail: metrics.state.isLive ? "Live" : metrics.state.label
        )
    }
}

/// Lock-screen / Control Center metadata. LiveContainer shows the host app's
/// card; this only labels the session.
final class NowPlayingCenter {
    static let shared = NowPlayingCenter()

    private var activated = false

    func activate() {
        guard !activated else { return }
        activated = true
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.isEnabled = false
        center.pauseCommand.isEnabled = false
        center.togglePlayPauseCommand.isEnabled = false
        center.nextTrackCommand.isEnabled = false
        center.previousTrackCommand.isEnabled = false
        center.stopCommand.isEnabled = true
    }

    func update(title: String, detail: String) {
        MPNowPlayingInfoCenter.default().nowPlayingInfo = [
            MPMediaItemPropertyTitle: title,
            MPMediaItemPropertyArtist: "AudioBridge",
            MPMediaItemPropertyAlbumTitle: detail,
            MPNowPlayingInfoPropertyPlaybackRate: 1.0,
            MPNowPlayingInfoPropertyIsLiveStream: true
        ]
    }

    func deactivate() {
        activated = false
        MPNowPlayingInfoCenter.default().nowPlayingInfo = nil
    }
}
