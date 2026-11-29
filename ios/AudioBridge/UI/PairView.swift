import SwiftUI
import AVFoundation
import VisionKit

struct PairView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss

    @State private var showingCamera = false
    @State private var showingPhotos = false
    @State private var showingManual = false
    @State private var pending: BridgePairing?
    @State private var bridgeName = ""
    @State private var errorMessage: String?

    var body: some View {
        NavigationStack {
            ZStack {
                ABTheme.background.ignoresSafeArea()
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        intro
                        actionCards
                        if let pairing = pending {
                            confirmCard(pairing)
                        }
                        privacyNote
                    }
                    .padding(.horizontal, 20)
                    .padding(.top, 14)
                    .padding(.bottom, 40)
                }
            }
            .navigationTitle("Pair")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .foregroundStyle(ABTheme.muted)
                }
            }
            .sheet(isPresented: $showingCamera) {
                cameraSheet
            }
            .sheet(isPresented: $showingPhotos) {
                PhotoLibraryPicker(
                    onImage: handleImage,
                    onCancel: { showingPhotos = false }
                )
                .ignoresSafeArea()
            }
            .sheet(isPresented: $showingManual) {
                ManualEntryView { pairing in
                    showingManual = false
                    accept(pairing)
                }
            }
            .alert("Pairing", isPresented: errorBinding) {
                Button("OK", role: .cancel) { errorMessage = nil }
            } message: {
                Text(errorMessage ?? "")
            }
        }
        .tint(ABTheme.text)
    }

    private var errorBinding: Binding<Bool> {
        Binding(
            get: { errorMessage != nil },
            set: { if !$0 { errorMessage = nil } }
        )
    }

    private var intro: some View {
        VStack(alignment: .leading, spacing: 8) {
            ABKicker(text: "Pairing")
            Text("Connect a bridge")
                .font(.system(size: 28, weight: .semibold, design: .rounded))
                .foregroundStyle(ABTheme.text)
            Text("Scan the iPhone QR on the bridge's pairing page. The token is stored in Keychain and never leaves the device.")
                .font(.system(size: 14))
                .foregroundStyle(ABTheme.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var actionCards: some View {
        VStack(spacing: 10) {
            actionRow(title: "Scan with camera",
                      detail: "Point at the audiobridge://pair QR",
                      systemImage: "camera") {
                openCamera()
            }
            actionRow(title: "Choose a screenshot",
                      detail: "Decode a QR from Photos with Vision",
                      systemImage: "photo") {
                showingPhotos = true
            }
            actionRow(title: "Enter manually",
                      detail: "IPv4, IPv6, or a DNS name",
                      systemImage: "keyboard") {
                showingManual = true
            }
        }
    }

    private func actionRow(title: String, detail: String, systemImage: String,
                           action: @escaping () -> Void) -> some View {
        Button(action: action) {
            HStack(spacing: 14) {
                Image(systemName: systemImage)
                    .font(.system(size: 16, weight: .regular))
                    .foregroundStyle(ABTheme.text)
                    .frame(width: 24)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title)
                        .font(.system(size: 16, weight: .medium))
                        .foregroundStyle(ABTheme.text)
                    Text(detail)
                        .font(.system(size: 12))
                        .foregroundStyle(ABTheme.muted)
                }
                Spacer(minLength: 6)
                Image(systemName: "chevron.right")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ABTheme.faint)
            }
            .padding(16)
            .background(ABTheme.surface)
            .clipShape(RoundedRectangle(cornerRadius: ABTheme.corner, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: ABTheme.corner, style: .continuous)
                    .stroke(ABTheme.line, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
    }

    private func confirmCard(_ pairing: BridgePairing) -> some View {
        ABCard {
            VStack(alignment: .leading, spacing: 14) {
                Text("Confirm bridge")
                    .font(.system(size: 17, weight: .medium))
                    .foregroundStyle(ABTheme.text)

                ABField(title: "Name", text: $bridgeName, keyboard: .default)

                VStack(alignment: .leading, spacing: 4) {
                    Text("ADDRESS")
                        .font(.system(size: 10, weight: .semibold))
                        .tracking(1.0)
                        .foregroundStyle(ABTheme.faint)
                    Text("\(pairing.host) · audio \(pairing.audioPort) · control \(pairing.controlPort)")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(ABTheme.muted)
                    Text(pairing.tls ? "Control TLS enabled" : "Control TLS disabled")
                        .font(.system(size: 11))
                        .foregroundStyle(ABTheme.faint)
                }

                Button("Save bridge") {
                    if let record = model.add(pairing: pairing, name: bridgeName) {
                        _ = record
                        dismiss()
                    }
                }
                .buttonStyle(ABPrimaryButtonStyle())
            }
        }
    }

    private var privacyNote: some View {
        VStack(alignment: .leading, spacing: 6) {
            ABDivider()
            Text("The token is a bearer secret. It is stored in Keychain with after-first-unlock, this-device-only access, and is never written to logs or preferences.")
                .font(.system(size: 11))
                .foregroundStyle(ABTheme.faint)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.top, 6)
    }

    @ViewBuilder
    private var cameraSheet: some View {
        if DataScannerViewController.isSupported {
            CameraScannerView { code in
                showingCamera = false
                acceptCode(code)
            }
            .ignoresSafeArea()
        } else {
            ZStack {
                ABTheme.background.ignoresSafeArea()
                VStack(spacing: 12) {
                    Text("Camera scanning is unavailable")
                        .font(.system(size: 17, weight: .medium))
                        .foregroundStyle(ABTheme.text)
                    Text("Use a screenshot or enter the address by hand.")
                        .font(.system(size: 13))
                        .foregroundStyle(ABTheme.muted)
                    Button("Close") { showingCamera = false }
                        .buttonStyle(ABSecondaryButtonStyle())
                        .padding(.top, 6)
                }
                .padding(28)
            }
        }
    }

    private func openCamera() {
        guard DataScannerViewController.isSupported else {
            errorMessage = "This device cannot scan with the camera. Use a screenshot or manual entry."
            return
        }
        switch AVCaptureDevice.authorizationStatus(for: .video) {
        case .authorized:
            showingCamera = true
        case .notDetermined:
            AVCaptureDevice.requestAccess(for: .video) { granted in
                DispatchQueue.main.async {
                    if granted {
                        showingCamera = true
                    } else {
                        errorMessage = "Camera access is off. Use a screenshot or enter the address by hand."
                    }
                }
            }
        default:
            errorMessage = "Camera access is off. Use a screenshot or enter the address by hand."
        }
    }

    private func handleImage(_ image: UIImage) {
        showingPhotos = false
        guard let code = QRImageDecoder.decode(image) else {
            errorMessage = "No QR code was found in that image."
            return
        }
        acceptCode(code)
    }

    private func acceptCode(_ code: String) {
        do {
            accept(try BridgePairing.parse(uri: code))
        } catch let error as BridgePairingError {
            errorMessage = error.message
        } catch {
            errorMessage = "That pairing code could not be read."
        }
    }

    private func accept(_ pairing: BridgePairing) {
        pending = pairing
        bridgeName = pairing.host
    }
}
