import XCTest
import CryptoKit
@testable import AudioBridge

/// Fuzz-style loops: arbitrary bytes must never crash a parser, validator, or
/// AEAD open. Swift traps fail the test process, which is exactly the signal.
final class FuzzTests: XCTestCase {
    fileprivate struct LCG {
        var state: UInt64
        mutating func next() -> UInt64 {
            state = state &* 6_364_136_223_846_793_005 &+ 1_442_695_040_888_963_407
            return state
        }
    }

    func testRandomDatagramsNeverCrash() {
        var rng = LCG(state: 0xAB50_1234_5678_9ABC)

        for _ in 0..<4_000 {
            let length = Int(rng.next() % 1_400)
            var data = Data(count: length)
            data.withUnsafeMutableBytes { raw in
                guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return }
                for offset in 0..<length {
                    base[offset] = UInt8(truncatingIfNeeded: rng.next())
                }
            }

            for direction in [ABPDirection.serverToClient, .clientToServer] {
                guard let datagram = ABPDatagram.parse(data, direction: direction) else {
                    continue
                }
                _ = datagram.header.serialized()
                guard datagram.header.kind.isEncrypted else { continue }
                _ = try? ABPCrypto.open(
                    key: Self.randomKey(rng: &rng),
                    seq: datagram.header.seq,
                    timestamp: datagram.header.timestamp,
                    ciphertextAndTag: datagram.payload,
                    aad: datagram.headerBytes
                )
            }

            _ = ABPHeader.parse([UInt8](data))
            if length > 0 {
                _ = ABPHeader.parse([UInt8](data.prefix(length / 2)))
            }
        }
    }

    func testRandomPairingStringsNeverCrash() {
        var rng = LCG(state: 0x1234_5678_9ABC_DEF0)
        let alphabet = Array("audiobridge:/?&=%vhost0123456789.-ABCDEFabcdef+ #".utf8)
        for _ in 0..<2_000 {
            let length = Int(rng.next() % 600)
            var bytes: [UInt8] = []
            bytes.reserveCapacity(length)
            for _ in 0..<length {
                bytes.append(alphabet[Int(rng.next() % UInt64(alphabet.count))])
            }
            let string = String(decoding: bytes, as: UTF8.self)
            _ = try? BridgePairing.parse(uri: string)
        }
    }

    func testRandomManualEntryNeverCrashes() {
        var rng = LCG(state: 0x0BAD_F00D_DEAD_BEEF)
        let alphabet = Array("0123456789abcdefABCDEF:.[]-%host".utf8)
        for _ in 0..<1_000 {
            let length = Int(rng.next() % 80)
            var bytes: [UInt8] = []
            for _ in 0..<length {
                bytes.append(alphabet[Int(rng.next() % UInt64(alphabet.count))])
            }
            let string = String(decoding: bytes, as: UTF8.self)
            _ = try? BridgePairing.validateManual(
                host: string,
                audioPort: string,
                controlPort: string,
                tls: rng.next() % 2 == 0,
                tokenHex: string
            )
        }
    }

    private static func randomKey(rng: inout LCG) -> SymmetricKey {
        var bytes = [UInt8](repeating: 0, count: 32)
        for index in 0..<32 {
            bytes[index] = UInt8(truncatingIfNeeded: rng.next())
        }
        return SymmetricKey(data: Data(bytes))
    }
}
