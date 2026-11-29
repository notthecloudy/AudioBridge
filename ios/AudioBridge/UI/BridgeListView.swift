import SwiftUI

struct BridgeListView: View {
    @EnvironmentObject private var model: AppModel
    @State private var showingPair = false
    @State private var activeBridge: BridgeRecord?

    var body: some View {
        NavigationStack {
            ZStack {
                ABTheme.background.ignoresSafeArea()
                ScrollView {
                    VStack(alignment: .leading, spacing: 20) {
                        header
                        if model.bridges.isEmpty {
                            emptyState
                        } else {
                            bridgeList
                        }
                        footer
                    }
                    .padding(.horizontal, 20)
                    .padding(.top, 10)
                    .padding(.bottom, 48)
                }
            }
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarTrailing) {
                    Button {
                        showingPair = true
                    } label: {
                        Text("Add")
                            .font(.system(size: 15, weight: .medium))
                            .foregroundStyle(ABTheme.text)
                    }
                }
            }
            .sheet(isPresented: $showingPair) {
                PairView()
            }
            .sheet(item: $activeBridge) { bridge in
                NowPlayingView(bridge: bridge)
            }
            .alert("AudioBridge", isPresented: errorBinding) {
                Button("OK", role: .cancel) { model.presentedError = nil }
            } message: {
                Text(model.presentedError ?? "")
            }
        }
        .tint(ABTheme.text)
    }

    private var errorBinding: Binding<Bool> {
        Binding(
            get: { model.presentedError != nil },
            set: { if !$0 { model.presentedError = nil } }
        )
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 8) {
            ABKicker(text: "Local audio receiver")
            Text("AudioBridge")
                .font(.system(size: 34, weight: .semibold, design: .rounded))
                .foregroundStyle(ABTheme.text)
            Text("UDP · Opus · AES-256-GCM")
                .font(.system(size: 13, weight: .regular, design: .monospaced))
                .foregroundStyle(ABTheme.muted)
        }
        .padding(.top, 8)
    }

    private var bridgeList: some View {
        VStack(spacing: 10) {
            ForEach(model.bridges) { bridge in
                Button {
                    connect(bridge)
                } label: {
                    bridgeRow(bridge)
                }
                .buttonStyle(.plain)
                .contextMenu {
                    Button(role: .destructive) {
                        model.remove(bridge)
                    } label: {
                        Label("Remove", systemImage: "trash")
                    }
                }
            }
        }
    }

    private func bridgeRow(_ bridge: BridgeRecord) -> some View {
        HStack(spacing: 14) {
            VStack(alignment: .leading, spacing: 5) {
                Text(bridge.name)
                    .font(.system(size: 17, weight: .medium))
                    .foregroundStyle(ABTheme.text)
                    .lineLimit(1)
                Text(bridge.endpointLabel)
                    .font(.system(size: 12, weight: .regular, design: .monospaced))
                    .foregroundStyle(ABTheme.muted)
                    .lineLimit(1)
            }
            Spacer(minLength: 8)
            VStack(alignment: .trailing, spacing: 5) {
                if let lastSeen = bridge.lastSeen {
                    Text(Self.relative.string(for: lastSeen) ?? "Seen")
                        .font(.system(size: 11))
                        .foregroundStyle(ABTheme.faint)
                }
                Image(systemName: "chevron.right")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ABTheme.faint)
            }
        }
        .padding(16)
        .background(ABTheme.surface)
        .clipShape(RoundedRectangle(cornerRadius: ABTheme.corner, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: ABTheme.corner, style: .continuous)
                .stroke(ABTheme.line, lineWidth: 1)
        )
    }

    private var emptyState: some View {
        ABCard {
            VStack(alignment: .leading, spacing: 12) {
                Text("No bridges yet")
                    .font(.system(size: 18, weight: .medium))
                    .foregroundStyle(ABTheme.text)
                Text("Scan the pairing QR from the AudioBridge app on your computer, or enter the address by hand. Audio stays on your local network.")
                    .font(.system(size: 14))
                    .foregroundStyle(ABTheme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                Button("Pair a bridge") {
                    showingPair = true
                }
                .buttonStyle(ABPrimaryButtonStyle())
                .padding(.top, 4)
            }
        }
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 6) {
            ABDivider()
            Text("Unicast UDP only. No discovery, multicast, or cloud relay.")
                .font(.system(size: 11))
                .foregroundStyle(ABTheme.faint)
        }
        .padding(.top, 8)
    }

    private func connect(_ bridge: BridgeRecord) {
        model.connect(bridge)
        if model.presentedError == nil {
            activeBridge = bridge
        }
    }

    private static let relative: RelativeDateTimeFormatter = {
        let formatter = RelativeDateTimeFormatter()
        formatter.unitsStyle = .abbreviated
        return formatter
    }()
}
