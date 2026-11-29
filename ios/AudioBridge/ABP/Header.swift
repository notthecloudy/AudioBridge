import Foundation

/// ABP/1 packet kinds (§1.3).
enum ABPKind: UInt8, CaseIterable {
    case audio = 0x01
    case hello = 0x10
    case challenge = 0x11
    case auth = 0x12
    case accept = 0x13
    case error = 0x1F
    case keepalive = 0x20
    case keepaliveAck = 0x21
    case bye = 0x22
    case nack = 0x23

    /// Kinds whose body is header || ciphertext || tag.
    var isEncrypted: Bool {
        switch self {
        case .audio, .accept, .keepalive, .keepaliveAck, .bye, .nack:
            return true
        case .hello, .challenge, .auth, .error:
            return false
        }
    }

    /// Direction legality for the client's receive path and send path.
    func isAllowed(from direction: ABPDirection) -> Bool {
        switch direction {
        case .serverToClient:
            switch self {
            case .audio, .challenge, .accept, .error, .keepaliveAck, .bye:
                return true
            default:
                return false
            }
        case .clientToServer:
            switch self {
            case .hello, .auth, .keepalive, .nack, .bye:
                return true
            default:
                return false
            }
        }
    }
}

enum ABPDirection {
    case clientToServer
    case serverToClient
}

enum ABPConstants {
    static let magic: UInt16 = 0xAB50
    static let version: UInt8 = 1
    static let headerLength = 16
    static let tagLength = 16
    static let maxDatagram = 1152
    static let maxPlaintext = 1120
    static let maxOpusPayload = 1120
    static let sampleRate = 48_000
    static let keepaliveMilliseconds: UInt16 = 5_000
    static let expiryMilliseconds: UInt16 = 15_000
    static let sessionLifetimeSeconds: UInt32 = 43_200
    static let handshakeBudgetMicroseconds: UInt64 = 10_000_000
}

/// The 16-byte big-endian ABP/1 header (§1.2).
///
/// Parsing is total: any byte sequence that is not a structurally valid header
/// yields nil. Nothing here trusts the input length.
struct ABPHeader: Equatable {
    let kind: ABPKind
    let session: UInt32
    let seq: UInt16
    let timestamp: UInt32
    let payloadLength: UInt16

    static func parse(_ bytes: [UInt8]) -> ABPHeader? {
        guard bytes.count >= ABPConstants.headerLength else { return nil }

        let magic = (UInt16(bytes[0]) << 8) | UInt16(bytes[1])
        guard magic == ABPConstants.magic else { return nil }
        guard bytes[2] == ABPConstants.version else { return nil }
        guard let kind = ABPKind(rawValue: bytes[3]) else { return nil }

        let session = (UInt32(bytes[4]) << 24)
            | (UInt32(bytes[5]) << 16)
            | (UInt32(bytes[6]) << 8)
            | UInt32(bytes[7])
        let seq = (UInt16(bytes[8]) << 8) | UInt16(bytes[9])
        let timestamp = (UInt32(bytes[10]) << 24)
            | (UInt32(bytes[11]) << 16)
            | (UInt32(bytes[12]) << 8)
            | UInt32(bytes[13])
        let payloadLength = (UInt16(bytes[14]) << 8) | UInt16(bytes[15])
        guard payloadLength <= UInt16(ABPConstants.maxPlaintext) else { return nil }

        return ABPHeader(kind: kind, session: session, seq: seq,
                         timestamp: timestamp, payloadLength: payloadLength)
    }

    func serialized() -> Data {
        var out = Data(capacity: ABPConstants.headerLength)
        out.append(UInt8(ABPConstants.magic >> 8))
        out.append(UInt8(ABPConstants.magic & 0xFF))
        out.append(ABPConstants.version)
        out.append(kind.rawValue)
        out.append(UInt8((session >> 24) & 0xFF))
        out.append(UInt8((session >> 16) & 0xFF))
        out.append(UInt8((session >> 8) & 0xFF))
        out.append(UInt8(session & 0xFF))
        out.append(UInt8((seq >> 8) & 0xFF))
        out.append(UInt8(seq & 0xFF))
        out.append(UInt8((timestamp >> 24) & 0xFF))
        out.append(UInt8((timestamp >> 16) & 0xFF))
        out.append(UInt8((timestamp >> 8) & 0xFF))
        out.append(UInt8(timestamp & 0xFF))
        out.append(UInt8((payloadLength >> 8) & 0xFF))
        out.append(UInt8(payloadLength & 0xFF))
        return out
    }
}

/// A structurally validated datagram (§1.4 steps 1–3).
struct ABPDatagram {
    let header: ABPHeader
    /// The exact 16 header bytes, used verbatim as AEAD AAD.
    let headerBytes: Data
    /// Ciphertext || tag for encrypted kinds, plaintext otherwise.
    let payload: Data

    static func parse(_ data: Data, direction: ABPDirection) -> ABPDatagram? {
        let length = data.count
        guard length >= 32, length <= ABPConstants.maxDatagram else { return nil }

        let bytes = [UInt8](data)
        guard let header = ABPHeader.parse(bytes) else { return nil }
        guard header.kind.isAllowed(from: direction) else { return nil }

        let payloadLength = Int(header.payloadLength)
        if header.kind.isEncrypted {
            guard length == ABPConstants.headerLength + payloadLength + ABPConstants.tagLength else {
                return nil
            }
        } else {
            guard length == ABPConstants.headerLength + payloadLength else { return nil }
        }

        guard payloadLengthIsValid(for: header.kind, length: payloadLength) else { return nil }

        let headerBytes = Data(bytes[0..<ABPConstants.headerLength])
        let payload = Data(bytes[ABPConstants.headerLength..<length])
        return ABPDatagram(header: header, headerBytes: headerBytes, payload: payload)
    }

    private static func payloadLengthIsValid(for kind: ABPKind, length: Int) -> Bool {
        switch kind {
        case .audio:
            return (1...ABPConstants.maxOpusPayload).contains(length)
        case .hello:
            return (29...61).contains(length)
        case .challenge:
            return length == 68
        case .auth:
            return length == 72
        case .accept:
            return length == 32
        case .error:
            return (5...64).contains(length)
        case .keepalive:
            return length == 12
        case .keepaliveAck:
            return length == 24
        case .bye:
            return (2...66).contains(length)
        case .nack:
            return (3...65).contains(length)
        }
    }
}

// MARK: - Big-endian helpers

@inline(__always)
func abpReadUInt16BE(_ bytes: [UInt8], _ offset: Int) -> UInt16 {
    (UInt16(bytes[offset]) << 8) | UInt16(bytes[offset + 1])
}

@inline(__always)
func abpReadUInt32BE(_ bytes: [UInt8], _ offset: Int) -> UInt32 {
    (UInt32(bytes[offset]) << 24)
        | (UInt32(bytes[offset + 1]) << 16)
        | (UInt32(bytes[offset + 2]) << 8)
        | UInt32(bytes[offset + 3])
}

@inline(__always)
func abpReadUInt64BE(_ bytes: [UInt8], _ offset: Int) -> UInt64 {
    var value: UInt64 = 0
    for index in 0..<8 {
        value = (value << 8) | UInt64(bytes[offset + index])
    }
    return value
}

extension Data {
    mutating func abpAppendUInt16BE(_ value: UInt16) {
        append(UInt8((value >> 8) & 0xFF))
        append(UInt8(value & 0xFF))
    }

    mutating func abpAppendUInt32BE(_ value: UInt32) {
        append(UInt8((value >> 24) & 0xFF))
        append(UInt8((value >> 16) & 0xFF))
        append(UInt8((value >> 8) & 0xFF))
        append(UInt8(value & 0xFF))
    }

    mutating func abpAppendUInt64BE(_ value: UInt64) {
        for shift in stride(from: 56, through: 0, by: -8) {
            append(UInt8((value >> UInt64(shift)) & 0xFF))
        }
    }

    func abpUInt16BE(at offset: Int) -> UInt16 {
        let bytes = [UInt8](self)
        return abpReadUInt16BE(bytes, offset)
    }

    func abpUInt32BE(at offset: Int) -> UInt32 {
        let bytes = [UInt8](self)
        return abpReadUInt32BE(bytes, offset)
    }

    func abpUInt64BE(at offset: Int) -> UInt64 {
        let bytes = [UInt8](self)
        return abpReadUInt64BE(bytes, offset)
    }
}
