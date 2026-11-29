import XCTest
@testable import AudioBridge

final class HeaderValidationTests: XCTestCase {
    func testHeaderRejectsShortInput() {
        XCTAssertNil(ABPHeader.parse([]))
        XCTAssertNil(ABPHeader.parse([UInt8](repeating: 0, count: 15)))
    }

    func testHeaderRejectsBadMagicVersionKind() {
        var valid = [UInt8](Vectors.hex(Vectors.acceptPacketHex))

        var badMagic = valid
        badMagic[0] = 0x00
        XCTAssertNil(ABPHeader.parse(badMagic))

        var badVersion = valid
        badVersion[2] = 2
        XCTAssertNil(ABPHeader.parse(badVersion))

        var unknownKind = valid
        unknownKind[3] = 0x02
        XCTAssertNil(ABPHeader.parse(unknownKind))

        var reservedKind = valid
        reservedKind[3] = 0x2F
        XCTAssertNil(ABPHeader.parse(reservedKind))
    }

    func testHeaderRejectsOversizedPayloadLength() {
        var bytes = [UInt8](repeating: 0, count: 16)
        bytes[0] = 0xAB
        bytes[1] = 0x50
        bytes[2] = 1
        bytes[3] = ABPKind.audio.rawValue
        bytes[14] = 0x04
        bytes[15] = 0x61 // 1121
        XCTAssertNil(ABPHeader.parse(bytes))
    }

    func testDatagramLengthBounds() {
        XCTAssertNil(ABPDatagram.parse(Data(repeating: 0, count: 31),
                                       direction: .serverToClient))
        XCTAssertNil(ABPDatagram.parse(Data(repeating: 0, count: 1153),
                                       direction: .serverToClient))
    }

    func testDatagramRejectsWrongDirection() {
        XCTAssertNil(ABPDatagram.parse(Vectors.hex(Vectors.audio1PacketHex),
                                       direction: .clientToServer))
        XCTAssertNil(ABPDatagram.parse(Vectors.hex(Vectors.helloHex),
                                       direction: .serverToClient))
    }

    func testDatagramRejectsLengthMismatch() {
        var audio = Vectors.hex(Vectors.audio1PacketHex)
        audio.append(0x00)
        XCTAssertNil(ABPDatagram.parse(audio, direction: .serverToClient))

        var challenge = Vectors.hex(Vectors.challengeHex)
        challenge.append(0x00)
        XCTAssertNil(ABPDatagram.parse(challenge, direction: .serverToClient))

        var accept = Vectors.hex(Vectors.acceptPacketHex)
        accept[15] = 0x21 // header says 33, datagram still 32 + 32
        XCTAssertNil(ABPDatagram.parse(accept, direction: .serverToClient))
    }

    func testDatagramRejectsKindSpecificPayloadRange() {
        let header = ABPHeader(kind: .accept, session: 1, seq: 0, timestamp: 1,
                               payloadLength: 31)
        let packet = header.serialized() + Data(repeating: 0, count: 31 + 16)
        XCTAssertNil(ABPDatagram.parse(packet, direction: .serverToClient))

        let emptyAudio = ABPHeader(kind: .audio, session: 1, seq: 1, timestamp: 0,
                                   payloadLength: 0)
        let audioPacket = emptyAudio.serialized() + Data(repeating: 0, count: 16)
        XCTAssertNil(ABPDatagram.parse(audioPacket, direction: .serverToClient))
    }

    func testDatagramRejectsTrailingAndTruncatedTag() {
        var accept = Vectors.hex(Vectors.acceptPacketHex)
        accept.removeLast()
        XCTAssertNil(ABPDatagram.parse(accept, direction: .serverToClient))
    }

    func testKeepaliveAckPayloadLength() {
        var ack = Vectors.hex(Vectors.ackPacketHex)
        ack[15] = 23 // 23 != 24
        XCTAssertNil(ABPDatagram.parse(ack, direction: .serverToClient))
    }
}
