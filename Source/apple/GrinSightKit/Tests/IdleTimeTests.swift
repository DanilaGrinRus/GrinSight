import XCTest
@testable import GrinSightKit

final class IdleTimeTests: XCTestCase {
    func testTheWindowIsLockedAfterItsTimeAndALatePressDoesNotStopThat() {
        let start = ContinuousClock.now
        let after = { (seconds: Int) in start.advanced(by: .seconds(seconds)) }
        var idle = IdleTime(now: start)
        XCTAssertFalse(idle.isOver(5, now: after(299)))
        XCTAssertTrue(idle.isOver(5, now: after(300)))
        // a press in time starts the count anew
        XCTAssertTrue(idle.used(5, now: after(299)))
        XCTAssertFalse(idle.isOver(5, now: after(598)))
        XCTAssertTrue(idle.isOver(5, now: after(599)))
        // one after a long sleep neither passes nor keeps the wallet open
        XCTAssertFalse(idle.used(5, now: after(9_000)))
        XCTAssertTrue(idle.isOver(5, now: after(9_000)))
        idle.restart(now: after(9_000))
        XCTAssertFalse(idle.isOver(5, now: after(9_001)))
    }

    func testNothingIsLockedWhenItIsSwitchedOffOrNoWalletIsOpen() {
        let start = ContinuousClock.now
        var idle = IdleTime(now: start)
        for minutes in [nil, 0] as [Int?] {
            XCTAssertFalse(idle.isOver(minutes, now: start.advanced(by: .seconds(1_000_000))))
            XCTAssertTrue(idle.used(minutes, now: start.advanced(by: .seconds(1_000_000))))
        }
    }
}
