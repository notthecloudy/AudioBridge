import Foundation
@testable import AudioBridge

/// Hardcoded ABP/1 §7 conformance vectors.
enum Vectors {
    static let tokenHex = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"
    static let token = try! ABPToken(hex: tokenHex).bytes
    static let clientNonce = hex("0102030405060708090a0b0c0d0e0f10")
    static let serverNonce = hex("a0a1a2a3a4a5a6a7a8a9aaabacadaeaf")
    static let handshakeID: UInt32 = 0x11223344
    static let sessionID: UInt32 = 0x55667788

    static let t0: UInt64 = 1_000_000
    static let t1: UInt64 = 1_000_352
    static let t2: UInt64 = 1_000_376
    static let t3: UInt64 = 1_001_000
    static let streamEpoch: UInt64 = 983_040

    static let authHMACHex = "15809b0d4e251be8d77cbfb2a86ea331bdb28395c3d02946a1f7284efe9f17f7"
    static let prkHex = "09c237a46f94c0139e94a34ca642f239d5e2694a9c63fcf6d39e13257f29b1aa"
    static let kAudioHex = "939d797fe7097767d045df1cc0646947a1568ee8c1d3751580f7c2882ec27ddb"
    static let kCtrlC2SHex = "e62fdb35ff6b4fa712cac799f261eaaf40a3594b11cc775b00c685203f879dd7"
    static let kCtrlS2CHex = "2d31bfe619c19ea977eecd30f9d13c49393d3bede178fe13db417a4b9af6307e"

    static let helloHex = "ab5001100000000000000000000000230102030405060708090a0b0c0d0e0f1000000000000f424001010103066950686f6e65"
    static let challengeHex = "ab5001111122334400000000000000440102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf00000000000f424000000000000f43a000000000000f43b800000000000f000001011407"
    static let authHex = "ab5001121122334400000000000000480102030405060708090a0b0c0d0e0f10a0a1a2a3a4a5a6a7a8a9aaabacadaeaf15809b0d4e251be8d77cbfb2a86ea331bdb28395c3d02946a1f7284efe9f17f700000000000f4628"

    static let acceptHeaderHex = "ab500113556677880000000000010020"
    static let acceptPlaintextHex = "5566778800000000000f000000000000000f43b80114048013883a980000a8c0"
    static let acceptPacketHex = "ab50011355667788000000000001002005b79114178a35105683924c5099a7228cdb0d2774b6b83e56a67fd2ea303a1cc0501483274f21ece0db1ecbab3a670a"

    static let audio1HeaderHex = "ab500101556677880001000001e00014"
    static let audio1PlaintextHex = "f8fffe000102030405060708090a0b0c0d0e0f10"
    static let audio1PacketHex = "ab500101556677880001000001e0001424383fbfca385c42e1cfeabf6de0ac0f46b5c67235bbf68ae1ba3c7f29925a0b28cb72b8"
    static let audio2PacketHex = "ab500101556677880002000003c000140ccb595c560fc932fe935eb4cf783d7eb41b3de1550d19a3a77ab5e0f5a4256d2c8a92ff"

    static let keepaliveHeaderHex = "ab50012055667788000000000001000c"
    static let keepalivePlaintextHex = "00000000000f440000000000"
    static let keepalivePacketHex = "ab50012055667788000000000001000c4dd97f75fd05b62366a1600e67cd71eea4487b2b936e8bcefadedd43"

    static let ackHeaderHex = "ab500121556677880000000000020018"
    static let ackPlaintextHex = "00000000000f440000000000000f461400000000000f462c"
    static let ackPacketHex = "ab5001215566778800000000000200180d743ffa3eb44888282a38ecd81df47a9808bc3067d560fc95788a5d66243666b2303c85eba2e8f3"

    static let nackHeaderHex = "ab500123556677880000000000020007"
    static let nackPlaintextHex = "03000400050009"
    static let nackPacketHex = "ab500123556677880000000000020007d5bd7c63530deb4756db2c3f3862b9bc3037d8c371fce1"

    static let keys = ABPKeys.derive(token: token, clientNonce: clientNonce,
                                     serverNonce: serverNonce)

    static func hex(_ string: String) -> Data {
        var data = Data(capacity: string.count / 2)
        var index = string.startIndex
        while index < string.endIndex {
            let next = string.index(index, offsetBy: 2)
            data.append(UInt8(string[index..<next], radix: 16)!)
            index = next
        }
        return data
    }

    static func hexString(_ data: Data) -> String {
        data.map { String(format: "%02x", $0) }.joined()
    }

    static func serverDatagram(_ hexString: String) -> ABPDatagram {
        ABPDatagram.parse(hex(hexString), direction: .serverToClient)!
    }

    static func clientDatagram(_ hexString: String) -> ABPDatagram {
        ABPDatagram.parse(hex(hexString), direction: .clientToServer)!
    }
}
