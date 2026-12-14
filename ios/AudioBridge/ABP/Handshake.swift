import Foundation
import Security

/// Parameters learned from CHALLENGE + ACCEPT (§2.2, §2.4).
struct ABPSessionParameters: Equatable {
    let sessionID: UInt32
    let streamEpochServerUS: UInt64
    let serverSendTimeUS: UInt64
    let mode: UInt8
    let frameMS: UInt8
    let maxDatagram: UInt16
    let keepaliveMS: UInt16
    let expiryMS: UInt16
    let sessionLifetimeSeconds: UInt32
    let nackEnabled: Bool
    let fecEnabled: Bool
    let controlTLS: Bool
}

enum ABPHandshakeFailure: Equatable {
    case timeout
    case badVersion
    case badPacket
    case unknownHandshake
    case authFailed
    case rateLimited(retryAfter: UInt8)
    case noCapacity(retryAfter: UInt8)
    case busy
    case unsupportedMode
    case sessionUnknown
    case protocolError
    case cancelled
    case transport

    /// Short user-facing copy. Never includes the token or nonces.
    var message: String {
        switch self {
        case .timeout:
            return "The bridge did not answer. Check the address and that audio is enabled."
        case .badVersion:
            return "This bridge speaks a newer protocol. Update the app."
        case .badPacket:
            return "The bridge rejected the handshake."
        case .unknownHandshake:
            return "The handshake expired. Retrying."
        case .authFailed:
            return "Token rejected. Re-scan the pairing QR."
        case .rateLimited:
            return "The bridge is rate-limiting this device. Try again shortly."
        case .noCapacity:
            return "The bridge has no free session. Try again shortly."
        case .busy:
            return "The bridge is shutting down or cannot capture audio."
        case .unsupportedMode:
            return "The bridge does not support the selected profile."
        case .sessionUnknown:
            return "The session expired. Reconnecting."
        case .protocolError:
            return "Protocol error. Reconnecting."
        case .cancelled:
            return "Disconnected."
        case .transport:
            return "The network connection failed."
        }
    }
}

/// Client handshake state machine (§2.6).
///
/// All methods and timers run on `queue`; the class is not thread-safe and is
/// intentionally confined to the ABP client's serial network queue.
final class ABPHandshake {
    enum State: Equatable {
        case idle
        case helloSent
        case challenged
        case authSent
        case established
        case failed
    }

    private let queue: DispatchQueue
    private let sendDatagram: (Data) -> Void
    private let now: () -> UInt64
    private let makeNonce: () -> Data
    private let onEstablished: (ABPSessionParameters, ABPKeys, ABPOffsetEstimator) -> Void
    private let onFailed: (ABPHandshakeFailure) -> Void

    private(set) var state: State = .idle
    private(set) var offsetEstimator = ABPOffsetEstimator()

    private var token = Data()
    private var clientName = "AudioBridge"
    private var preferredMode: UInt8 = 1
    private var clientNonce = Data()
    private var serverNonce = Data()
    private var handshakeID: UInt32 = 0
    private var keys: ABPKeys?
    private var challengeFlags: UInt8 = 0
    private var helloCount = 0
    private var authCount = 0
    private var authDatagram: Data?
    private var stepWork: DispatchWorkItem?
    private var budgetWork: DispatchWorkItem?
    private var finished = false

    init(queue: DispatchQueue,
         send: @escaping (Data) -> Void,
         now: @escaping () -> UInt64 = ABPClock.nowUS,
         nonceGenerator: @escaping () -> Data = ABPHandshake.randomNonce,
         onEstablished: @escaping (ABPSessionParameters, ABPKeys, ABPOffsetEstimator) -> Void,
         onFailed: @escaping (ABPHandshakeFailure) -> Void) {
        self.queue = queue
        self.sendDatagram = send
        self.now = now
        self.makeNonce = nonceGenerator
        self.onEstablished = onEstablished
        self.onFailed = onFailed
    }

    static func randomNonce() -> Data {
        var bytes = [UInt8](repeating: 0, count: 16)
        let status = SecRandomCopyBytes(kSecRandomDefault, bytes.count, &bytes)
        guard status == errSecSuccess else { return Data() }
        return Data(bytes)
    }

    // MARK: - Lifecycle

    func start(token: Data, name: String, mode: UInt8) {
        if state == .helloSent {
            // Duplicate/late `.ready`: the path recovered after the first
            // HELLOs were lost. Retransmit with the same nonce and re-arm
            // the budget; a fresh start would also work but loses nothing.
            stepWork?.cancel()
            helloCount = 0
            sendHello()
            armBudget()
            return
        }
        guard state == .idle || state == .failed else { return }

        guard token.count == 32 else {
            fail(.protocolError)
            return
        }
        self.token = token
        clientName = Self.sanitizeName(name)
        preferredMode = min(mode, 2)

        clientNonce = makeNonce()
        guard clientNonce.count == 16 else {
            fail(.protocolError)
            return
        }

        serverNonce = Data()
        keys = nil
        handshakeID = 0
        challengeFlags = 0
        authDatagram = nil
        helloCount = 0
        authCount = 0
        finished = false
        offsetEstimator.reset()

        state = .helloSent
        sendHello()
        armBudget()
    }

    private func armBudget() {
        budgetWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, !self.finished else { return }
            self.fail(.timeout)
        }
        budgetWork = work
        queue.asyncAfter(
            deadline: .now() + .microseconds(Int(ABPConstants.handshakeBudgetMicroseconds)),
            execute: work
        )
    }

    func cancel() {
        // Unconditional: after ACCEPT the machine is `finished` but still
        // ESTABLISHED; teardown must return it to IDLE or the next connection
        // could never start a handshake.
        finished = true
        state = .idle
        stepWork?.cancel()
        budgetWork?.cancel()
    }

    /// Unconditionally returns the machine to IDLE for a new connection.
    func reset() {
        stepWork?.cancel()
        budgetWork?.cancel()
        finished = false
        state = .idle
        keys = nil
        authDatagram = nil
        helloCount = 0
        authCount = 0
        offsetEstimator.reset()
    }

    /// Handles a validated server→client CHALLENGE, ACCEPT, or ERROR.
    /// `receivedAtUS` is captured at the socket callback, before parsing.
    func handle(datagram: ABPDatagram, receivedAtUS: UInt64) {
        guard !finished else { return }
        switch datagram.header.kind {
        case .challenge:
            handleChallenge(datagram: datagram, receivedAtUS: receivedAtUS)
        case .accept:
            handleAccept(datagram: datagram)
        case .error:
            handleError(datagram: datagram)
        default:
            break
        }
    }

    // MARK: - HELLO

    private func sendHello() {
        guard helloCount < 3 else { return }
        helloCount += 1

        // Fresh t0 on every HELLO, including retransmits; nonce stays fixed.
        let t0 = now()
        var payload = Data()
        payload.append(clientNonce)
        payload.abpAppendUInt64BE(t0)
        payload.append(1)                 // proto_min
        payload.append(1)                 // proto_max
        payload.append(preferredMode)     // mode hint
        var flags: UInt8 = 0b0000_0011     // NACK-capable | FEC-capable
        if preferredMode == 0 { flags |= 0b0000_0100 } // prefers 10 ms
        payload.append(flags)
        let nameBytes = Data(clientName.utf8)
        payload.append(UInt8(nameBytes.count))
        payload.append(nameBytes)

        let header = ABPHeader(kind: .hello, session: 0, seq: 0, timestamp: 0,
                               payloadLength: UInt16(payload.count))
        sendDatagram(header.serialized() + payload)

        scheduleStep(after: 0.5) { [weak self] in
            guard let self, self.state == .helloSent else { return }
            if self.helloCount < 3 {
                self.sendHello()
            }
            // After 3 HELLOs the 10 s budget timer owns the outcome.
        }
    }

    // MARK: - CHALLENGE

    private func handleChallenge(datagram: ABPDatagram, receivedAtUS: UInt64) {
        guard state == .helloSent || state == .authSent else { return }
        let payload = [UInt8](datagram.payload)
        guard payload.count == 68 else { return }

        let echoedNonce = Data(payload[0..<16])
        guard echoedNonce == clientNonce else { return }
        guard payload[64] == ABPConstants.version else {
            fail(.badVersion)
            return
        }
        guard datagram.header.session != 0,
              datagram.header.seq == 0,
              datagram.header.timestamp == 0 else { return }

        let newServerNonce = Data(payload[16..<32])
        let t0Echo = abpReadUInt64BE(payload, 32)
        let t1 = abpReadUInt64BE(payload, 40)
        let t2 = abpReadUInt64BE(payload, 48)
        let epoch = abpReadUInt64BE(payload, 56)
        let serverMode = payload[65]
        let flags = payload[67]

        guard serverMode <= 2 else {
            fail(.unsupportedMode)
            return
        }
        guard epoch != 0 else { return }

        // A duplicate HELLO can make the server resend CHALLENGE for the same
        // entry. Keep the identical AUTH bytes, just refresh the offset sample.
        if state == .authSent,
           newServerNonce == serverNonce,
           datagram.header.session == handshakeID {
            offsetEstimator.add(t0: t0Echo, t1: t1, t2: t2, t3: receivedAtUS)
            return
        }

        serverNonce = newServerNonce
        handshakeID = datagram.header.session
        challengeFlags = flags

        let derived = ABPKeys.derive(token: token,
                                     clientNonce: clientNonce,
                                     serverNonce: serverNonce)
        keys = derived

        // The sample is discarded if §5.3 rejects it; the handshake continues
        // with the previous estimate.
        offsetEstimator.add(t0: t0Echo, t1: t1, t2: t2, t3: receivedAtUS)

        sendAuth(serverReceivedAtUS: receivedAtUS)
    }

    // MARK: - AUTH

    private func sendAuth(serverReceivedAtUS: UInt64) {
        let hmac = ABPCrypto.authHMAC(token: token,
                                      clientNonce: clientNonce,
                                      serverNonce: serverNonce)
        var payload = Data(capacity: 72)
        payload.append(clientNonce)
        payload.append(serverNonce)
        payload.append(hmac)
        payload.abpAppendUInt64BE(serverReceivedAtUS) // t3: metrics only

        let header = ABPHeader(kind: .auth, session: handshakeID, seq: 0,
                               timestamp: 0, payloadLength: UInt16(payload.count))
        let datagram = header.serialized() + payload
        authDatagram = datagram
        authCount = 1
        state = .authSent
        sendDatagram(datagram)

        scheduleStep(after: 1.0) { [weak self] in
            self?.retransmitAuthIfNeeded()
        }
    }

    private func retransmitAuthIfNeeded() {
        guard state == .authSent, authCount < 5, let authDatagram else { return }
        authCount += 1
        // Identical bytes, per §2.6. The server caches the ACCEPT datagram.
        sendDatagram(authDatagram)
        scheduleStep(after: 1.0) { [weak self] in
            self?.retransmitAuthIfNeeded()
        }
    }

    // MARK: - ACCEPT

    private func handleAccept(datagram: ABPDatagram) {
        guard state == .authSent, let keys else { return }
        guard datagram.header.seq == 0,
              datagram.header.timestamp == 1,
              datagram.header.session != 0 else { return }

        let plaintext: Data
        do {
            plaintext = try ABPCrypto.open(
                key: keys.controlServerToClient,
                seq: 0,
                timestamp: 1,
                ciphertextAndTag: datagram.payload,
                aad: datagram.headerBytes
            )
        } catch {
            // Tag failure during the handshake means the peer does not hold the
            // token. Fail closed rather than accept an unauthenticated session.
            fail(.authFailed)
            return
        }

        let bytes = [UInt8](plaintext)
        guard bytes.count == 32 else {
            fail(.badPacket)
            return
        }

        let sessionID = abpReadUInt32BE(bytes, 0)
        guard sessionID != 0, sessionID == datagram.header.session else {
            fail(.protocolError)
            return
        }
        let epoch = abpReadUInt64BE(bytes, 4)
        let serverSend = abpReadUInt64BE(bytes, 12)
        let mode = bytes[20]
        let frameMS = bytes[21] == 10 ? UInt8(10) : UInt8(20)
        let maxDatagram = abpReadUInt16BE(bytes, 22)
        let keepalive = abpReadUInt16BE(bytes, 24)
        let expiry = abpReadUInt16BE(bytes, 26)
        let lifetime = abpReadUInt32BE(bytes, 28)

        guard epoch != 0, mode <= 2,
              maxDatagram > 0, keepalive > 0, expiry > 0, lifetime > 0 else {
            fail(.badPacket)
            return
        }

        let parameters = ABPSessionParameters(
            sessionID: sessionID,
            streamEpochServerUS: epoch,
            serverSendTimeUS: serverSend,
            mode: mode,
            frameMS: frameMS,
            maxDatagram: maxDatagram,
            keepaliveMS: keepalive,
            expiryMS: expiry,
            sessionLifetimeSeconds: lifetime,
            nackEnabled: (challengeFlags & 0b0000_0100) != 0,
            fecEnabled: (challengeFlags & 0b0000_0010) != 0,
            controlTLS: (challengeFlags & 0b0000_1000) != 0
        )

        state = .established
        finished = true
        stepWork?.cancel()
        budgetWork?.cancel()
        onEstablished(parameters, keys, offsetEstimator)
    }

    // MARK: - ERROR

    private func handleError(datagram: ABPDatagram) {
        let payload = [UInt8](datagram.payload)
        guard payload.count >= 5 else { return }
        let code = abpReadUInt16BE(payload, 0)
        let retryAfter = payload[2]

        switch code {
        case 0x0001: fail(.badVersion)
        case 0x0002: fail(.badPacket)
        case 0x0003: fail(.unknownHandshake)
        case 0x0004: fail(.authFailed)
        case 0x0005: fail(.rateLimited(retryAfter: retryAfter))
        case 0x0006: fail(.noCapacity(retryAfter: retryAfter))
        case 0x0007: fail(.busy)
        case 0x0008: fail(.unsupportedMode)
        case 0x0009, 0x000A: fail(.sessionUnknown)
        case 0x000B: fail(.protocolError)
        default: fail(.protocolError)
        }
    }

    // MARK: - Helpers

    private func scheduleStep(after seconds: TimeInterval, _ body: @escaping () -> Void) {
        stepWork?.cancel()
        let work = DispatchWorkItem(block: body)
        stepWork = work
        queue.asyncAfter(deadline: .now() + seconds, execute: work)
    }

    private func fail(_ failure: ABPHandshakeFailure) {
        guard !finished else { return }
        finished = true
        state = .failed
        stepWork?.cancel()
        budgetWork?.cancel()
        onFailed(failure)
    }

    static func sanitizeName(_ name: String) -> String {
        let filtered = name.unicodeScalars.filter { scalar in
            scalar.value >= 0x20 && scalar.value != 0x7F
        }
        var result = ""
        for scalar in filtered {
            let candidate = result + String(scalar)
            if candidate.utf8.count > 32 { break }
            result = candidate
        }
        return result.isEmpty ? "AudioBridge" : result
    }
}
