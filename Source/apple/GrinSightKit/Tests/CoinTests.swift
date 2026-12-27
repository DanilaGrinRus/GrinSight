import XCTest
@testable import GrinSightKit

/// The owner's own choice of coins is sent as it stands, and what several made
/// one comes to is agreed to before anything is done.
final class CoinTests: XCTestCase {
    private static let outputs: JSONValue = ["standard_ready": true, "outputs": [
        ["commit": "b", "amount": "1500000000", "height": 5, "state": "spendable", "kept": false, "main_account": false],
        ["commit": "a", "amount": "500000000", "height": 6, "state": "spendable", "kept": true, "main_account": true],
        ["commit": "c", "amount": "1", "height": 7, "state": "a_state_of_tomorrow", "kept": false],
    ]]

    func testOnlyWhatCanBeSpentIsOffered() async throws {
        let host = FakeHost { _, _ in .result(Self.outputs) }
        let coins = try await Wallet(host: await connected(host)).coins()
        XCTAssertEqual(coins.list.map(\.canBeSpent), [true, true, false])
        XCTAssertEqual(coins.list.map(\.standard), [false, true, nil])
        XCTAssertTrue(coins.standardReady)
        XCTAssertEqual(Rules.sum(Array(coins.list.prefix(2))), "2.00")
    }

    func testTheCollectionIsHeldToThePlanThatWasShown() async throws {
        let plan: JSONValue = ["inputs": 2, "amount": "1980000000", "fee": "20000000"]
        let host = FakeHost { method, params in
            if method == "paycore.outputs.list" { return .result(Self.outputs) }
            return params["plan"].isTrue ? .result(plan) : .end
        }
        let wallet = Wallet(host: await connected(host))
        let coins = try await wallet.coins()
        let collection = try await wallet.planCollection(Array(coins.list.prefix(2)))
        XCTAssertEqual([collection.amountText, collection.feeText], ["1.98", "0.02"])
        let result = await wallet.collect(collection)
        XCTAssertEqual(result, .unknown, "a lost answer is not a refusal")
        XCTAssertEqual(host.params("paycore.outputs.collect"), [["inputs": ["a", "b"], "plan": true], ["inputs": ["a", "b"], "quote": plan]], "asked once")
        // that wallet has ended; one that answers with a plan for two when one is chosen
        let other = Wallet(host: await connected(FakeHost { _, _ in .result(plan) }))
        do {
            _ = try await other.planCollection(Array(coins.list.prefix(1)))
            XCTFail("the plan is for two")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("no_plan")) }
    }

    func testAMemoStaysInTheDecimals() {
        XCTAssertEqual(Rules.amount("10", memo: "722413"), "10.722413")
        XCTAssertTrue(Rules.isMemo("722413", of: "10.722413"))
        XCTAssertFalse(Rules.isMemo("722413", of: "10.7224130"))
    }

    func testATableHasPlainSums() throws {
        let file = try Rules.table([["Блок", "1\u{202f}000.00"]], sums: [1])
        // the mark once, then the text
        XCTAssertEqual([UInt8](file), [0xEF, 0xBB, 0xBF] + Array("\"Блок\";\"1000.00\"\r\n".utf8))
    }
}
