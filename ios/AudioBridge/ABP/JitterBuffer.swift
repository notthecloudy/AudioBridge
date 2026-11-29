import Foundation
import COpus

/// Ordered jitter buffer, FEC, PLC, and timestamp-jump handling (§4).
///
/// Everything here runs on the ABP client's serial network queue. Decoded PCM
/// is pushed into the lock-free render ring through `onPCM`; the audio render
/// callback never enters this class.
final class ABPJitterBuffer {
    private struct Slot {
        let seq: UInt16
        let tsExt: Int64
        let receivedAtUS: UInt64
        let arrivalHostTime: UInt64
        let payload: [UInt8]
    }

    private struct PendingMissing {
        let tsExt: Int64
        var attempts: Int
        var nextAttemptUS: UInt64
    }

    /// Decoded interleaved stereo frames for one packet.
    var onPCM: ((UnsafePointer<Float>, Int) -> Void)?
    /// One-way latency sample in µs, measured at socket receive.
    var onLatency: ((Int64) -> Void)?
    /// Missing sequence numbers to NACK (≤ 32).
    var onNack: (([UInt16]) -> Void)?
    /// Current render-ring occupancy in frames, for drift and latency display.
    var ringFillFrames: (() -> Int)?
    /// Current best offset, refreshed by keepalive ACKs.
    var offsetProvider: (() -> Int64?)?

    private var decoder: OpaquePointer?
    private var frameMS: UInt8 = 20
    private var frameSamples = 960
    private var prebufferFrames = 1
    private var targetMS: Double = 20
    private let hardCapMS: Double = 60
    private var epochServerUS: UInt64 = 0
    private var fecEnabled = true
    private var nackEnabled = true

    private var slots: [Slot] = []
    private var pcm = [Float](repeating: 0, count: 5760 * 2)

    private var playoutTsExt: Int64?
    private var highestTsExt: Int64?
    private var highestWireTimestamp: UInt32 = 0
    private var highestSeq: UInt16?
    private var pendingMissing: [UInt16: PendingMissing] = [:]
    private var lastLossAtUS: UInt64 = 0
    private var plcFrameCount = 0
    private var lostFrameCount = 0

    init() {}

    deinit {
        if let decoder {
            opus_decoder_destroy(decoder)
        }
    }

    // MARK: - Configuration

    func configure(frameMS: UInt8, epochServerUS: UInt64,
                   fecEnabled: Bool, nackEnabled: Bool) {
        self.frameMS = frameMS == 10 ? 10 : 20
        self.frameSamples = Int(self.frameMS) * 48
        self.prebufferFrames = self.frameMS == 10 ? 2 : 1
        self.targetMS = Double(prebufferFrames) * Double(self.frameMS)
        self.epochServerUS = epochServerUS
        self.fecEnabled = fecEnabled
        self.nackEnabled = nackEnabled
        createDecoderIfNeeded()
    }

    func reset() {
        slots.removeAll(keepingCapacity: true)
        pendingMissing.removeAll(keepingCapacity: true)
        playoutTsExt = nil
        highestTsExt = nil
        highestWireTimestamp = 0
        highestSeq = nil
        targetMS = Double(prebufferFrames) * Double(frameMS)
        plcFrameCount = 0
        lostFrameCount = 0
        if let decoder {
            ABOpusResetDecoder(decoder)
        }
    }

    private func createDecoderIfNeeded() {
        guard decoder == nil else { return }
        var error: Int32 = 0
        decoder = opus_decoder_create(Int32(ABPConstants.sampleRate), 2, &error)
        if error != OPUS_OK {
            decoder = nil
        }
    }

    // MARK: - Input

    func insert(payload: Data, seq: UInt16, wireTimestamp: UInt32,
                receivedAtUS: UInt64, arrivalHostTime: UInt64) {
        guard !payload.isEmpty, payload.count <= ABPConstants.maxOpusPayload else { return }
        createDecoderIfNeeded()
        guard decoder != nil else { return }

        let bytes = [UInt8](payload)
        let samples = opus_packet_get_nb_samples(bytes, Int32(bytes.count),
                                                 Int32(ABPConstants.sampleRate))
        if samples == OPUS_INVALID_PACKET { return }
        if samples > 0 {
            let decodedSamples = Int(samples)
            if decodedSamples == 480 || decodedSamples == 960 || decodedSamples == 1920 {
                frameSamples = decodedSamples
                frameMS = UInt8(max(10, min(20, decodedSamples / 48)))
                prebufferFrames = frameMS == 10 ? 2 : 1
            }
        }

        let extended: Int64
        if let highest = highestTsExt {
            let delta = Int64(Int32(bitPattern: wireTimestamp &- highestWireTimestamp))
            extended = highest + delta
        } else {
            extended = Int64(wireTimestamp)
        }

        if let highest = highestTsExt {
            if extended > highest {
                highestTsExt = extended
                highestWireTimestamp = wireTimestamp
            } else if extended < highest - Int64(120 * 48) {
                return // implausibly stale
            }
        } else {
            highestTsExt = extended
            highestWireTimestamp = wireTimestamp
        }

        // Duplicate media timestamp: already buffered or already played.
        if slots.contains(where: { $0.tsExt == extended }) { return }
        if let playout = playoutTsExt, extended < playout { return }

        if let highestSeq {
            let ahead = Int16(bitPattern: seq &- highestSeq)
            if ahead > 1 && nackEnabled {
                let missingCount = min(Int(ahead) - 1, 32)
                for index in 1...missingCount {
                    let missingSeq = highestSeq &+ UInt16(index)
                    if pendingMissing[missingSeq] == nil {
                        let missingTS = extended - Int64(index) * Int64(frameSamples)
                        pendingMissing[missingSeq] = PendingMissing(
                            tsExt: missingTS,
                            attempts: 0,
                            nextAttemptUS: receivedAtUS + UInt64(frameMS) * 1_000
                        )
                    }
                }
            }
            if ahead > 0 { self.highestSeq = seq }
        } else {
            highestSeq = seq
        }
        pendingMissing.removeValue(forKey: seq)

        let slot = Slot(seq: seq, tsExt: extended, receivedAtUS: receivedAtUS,
                        arrivalHostTime: arrivalHostTime, payload: bytes)
        let insertion = slots.firstIndex(where: { $0.tsExt > extended }) ?? slots.endIndex
        slots.insert(slot, at: insertion)
        if slots.count > 128 {
            slots.removeFirst(slots.count - 128)
        }

        drain(nowUS: receivedAtUS)
    }

    /// Advances NACK retries. Called by the client's short timer while live.
    func tick(nowUS: UInt64) {
        guard nackEnabled, !pendingMissing.isEmpty else { return }
        var toSend: [UInt16] = []
        for (seq, state) in pendingMissing {
            guard nowUS >= state.nextAttemptUS else { continue }
            var updated = state
            if updated.attempts < 2 {
                toSend.append(seq)
                updated.attempts += 1
                updated.nextAttemptUS = nowUS + 20_000
                pendingMissing[seq] = updated
            } else {
                pendingMissing.removeValue(forKey: seq)
            }
        }
        if !toSend.isEmpty {
            onNack?(Array(toSend.prefix(32)))
        }
    }

    var hasPendingNacks: Bool { !pendingMissing.isEmpty }

    // MARK: - Output metrics

    /// Target jitter depth, rounded to whole frames.
    var targetBufferMS: Double {
        Double(targetFrames()) * Double(frameMS)
    }

    var currentFrameMS: UInt8 { frameMS }

    func currentBufferMS(ringFillFrames: Int) -> Double {
        let ringMS = Double(ringFillFrames) * Double(frameMS)
        return targetBufferMS + max(0, ringMS)
    }

    private func targetFrames() -> Int {
        let fromTime = Int((targetMS / Double(frameMS)).rounded(.up))
        return max(prebufferFrames, fromTime)
    }

    private func hardCapFrames() -> Int {
        max(1, Int((hardCapMS / Double(frameMS)).rounded(.down)))
    }

    // MARK: - Decode pump

    private func drain(nowUS: UInt64) {
        guard let decoder, let highest = highestTsExt else { return }

        if playoutTsExt == nil {
            playoutTsExt = slots.first?.tsExt ?? highest
        }
        guard var playout = playoutTsExt else { return }

        // Long discontinuity (server drop or wake from silence): do not run a
        // minute of PLC. Keep at most the hard cap and restart cleanly.
        let hardCapSamples = Int64(hardCapFrames() * frameSamples)
        if highest - playout > hardCapSamples {
            playout = highest - hardCapSamples
            slots.removeAll { $0.tsExt < playout }
            ABOpusResetDecoder(decoder)
        }

        let targetSamples = Int64(targetFrames() * frameSamples)
        let playableEnd = highest - targetSamples
        var iterations = 0

        while playout <= playableEnd && iterations < 64 {
            iterations += 1
            if let slot = slot(at: playout) {
                decode(slot: slot, decoder: decoder)
                slots.removeAll { $0.tsExt == playout }
                playout += Int64(frameSamples)
            } else if fecEnabled, let next = slot(at: playout + Int64(frameSamples)) {
                decodeFEC(next: next, decoder: decoder)
                lostFrameCount += 1
                noteLoss(nowUS: nowUS)
                playout += Int64(frameSamples)
            } else {
                decodePLC(decoder: decoder)
                lostFrameCount += 1
                plcFrameCount += 1
                noteLoss(nowUS: nowUS)
                playout += Int64(frameSamples)
            }
        }

        playoutTsExt = playout
        if !pendingMissing.isEmpty {
            let cutoff = playout
            pendingMissing = pendingMissing.filter { $0.value.tsExt >= cutoff }
        }
        if nowUS > lastLossAtUS + 5_000_000 {
            targetMS = Double(prebufferFrames) * Double(frameMS)
        }
    }

    private func slot(at tsExt: Int64) -> Slot? {
        slots.first { $0.tsExt == tsExt }
    }

    private func decode(slot: Slot, decoder: OpaquePointer) {
        let decoded: Int32 = slot.payload.withUnsafeBufferPointer { packet in
            pcm.withUnsafeMutableBufferPointer { output in
                guard let out = output.baseAddress else { return -1 }
                return opus_decode_float(decoder, packet.baseAddress, Int32(packet.count),
                                         out, Int32(frameSamples), 0)
            }
        }
        if decoded > 0 {
            emit(frames: Int(decoded), slot: slot)
        } else {
            decodePLC(decoder: decoder)
        }
    }

    private func decodeFEC(next: Slot, decoder: OpaquePointer) {
        let decoded: Int32 = next.payload.withUnsafeBufferPointer { packet in
            pcm.withUnsafeMutableBufferPointer { output in
                guard let out = output.baseAddress else { return -1 }
                return opus_decode_float(decoder, packet.baseAddress, Int32(packet.count),
                                         out, Int32(frameSamples), 1)
            }
        }
        if decoded > 0 {
            emit(frames: Int(decoded), slot: nil)
        } else {
            decodePLC(decoder: decoder)
        }
    }

    private func decodePLC(decoder: OpaquePointer) {
        let decoded: Int32 = pcm.withUnsafeMutableBufferPointer { output in
            guard let out = output.baseAddress else { return -1 }
            return opus_decode_float(decoder, nil, 0, out,
                                     Int32(frameSamples), 0)
        }
        if decoded > 0 {
            emit(frames: Int(decoded), slot: nil)
        }
    }

    private func emit(frames: Int, slot: Slot?) {
        guard frames > 0, frames <= frameSamples else { return }

        // Drift correction: never let the render ring exceed the hard cap.
        if let fill = ringFillFrames?(), fill >= hardCapFrames() {
            return
        }

        pcm.withUnsafeBufferPointer { buffer in
            guard let base = buffer.baseAddress else { return }
            onPCM?(base, frames)
        }

        guard let slot, let offset = offsetProvider?() else { return }
        let captureClient = ABPTimeMapping.captureClientUS(
            epochServerUS: epochServerUS,
            tsExt: slot.tsExt,
            offsetUS: offset
        )
        onLatency?(ABPTimeMapping.oneWayUS(receivedAtUS: slot.receivedAtUS,
                                          captureClientUS: captureClient))
    }

    private func noteLoss(nowUS: UInt64) {
        lastLossAtUS = nowUS
        if frameMS == 10 {
            targetMS = min(30, targetMS + 5)
        } else {
            targetMS = 40 // one extra 20 ms frame under measured loss
        }
    }
}
