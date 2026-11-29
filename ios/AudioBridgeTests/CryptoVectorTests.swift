import XCTest
@testable import AudioBridge

final class CryptoVectorTests: XCTestCase {
    func testTokenDecode() throws {
        let token = try ABPToken(hex: Vectors.tokenHex)
        XCTAssertEqual(token.bytes.count, 32)
        XCTAssertEqual(token.bytes, Vectors.token)
        XCTAssertEqual(token.hex, Vectors.tokenHex)
    }

    func testTokenRejectsBadHex() {
        XCTAssertThrowsError(try ABPToken(hex: ""))
        XCTAssertThrowsError(try ABPToken(hex: String(repeating: "0", count: 62)))
        XCTAssertThrowsError(try ABPToken(hex: String(repeating: "0", count: 64) + "00"))
        XCTAssertThrowsError(try ABPToken(hex: String(repeating: "g", count: 64)))
    }

    func testAuthHMACVector() {
        let hmac = ABPCrypto.authHMAC(token: Vectors.token,
                                      clientNonce: Vectors.clientNonce,
                                      serverNonce: Vectors.serverNonce)
        XCTAssertEqual(Vectors.hexString(hmac), Vectors.authHMACHex)
        XCTAssertTrue(ABPCrypto.verifyAuthHMAC(hmac,
                                               token: Vectors.token,
                                               clientNonce: Vectors.clientNonce,
                                               serverNonce: Vectors.serverNonce))
    }

    func testAuthHMACRejectsFlippedBit() {
        var hmac = ABPCrypto.authHMAC(token: Vectors.token,
                                      clientNonce: Vectors.clientNonce,
                                      serverNonce: Vectors.serverNonce)
        hmac[0] ^= 0x01
        XCTAssertFalse(ABPCrypto.verifyAuthHMAC(hmac,
                                                token: Vectors.token,
                                                clientNonce: Vectors.clientNonce,
                                                serverNonce: Vectors.serverNonce))
    }

    func testHKDFPRKVector() {
        let salt = Vectors.clientNonce + Vectors.serverNonce
        let prk = ABPCrypto.hkdfPRK(token: Vectors.token, salt: salt)
        XCTAssertEqual(Vectors.hexString(prk), Vectors.prkHex)
    }

    func testHKDFKeyVectors() {
        let keys = ABPKeys.derive(token: Vectors.token,
                                  clientNonce: Vectors.clientNonce,
                                  serverNonce: Vectors.serverNonce)
        XCTAssertEqual(Vectors.hexString(ABPCrypto.keyBytes(keys.audio)), Vectors.kAudioHex)
        XCTAssertEqual(Vectors.hexString(ABPCrypto.keyBytes(keys.controlClientToServer)),
                       Vectors.kCtrlC2SHex)
        XCTAssertEqual(Vectors.hexString(ABPCrypto.keyBytes(keys.controlServerToClient)),
                       Vectors.kCtrlS2CHex)
    }

    func testNonceLayout() {
        let nonce = ABPCrypto.nonceBytes(seq: 1, timestamp: 480)
        XCTAssertEqual(Vectors.hexString(nonce), "0000000000000001000001e0")
    }

    func testAcceptTagFailure() {
        var packet = Vectors.hex(Vectors.acceptPacketHex)
        packet[packet.count - 1] ^= 0x01
        let datagram = ABPDatagram.parse(packet, direction: .serverToClient)!
        XCTAssertThrowsError(try ABPCrypto.open(
            key: Vectors.keys.controlServerToClient,
            seq: 0,
            timestamp: 1,
            ciphertextAndTag: datagram.payload,
            aad: datagram.headerBytes
        ))
    }

    func testAADMutationFails() {
        var packet = Vectors.hex(Vectors.audio1PacketHex)
        packet[13] ^= 0x01 // flip a timestamp bit in the header
        let datagram = ABPDatagram.parse(packet, direction: .serverToClient)!
        XCTAssertThrowsError(try ABPCrypto.open(
            key: Vectors.keys.audio,
            seq: datagram.header.seq,
            timestamp: datagram.header.timestamp,
            ciphertextAndTag: datagram.payload,
            aad: datagram.headerBytes
        ))
    }
}
