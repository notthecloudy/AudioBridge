import XCTest
@testable import AudioBridge

final class HandshakeTests: XCTestCase {
    func testHandshakeEstablishesFromVectors() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var clock: UInt64 = Vectors.t0
        var sent: [Data] = []
        var established: ABPSessionParameters?
        var establishedOffset: Int64?
        var failure: ABPHandshakeFailure?

        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { clock },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { parameters, _, estimator in
                established = parameters
                establishedOffset = estimator.offsetUS
            },
            onFailed: { failure = $0 }
        )

        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        XCTAssertEqual(handshake.state, .helloSent)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(Vectors.hexString(sent[0]), Vectors.helloHex)

        clock = Vectors.t3
        handshake.handle(datagram: Vectors.serverDatagram(Vectors.challengeHex),
                         receivedAtUS: Vectors.t3)
        XCTAssertEqual(handshake.state, .authSent)
        XCTAssertEqual(sent.count, 2)
        XCTAssertEqual(Vectors.hexString(sent[1]), Vectors.authHex)

        handshake.handle(datagram: Vectors.serverDatagram(Vectors.acceptPacketHex),
                         receivedAtUS: Vectors.t3)
        XCTAssertEqual(handshake.state, .established)
        XCTAssertNil(failure)
        XCTAssertEqual(established?.sessionID, Vectors.sessionID)
        XCTAssertEqual(established?.streamEpochServerUS, Vectors.streamEpoch)
        XCTAssertEqual(established?.serverSendTimeUS, Vectors.t2)
        XCTAssertEqual(established?.mode, 1)
        XCTAssertEqual(established?.frameMS, 20)
        XCTAssertEqual(established?.maxDatagram, 1152)
        XCTAssertEqual(established?.keepaliveMS, 5000)
        XCTAssertEqual(established?.expiryMS, 15000)
        XCTAssertEqual(established?.sessionLifetimeSeconds, 43200)
        XCTAssertTrue(established?.nackEnabled ?? false)
        XCTAssertTrue(established?.fecEnabled ?? false)
        XCTAssertFalse(established?.controlTLS ?? true)
        XCTAssertEqual(establishedOffset, -136)
    }

    func testChallengeNonceMismatchIsIgnored() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var sent: [Data] = []
        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { Vectors.t0 },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { _, _, _ in },
            onFailed: { _ in }
        )
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)

        var challenge = Vectors.hex(Vectors.challengeHex)
        challenge[16] ^= 0xFF // corrupt the echoed client nonce
        let datagram = ABPDatagram.parse(challenge, direction: .serverToClient)!
        handshake.handle(datagram: datagram, receivedAtUS: Vectors.t3)

        XCTAssertEqual(handshake.state, .helloSent)
        XCTAssertEqual(sent.count, 1)
    }

    func testErrorPacketFailsHandshake() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var sent: [Data] = []
        var failure: ABPHandshakeFailure?
        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { Vectors.t0 },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { _, _, _ in },
            onFailed: { failure = $0 }
        )
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)

        var payload = Data()
        payload.abpAppendUInt16BE(0x0004) // AUTH_FAILED
        payload.append(0)
        payload.append(1)
        payload.append(1)
        payload.append(Data(repeating: 0, count: 11)) // keep the datagram >= 32 B

        let header = ABPHeader(kind: .error, session: 0, seq: 0, timestamp: 0,
                               payloadLength: UInt16(payload.count))
        let datagram = ABPDatagram.parse(header.serialized() + payload,
                                         direction: .serverToClient)!
        handshake.handle(datagram: datagram, receivedAtUS: Vectors.t3)

        XCTAssertEqual(handshake.state, .failed)
        XCTAssertEqual(failure, .authFailed)
    }

    func testAcceptTagFailureDoesNotEstablish() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var sent: [Data] = []
        var failure: ABPHandshakeFailure?
        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { Vectors.t0 },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { _, _, _ in },
            onFailed: { failure = $0 }
        )
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        handshake.handle(datagram: Vectors.serverDatagram(Vectors.challengeHex),
                         receivedAtUS: Vectors.t3)

        var accept = Vectors.hex(Vectors.acceptPacketHex)
        accept[accept.count - 1] ^= 0x01
        let datagram = ABPDatagram.parse(accept, direction: .serverToClient)!
        handshake.handle(datagram: datagram, receivedAtUS: Vectors.t3)

        XCTAssertEqual(handshake.state, .failed)
        XCTAssertEqual(failure, .authFailed)
    }

    func testStartWhileHelloSentResendsHello() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var sent: [Data] = []
        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { Vectors.t0 },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { _, _, _ in },
            onFailed: { _ in }
        )
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        XCTAssertEqual(sent.count, 1)

        // Late duplicate `.ready` after the retransmit chain died.
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        XCTAssertEqual(handshake.state, .helloSent)
        XCTAssertEqual(sent.count, 2)
        XCTAssertEqual(ABPDatagram.parse(sent[1], direction: .clientToServer)?.header.kind, .hello)

        handshake.handle(datagram: Vectors.serverDatagram(Vectors.challengeHex),
                         receivedAtUS: Vectors.t3)
        XCTAssertEqual(handshake.state, .authSent)
    }

    func testStartWhileAuthSentIsIgnored() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var sent: [Data] = []
        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { Vectors.t0 },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { _, _, _ in },
            onFailed: { _ in }
        )
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        handshake.handle(datagram: Vectors.serverDatagram(Vectors.challengeHex),
                         receivedAtUS: Vectors.t3)
        XCTAssertEqual(sent.count, 2)

        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        XCTAssertEqual(handshake.state, .authSent)
        XCTAssertEqual(sent.count, 2)
    }

    func testStartAfterFailureRestarts() {
        let queue = DispatchQueue(label: "dev.audiobridge.tests.handshake")
        var sent: [Data] = []
        var failure: ABPHandshakeFailure?
        let handshake = ABPHandshake(
            queue: queue,
            send: { sent.append($0) },
            now: { Vectors.t0 },
            nonceGenerator: { Vectors.clientNonce },
            onEstablished: { _, _, _ in },
            onFailed: { failure = $0 }
        )
        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)

        var payload = Data()
        payload.abpAppendUInt16BE(0x0004) // AUTH_FAILED
        payload.append(0)
        payload.append(1)
        payload.append(1)
        payload.append(Data(repeating: 0, count: 11))
        let header = ABPHeader(kind: .error, session: 0, seq: 0, timestamp: 0,
                               payloadLength: UInt16(payload.count))
        let datagram = ABPDatagram.parse(header.serialized() + payload,
                                         direction: .serverToClient)!
        handshake.handle(datagram: datagram, receivedAtUS: Vectors.t3)
        XCTAssertEqual(handshake.state, .failed)
        XCTAssertEqual(failure, .authFailed)

        handshake.start(token: Vectors.token, name: "iPhone", mode: 1)
        XCTAssertEqual(handshake.state, .helloSent)
        handshake.handle(datagram: Vectors.serverDatagram(Vectors.challengeHex),
                         receivedAtUS: Vectors.t3)
        XCTAssertEqual(handshake.state, .authSent)
    }
}
