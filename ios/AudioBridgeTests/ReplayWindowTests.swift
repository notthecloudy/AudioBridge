import XCTest
@testable import AudioBridge

final class ReplayWindowTests: XCTestCase {
    func testSection75Vector() {
        var window = ABPReplayWindow(initialValue: 100)
        XCTAssertEqual(window.highest, 100)
        XCTAssertEqual(window.seen, 0x1)

        XCTAssertTrue(window.accept(101))
        XCTAssertEqual(window.seen, 0x3)

        XCTAssertTrue(window.accept(103))
        XCTAssertEqual(window.seen, 0xD)

        XCTAssertTrue(window.accept(102))
        XCTAssertEqual(window.seen, 0xF)

        XCTAssertFalse(window.accept(102), "duplicate must be rejected")

        XCTAssertTrue(window.accept(50), "53 back is inside the 64-packet window")
        // §7.5 prints 0x200000000000000F, but 103 − 50 = 53, so the §3.5
        // algorithm sets bit 53: 0x002000000000000F. The printed value would
        // require 61 back (value 42), so it is a doc typo; the algorithm wins.
        XCTAssertEqual(window.seen, 0x0020_0000_0000_000F)
        XCTAssertEqual(window.highest, 103)
    }

    func testOlderThanWindowRejected() {
        var window = ABPReplayWindow(initialValue: 200)
        XCTAssertFalse(window.accept(136)) // 64 back
        XCTAssertFalse(window.accept(100))
    }

    func testJumpAtLeast64ResetsBitmap() {
        var window = ABPReplayWindow(initialValue: 10)
        XCTAssertTrue(window.accept(20))
        XCTAssertEqual(window.seen, 0x401) // bit 10 plus the new highest bit
        XCTAssertTrue(window.accept(84))
        XCTAssertEqual(window.seen, 0x1)
        XCTAssertEqual(window.highest, 84)
        XCTAssertFalse(window.accept(20), "the old bitmap is gone")
    }

    func testSerialWrap() {
        var window = ABPReplayWindow(initialValue: 0xFFFF_FFF0)
        XCTAssertTrue(window.accept(0x0000_0005))
        XCTAssertEqual(window.highest, 0x0000_0005)
        XCTAssertTrue(window.accept(0xFFFF_FFF1))
        XCTAssertFalse(window.accept(0xFFFF_FFF1))
    }

    func testAmbiguousHalfRangeDoesNotTrap() {
        var window = ABPReplayWindow(initialValue: 0)
        XCTAssertFalse(window.accept(0x8000_0000))
        XCTAssertTrue(window.accept(1))
    }
}
