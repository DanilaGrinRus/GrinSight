import XCTest
@testable import GrinSightKit

/// The answers of the wallet as the screens get them. The fixtures are made by
/// hand: no address, name or sum in them belongs to anybody.
final class ModelTests: XCTestCase {
    func testMoneyIsReadAndWrittenByTheSharedRules() throws {
        XCTAssertEqual(try Rules.amount(typed: "12 345,5"), Rules.Amount(nano: "12345500000000", text: "12\u{202F}345.50"))
        XCTAssertThrowsError(try Rules.amount(typed: "1e3")) { XCTAssertEqual($0 as? RuleError, RuleError("characters")) }
        XCTAssertNil(Rules.amountText(1_500_000_000), "a number of JSON is not money")
        XCTAssertEqual(Rules.amountText("1"), "0.000000001")
        XCTAssertEqual(Rules.limited(typed: "0,1234567891"), "0,123456789")
    }

    func testTheHomeOfAWalletAtTheTip() throws {
        let home = Home(try Rules.call("view.home", try fixture("look")))
        XCTAssertEqual(home.network, .test)
        XCTAssertTrue(home.good && home.calm && home.ready && !home.searching)
        XCTAssertEqual(home.mark, "verified")
        XCTAssertEqual(home.balance?.spendableText, "7.50")
        XCTAssertEqual(home.balance?.reservedText, "2.00")
        XCTAssertNil(home.balance?.immatureText)
        // the same look without a word of the chain process is not ready
        var fields = try XCTUnwrap(try fixture("look").object)
        fields["checkpoint"] = nil
        let first = Home(try Rules.call("view.home", .object(fields)))
        XCTAssertFalse(first.good || first.ready)
        XCTAssertEqual(first.wait, "catch_up")
    }

    func testNoAnswerIsNotAZeroBalance() {
        let empty = Home((try? Rules.call("view.home", ["now": 1])) ?? .null)
        XCTAssertNil(empty.balance)
        XCTAssertFalse(empty.ready || empty.good)
        XCTAssertFalse(Home.empty.ready)
    }

    func testTheHistoryHasItsStatesAndActions() throws {
        let history = History(try Rules.call("view.history", ["history": try fixture("history"), "now": 1_800_000_000, "contacts": [["key": "k", "name": "Anna"]]]))
        let states = Dictionary(uniqueKeysWithValues: history.payments.map { ($0.id, $0.state) })
        XCTAssertEqual(states["s:a"], "awaits_owner")
        XCTAssertEqual(states["s:b"], "settled")
        XCTAssertEqual(states["s:c"], "unrecognised", "a state of a newer wallet is not a success")
        XCTAssertEqual(states["i:4"], "gaining")
        let first = try XCTUnwrap(history.payments.first { $0.id == "s:a" })
        XCTAssertTrue(first.underWay && first.actions.contains("confirm") && first.actions.contains("cancel"))
        XCTAssertEqual(first.name, "Anna")
        XCTAssertEqual(history.needs.map(\.code), ["confirm"])
        let unknown = try XCTUnwrap(history.payments.first { $0.id == "s:c" })
        XCTAssertEqual(unknown.tone, .open)
        XCTAssertTrue(unknown.actions.isEmpty)
        XCTAssertNil(unknown.way, "no steps for a state nobody knows")
        XCTAssertEqual(first.way?.steps.map(\.stand), [.done, .done, .yours, .ahead, .ahead])
        XCTAssertEqual(first.way?.note, "reserved_cancel")
    }

    func testAStepOfTomorrowHidesTheSteps() {
        XCTAssertNil(Payment.Way(["note": "", "steps": [["code": "sent", "stand": "done"], ["code": "x", "stand": "a stand of tomorrow"]]]))
        XCTAssertNil(Payment.Way(.null))
    }

    func testReceivingSaysTheTruth() throws {
        let part: (String) -> Part = { Part(["configured": true, "phase": .string($0)]) }
        let state: (String, Bool, String) -> Receiving.State = { way, torOff, phase in
            Receiving.of(connection: Connection(["way": .string(way)]), torOff: torOff, onion: part(phase), transport: part("ready"), hasKey: true, auto: nil).address
        }
        XCTAssertEqual(state("tor", false, "listening"), .ready)
        XCTAssertEqual(state("tor", false, "starting"), .connecting)
        XCTAssertEqual(state("tor", false, "failed"), .failed)
        XCTAssertEqual(state("tor", false, "a phase of tomorrow"), .unknown)
        XCTAssertEqual(state("direct", false, "failed"), .withoutTor, "a choice, not a fault")
        XCTAssertEqual(state("tor", true, "failed"), .withoutTor)
        XCTAssertEqual(state("pending", false, "none"), .notChosen)
    }

    func testAPastedTextIsTold() {
        let pack = "BEGINSLATEPACK. abc. ENDSLATEPACK."
        XCTAssertEqual(Rules.recognise("for you: \(pack) bye").text, pack)
        XCTAssertEqual(Rules.recognise(pack).kind, .payment)
        XCTAssertEqual(Rules.recognise("hello").kind, .nothing)
        XCTAssertEqual(Rules.clean("An\u{202E}na", as: .name).text, "Anna")
        XCTAssertTrue(Rules.clean("An\u{202E}na", as: .name).suspicious)
    }
}
