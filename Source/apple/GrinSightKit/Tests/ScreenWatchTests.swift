import XCTest
@testable import GrinSightKit

/// The rule of the phone window (`mobile_visibility.rs` for the Slint one).
final class ScreenWatchTests: XCTestCase {
    func testOverlappingNewsLockAndRetryOnlyOnce() {
        var watch = ScreenWatch()
        XCTAssertEqual(watch.becameActive(), .nothing, "the start of the program")
        // a window of the system lay over the program: it never was in the background
        XCTAssertEqual(watch.becameActive(), .nothing)
        XCTAssertEqual(watch.wentToBackground(), .left)
        XCTAssertEqual(watch.wentToBackground(), .nothing, "the program after its scene")
        XCTAssertEqual(watch.becameActive(), .returned)
        XCTAssertEqual(watch.becameActive(), .nothing)
        XCTAssertEqual(watch.wentToBackground(), .left)
    }

    func testAWalletThatStaysOpenIsNotTakenForAShutWindow() async throws {
        for (profile, held) in [("locked", true), ("none", true), ("unlocked", false)] {
            let host = FakeHost { _, _ in .result(["profile": .string(profile)]) }
            let wallet = Wallet(host: await connected(host))
            var error: HostError?
            do { try await wallet.leaveScreen() } catch let refused { error = refused as? HostError }
            XCTAssertEqual(error, held ? nil : HostError.gone, profile)
            XCTAssertEqual(host.asked, ["host.window.suspend"])
        }
    }
}
