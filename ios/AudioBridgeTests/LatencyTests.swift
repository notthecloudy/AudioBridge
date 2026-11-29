import XCTest
@testable import AudioBridge

final class LatencyTests: XCTestCase {
    func testSection74OffsetMath() {
        XCTAssertEqual(ABPTimeMapping.offsetUS(t0: Vectors.t0, t1: Vectors.t1,
                                               t2: Vectors.t2, t3: Vectors.t3),
                       -136)

        let captureServer = ABPTimeMapping.captureServerUS(
            epochServerUS: Vectors.streamEpoch, tsExt: 480)
        XCTAssertEqual(captureServer, 993_040)

        let captureClient = ABPTimeMapping.captureClientUS(
            epochServerUS: Vectors.streamEpoch, tsExt: 480, offsetUS: -136)
        XCTAssertEqual(captureClient, 993_176)

        let oneWay = ABPTimeMapping.oneWayUS(receivedAtUS: 1_001_000,
                                             captureClientUS: captureClient)
        XCTAssertEqual(oneWay, 7_824)
    }

    func testOffsetRejectsSlowServerProcessing() {
        XCTAssertNil(ABPTimeMapping.offsetUS(t0: 0, t1: 0, t2: 100_000, t3: 200_000))
    }

    func testOffsetRejectsLongRTT() {
        // RTT = (600_000 - 0) - (1_000 - 0) = 599_000 µs.
        XCTAssertNil(ABPTimeMapping.offsetUS(t0: 0, t1: 1_000, t2: 2_000, t3: 600_000))
    }

    func testOffsetRejectsInconsistentOrdering() {
        XCTAssertNil(ABPTimeMapping.offsetUS(t0: 10, t1: 5, t2: 4, t3: 20))
        XCTAssertNil(ABPTimeMapping.offsetUS(t0: 20, t1: 25, t2: 30, t3: 10))
    }

    func testEstimatorKeepsMinimumRTT() {
        var estimator = ABPOffsetEstimator()
        XCTAssertTrue(estimator.add(t0: 0, t1: 1_000, t2: 1_010, t3: 2_000))
        XCTAssertEqual(estimator.offsetUS, 5)
        XCTAssertEqual(estimator.bestRTTUS, 1_990)

        XCTAssertTrue(estimator.add(t0: 0, t1: 500, t2: 505, t3: 1_000))
        XCTAssertEqual(estimator.offsetUS, 2) // lower RTT wins

        XCTAssertTrue(estimator.add(t0: 0, t1: 900, t2: 910, t3: 5_000))
        XCTAssertEqual(estimator.offsetUS, 2)
    }

    func testEstimatorRetainsSixSamples() {
        var estimator = ABPOffsetEstimator()
        for index in 0..<10 {
            XCTAssertTrue(estimator.add(t0: UInt64(index) * 1_000,
                                        t1: UInt64(index) * 1_000 + 100,
                                        t2: UInt64(index) * 1_000 + 110,
                                        t3: UInt64(index) * 1_000 + 500))
        }
        XCTAssertEqual(estimator.samples.count, 6)
    }

    func testLatencyTrackerPercentiles() {
        let tracker = ABPLatencyTracker()
        for _ in 0..<90 {
            tracker.record(oneWayUS: 10_000)
        }
        for _ in 0..<10 {
            tracker.record(oneWayUS: 100_000)
        }
        let stats = tracker.stats()
        XCTAssertEqual(stats.sampleCount, 100)
        XCTAssertEqual(stats.p50MS, 10, accuracy: 0.001)
        XCTAssertEqual(stats.p95MS, 100, accuracy: 0.001)
    }

    func testLatencyTrackerCapsAt600AndClampsNegative() {
        let tracker = ABPLatencyTracker()
        tracker.record(oneWayUS: -5_000)
        XCTAssertEqual(tracker.stats().p50MS, 0)
        for index in 0..<700 {
            tracker.record(oneWayUS: Int64(index + 1) * 1_000)
        }
        XCTAssertEqual(tracker.stats().sampleCount, 600)
    }

    func testLatencyTrackerEmpty() {
        let tracker = ABPLatencyTracker()
        XCTAssertEqual(tracker.stats(), .empty)
    }
}
