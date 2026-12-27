import XCTest
@testable import GrinSightKit

/// The line of plain words and the saved theme: read by the rules of the Slint window.
final class CommandTests: XCTestCase {
    func testALineOpensAWindowAndSendsNothing() {
        XCTAssertEqual(Rules.command("pay Anna 1.5", names: ["Bob", "Anna"]), Rules.Command(place: "send", contact: 1, amount: "1.5"))
        XCTAssertEqual(Rules.command("invoice 3", names: [])?.place, "invoice")
        XCTAssertNil(Rules.command("hello", names: []))
        XCTAssertEqual(Rules.named("Anna", names: ["Bob", "Anna"]), 1)
        XCTAssertEqual(Rules.places("Kasse", titles: ["till": "Kasse"]), ["till"])
    }

    func testTheSavedThemeIsKept() {
        XCTAssertEqual(Rules.theme(["tint": "honey", "look": "ice"]), "honey")
        XCTAssertEqual(Rules.theme(["look": "ice"]), "forest")
        XCTAssertEqual(Rules.theme([:]), "aurora")
    }
}
