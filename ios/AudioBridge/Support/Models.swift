import Foundation
import Combine

struct BridgeRecord: Codable, Identifiable, Equatable {
    var id: UUID
    var name: String
    var host: String
    var audioPort: UInt16
    var controlPort: UInt16
    var tls: Bool
    var lastSeen: Date?

    var keychainAccount: String {
        TokenKeychain.account(host: host, audioPort: audioPort)
    }

    var endpointLabel: String {
        "\(host):\(audioPort)"
    }
}

enum BridgeStoreError: Error {
    case missingToken
}

@MainActor
final class BridgeStore: ObservableObject {
    private static let defaultsKey = "dev.audiobridge.bridges.v1"

    @Published private(set) var bridges: [BridgeRecord] = []

    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        load()
    }

    /// Stores the token in Keychain and metadata in UserDefaults. The token is
    /// never written to `defaults` and never logged.
    @discardableResult
    func add(pairing: BridgePairing, name: String) throws -> BridgeRecord {
        let token = try ABPToken(hex: pairing.tokenHex)
        let account = TokenKeychain.account(host: pairing.host,
                                            audioPort: pairing.audioPort)
        try TokenKeychain.save(token: token.bytes, account: account)

        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        let displayName = trimmed.isEmpty ? pairing.host : String(trimmed.prefix(64))

        if let index = bridges.firstIndex(where: {
            $0.host == pairing.host && $0.audioPort == pairing.audioPort
        }) {
            bridges[index].name = displayName
            bridges[index].controlPort = pairing.controlPort
            bridges[index].tls = pairing.tls
            bridges[index].lastSeen = Date()
            let record = bridges[index]
            save()
            return record
        }

        let record = BridgeRecord(id: UUID(),
                                  name: displayName,
                                  host: pairing.host,
                                  audioPort: pairing.audioPort,
                                  controlPort: pairing.controlPort,
                                  tls: pairing.tls,
                                  lastSeen: Date())
        bridges.append(record)
        save()
        return record
    }

    func remove(_ record: BridgeRecord) {
        TokenKeychain.delete(account: record.keychainAccount)
        bridges.removeAll { $0.id == record.id }
        save()
    }

    func token(for record: BridgeRecord) throws -> Data {
        guard let token = try TokenKeychain.load(account: record.keychainAccount) else {
            throw BridgeStoreError.missingToken
        }
        return token
    }

    func touch(_ record: BridgeRecord) {
        guard let index = bridges.firstIndex(where: { $0.id == record.id }) else { return }
        bridges[index].lastSeen = Date()
        save()
    }

    func reload() {
        load()
    }

    private func load() {
        guard let data = defaults.data(forKey: Self.defaultsKey) else {
            bridges = []
            return
        }
        bridges = (try? JSONDecoder().decode([BridgeRecord].self, from: data)) ?? []
    }

    private func save() {
        guard let data = try? JSONEncoder().encode(bridges) else { return }
        defaults.set(data, forKey: Self.defaultsKey)
    }
}

/// One live connection, owned by the UI layer.
@MainActor
final class BridgeSession: ObservableObject {
    let bridge: BridgeRecord

    @Published private(set) var metrics = ABPSessionMetrics()
    @Published var volume: Double = 1.0 {
        didSet { audio.setVolume(Float(volume)) }
    }

    private let audio = ABPAudioEngine()
    private var client: ABPClient?
    private var connected = false

    init(bridge: BridgeRecord) {
        self.bridge = bridge
    }

    func connect(token: Data) {
        guard !connected else { return }
        connected = true
        let client = ABPClient(
            configuration: ABPClient.Configuration(
                host: bridge.host,
                port: bridge.audioPort,
                token: token,
                name: "AudioBridge",
                mode: 1 // Balanced
            ),
            audio: audio
        )
        client.onMetrics = { [weak self] metrics in
            self?.metrics = metrics
        }
        self.client = client
        audio.setVolume(Float(volume))
        client.start()
    }

    func disconnect() {
        connected = false
        client?.stop()
        client = nil
        metrics = ABPSessionMetrics()
    }
}

@MainActor
final class AppModel: ObservableObject {
    @Published private(set) var bridges: [BridgeRecord] = []
    @Published var activeSession: BridgeSession?
    @Published var presentedError: String?

    private let store: BridgeStore

    init(store: BridgeStore? = nil) {
        // Default arguments are evaluated outside the main actor; construct
        // the @MainActor store inside this isolated initializer instead.
        let resolvedStore = store ?? BridgeStore()
        self.store = resolvedStore
        bridges = resolvedStore.bridges
    }

    func add(pairing: BridgePairing, name: String) -> BridgeRecord? {
        do {
            let record = try store.add(pairing: pairing, name: name)
            bridges = store.bridges
            return record
        } catch {
            presentedError = "Could not save the bridge. Check Keychain access and try again."
            return nil
        }
    }

    func remove(_ record: BridgeRecord) {
        if activeSession?.bridge.id == record.id {
            disconnect()
        }
        store.remove(record)
        bridges = store.bridges
    }

    func connect(_ record: BridgeRecord) {
        do {
            let token = try store.token(for: record)
            let session = BridgeSession(bridge: record)
            session.connect(token: token)
            activeSession = session
            store.touch(record)
            bridges = store.bridges
        } catch BridgeStoreError.missingToken {
            presentedError = "No stored token for this bridge. Re-scan the pairing QR."
        } catch {
            presentedError = "Could not read the stored token from Keychain."
        }
    }

    func disconnect() {
        activeSession?.disconnect()
        activeSession = nil
    }
}
