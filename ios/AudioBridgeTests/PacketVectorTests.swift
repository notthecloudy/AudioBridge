import XCTest
@testable import AudioBridge

final class PacketVectorTests: XCTestCase {
    func testHelloBuild() {
        var payload = Data()
        payload.append(Vectors.clientNonce)
        payload.abpAppendUInt64BE(Vectors.t0)
        payload.append(1)
        payload.append(1)
        payload.append(1)
        payload.append(3)
        payload.append(6)
        payload.append(contentsOf: Array("iPhone".utf8))

        let header = ABPHeader(kind: .hello, session: 0, seq: 0, timestamp: 0,
                               payloadLength: UInt16(payload.count))
        XCTAssertEqual(Vectors.hexString(header.serialized() + payload),
                       Vectors.helloHex)
    }

    func testChallengeBuild() {
        var payload = Data()
        payload.append(Vectors.clientNonce)
        payload.append(Vectors.serverNonce)
        payload.abpAppendUInt64BE(Vectors.t0)
        payload.abpAppendUInt64BE(Vectors.t1)
        payload.abpAppendUInt64BE(Vectors.t2)
        payload.abpAppendUInt64BE(Vectors.streamEpoch)
        payload.append(1)
        payload.append(1)
        payload.append(20)
        payload.append(7)

        let header = ABPHeader(kind: .challenge, session: Vectors.handshakeID,
                               seq: 0, timestamp: 0,
                               payloadLength: UInt16(payload.count))
        XCTAssertEqual(Vectors.hexString(header.serialized() + payload),
                       Vectors.challengeHex)
    }

    func testAuthBuild() {
        let hmac = ABPCrypto.authHMAC(token: Vectors.token,
                                      clientNonce: Vectors.clientNonce,
                                      serverNonce: Vectors.serverNonce)
        var payload = Data()
        payload.append(Vectors.clientNonce)
        payload.append(Vectors.serverNonce)
        payload.append(hmac)
        payload.abpAppendUInt64BE(Vectors.t3)

        let header = ABPHeader(kind: .auth, session: Vectors.handshakeID,
                               seq: 0, timestamp: 0,
                               payloadLength: UInt16(payload.count))
        XCTAssertEqual(Vectors.hexString(header.serialized() + payload),
                       Vectors.authHex)
    }

    func testAcceptDecryptAndReencrypt() throws {
        let datagram = Vectors.serverDatagram(Vectors.acceptPacketHex)
        XCTAssertEqual(datagram.header.kind, .accept)
        XCTAssertEqual(datagram.header.session, Vectors.sessionID)
        XCTAssertEqual(datagram.header.seq, 0)
        XCTAssertEqual(datagram.header.timestamp, 1)
        XCTAssertEqual(datagram.header.payloadLength, 32)

        let plaintext = try ABPCrypto.open(
            key: Vectors.keys.controlServerToClient,
            seq: 0,
            timestamp: 1,
            ciphertextAndTag: datagram.payload,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(plaintext), Vectors.acceptPlaintextHex)

        let bytes = [UInt8](plaintext)
        XCTAssertEqual(abpReadUInt32BE(bytes, 0), Vectors.sessionID)
        XCTAssertEqual(abpReadUInt64BE(bytes, 4), Vectors.streamEpoch)
        XCTAssertEqual(abpReadUInt64BE(bytes, 12), Vectors.t2)
        XCTAssertEqual(bytes[20], 1)
        XCTAssertEqual(bytes[21], 20)
        XCTAssertEqual(abpReadUInt16BE(bytes, 22), 1152)
        XCTAssertEqual(abpReadUInt16BE(bytes, 24), 5000)
        XCTAssertEqual(abpReadUInt16BE(bytes, 26), 15000)
        XCTAssertEqual(abpReadUInt32BE(bytes, 28), 43200)

        let resealed = try ABPCrypto.seal(
            key: Vectors.keys.controlServerToClient,
            seq: 0,
            timestamp: 1,
            plaintext: plaintext,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(datagram.headerBytes + resealed),
                       Vectors.acceptPacketHex)
    }

    func testAudioVectors() throws {
        let first = Vectors.serverDatagram(Vectors.audio1PacketHex)
        XCTAssertEqual(first.header.kind, .audio)
        XCTAssertEqual(first.header.session, Vectors.sessionID)
        XCTAssertEqual(first.header.seq, 1)
        XCTAssertEqual(first.header.timestamp, 480)
        XCTAssertEqual(first.header.payloadLength, 20)

        let firstPlaintext = try ABPCrypto.open(
            key: Vectors.keys.audio,
            seq: first.header.seq,
            timestamp: first.header.timestamp,
            ciphertextAndTag: first.payload,
            aad: first.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(firstPlaintext), Vectors.audio1PlaintextHex)

        let firstResealed = try ABPCrypto.seal(
            key: Vectors.keys.audio,
            seq: first.header.seq,
            timestamp: first.header.timestamp,
            plaintext: firstPlaintext,
            aad: first.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(first.headerBytes + firstResealed),
                       Vectors.audio1PacketHex)

        let second = Vectors.serverDatagram(Vectors.audio2PacketHex)
        XCTAssertEqual(second.header.seq, 2)
        XCTAssertEqual(second.header.timestamp, 960)
        let secondPlaintext = try ABPCrypto.open(
            key: Vectors.keys.audio,
            seq: second.header.seq,
            timestamp: second.header.timestamp,
            ciphertextAndTag: second.payload,
            aad: second.headerBytes
        )
        XCTAssertEqual(secondPlaintext.count, 20)
        let secondResealed = try ABPCrypto.seal(
            key: Vectors.keys.audio,
            seq: second.header.seq,
            timestamp: second.header.timestamp,
            plaintext: secondPlaintext,
            aad: second.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(second.headerBytes + secondResealed),
                       Vectors.audio2PacketHex)
    }

    func testKeepaliveVector() throws {
        let datagram = Vectors.clientDatagram(Vectors.keepalivePacketHex)
        XCTAssertEqual(datagram.header.kind, .keepalive)
        XCTAssertEqual(datagram.header.timestamp, 1)
        let plaintext = try ABPCrypto.open(
            key: Vectors.keys.controlClientToServer,
            seq: 0,
            timestamp: 1,
            ciphertextAndTag: datagram.payload,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(plaintext), Vectors.keepalivePlaintextHex)
        let resealed = try ABPCrypto.seal(
            key: Vectors.keys.controlClientToServer,
            seq: 0,
            timestamp: 1,
            plaintext: plaintext,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(datagram.headerBytes + resealed),
                       Vectors.keepalivePacketHex)
    }

    func testKeepaliveAckVector() throws {
        let datagram = Vectors.serverDatagram(Vectors.ackPacketHex)
        XCTAssertEqual(datagram.header.kind, .keepaliveAck)
        XCTAssertEqual(datagram.header.timestamp, 2)
        let plaintext = try ABPCrypto.open(
            key: Vectors.keys.controlServerToClient,
            seq: 0,
            timestamp: 2,
            ciphertextAndTag: datagram.payload,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(plaintext), Vectors.ackPlaintextHex)
        let resealed = try ABPCrypto.seal(
            key: Vectors.keys.controlServerToClient,
            seq: 0,
            timestamp: 2,
            plaintext: plaintext,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(datagram.headerBytes + resealed),
                       Vectors.ackPacketHex)
    }

    func testNackVector() throws {
        let datagram = Vectors.clientDatagram(Vectors.nackPacketHex)
        XCTAssertEqual(datagram.header.kind, .nack)
        XCTAssertEqual(datagram.header.timestamp, 2)
        let plaintext = try ABPCrypto.open(
            key: Vectors.keys.controlClientToServer,
            seq: 0,
            timestamp: 2,
            ciphertextAndTag: datagram.payload,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(plaintext), Vectors.nackPlaintextHex)
        let resealed = try ABPCrypto.seal(
            key: Vectors.keys.controlClientToServer,
            seq: 0,
            timestamp: 2,
            plaintext: plaintext,
            aad: datagram.headerBytes
        )
        XCTAssertEqual(Vectors.hexString(datagram.headerBytes + resealed),
                       Vectors.nackPacketHex)
    }

    func testHeaderRoundTripsForEveryVector() {
        let server: [String] = [
            Vectors.challengeHex, Vectors.acceptPacketHex,
            Vectors.audio1PacketHex, Vectors.audio2PacketHex,
            Vectors.ackPacketHex
        ]
        for hex in server {
            guard let datagram = ABPDatagram.parse(Vectors.hex(hex),
                                                   direction: .serverToClient) else {
                XCTFail("failed to parse \(hex.prefix(16))")
                continue
            }
            XCTAssertEqual(Vectors.hexString(datagram.header.serialized()),
                           String(hex.prefix(32)))
        }

        let client: [String] = [
            Vectors.helloHex, Vectors.authHex,
            Vectors.keepalivePacketHex, Vectors.nackPacketHex
        ]
        for hex in client {
            guard let datagram = ABPDatagram.parse(Vectors.hex(hex),
                                                   direction: .clientToServer) else {
                XCTFail("failed to parse \(hex.prefix(16))")
                continue
            }
            XCTAssertEqual(Vectors.hexString(datagram.header.serialized()),
                           String(hex.prefix(32)))
        }
    }
}
