import XCTest
@testable import AudioBridge

final class BridgePairingTests: XCTestCase {
    private let valid = "audiobridge://pair?v=1&host=192.168.1.10&audio=47832&control=8765&tls=0&token=00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"

    func testAcceptsValidURI() throws {
        let pairing = try BridgePairing.parse(uri: valid)
        XCTAssertEqual(pairing.host, "192.168.1.10")
        XCTAssertEqual(pairing.audioPort, 47832)
        XCTAssertEqual(pairing.controlPort, 8765)
        XCTAssertFalse(pairing.tls)
        XCTAssertEqual(pairing.tokenHex, Vectors.tokenHex)
    }

    func testAcceptsUppercaseTokenAndNormalizes() throws {
        let upper = valid.replacingOccurrences(of: Vectors.tokenHex,
                                               with: Vectors.tokenHex.uppercased())
        let pairing = try BridgePairing.parse(uri: upper)
        XCTAssertEqual(pairing.tokenHex, Vectors.tokenHex)
        XCTAssertTrue(pairing.uriString.contains("token=\(Vectors.tokenHex)"))
    }

    func testUnknownKeysIgnoredAndOrderFree() throws {
        let reordered = "audiobridge://pair?token=\(Vectors.tokenHex)&tls=1&control=9000&audio=5000&host=office-pc.local&v=1&extra=ignored"
        let pairing = try BridgePairing.parse(uri: reordered)
        XCTAssertEqual(pairing.host, "office-pc.local")
        XCTAssertTrue(pairing.tls)
        XCTAssertEqual(pairing.audioPort, 5000)
        XCTAssertEqual(pairing.controlPort, 9000)
    }

    func testRejectsDuplicateKeys() {
        let duplicate = valid + "&v=1"
        assertError(try BridgePairing.parse(uri: duplicate), .duplicateKey("v"))

        let percentDuplicate = valid + "&%76=1"
        assertError(try BridgePairing.parse(uri: percentDuplicate), .duplicateKey("v"))
    }

    func testRejectsMissingKeys() {
        for key in ["v", "host", "audio", "control", "tls", "token"] {
            guard let questionMark = valid.firstIndex(of: "?") else { continue }
            var params = valid[valid.index(after: questionMark)...]
                .split(separator: "&").map(String.init)
            params.removeAll { $0.hasPrefix("\(key)=") }
            let uri = String(valid[..<questionMark]) + "?" + params.joined(separator: "&")
            assertError(try BridgePairing.parse(uri: uri), .missing(key))
        }
    }

    func testRejectsVersion() {
        let newer = valid.replacingOccurrences(of: "v=1", with: "v=2")
        assertError(try BridgePairing.parse(uri: newer), .unsupportedVersion)

        let garbage = valid.replacingOccurrences(of: "v=1", with: "v=abc")
        assertError(try BridgePairing.parse(uri: garbage), .malformed)
    }

    func testRejectsBadHosts() {
        for host in ["", "-pc", "pc-", ".pc", "pc.", "pc_host", "http://pc",
                     "pc:8765", "[::1]", "pc..local"] {
            let uri = valid.replacingOccurrences(of: "host=192.168.1.10",
                                                 with: "host=\(host)")
            assertError(try BridgePairing.parse(uri: uri), .badHost)
        }
    }

    func testRejectsBadPorts() {
        for port in ["0", "65536", "123456", "12a", "", "-1", " 80"] {
            let uri = valid.replacingOccurrences(of: "audio=47832",
                                                 with: "audio=\(port)")
            assertError(try BridgePairing.parse(uri: uri), .badPort("audio"))
        }
    }

    func testRejectsBadTLS() {
        let uri = valid.replacingOccurrences(of: "tls=0", with: "tls=2")
        assertError(try BridgePairing.parse(uri: uri), .badTLS)
    }

    func testRejectsBadToken() {
        let short = valid.replacingOccurrences(of: Vectors.tokenHex,
                                               with: String(Vectors.tokenHex.dropLast()))
        assertError(try BridgePairing.parse(uri: short), .badToken)

        let plus = valid.replacingOccurrences(of: Vectors.tokenHex,
                                              with: String(repeating: "+", count: 64))
        assertError(try BridgePairing.parse(uri: plus), .badToken)
    }

    func testRejectsMalformedPercentEncoding() {
        let uri = valid + "&x=%zz"
        assertError(try BridgePairing.parse(uri: uri), .malformed)
    }

    func testRejectsOversizedURI() {
        let padding = String(repeating: "a", count: 600)
        let uri = valid + "&x=\(padding)"
        assertError(try BridgePairing.parse(uri: uri), .tooLong)
    }

    func testRejectsWrongSchemeAndAuthority() {
        assertError(try BridgePairing.parse(uri: "http://pair?v=1"), .malformed)
        assertError(try BridgePairing.parse(uri: "audiobridge://other?v=1"), .malformed)
        assertError(try BridgePairing.parse(uri: "audiobridge://pair"), .malformed)
    }

    func testDescriptionRedactsToken() {
        let pairing = try! BridgePairing.parse(uri: valid)
        XCTAssertFalse(pairing.description.contains(Vectors.tokenHex))
        XCTAssertTrue(pairing.description.contains("<redacted>"))
    }

    func testManualEntryAcceptsIPv4IPv6DNS() throws {
        let ipv4 = try BridgePairing.validateManual(host: "192.168.1.10",
                                                    audioPort: "47832",
                                                    controlPort: "8765",
                                                    tls: false,
                                                    tokenHex: Vectors.tokenHex)
        XCTAssertEqual(ipv4.host, "192.168.1.10")

        let ipv6 = try BridgePairing.validateManual(host: "2001:db8::1",
                                                    audioPort: "47832",
                                                    controlPort: "8765",
                                                    tls: true,
                                                    tokenHex: Vectors.tokenHex)
        XCTAssertEqual(ipv6.host, "2001:db8::1")

        let bracketed = try BridgePairing.validateManual(host: "[2001:db8::1]",
                                                         audioPort: "1",
                                                         controlPort: "65535",
                                                         tls: false,
                                                         tokenHex: Vectors.tokenHex)
        XCTAssertEqual(bracketed.host, "[2001:db8::1]")

        let dns = try BridgePairing.validateManual(host: "office-pc.local",
                                                   audioPort: "47832",
                                                   controlPort: "8765",
                                                   tls: false,
                                                   tokenHex: Vectors.tokenHex)
        XCTAssertEqual(dns.host, "office-pc.local")
    }

    func testManualEntryRejectsBadValues() {
        XCTAssertThrowsError(try BridgePairing.validateManual(
            host: "http://pc", audioPort: "47832", controlPort: "8765",
            tls: false, tokenHex: Vectors.tokenHex))
        XCTAssertThrowsError(try BridgePairing.validateManual(
            host: "fe80::1%en0", audioPort: "47832", controlPort: "8765",
            tls: false, tokenHex: Vectors.tokenHex))
        XCTAssertThrowsError(try BridgePairing.validateManual(
            host: "pc", audioPort: "0", controlPort: "8765",
            tls: false, tokenHex: Vectors.tokenHex))
        XCTAssertThrowsError(try BridgePairing.validateManual(
            host: "pc", audioPort: "47832", controlPort: "8765",
            tls: false, tokenHex: "not-a-token"))
    }

    private func assertError<T>(_ expression: @autoclosure () throws -> T,
                                _ expected: BridgePairingError,
                                file: StaticString = #filePath,
                                line: UInt = #line) {
        do {
            _ = try expression()
            XCTFail("expected \(expected)", file: file, line: line)
        } catch let error as BridgePairingError {
            XCTAssertEqual(error, expected, file: file, line: line)
        } catch {
            XCTFail("unexpected error \(error)", file: file, line: line)
        }
    }
}
