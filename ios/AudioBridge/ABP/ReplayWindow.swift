import Foundation

/// The exact 64-packet replay window from ABP/1 §3.5.
///
/// One instance per key direction. The audio window is keyed by media
/// timestamp; the control windows are keyed by the control counter carried in
/// the header timestamp field. A forged packet must never reach `accept`:
/// callers verify the AEAD tag first.
struct ABPReplayWindow {
    private(set) var highest: UInt32 = 0
    private(set) var seen: UInt64 = 0
    private(set) var isInitialized = false

    init() {}

    /// Creates a window whose highest accepted value is `initialValue`.
    init(initialValue: UInt32) {
        _ = accept(initialValue)
    }

    /// Returns true if `value` is new and inside the window.
    mutating func accept(_ value: UInt32) -> Bool {
        if !isInitialized {
            highest = value
            seen = 1
            isInitialized = true
            return true
        }

        // Wrapping difference as a signed 32-bit value: > 0 means newer.
        let diff = Int32(bitPattern: value &- highest)

        if diff > 0 {
            if diff >= 64 {
                // Swift masks `<< 64`; the explicit branch is mandatory.
                seen = 1
            } else {
                seen = (seen << UInt64(diff)) | 1
            }
            highest = value
            return true
        }

        // Int64 avoids the `-Int32.min` trap for an ambiguous 2^31 difference.
        let distance = -Int64(diff)
        if distance >= 64 { return false }

        let bit: UInt64 = 1 << UInt64(distance)
        if (seen & bit) != 0 { return false }
        seen |= bit
        return true
    }

    mutating func reset() {
        highest = 0
        seen = 0
        isInitialized = false
    }
}
