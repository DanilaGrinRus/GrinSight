import XCTest
@testable import GrinSightKit

/// The till, deals and payouts: "paid" is read from the wallet's history, and
/// taking payments by itself needs the password.
final class SaleTests: XCTestCase {
    private static let raw: JSONValue = [
        "tip_height": 100, "k_conf": 10, "at_tip": true, "sends": [["op": "o", "amount": "5000000000", "fee": "1", "state": "finalized", "made": 90]], "found": [],
        "incoming": [["slate_id": "s", "amount": "5000000000", "status": "confirmed", "kernel_height": 90]],
    ]
    private var history: History { History(.null, raw: Self.raw) }

    private static func order(_ slate: JSONValue) -> JSONValue {
        ["id": "a", "number": 1, "amount": "5000000000", "asked": "5000000000", "comment": "x", "at": 1, "slate_id": slate, "cancelled": false]
    }

    func testAnOrderIsPaidByTheChain() async throws {
        let host = FakeHost { _, params in
            .result(params["before"].isNull ? ["orders": [Self.order("s")], "next": 1] : ["orders": [Self.order(.null)], "next": .null])
        }
        let read = try await Wallet(host: await connected(host)).orders(history: history, waiting: [["id": 7, "amount": "5000000000"]])
        XCTAssertEqual(read.orders.map(\.standing.code), ["paid", "open"])
        XCTAssertEqual(read.orders.map(\.ask), [nil, 7])
        XCTAssertFalse(read.strange)
    }

    func testTakingByItselfNeedsThePassword() async throws {
        let host = FakeHost { _, _ in .result([:]) }
        let wallet = Wallet(host: await connected(host))
        try await wallet.tillByItself(password: SecretBytes("p"))
        try await wallet.payoutsByThemselves(least: try Rules.least(typed: "50"), password: SecretBytes("p"))
        try await wallet.endTillByItself()
        XCTAssertEqual(host.params("host.till.auto"), [["on": true, "password": "p"], ["on": false]])
        XCTAssertEqual(host.params("host.miner.payouts"), [["on": true, "min_amount": "50000000000", "password": "p"]])
        XCTAssertThrowsError(try Rules.least(typed: "0.5"))
    }

    func testADealOffersOnlyItsOwnSum() async throws {
        let host = FakeHost { _, _ in
            .result(["deals": [["id": "d", "number": 1, "listing": "l", "thread": "t", "title": "Bike", "terms": "", "amount": "5000000000", "pays": true, "at": 1,
                                "payment": .null, "closed": false]], "next": .null, "sold": ["l"], "draft": .null, "searches": []])
        }
        let book = try await Wallet(host: await connected(host)).deals(history: history)
        XCTAssertEqual(book.deals.first?.offers.map(\.id), ["o"])
        XCTAssertEqual(book.sold, ["l"])
        XCTAssertNil(book.draft)
    }

    func testARequestInAConversationIsACard() async throws {
        let link = "grinsight:ask?v=1&id=aaaaaaaaaaaaaaaa&a=2500000000"
        let answer = "grinsight:ask-answer?v=1&id=aaaaaaaaaaaaaaaa&s=declined"
        let host = FakeHost { _, _ in
            .result(["messages": [["id": "1", "dir": "in", "at": 5, "text": .string(link)], ["id": "2", "dir": "out", "at": 6, "text": .string(answer)]]])
        }
        let contact = try XCTUnwrap(Contact(["key": "k"]))
        let read = try await Wallet(host: await connected(host)).messages(with: contact, history: history)
        XCTAssertEqual(read.map(\.ask?.stand), ["declined"])
        XCTAssertEqual(read.first?.ask?.exact, "2.5")
    }
}
