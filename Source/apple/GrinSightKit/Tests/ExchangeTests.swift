import XCTest
@testable import GrinSightKit

/// What this window makes of the exchange: a lost answer is neither a yes nor
/// a no, and only what was read is confirmed.
final class ExchangeTests: XCTestCase {
    private static let now = Date(timeIntervalSince1970: 1_800_000_000)

    private static let status: [String: JSONValue] = [
        "available": true, "enabled": true, "phase": "ready", "route": "tor", "signed_in": true,
        "actions": ["order": true, "confirm_order": true, "confirm_deposit": true],
        "order": ["draft_id": "draft", "market": "GRIN-BTC", "side": "buy", "price": "0.0000003", "qty": "10", "total": "0.000003", "needs": ["asset": "BTC", "amount": "0.000003"]],
    ]

    private func read(_ more: [String: JSONValue]) async throws -> Exchange {
        let status = JSONValue.object(Self.status.merging(more) { _, new in new })
        let host = FakeHost { _, _ in .result(status) }
        return try await Wallet(host: await connected(host)).exchange(market: "GRIN-BTC", query: nil, now: Self.now)
    }

    func testALostOrderIsUnknownAndItsTermsAreShown() async throws {
        let seen = try await read(["placed": ["state": "unknown"], "order_close": ["market": "GRIN-BTC", "side": "sell", "price": "1", "qty": "2", "check": nil, "wait": 30]])
        XCTAssertEqual(seen.placed?.state, "unknown")
        XCTAssertEqual(seen.lost?.step, "wait")
        XCTAssertEqual(seen.lost?.wait, 30)
        let tomorrow = try await read(["placed": ["state": "a_state_of_tomorrow"], "operation": ["kind": "deposit", "stage": "a_stage_of_tomorrow", "amount": "5"]])
        XCTAssertEqual(tomorrow.placed?.state, "unknown")
        XCTAssertEqual(tomorrow.operation?.state, "unknown")
        XCTAssertNil(tomorrow.operation?.review)
    }

    func testTheOrderThatWasReadIsConfirmedOnce() async throws {
        let status = JSONValue.object(Self.status)
        let host = FakeHost { method, _ in method == "host.exchange.order_confirm" ? .end : .result(status) }
        let wallet = Wallet(host: await connected(host))
        let seen = try await wallet.exchange(market: "", query: nil, now: Self.now)
        let draft = try XCTUnwrap(seen.draft)
        XCTAssertEqual([draft.price, draft.qty, draft.total, draft.needs], ["0.0000003", "10", "0.000003", "0.000003 BTC"])
        let lost = await failure { try await wallet.confirmOrder(draft) }
        XCTAssertEqual(lost, .gone)
        XCTAssertEqual(host.params("host.exchange.order_confirm"), [["draft_id": "draft"]], "neither changed nor repeated")
    }

    func testAWithdrawalOverTorIsOrderedOnceWithItsCode() async throws {
        let address = "grin1" + String(repeating: "q", count: 58)
        let draft: [String: JSONValue] = ["draft_id": .string(String(repeating: "ab", count: 16)), "amount": "5000", "address": .string(address), "own": true, "ready": true, "fee": "15.02", "receive": "4984.98"]
        let status = JSONValue.object(Self.status.merging(["by_tor": ["draft": .object(draft), "list": []]]) { _, new in new })
        let host = FakeHost { method, _ in method == "host.exchange.tor_withdraw_confirm" ? .end : .result(status) }
        let wallet = Wallet(host: await connected(host))
        let seen = try await wallet.exchange(market: "", query: nil, now: Self.now)
        let agreed = try XCTUnwrap(seen.torDraft)
        XCTAssertTrue(agreed.ready)
        XCTAssertEqual([agreed.receive, agreed.fee], ["4984.98", "15.02"])
        let lost = await failure { try await wallet.confirmTorWithdrawal(agreed, code: SecretBytes("123456")) }
        XCTAssertEqual(lost, .gone)
        XCTAssertEqual(host.params("host.exchange.tor_withdraw_confirm").count, 1, "a lost answer is not a reason to order again")
    }

    func testADepositWithoutItsFeeCannotBeAgreedTo() async throws {
        let review: [String: JSONValue] = ["kind": "deposit", "stage": "review", "draft_id": "d", "amount": "5", "fee": "0.02", "debit": "5.02"]
        let good = try await read(["operation": .object(review)])
        XCTAssertEqual(good.operation?.review?.fee, "0.02")
        XCTAssertTrue(good.can("confirm_deposit"))
        var odd = review
        odd["fee"] = nil
        let bad = try await read(["operation": .object(odd)])
        XCTAssertNil(bad.operation?.review)
        XCTAssertFalse(bad.can("confirm_deposit"))
    }

    func testAFeeThatIsNotToldIsNotTakenForNone() async throws {
        let silent = try await read([:])
        XCTAssertNil(silent.freeTrading)
        let free = try await read(["snapshot": ["zero_fee_trading": true]])
        XCTAssertEqual(free.freeTrading, true)
    }

    func testTheSecretsOfSigningInTravelAsSecretsDo() async throws {
        let host = FakeHost { _, _ in .result([:]) }
        let wallet = Wallet(host: await connected(host))
        try await wallet.signIn(name: SecretBytes("u"), password: SecretBytes("p\""), code: SecretBytes("123456"), remember: false)
        XCTAssertEqual(host.params("host.exchange.login"), [["remember": false, "username": "u", "password": "p\"", "totp": "123456"]])
        XCTAssertEqual(try Rules.number(typed: "1,50"), "1.50")
        XCTAssertThrowsError(try Rules.number(typed: "1e3"))
        XCTAssertTrue(Rules.isCode("123456"))
        XCTAssertFalse(Rules.isCode("12345"))
    }
}
