import Foundation
import CryptoKit

enum ABPCryptoError: Error, Equatable {
    case invalidTokenHex
    case invalidNonce
    case authenticationFailed
    case shortCiphertext
}

/// The pairing token decoded from its 64-hex-character wire form.
struct ABPToken: Equatable {
    let bytes: Data

    init(hex: String) throws {
        guard hex.count == 64 else { throw ABPCryptoError.invalidTokenHex }
        var decoded = Data(capacity: 32)
        var high: UInt8?
        for scalar in hex.unicodeScalars {
            guard let nibble = Self.nibble(scalar.value) else {
                throw ABPCryptoError.invalidTokenHex
            }
            if let pending = high {
                decoded.append((pending << 4) | nibble)
                high = nil
            } else {
                high = nibble
            }
        }
        guard high == nil, decoded.count == 32 else {
            throw ABPCryptoError.invalidTokenHex
        }
        self.bytes = decoded
    }

    private static func nibble(_ value: UInt32) -> UInt8? {
        switch value {
        case 0x30...0x39: return UInt8(value - 0x30)
        case 0x41...0x46: return UInt8(value - 0x41 + 10)
        case 0x61...0x66: return UInt8(value - 0x61 + 10)
        default: return nil
        }
    }

    init(bytes: Data) throws {
        guard bytes.count == 32 else { throw ABPCryptoError.invalidTokenHex }
        self.bytes = bytes
    }

    var symmetricKey: SymmetricKey { SymmetricKey(data: bytes) }

    /// Lowercase hex form. Never log this value.
    var hex: String { bytes.map { String(format: "%02x", $0) }.joined() }
}

/// The three direction-separated session keys (§3.2).
struct ABPKeys {
    let audio: SymmetricKey
    let controlClientToServer: SymmetricKey
    let controlServerToClient: SymmetricKey

    static func derive(token: Data, clientNonce: Data, serverNonce: Data) -> ABPKeys {
        let salt = clientNonce + serverNonce
        let inputKey = SymmetricKey(data: token)

        func expand(_ info: String) -> SymmetricKey {
            HKDF<SHA256>.deriveKey(
                inputKeyMaterial: inputKey,
                salt: salt,
                info: Data(info.utf8),
                outputByteCount: 32
            )
        }

        return ABPKeys(
            audio: expand("abp1-audio"),
            controlClientToServer: expand("abp1-control-c2s"),
            controlServerToClient: expand("abp1-control-s2c")
        )
    }
}

enum ABPCrypto {
    private static let authLabel = Data("abp1".utf8)

    static func authMessage(clientNonce: Data, serverNonce: Data) -> Data {
        var message = Data(capacity: clientNonce.count + serverNonce.count + 4)
        message.append(clientNonce)
        message.append(serverNonce)
        message.append(authLabel)
        return message
    }

    /// HMAC-SHA256(key = token, msg = client_nonce || server_nonce || "abp1").
    static func authHMAC(token: Data, clientNonce: Data, serverNonce: Data) -> Data {
        let message = authMessage(clientNonce: clientNonce, serverNonce: serverNonce)
        return Data(HMAC<SHA256>.authenticationCode(for: message,
                                                    using: SymmetricKey(data: token)))
    }

    /// Constant-time HMAC verification (CryptoKit's documented behavior).
    static func verifyAuthHMAC(_ mac: Data, token: Data,
                               clientNonce: Data, serverNonce: Data) -> Bool {
        let message = authMessage(clientNonce: clientNonce, serverNonce: serverNonce)
        return HMAC<SHA256>.isValidAuthenticationCode(
            mac,
            authenticating: message,
            using: SymmetricKey(data: token)
        )
    }

    /// HKDF-Extract: HMAC-SHA256(key = salt, msg = token). Exposed for vectors.
    static func hkdfPRK(token: Data, salt: Data) -> Data {
        Data(HMAC<SHA256>.authenticationCode(for: token,
                                              using: SymmetricKey(data: salt)))
    }

    static func keyBytes(_ key: SymmetricKey) -> Data {
        key.withUnsafeBytes { Data($0) }
    }

    /// nonce = 6 zero bytes || seq BE16 || timestamp BE32 (§3.3).
    static func nonceBytes(seq: UInt16, timestamp: UInt32) -> Data {
        var nonce = Data(repeating: 0, count: 6)
        nonce.abpAppendUInt16BE(seq)
        nonce.abpAppendUInt32BE(timestamp)
        return nonce
    }

    static func nonce(seq: UInt16, timestamp: UInt32) throws -> AES.GCM.Nonce {
        try AES.GCM.Nonce(data: nonceBytes(seq: seq, timestamp: timestamp))
    }

    /// Returns ciphertext || tag (the ABP wire payload).
    static func seal(key: SymmetricKey, seq: UInt16, timestamp: UInt32,
                     plaintext: Data, aad: Data) throws -> Data {
        let nonce = try nonce(seq: seq, timestamp: timestamp)
        let box = try AES.GCM.seal(plaintext, using: key, nonce: nonce,
                                   authenticating: aad)
        return box.ciphertext + box.tag
    }

    /// Opens ciphertext || tag. Throws on any authentication failure.
    static func open(key: SymmetricKey, seq: UInt16, timestamp: UInt32,
                     ciphertextAndTag: Data, aad: Data) throws -> Data {
        guard ciphertextAndTag.count >= ABPConstants.tagLength else {
            throw ABPCryptoError.shortCiphertext
        }
        let nonce = try nonce(seq: seq, timestamp: timestamp)
        let ciphertext = ciphertextAndTag.prefix(ciphertextAndTag.count - ABPConstants.tagLength)
        let tag = ciphertextAndTag.suffix(ABPConstants.tagLength)
        let box = try AES.GCM.SealedBox(nonce: nonce,
                                        ciphertext: Data(ciphertext),
                                        tag: Data(tag))
        do {
            return try AES.GCM.open(box, using: key, authenticating: aad)
        } catch {
            throw ABPCryptoError.authenticationFailed
        }
    }
}
