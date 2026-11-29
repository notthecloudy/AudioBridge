import Foundation
import Darwin

enum BridgePairingError: Error, Equatable {
    case tooLong
    case malformed
    case unsupportedVersion
    case missing(String)
    case duplicateKey(String)
    case badHost
    case badPort(String)
    case badTLS
    case badToken

    var message: String {
        switch self {
        case .tooLong:
            return "The pairing code is too long."
        case .malformed:
            return "That is not a valid AudioBridge pairing code."
        case .unsupportedVersion:
            return "This pairing code is newer than the app. Update the app."
        case .missing(let key):
            return "The pairing code is missing \(key)."
        case .duplicateKey(let key):
            return "The pairing code repeats \(key)."
        case .badHost:
            return "The bridge address is invalid."
        case .badPort(let name):
            return "The \(name) port is invalid."
        case .badTLS:
            return "The TLS flag is invalid."
        case .badToken:
            return "The token must be exactly 64 hexadecimal characters."
        }
    }
}

/// Strict `audiobridge://pair` parser (§6.1) and manual-entry validation.
struct BridgePairing: Equatable {
    let host: String
    let audioPort: UInt16
    let controlPort: UInt16
    let tls: Bool
    let tokenHex: String

    static let maximumURIBytes = 512

    var uriString: String {
        // Emit lowercase token, stable parameter order.
        "audiobridge://pair?v=1&host=\(host)&audio=\(audioPort)&control=\(controlPort)&tls=\(tls ? 1 : 0)&token=\(tokenHex)"
    }

    // MARK: - QR parsing

    static func parse(uri: String) throws -> BridgePairing {
        guard let utf8 = uri.data(using: .utf8), utf8.count <= maximumURIBytes else {
            throw BridgePairingError.tooLong
        }
        guard !uri.contains("#") else { throw BridgePairingError.malformed }

        let scheme = "audiobridge://"
        guard uri.hasPrefix(scheme) else { throw BridgePairingError.malformed }
        let remainder = uri.dropFirst(scheme.count)
        guard let questionMark = remainder.firstIndex(of: "?") else {
            throw BridgePairingError.malformed
        }
        let authority = remainder[..<questionMark]
        guard authority == "pair" else { throw BridgePairingError.malformed }

        let query = remainder[remainder.index(after: questionMark)...]
        guard !query.isEmpty else { throw BridgePairingError.missing("v") }

        var values: [String: String] = [:]
        for component in query.split(separator: "&", omittingEmptySubsequences: false) {
            guard !component.isEmpty else { throw BridgePairingError.malformed }
            guard let equals = component.firstIndex(of: "=") else {
                throw BridgePairingError.malformed
            }
            let rawKey = String(component[..<equals])
            let rawValue = String(component[component.index(after: equals)...])
            guard !rawKey.isEmpty else { throw BridgePairingError.malformed }

            let key = try percentDecode(rawKey)
            let value = try percentDecode(rawValue)
            guard values[key] == nil else {
                throw BridgePairingError.duplicateKey(key)
            }
            values[key] = value
        }

        guard let version = values["v"] else { throw BridgePairingError.missing("v") }
        if version != "1" {
            if let numeric = Int(version), numeric > 1 {
                throw BridgePairingError.unsupportedVersion
            }
            throw BridgePairingError.malformed
        }

        guard let host = values["host"] else { throw BridgePairingError.missing("host") }
        try validateHost(host, allowIPv6: false)

        guard let audio = values["audio"] else { throw BridgePairingError.missing("audio") }
        guard let control = values["control"] else { throw BridgePairingError.missing("control") }
        let audioPort = try parsePort(audio, name: "audio")
        let controlPort = try parsePort(control, name: "control")

        guard let tlsValue = values["tls"] else { throw BridgePairingError.missing("tls") }
        let tls: Bool
        switch tlsValue {
        case "0": tls = false
        case "1": tls = true
        default: throw BridgePairingError.badTLS
        }

        guard let token = values["token"] else { throw BridgePairingError.missing("token") }
        let tokenHex: String
        do {
            tokenHex = try ABPToken(hex: token).hex
        } catch {
            throw BridgePairingError.badToken
        }

        return BridgePairing(host: host, audioPort: audioPort, controlPort: controlPort,
                             tls: tls, tokenHex: tokenHex)
    }

    // MARK: - Manual entry

    static func validateManual(host rawHost: String, audioPort rawAudio: String,
                               controlPort rawControl: String, tls: Bool,
                               tokenHex rawToken: String) throws -> BridgePairing {
        let host = rawHost.trimmingCharacters(in: .whitespacesAndNewlines)
        let audio = rawAudio.trimmingCharacters(in: .whitespacesAndNewlines)
        let control = rawControl.trimmingCharacters(in: .whitespacesAndNewlines)
        let token = rawToken.trimmingCharacters(in: .whitespacesAndNewlines)

        try validateHost(host, allowIPv6: true)
        let audioPort = try parsePort(audio, name: "audio")
        let controlPort = try parsePort(control, name: "control")

        let tokenHex: String
        do {
            tokenHex = try ABPToken(hex: token).hex
        } catch {
            throw BridgePairingError.badToken
        }

        return BridgePairing(host: host, audioPort: audioPort, controlPort: controlPort,
                             tls: tls, tokenHex: tokenHex)
    }

    // MARK: - Validation helpers

    static func validateHost(_ host: String, allowIPv6: Bool) throws {
        guard !host.isEmpty, host.utf8.count <= 255 else {
            throw BridgePairingError.badHost
        }

        var candidate = host
        if allowIPv6, candidate.hasPrefix("["), candidate.hasSuffix("]") {
            candidate = String(candidate.dropFirst().dropLast())
        }

        if allowIPv6, candidate.contains(":") {
            // Reject scope/zone identifiers (e.g. fe80::1%en0); inet_pton is
            // not a reliable validator for them and they are not useful here.
            guard !candidate.contains("%") else { throw BridgePairingError.badHost }
            var address = in6_addr()
            let result = candidate.withCString { pointer in
                inet_pton(AF_INET6, pointer, &address)
            }
            guard result == 1 else { throw BridgePairingError.badHost }
            return
        }

        // IPv4 literal or DNS name. The QR schema forbids IPv6 here.
        let allowed = CharacterSet(charactersIn: "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.-")
        guard candidate.unicodeScalars.allSatisfy({ allowed.contains($0) }) else {
            throw BridgePairingError.badHost
        }
        guard let first = candidate.first, let last = candidate.last,
              first != ".", first != "-", last != ".", last != "-" else {
            throw BridgePairingError.badHost
        }
        guard !candidate.contains("..") else { throw BridgePairingError.badHost }
    }

    static func parsePort(_ value: String, name: String) throws -> UInt16 {
        guard !value.isEmpty, value.count <= 5,
              value.unicodeScalars.allSatisfy({ $0.value >= 0x30 && $0.value <= 0x39 }),
              let port = UInt16(value), port >= 1 else {
            throw BridgePairingError.badPort(name)
        }
        return port
    }

    private static func percentDecode(_ input: String) throws -> String {
        let bytes = Array(input.utf8)
        var decoded: [UInt8] = []
        decoded.reserveCapacity(bytes.count)
        var index = 0
        while index < bytes.count {
            let byte = bytes[index]
            if byte == 0x25 { // '%'
                guard index + 2 < bytes.count,
                      let high = hexValue(bytes[index + 1]),
                      let low = hexValue(bytes[index + 2]) else {
                    throw BridgePairingError.malformed
                }
                decoded.append((high << 4) | low)
                index += 3
            } else {
                decoded.append(byte) // '+' is literal, not space
                index += 1
            }
        }
        guard let string = String(bytes: decoded, encoding: .utf8) else {
            throw BridgePairingError.malformed
        }
        return string
    }

    private static func hexValue(_ byte: UInt8) -> UInt8? {
        switch byte {
        case 0x30...0x39: return byte - 0x30
        case 0x41...0x46: return byte - 0x41 + 10
        case 0x61...0x66: return byte - 0x61 + 10
        default: return nil
        }
    }
}

extension BridgePairing: CustomStringConvertible {
    /// Never print the token.
    var description: String {
        "BridgePairing(host: \(host), audio: \(audioPort), control: \(controlPort), tls: \(tls), token: <redacted>)"
    }
}
