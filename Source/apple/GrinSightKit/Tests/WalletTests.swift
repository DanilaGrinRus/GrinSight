import XCTest
@testable import GrinSightKit

/// What the window does with money when an answer is lost, refused or odd.
final class WalletTests: XCTestCase {
    private static let op = "00112233445566778899aabbccddeeff"
    private static let quote: JSONValue = ["entered": "1500000000", "amount": "1500000000", "fee": "23000000", "debit": "1523000000"]

    private func form() throws -> Wallet.SendForm {
        Wallet.SendForm(amount: try Rules.amount(typed: "1,5"), includesFee: false, lowerToFit: true, recipient: .byHand(nil))
    }

    private func submit(_ prepare: FakeHost.Answer) async throws -> (Wallet.Submission, FakeHost) {
        let host = FakeHost { method, _ in
            switch method {
            case "paycore.send.quote": return .result(Self.quote)
            case "paycore.send.intent": return .result(["intent_id": .string(Self.op)])
            case "paycore.send.prepare": return prepare
            case "paycore.slate.read": return .result(["stage": "S1", "slate_id": "s"])
            default: return .refusal("unexpected")
            }
        }
        let wallet = Wallet(host: await connected(host))
        let form = try self.form()
        let price = try await wallet.price(form)
        XCTAssertEqual(price.debitText, "1.523")
        return (await wallet.submit(form, price: price), host)
    }

    func testAPaymentIsHeldToTheNumbersThatWereShown() async throws {
        let (made, host) = try await submit(.result(["op": .string(Self.op), "slate": "TEXT"]))
        guard case .prepared(let op, let slate, let id, let tor) = made else { return XCTFail("\(made)") }
        XCTAssertEqual([op, slate, id], [Self.op, "TEXT", "s"])
        XCTAssertNil(tor)
        let params = try XCTUnwrap(host.params("paycore.send.prepare").first)
        XCTAssertEqual(params["expected_amount"], "1500000000")
        XCTAssertEqual(params["expected_fee"], "23000000")
        XCTAssertEqual(params["amount"], "1500000000", "money goes as a text of digits")
        XCTAssertEqual(params["intent_id"].string, Self.op)
        XCTAssertTrue(params["proof_to"].isNull)
    }

    func testALostAnswerIsUnknownAndNothingIsRepeatedOrCancelled() async throws {
        for lost in [FakeHost.Answer.end, .refusal("storage"), .refusal("codec"), .refusal("a_name_of_tomorrow"),
                     .result(["op": "another", "slate": "TEXT"]), .result(["op": .string(Self.op)])] {
            let (made, host) = try await submit(lost)
            guard case .unknown = made else { return XCTFail("\(lost): \(made)") }
            XCTAssertEqual(host.asked.filter { $0 == "paycore.send.prepare" }.count, 1)
            XCTAssertFalse(host.asked.contains("paycore.send.cancel"))
        }
    }

    func testOnlyACertainRefusalAllowsAnotherTry() async throws {
        let (made, _) = try await submit(.refusal("insufficient_funds"))
        guard case .refused(let why) = made else { return XCTFail("\(made)") }
        XCTAssertEqual(why.name, "insufficient_funds")
        XCTAssertFalse(Rules.nothingWasPrepared(.timeout) || Rules.nothingWasPrepared(.gone))
        let (again, _) = try await submit(.result(["op": .string(Self.op), "slate": "TEXT", "replayed": true]))
        guard case .recovered(let op) = again else { return XCTFail("\(again)") }
        XCTAssertEqual(op, Self.op)
    }

    private func confirm(_ answer: FakeHost.Answer) async -> (Wallet.Confirmation, [String]) {
        let host = FakeHost { method, _ in method == "paycore.send.finalize_held" ? answer : .result(["outcome": "accepted"]) }
        let wallet = Wallet(host: await connected(host))
        return (await wallet.confirm(op: Self.op), host.asked)
    }

    func testAConfirmationIsGivenOnce() async {
        let once = ["paycore.send.finalize_held"]
        var (said, asked) = await confirm(.result([:]))
        XCTAssertEqual(said, .done)
        XCTAssertEqual(asked, once + ["paycore.send.broadcast"])
        (said, asked) = await confirm(.end)
        XCTAssertEqual(said, .unknown)
        XCTAssertEqual(asked, once, "neither repeated nor handed over")
        (said, asked) = await confirm(.refusal("unknown_outcome"))
        XCTAssertEqual(said, .unknown)
        (said, asked) = await confirm(.refusal("refused", reason: "the selected chain changed"))
        XCTAssertEqual(said, .waits)
        XCTAssertEqual(asked, once)
        (said, _) = await confirm(.refusal("conflict"))
        // a wallet that names no reason leaves the words of the answer itself
        XCTAssertEqual(said, .refused(.refused(name: "conflict", code: -32011, reason: "refused")))
    }

    func testAnInvoiceIsPaidWithinWhatWasShown() async throws {
        let host = FakeHost { method, _ in
            switch method {
            case "paycore.invoice.review": return .result(["amount": "2000000000", "fee": "23000000", "ttl_cutoff_height": 0, "paid_op": nil])
            case "paycore.invoice.pay": return .silence
            default: return .refusal("unexpected")
            }
        }
        let wallet = Wallet(host: await connected(host))
        let bill = try await wallet.reviewBill("BEGINSLATEPACK. a ENDSLATEPACK.", isRequest: false)
        XCTAssertEqual([bill.amountText, bill.feeText, bill.totalText], ["2.00", "0.023", "2.023"])
        XCTAssertNil(bill.recordedOp)
        let paying = Task { await wallet.pay(bill) }
        while host.params("paycore.invoice.pay").isEmpty { await Task.yield() }
        XCTAssertEqual(host.params("paycore.invoice.pay").first?["max_amount"], "2000000000")
        XCTAssertEqual(host.params("paycore.invoice.pay").first?["max_fee"], "23000000")
        await wallet.host.close()
        let said = await paying.value
        XCTAssertEqual(said, .unknown)
    }

    func testAHistoryIsReadWholeOrNotAtAll() async throws {
        let page: @Sendable (String, JSONValue) -> JSONValue = { op, next in
            ["sends": [["op": .string(op), "state": "confirmed", "amount": "1", "fee": "0", "kernel_height": 5, "slate_id": .string(op)]],
             "incoming": [], "found": [], "tip_height": 9, "k_conf": 1, "next_cursor": next]
        }
        let good = FakeHost { _, params in .result(params["cursor"].isNull ? page("a", "c") : page("b", nil)) }
        let wallet = Wallet(host: await connected(good))
        let history = try await wallet.history(contacts: [], torFailed: [], catchingUp: false, hidden: 0, now: Date())
        XCTAssertEqual(Set(history.payments.compactMap(\.op)), ["a", "b"])
        for bad in [page("a", "c"), ["sends": [], "next_cursor": nil], ["sends": [], "incoming": [], "found": [], "next_cursor": 5]] {
            let host = FakeHost { _, _ in .result(bad) }
            let wallet = Wallet(host: await connected(host))
            _ = await failure { try await wallet.history(contacts: [], torFailed: [], catchingUp: false, hidden: 0, now: Date()) }
        }
    }

    func testTheRouteIsBoundToWhatWasShown() async throws {
        let host = FakeHost { _, _ in .result(["way": "direct", "revision": 2, "asked": true]) }
        let wallet = Wallet(host: await connected(host))
        let pending = try XCTUnwrap(Connection(["way": "pending", "revision": 1]))
        let now = try await wallet.choose(.direct, from: pending)
        XCTAssertTrue(now.isDirect)
        let params = try XCTUnwrap(host.params("host.connection").first)
        XCTAssertEqual(params["expected_revision"].uint, 1)
        XCTAssertEqual(params["consent"], true)
    }

    func testAPaymentCutShortIsCancelledBeforeAnotherTakesItsPlace() async throws {
        let cases: [(FakeHost.Answer, Int)] = [(.result([:]), 1), (.refusal("refused"), 0), (.end, 0)]
        for (cancelled, prepares) in cases {
            let host = FakeHost { method, params in
                switch method {
                // the reserve of the old payment counts only when that payment is named
                case "paycore.send.quote": return params["expired_contact_op"] == "old" ? .result(Self.quote) : .refusal("insufficient_funds")
                case "paycore.send.intent": return .result(["intent_id": .string(Self.op)])
                case "paycore.wallet.chain_status": return .result(["state": "at_tip", "signing_wait": nil])
                case "paycore.send.cancel": return cancelled
                default: return .refusal("insufficient_funds")
                }
            }
            let wallet = Wallet(host: await connected(host))
            let form = try self.form()
            let plain = await failure { try await wallet.price(form) }
            XCTAssertEqual(plain?.name, "insufficient_funds")
            let price = try await wallet.price(form, replacing: "old")
            let made = await wallet.submit(form, price: price, replacing: "old")
            XCTAssertTrue(host.params("paycore.send.prepare").allSatisfy { $0["expired_contact_op"].isNull })
            XCTAssertEqual(host.asked.filter { $0 == "paycore.send.prepare" }.count, prepares)
            XCTAssertEqual(host.params("paycore.send.cancel"), [["op": "old"]])
            switch made {
            case .refusedAfterCancel: XCTAssertEqual(prepares, 1)
            case .refused: XCTAssertEqual(prepares, 0)
            default: XCTFail("\(made)")
            }
        }
    }

    func testTheOldPaymentStandsWhileTheNewOneCannotBeMade() async throws {
        let form = Wallet.SendForm(amount: try Rules.amount(typed: "1,5"), includesFee: false, lowerToFit: true, recipient: .contact(try person("1", "grin1a", left: false)))
        let cases: [(JSONValue, JSONValue, String)] = [
            (["state": "unknown"], [:], "refused"),
            (["state": "behind", "signing_wait": "preliminary"], [:], "refused"),
            (["state": "at_tip"], ["transport": ["configured": true, "phase": "starting"]], "transport_starting"),
        ]
        for (chain, status, why) in cases {
            let host = FakeHost { method, _ in
                switch method {
                case "paycore.send.quote": return .result(Self.quote)
                case "paycore.send.intent": return .result(["intent_id": .string(Self.op)])
                case "paycore.wallet.chain_status": return .result(chain)
                case "host.status": return .result(status)
                default: return .refusal("unexpected")
                }
            }
            let wallet = Wallet(host: await connected(host))
            let price = try await wallet.price(form, replacing: "old")
            guard case .refused(let error) = await wallet.submit(form, price: price, replacing: "old") else { return XCTFail(why) }
            XCTAssertEqual(error.name, why)
            XCTAssertFalse(host.asked.contains("paycore.send.cancel"), why)
        }
    }

    private func person(_ key: String, _ address: String, left: Bool) throws -> Contact {
        try XCTUnwrap(Contact(["key": .string(key), "name": ["text": "Ada"], "raw_name": "Ada", "npub": "npub1", "active": true,
                               "address": ["full": .string(address), "short": "x", "groups": []], "left_address": .bool(left)]))
    }

    func testAnAddressItsOwnerLeftIsNotPaid() throws {
        let address = try XCTUnwrap(Rules.Address(["full": "grin1a", "short": "x", "groups": []]))
        let gone = try person("1", "grin1a", left: true)
        let elsewhere = try person("2", "grin1b", left: false)
        let still = try person("3", "grin1a", left: false)
        XCTAssertTrue(Contact.onlyLeft(address, in: [gone, elsewhere]))
        XCTAssertFalse(Contact.onlyLeft(address, in: [gone, still]), "somebody still has it")
        XCTAssertFalse(Contact.onlyLeft(address, in: []))
    }

    func testTheWalletIsToldAgainWhatItKeepsOnlyWhileOpen() async throws {
        let host = FakeHost { _, _ in .result([:]) }
        let wallet = Wallet(host: await connected(host))
        let other = History([:], raw: ["k_conf": 10, "gather": false])
        let told = await wallet.keep(confirmations: 3, gather: true, by: other)
        XCTAssertTrue(told)
        XCTAssertEqual(host.asked, ["paycore.settings.confirmations", "paycore.settings.gather"])
        let same = await wallet.keep(confirmations: 3, gather: true, by: History([:], raw: ["k_conf": 3, "gather": true]))
        let none = await wallet.keep(confirmations: nil, gather: false, by: other)
        XCTAssertFalse(same)
        XCTAssertFalse(none)
        XCTAssertEqual(host.asked.count, 2)
        let deaf = Wallet(host: await connected(FakeHost { _, _ in .refusal("busy") }))
        let refused = await deaf.keep(confirmations: 3, gather: false, by: other)
        XCTAssertFalse(refused, "asked again in the next round")
    }

    func testAStateThatComesLateDoesNotFailTheUnlocking() async throws {
        let refusals = Counter(2)
        let host = FakeHost { method, _ in
            guard method == "host.status" else { return .result([:]) }
            return refusals.take() ? .refusal("busy") : .result(["profile": "unlocked"])
        }
        let wallet = Wallet(host: await connected(host))
        let status = try await wallet.unlock(password: SecretBytes("p"))
        XCTAssertEqual(status.profile, "unlocked")
        XCTAssertEqual(host.asked.filter { $0 == "host.unlock" }.count, 1, "the password is given once")
        XCTAssertEqual(host.asked.filter { $0 == "host.status" }.count, 3)
    }

    func testAWordOfTheListIsOffered() {
        XCTAssertEqual(WordList.all.count, 2048)
        XCTAssertEqual(WordList.complete("zoo abando"), ["abandon"])
        XCTAssertEqual(WordList.complete("Act"), ["act", "action", "actor", "actress"])
        XCTAssertEqual(WordList.complete("abandon "), [])
        XCTAssertEqual(WordList.complete(""), [])
        XCTAssertEqual(WordList.take("abandon", into: "zoo  Aban"), "zoo  abandon ")
    }

    func testOnlyARouteTheWalletNamesAsCheckedIsTaken() async throws {
        let read: JSONValue = ["phase": "found", "way": "obfs4", "answered": 1, "total": 2, "apply": "now",
                               "params": ["action": "tor", "way": "obfs4", "bridges": "x", "verified_relays": ["a"]]]
        guard case .found(let found) = TorCheck.state(read) else { return XCTFail("not found") }
        XCTAssertEqual(found.apply, .now)
        let good: [String: JSONValue] = ["way": "obfs4", "bridges": "x", "checked": 5, "verified_relays": ["a"]]
        let cases: [(String, JSONValue)] = [("", .null), ("way", "tor"), ("bridges", "y"), ("checked", .null), ("verified_relays", ["b"])]
        for (key, value) in cases {
            var answer = good
            if !key.isEmpty { answer[key] = value }
            let said = answer
            let host = FakeHost { _, _ in .result(.object(said)) }
            let wallet = Wallet(host: await connected(host))
            let taken = try? await wallet.apply(found, profile: "/nonexistent/profile")
            XCTAssertEqual(taken != nil, key.isEmpty, key)
        }
        XCTAssertEqual(TorCheck.state(["phase": "a_phase_of_tomorrow"]), .none)
        XCTAssertEqual(TorCheck.state(["phase": "failed", "why": "no_reply"]), .failed("no_reply"))
    }
}
