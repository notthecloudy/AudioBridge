import SwiftUI

struct ABField: View {
    let title: String
    @Binding var text: String
    var keyboard: UIKeyboardType = .default
    var secure = false
    var placeholder = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(title.uppercased())
                .font(.system(size: 10, weight: .semibold))
                .tracking(1.0)
                .foregroundStyle(ABTheme.faint)

            Group {
                if secure {
                    SecureField(placeholder, text: $text)
                } else {
                    TextField(placeholder, text: $text)
                }
            }
            .font(.system(size: 15, design: .monospaced))
            .foregroundStyle(ABTheme.text)
            .keyboardType(keyboard)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            .padding(12)
            .background(ABTheme.surfaceDeep)
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .stroke(ABTheme.line, lineWidth: 1)
            )
        }
    }
}

struct ManualEntryView: View {
    @Environment(\.dismiss) private var dismiss

    let onSave: (BridgePairing) -> Void

    @State private var name = ""
    @State private var host = ""
    @State private var audioPort = "47832"
    @State private var controlPort = "8765"
    @State private var tls = false
    @State private var token = ""
    @State private var errorMessage: String?

    var body: some View {
        NavigationStack {
            ZStack {
                ABTheme.background.ignoresSafeArea()
                ScrollView {
                    VStack(alignment: .leading, spacing: 16) {
                        ABKicker(text: "Manual pairing")
                        Text("Enter the bridge address")
                            .font(.system(size: 26, weight: .semibold, design: .rounded))
                            .foregroundStyle(ABTheme.text)
                        Text("The QR schema rejects IPv6; manual entry accepts it. Both ports are required.")
                            .font(.system(size: 13))
                            .foregroundStyle(ABTheme.muted)
                            .fixedSize(horizontal: false, vertical: true)

                        ABField(title: "Name", text: $name, placeholder: "Office PC")
                        ABField(title: "Host", text: $host, keyboard: .URL,
                                placeholder: "192.168.1.10")
                        HStack(spacing: 12) {
                            ABField(title: "Audio port", text: $audioPort,
                                    keyboard: .numberPad, placeholder: "47832")
                            ABField(title: "Control port", text: $controlPort,
                                    keyboard: .numberPad, placeholder: "8765")
                        }
                        Toggle(isOn: $tls) {
                            Text("Control TLS")
                                .font(.system(size: 14))
                                .foregroundStyle(ABTheme.text)
                        }
                        .tint(ABTheme.text)
                        .padding(14)
                        .background(ABTheme.surface)
                        .clipShape(RoundedRectangle(cornerRadius: ABTheme.cornerSmall,
                                                     style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: ABTheme.cornerSmall,
                                             style: .continuous)
                                .stroke(ABTheme.line, lineWidth: 1)
                        )

                        ABField(title: "Token", text: $token, keyboard: .asciiCapable,
                                secure: true, placeholder: "64 hex characters")

                        if let errorMessage {
                            Text(errorMessage)
                                .font(.system(size: 12))
                                .foregroundStyle(ABTheme.muted)
                                .fixedSize(horizontal: false, vertical: true)
                        }

                        Button("Save bridge") {
                            save()
                        }
                        .buttonStyle(ABPrimaryButtonStyle())
                    }
                    .padding(.horizontal, 20)
                    .padding(.top, 14)
                    .padding(.bottom, 40)
                }
            }
            .navigationTitle("Manual")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .navigationBarLeading) {
                    Button("Cancel") { dismiss() }
                        .foregroundStyle(ABTheme.muted)
                }
            }
        }
        .tint(ABTheme.text)
    }

    private func save() {
        do {
            let pairing = try BridgePairing.validateManual(
                host: host,
                audioPort: audioPort,
                controlPort: controlPort,
                tls: tls,
                tokenHex: token
            )
            errorMessage = nil
            onSave(pairing)
        } catch let error as BridgePairingError {
            errorMessage = error.message
        } catch {
            errorMessage = "Those details could not be validated."
        }
    }
}
