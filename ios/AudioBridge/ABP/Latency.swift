import Foundation

/// Monotonic clock in microseconds (§5.1). Never wall clock.
enum ABPClock {
    private static let timebase: mach_timebase_info_data_t = {
        var info = mach_timebase_info_data_t()
        mach_timebase_info(&info)
        return info
    }()

    static func nowUS() -> UInt64 {
        microseconds(fromTicks: mach_absolute_time())
    }

    /// Converts a host time (mach ticks, e.g. AVAudioTime.hostTime) to µs.
    static func hostTimeUS(_ hostTime: UInt64) -> UInt64 {
        microseconds(fromTicks: hostTime)
    }

    private static func microseconds(fromTicks ticks: UInt64) -> UInt64 {
        let numer = UInt64(timebase.numer)
        let denom = UInt64(timebase.denom)
        guard numer != 0, denom != 0 else { return ticks / 1_000 }
        if numer == denom {
            return ticks / 1_000
        }
        let product = ticks.multipliedFullWidth(by: numer)
        let divided = denom.dividingFullWidth(product)
        return divided.quotient / 1_000
    }
}

/// One offset sample and the RTT that qualifies it (§5.3).
struct ABPOffsetSample: Equatable {
    let offsetUS: Int64
    let rttUS: Int64
    let atUS: UInt64
}

/// Minimum-RTT sample over the last six exchanges (30 s at 5 s keepalives).
struct ABPOffsetEstimator {
    private(set) var samples: [ABPOffsetSample] = []
    private let maximumSamples = 6
    private let maximumAgeUS: UInt64 = 30_000_000

    /// Validates and records one exchange. Returns false when the sample is
    /// rejected (t2−t1 ≥ 100 ms, RTT ≥ 500 ms, or inconsistent clocks).
    @discardableResult
    mutating func add(t0: UInt64, t1: UInt64, t2: UInt64, t3: UInt64) -> Bool {
        guard t2 >= t1, t3 >= t0 else { return false }
        let serverProcessing = t2 - t1
        guard serverProcessing < 100_000 else { return false }

        let roundTrip = (t3 - t0) - serverProcessing
        guard roundTrip < 500_000 else { return false }

        let offset = (Int64(t1) - Int64(t0) + Int64(t2) - Int64(t3)) / 2
        let sample = ABPOffsetSample(offsetUS: offset, rttUS: Int64(roundTrip), atUS: t3)

        samples.removeAll { t3 >= $0.atUS && t3 - $0.atUS > maximumAgeUS }
        samples.append(sample)
        if samples.count > maximumSamples {
            samples.removeFirst(samples.count - maximumSamples)
        }
        return true
    }

    /// The offset of the lowest-RTT sample currently retained.
    var offsetUS: Int64? {
        samples.min(by: { $0.rttUS < $1.rttUS })?.offsetUS
    }

    var bestRTTUS: Int64? {
        samples.min(by: { $0.rttUS < $1.rttUS })?.rttUS
    }

    mutating func reset() {
        samples.removeAll(keepingCapacity: true)
    }
}

struct ABPLatencyStats: Equatable {
    let p50MS: Double
    let p95MS: Double
    let sampleCount: Int

    static let empty = ABPLatencyStats(p50MS: 0, p95MS: 0, sampleCount: 0)
}

/// 30-second ring of one-way latency samples (600 at 20 ms).
final class ABPLatencyTracker {
    private let capacity = 600
    private var samples = [Int64](repeating: 0, count: 600)
    private var writeIndex = 0
    private var count = 0

    func record(oneWayUS: Int64) {
        // A negative one-way value means the offset is wrong or stale; show 0
        // rather than a negative latency.
        samples[writeIndex] = max(0, oneWayUS)
        writeIndex = (writeIndex + 1) % capacity
        if count < capacity { count += 1 }
    }

    func stats() -> ABPLatencyStats {
        guard count > 0 else { return .empty }
        var values = [Int64]()
        values.reserveCapacity(count)
        for index in 0..<count {
            values.append(samples[index])
        }
        values.sort()
        return ABPLatencyStats(
            p50MS: Double(percentile(values, 0.50)) / 1_000.0,
            p95MS: Double(percentile(values, 0.95)) / 1_000.0,
            sampleCount: count
        )
    }

    func reset() {
        writeIndex = 0
        count = 0
    }

    private func percentile(_ sorted: [Int64], _ p: Double) -> Int64 {
        guard !sorted.isEmpty else { return 0 }
        let rank = Int((p * Double(sorted.count)).rounded(.up)) - 1
        return sorted[max(0, min(sorted.count - 1, rank))]
    }
}

/// Epoch mapping and one-way latency math (§5.2–5.4).
enum ABPTimeMapping {
    /// stream_epoch_server_us + (ts_ext × 125) / 6
    static func captureServerUS(epochServerUS: UInt64, tsExt: Int64) -> Int64 {
        Int64(bitPattern: epochServerUS) + (tsExt * 125) / 6
    }

    static func captureClientUS(epochServerUS: UInt64, tsExt: Int64,
                                offsetUS: Int64) -> Int64 {
        captureServerUS(epochServerUS: epochServerUS, tsExt: tsExt) - offsetUS
    }

    static func oneWayUS(receivedAtUS: UInt64, captureClientUS: Int64) -> Int64 {
        Int64(bitPattern: receivedAtUS) - captureClientUS
    }

    static func bufferDwellUS(playoutAtUS: UInt64, arrivalAtUS: UInt64) -> Int64 {
        Int64(bitPattern: playoutAtUS) - Int64(bitPattern: arrivalAtUS)
    }

    /// offset = ((t1 − t0) + (t2 − t3)) / 2 with the §5.3 validity checks.
    /// Returns nil for a rejected sample.
    static func offsetUS(t0: UInt64, t1: UInt64, t2: UInt64, t3: UInt64) -> Int64? {
        guard t2 >= t1, t3 >= t0 else { return nil }
        let serverProcessing = t2 - t1
        guard serverProcessing < 100_000 else { return nil }
        let rtt = (t3 - t0) - serverProcessing
        guard rtt < 500_000 else { return nil }
        return (Int64(t1) - Int64(t0) + Int64(t2) - Int64(t3)) / 2
    }
}
