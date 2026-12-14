import Foundation
import Network

enum ABPConnectionState: Equatable {
    case idle
    case connecting
    case handshaking
    case live
    case reconnecting(attempt: Int, message: String)
    case failed(String)

    var isLive: Bool {
        if case .live = self { return true }
        return false
    }

    var label: String {
        switch self {
        case .idle: return "Idle"
        case .connecting: return "Connecting"
        case .handshaking: return "Handshaking"
        case .live: return "Live"
        case .reconnecting(let attempt, _): return "Reconnecting (\(attempt))"
        case .failed: return "Failed"
        }
    }

    var detail: String? {
        switch self {
        case .reconnecting(_, let message), .failed(let message): return message
        default: return nil
        }
    }
}

struct ABPSessionMetrics: Equatable {
    var state: ABPConnectionState = .idle
    var latencyP50MS: Double?
    var latencyP95MS: Double?
    var bufferMS: Double = 0
    var frameMS: UInt8 = 20
    var nackEnabled = false
    var fecEnabled = false

    // Diagnostics for diagnosing a stuck handshake on a real device.
    // Counts only — never token or nonce material.
    var packetsSent = 0
    var packetsReceived = 0
    var packetsDropped = 0
    var helloSent = 0
    var authSent = 0
    var challengeReceived = 0
    var errorPacketsReceived = 0
    var sendFailures = 0
    var endpoint = ""
    var pathStatus = ""
    var handshakeState = "idle"
    var lastError: String?
}

/// The ABP/1 UDP client: connection, handshake, keepalive, NACK, BYE, replay,
/// and decode. All transport work runs on one serial queue; only the published
/// metrics hop to the main thread.
final class ABPClient {
    struct Configuration {
        let host: String
        let port: UInt16
        let token: Data
        let name: String
        let mode: UInt8
    }

    /// Delivered on the main thread.
    var onMetrics: ((ABPSessionMetrics) -> Void)?

    private let config: Configuration
    private let audio: ABPAudioEngine
    private let queue = DispatchQueue(label: "dev.audiobridge.abp.network")
    private let latency = ABPLatencyTracker()
    private let jitter = ABPJitterBuffer()

    private lazy var handshake: ABPHandshake = ABPHandshake(
        queue: queue,
        send: { [weak self] data in self?.send(data) },
        onEstablished: { [weak self] parameters, keys, estimator in
            self?.handleEstablished(parameters: parameters, keys: keys, estimator: estimator)
        },
        onFailed: { [weak self] failure in
            self?.handleHandshakeFailure(failure)
        }
    )

    private var connection: NWConnection?
    private var keys: ABPKeys?
    private var parameters: ABPSessionParameters?
    private var offsetEstimator = ABPOffsetEstimator()

    private var audioReplay = ABPReplayWindow()
    private var controlInReplay = ABPReplayWindow()
    private var controlOutCounter: UInt32 = 1

    private var keepaliveTimer: DispatchSourceTimer?
    private var expiryTimer: DispatchSourceTimer?
    private var metricsTimer: DispatchSourceTimer?
    private var reconnectWork: DispatchWorkItem?
    private var nackTickScheduled = false

    private var metrics = ABPSessionMetrics()
    private var desiredRunning = false
    private var isEstablished = false
    private var reconnectAttempt = 0
    private var reconnectPending = false
    private var lastValidServerAtUS: UInt64 = 0
    private var sessionStartedAtUS: UInt64 = 0

    init(configuration: Configuration, audio: ABPAudioEngine) {
        self.config = configuration
        self.audio = audio

        jitter.onPCM = { [weak self] pcm, frames in
            self?.audio.write(pcm: pcm, frames: frames)
        }
        jitter.onLatency = { [weak self] oneWayUS in
            self?.latency.record(oneWayUS: oneWayUS)
        }
        jitter.onNack = { [weak self] sequences in
            self?.sendNack(sequences)
        }
        jitter.ringFillFrames = { [weak self] in
            self?.audio.availableFrames ?? 0
        }
        jitter.offsetProvider = { [weak self] in
            self?.offsetEstimator.offsetUS
        }

        audio.onTimingInvalidated = { [weak self] in
            guard let self else { return }
            self.queue.async { self.timingInvalidated() }
        }
        audio.onMediaServicesReset = { [weak self] in
            guard let self else { return }
            self.queue.async { self.scheduleReconnect(reason: "Audio services reset") }
        }
    }

    deinit {
        reconnectWork?.cancel()
        keepaliveTimer?.cancel()
        expiryTimer?.cancel()
        metricsTimer?.cancel()
        connection?.cancel()
    }

    // MARK: - Lifecycle

    func start() {
        queue.async { [weak self] in
            guard let self, !self.desiredRunning else { return }
            self.desiredRunning = true
            self.reconnectAttempt = 0
            self.audio.start()
            self.openConnection()
        }
    }

    func stop() {
        queue.async { [weak self] in
            guard let self else { return }
            self.desiredRunning = false
            self.reconnectPending = false
            self.reconnectWork?.cancel()
            self.reconnectWork = nil
            self.sendByeTwice()
            self.teardownTransport()
            self.audio.stop()
            self.updateState(.idle)
        }
    }

    // MARK: - Connection

    private func openConnection() {
        guard desiredRunning else { return }
        reconnectPending = false
        reconnectWork?.cancel()
        reconnectWork = nil
        connection?.cancel()
        metrics.endpoint = "\(config.host):\(config.port)"
        metrics.pathStatus = "connecting"

        guard let port = NWEndpoint.Port(rawValue: config.port) else {
            updateState(.failed("Invalid port"))
            return
        }

        let parameters = NWParameters.udp
        parameters.serviceClass = .interactiveVoice

        let connection = NWConnection(host: NWEndpoint.Host(Self.endpointHost(config.host)),
                                      port: port,
                                      using: parameters)
        self.connection = connection

        if reconnectAttempt == 0 {
            updateState(.connecting)
        } else {
            updateState(.reconnecting(attempt: reconnectAttempt,
                                      message: "Retrying the bridge"))
        }

        connection.stateUpdateHandler = { [weak self, weak connection] state in
            guard let self else { return }
            self.queue.async {
                guard let connection, connection === self.connection else { return }
                self.handleConnectionState(state)
            }
        }
        connection.pathUpdateHandler = { [weak self, weak connection] path in
            guard let self else { return }
            self.queue.async {
                guard let connection, connection === self.connection else { return }
                self.metrics.pathStatus = Self.pathStatusLabel(path.status)
                if let remote = path.remoteEndpoint {
                    self.metrics.endpoint = "\(remote)"
                }
                self.publishMetrics()
            }
        }
        connection.start(queue: queue)
        receiveLoop(on: connection)
    }

    private func handleConnectionState(_ state: NWConnection.State) {
        switch state {
        case .ready:
            if let connection, let path = connection.currentPath {
                metrics.pathStatus = Self.pathStatusLabel(path.status)
                if let remote = path.remoteEndpoint {
                    metrics.endpoint = "\(remote)"
                }
            }
            if isEstablished {
                updateState(.live)
            } else {
                updateState(.handshaking)
                handshake.start(token: config.token, name: config.name, mode: config.mode)
            }
        case .waiting:
            if let connection, let path = connection.currentPath {
                metrics.pathStatus = Self.pathStatusLabel(path.status)
            }
            if isEstablished {
                publishMetrics()
            } else {
                // Stale HELLO timers must not outlive a dead path; the next
                // `.ready` starts a clean handshake.
                handshake.cancel()
                updateState(.reconnecting(attempt: max(1, reconnectAttempt),
                                          message: "Waiting for the local network"))
            }
        case .failed(let error):
            let message = Self.describe(error)
            metrics.lastError = message
            handshake.cancel()
            scheduleReconnect(reason: message)
        case .cancelled:
            break
        case .setup, .preparing:
            break
        @unknown default:
            break
        }
    }

    private func receiveLoop(on connection: NWConnection) {
        connection.receiveMessage { [weak self, weak connection] content, _, _, error in
            guard let self else { return }
            self.queue.async {
                guard let connection, connection === self.connection else { return }
                if let content, !content.isEmpty {
                    self.handleDatagram(content)
                }
                if let error {
                    self.handleTransportError(error)
                    return
                }
                self.receiveLoop(on: connection)
            }
        }
    }

    private func handleTransportError(_ error: NWError) {
        guard desiredRunning else { return }
        let message = Self.describe(error)
        metrics.lastError = message
        scheduleReconnect(reason: message)
    }

    private func send(_ data: Data) {
        guard let connection else {
            if desiredRunning {
                metrics.sendFailures += 1
                metrics.lastError = "Send failed: no connection"
                publishMetrics()
            }
            return
        }
        let kind = data.count > 3 ? ABPKind(rawValue: data[3]) : nil
        connection.send(content: data, completion: .contentProcessed { [weak self] error in
            guard let self else { return }
            self.queue.async {
                // Stale completions from a torn-down connection are noise.
                guard connection === self.connection, self.desiredRunning else { return }
                if let error {
                    let message = Self.describe(error)
                    self.metrics.sendFailures += 1
                    self.metrics.lastError = "Send failed: \(message)"
                    if self.isEstablished {
                        // Session expiry will drive reconnect; just surface it.
                        self.publishMetrics()
                    } else {
                        // No session to fall back on: fail this attempt now
                        // instead of waiting out the handshake budget.
                        self.scheduleReconnect(reason: "Send failed: \(message)")
                    }
                } else {
                    self.metrics.packetsSent += 1
                    if kind == .hello {
                        self.metrics.helloSent += 1
                    } else if kind == .auth {
                        self.metrics.authSent += 1
                    }
                    if !self.isEstablished {
                        self.publishMetrics()
                    }
                }
            }
        })
    }

    private static func describe(_ error: NWError) -> String {
        var text = error.localizedDescription
        if case .posix(let code) = error {
            text += " (POSIX \(code.rawValue))"
        }
        return text
    }

    private static func pathStatusLabel(_ status: NWPath.Status) -> String {
        switch status {
        case .satisfied: return "satisfied"
        case .unsatisfied: return "unsatisfied"
        case .requiresConnection: return "requires connection"
        @unknown default: return "unknown"
        }
    }

    // MARK: - Datagram dispatch

    private func handleDatagram(_ data: Data) {
        let receivedAt = ABPClock.nowUS()
        metrics.packetsReceived += 1
        guard let datagram = ABPDatagram.parse(data, direction: .serverToClient) else {
            metrics.packetsDropped += 1
            if !isEstablished {
                publishMetrics()
            }
            return
        }

        switch datagram.header.kind {
        case .challenge:
            metrics.challengeReceived += 1
            handshake.handle(datagram: datagram, receivedAtUS: receivedAt)
            publishMetrics()
        case .error:
            metrics.errorPacketsReceived += 1
            handshake.handle(datagram: datagram, receivedAtUS: receivedAt)
            publishMetrics()
        case .accept:
            handshake.handle(datagram: datagram, receivedAtUS: receivedAt)
        case .audio:
            handleAudio(datagram, receivedAtUS: receivedAt)
        case .keepaliveAck:
            handleKeepaliveAck(datagram, receivedAtUS: receivedAt)
        case .bye:
            handleBye(datagram, receivedAtUS: receivedAt)
        default:
            break
        }
    }

    // MARK: - Established session

    private func handleEstablished(parameters: ABPSessionParameters, keys: ABPKeys,
                                   estimator: ABPOffsetEstimator) {
        self.keys = keys
        self.parameters = parameters
        self.offsetEstimator = estimator
        audioReplay.reset()
        controlInReplay = ABPReplayWindow(initialValue: 1) // ACCEPT used counter 1
        controlOutCounter = 1
        isEstablished = true
        reconnectAttempt = 0
        sessionStartedAtUS = ABPClock.nowUS()
        lastValidServerAtUS = sessionStartedAtUS
        latency.reset()

        jitter.configure(frameMS: parameters.frameMS,
                         epochServerUS: parameters.streamEpochServerUS,
                         fecEnabled: parameters.fecEnabled,
                         nackEnabled: parameters.nackEnabled)
        jitter.reset()
        // This callback runs on `queue`, the only queue that calls
        // audio.write(), so resetRing can suspend the ring without a race.
        dispatchPrecondition(condition: .onQueue(queue))
        audio.resetRing()
        audio.start()

        metrics.frameMS = parameters.frameMS
        metrics.nackEnabled = parameters.nackEnabled
        metrics.fecEnabled = parameters.fecEnabled
        metrics.lastError = nil
        updateState(.live)
        startTimers(parameters: parameters)
    }

    private func handleHandshakeFailure(_ failure: ABPHandshakeFailure) {
        guard desiredRunning else { return }
        metrics.lastError = failure.message
        scheduleReconnect(reason: failure.message)
    }

    private func handleAudio(_ datagram: ABPDatagram, receivedAtUS: UInt64) {
        guard isEstablished, let keys, let parameters,
              datagram.header.session == parameters.sessionID else { return }

        let plaintext: Data
        do {
            plaintext = try ABPCrypto.open(
                key: keys.audio,
                seq: datagram.header.seq,
                timestamp: datagram.header.timestamp,
                ciphertextAndTag: datagram.payload,
                aad: datagram.headerBytes
            )
        } catch {
            return // forged or corrupted; never touch replay state
        }

        // Tag verified: now the replay window may advance.
        guard audioReplay.accept(datagram.header.timestamp) else { return }

        lastValidServerAtUS = receivedAtUS
        jitter.insert(payload: plaintext,
                      seq: datagram.header.seq,
                      wireTimestamp: datagram.header.timestamp,
                      receivedAtUS: receivedAtUS,
                      arrivalHostTime: 0)
        scheduleNackTick()
    }

    private func handleKeepaliveAck(_ datagram: ABPDatagram, receivedAtUS: UInt64) {
        guard isEstablished, let keys, let parameters,
              datagram.header.session == parameters.sessionID else { return }

        let plaintext: Data
        do {
            plaintext = try ABPCrypto.open(
                key: keys.controlServerToClient,
                seq: datagram.header.seq,
                timestamp: datagram.header.timestamp,
                ciphertextAndTag: datagram.payload,
                aad: datagram.headerBytes
            )
        } catch {
            return
        }
        guard controlInReplay.accept(datagram.header.timestamp) else { return }

        let bytes = [UInt8](plaintext)
        guard bytes.count == 24 else { return }
        let t0 = abpReadUInt64BE(bytes, 0)
        let t1 = abpReadUInt64BE(bytes, 8)
        let t2 = abpReadUInt64BE(bytes, 16)
        _ = offsetEstimator.add(t0: t0, t1: t1, t2: t2, t3: receivedAtUS)
        lastValidServerAtUS = receivedAtUS
    }

    private func handleBye(_ datagram: ABPDatagram, receivedAtUS: UInt64) {
        guard isEstablished, let keys, let parameters,
              datagram.header.session == parameters.sessionID else { return }

        let plaintext: Data
        do {
            plaintext = try ABPCrypto.open(
                key: keys.controlServerToClient,
                seq: datagram.header.seq,
                timestamp: datagram.header.timestamp,
                ciphertextAndTag: datagram.payload,
                aad: datagram.headerBytes
            )
        } catch {
            return
        }
        guard controlInReplay.accept(datagram.header.timestamp) else { return }
        lastValidServerAtUS = receivedAtUS

        let bytes = [UInt8](plaintext)
        guard bytes.count >= 2 else { return }
        let reason = abpReadUInt16BE(bytes, 0)
        guard reason != 1 else { return } // client shutdown echo

        if reason == 4 { reconnectAttempt = 0 } // rekey: immediate re-handshake
        scheduleReconnect(reason: reason == 6 ? "Session timed out" : "Bridge closed the session")
    }

    // MARK: - Timers

    private func startTimers(parameters: ABPSessionParameters) {
        stopTimers()

        let keepalive = DispatchSource.makeTimerSource(queue: queue)
        let interval = DispatchTimeInterval.milliseconds(Int(parameters.keepaliveMS))
        keepalive.schedule(deadline: .now() + interval, repeating: interval)
        keepalive.setEventHandler { [weak self] in self?.sendKeepalive() }
        keepalive.resume()
        keepaliveTimer = keepalive

        let expiry = DispatchSource.makeTimerSource(queue: queue)
        expiry.schedule(deadline: .now() + .seconds(1), repeating: .seconds(1))
        expiry.setEventHandler { [weak self] in self?.checkExpiry() }
        expiry.resume()
        expiryTimer = expiry

        let metricsTimer = DispatchSource.makeTimerSource(queue: queue)
        metricsTimer.schedule(deadline: .now() + .seconds(1), repeating: .seconds(1))
        metricsTimer.setEventHandler { [weak self] in self?.publishMetrics() }
        metricsTimer.resume()
        self.metricsTimer = metricsTimer
    }

    private func stopTimers() {
        keepaliveTimer?.cancel()
        keepaliveTimer = nil
        expiryTimer?.cancel()
        expiryTimer = nil
        metricsTimer?.cancel()
        metricsTimer = nil
    }

    private func sendKeepalive() {
        guard isEstablished else { return }
        let t0 = ABPClock.nowUS()
        var payload = Data(capacity: 12)
        payload.abpAppendUInt64BE(t0)
        payload.abpAppendUInt32BE(0)
        sendControl(kind: .keepalive, plaintext: payload)
    }

    private func checkExpiry() {
        guard isEstablished, let parameters else { return }
        let now = ABPClock.nowUS()

        let expiryUS = UInt64(parameters.expiryMS) * 1_000
        if now > lastValidServerAtUS, now - lastValidServerAtUS > expiryUS {
            scheduleReconnect(reason: "Session expired")
            return
        }

        let lifetimeUS = UInt64(parameters.sessionLifetimeSeconds) * 1_000_000
        if now > sessionStartedAtUS,
           now - sessionStartedAtUS > lifetimeUS * 9 / 10 {
            reconnectAttempt = 0
            scheduleReconnect(reason: "Renewing session keys")
        }
    }

    private func scheduleNackTick() {
        guard isEstablished, jitter.hasPendingNacks, !nackTickScheduled else { return }
        nackTickScheduled = true
        queue.asyncAfter(deadline: .now() + .milliseconds(10)) { [weak self] in
            guard let self else { return }
            self.nackTickScheduled = false
            self.jitter.tick(nowUS: ABPClock.nowUS())
            if self.jitter.hasPendingNacks {
                self.scheduleNackTick()
            }
        }
    }

    private func sendNack(_ sequences: [UInt16]) {
        guard isEstablished, let parameters, parameters.nackEnabled else { return }
        let capped = Array(sequences.prefix(32))
        guard !capped.isEmpty else { return }
        var payload = Data(capacity: 1 + capped.count * 2)
        payload.append(UInt8(capped.count))
        for seq in capped {
            payload.abpAppendUInt16BE(seq)
        }
        sendControl(kind: .nack, plaintext: payload)
    }

    private func sendControl(kind: ABPKind, plaintext: Data) {
        guard let datagram = makeControlDatagram(kind: kind, plaintext: plaintext) else {
            return
        }
        send(datagram)
    }

    /// Builds one control datagram and consumes one counter. A retransmission
    /// must reuse the returned bytes rather than seal again (§3.3).
    private func makeControlDatagram(kind: ABPKind, plaintext: Data) -> Data? {
        guard let keys, let parameters else { return nil }
        let counter = controlOutCounter
        controlOutCounter &+= 1
        if controlOutCounter == 0 {
            // Counter exhaustion is impossible in a 12 h session; reset
            // defensively. Counter 0 stays reserved.
            controlOutCounter = 1
        }

        let header = ABPHeader(kind: kind,
                               session: parameters.sessionID,
                               seq: 0,
                               timestamp: counter,
                               payloadLength: UInt16(plaintext.count))
        let headerBytes = header.serialized()
        do {
            let sealed = try ABPCrypto.seal(
                key: keys.controlClientToServer,
                seq: 0,
                timestamp: counter,
                plaintext: plaintext,
                aad: headerBytes
            )
            return headerBytes + sealed
        } catch {
            return nil
        }
    }

    private func sendByeTwice() {
        guard isEstablished, keys != nil, parameters != nil else { return }
        var payload = Data(capacity: 2)
        payload.abpAppendUInt16BE(1) // client shutdown
        guard let datagram = makeControlDatagram(kind: .bye, plaintext: payload) else {
            return
        }
        // The second copy is a retransmission: identical bytes, same counter.
        send(datagram)
        send(datagram)
    }

    // MARK: - Teardown and reconnect

    private func teardownTransport() {
        isEstablished = false
        stopTimers()
        handshake.reset()
        connection?.cancel()
        connection = nil
        keys = nil
        parameters = nil
        jitter.reset()
        metrics.latencyP50MS = nil
        metrics.latencyP95MS = nil
        metrics.bufferMS = 0
    }

    private func scheduleReconnect(reason: String) {
        guard desiredRunning else { return }
        if reconnectPending {
            // One reconnect per incident: racing send/receive/handshake
            // failures must not inflate the attempt counter or backoff.
            updateState(.reconnecting(attempt: max(1, reconnectAttempt), message: reason))
            return
        }
        teardownTransport()
        reconnectPending = true
        reconnectAttempt += 1

        let exponent = min(max(reconnectAttempt - 1, 0), 5)
        let delay = min(30, 1 << exponent) // 1, 2, 4, 8, 16, 30 s
        updateState(.reconnecting(attempt: reconnectAttempt, message: reason))

        reconnectWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            self?.openConnection()
        }
        reconnectWork = work
        queue.asyncAfter(deadline: .now() + .seconds(delay), execute: work)
    }

    private func timingInvalidated() {
        offsetEstimator.reset()
        latency.reset()
        publishMetrics()
    }

    private static func handshakeStateLabel(_ state: ABPHandshake.State) -> String {
        switch state {
        case .idle: return "idle"
        case .helloSent: return "helloSent"
        case .challenged: return "challenged"
        case .authSent: return "authSent"
        case .established: return "established"
        case .failed: return "failed"
        }
    }

    /// `NWEndpoint.Host` wants an unbracketed IPv6 literal; the pairing layer
    /// preserves the bracketed manual-entry form for display.
    private static func endpointHost(_ host: String) -> String {
        if host.hasPrefix("["), host.hasSuffix("]"), host.count > 2 {
            return String(host.dropFirst().dropLast())
        }
        return host
    }

    // MARK: - Metrics

    private func updateState(_ state: ABPConnectionState) {
        metrics.state = state
        publishMetrics()
    }

    private func publishMetrics() {
        metrics.handshakeState = Self.handshakeStateLabel(handshake.state)
        let stats = latency.stats()
        metrics.latencyP50MS = stats.sampleCount > 0 ? stats.p50MS : nil
        metrics.latencyP95MS = stats.sampleCount > 0 ? stats.p95MS : nil
        metrics.bufferMS = isEstablished
            ? jitter.currentBufferMS(ringFillFrames: audio.availableFrames)
            : 0

        let snapshot = metrics
        DispatchQueue.main.async { [weak self] in
            self?.onMetrics?(snapshot)
        }
    }
}
