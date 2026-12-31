import XCTest
@testable import GrinSightKit

/// GlauxMail shows an address of this computer only where the owner chose a
/// route that has one, and saves only what was reviewed.
final class MailTests: XCTestCase {
    private static let key = String(repeating: "01", count: 32)
    private static let b32 = String(repeating: "a", count: 52) + ".b32.i2p"
    private static let invitation = "glaux4:" + String(repeating: "A", count: 40)

    private func contact(_ name: String) throws -> Contact {
        try XCTUnwrap(Contact(["key": .string(Self.key), "name": ["text": .string(name)], "raw_name": .string(name), "glaux": true]))
    }

    func testTheRouteOverI2PAloneSendsNoAddress() async throws {
        let host = FakeHost { _, _ in .result(["enabled": true, "route": "i2p", "i2p_state": "starting"]) }
        let wallet = Wallet(host: await connected(host))
        let mail = try await wallet.configureMail(true, route: .i2p, listen: "0.0.0.0:1234", advertise: "127.0.0.1:2345", besideTor: true)
        XCTAssertEqual(host.params("host.glaux.configure"), [["enabled": true, "route": "i2p", "listen": "", "advertise": ""]])
        XCTAssertFalse(mail.canInvite)
    }

    func testItStartsByItselfOnlyWhereNobodyHasChosen() async throws {
        let fresh = FakeHost { _, _ in .result(["enabled": false, "chosen": false]) }
        let started = await Wallet(host: await connected(fresh)).startMailOnce()
        XCTAssertTrue(started)
        XCTAssertEqual(fresh.params("host.glaux.configure"), [["enabled": true, "route": "i2p", "listen": "", "advertise": "", "first": true]])
        let off = FakeHost { _, _ in .result(["enabled": false, "chosen": true]) }
        let left = await Wallet(host: await connected(off)).startMailOnce()
        XCTAssertTrue(left)
        XCTAssertEqual(off.params("host.glaux.configure"), [])
    }

    func testAnInvitationForAnotherRouteIsNotGivenOut() async throws {
        let mixed = "glaux5:{\"invite\":{\"contact\":{\"i2p\":\"" + Self.b32 + "\",\"endpoint\":\"127.0.0.1:2000\"}}}"
        let host = FakeHost { _, _ in .result(["invite": .string(mixed), "expires": 1_900_000_000]) }
        let wallet = Wallet(host: await connected(host))
        do {
            _ = try await wallet.issueInvitation(days: 7, route: .i2p)
            XCTFail("it names an IP address")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("invitation")) }
        let issued = try await wallet.issueInvitation(days: 7, route: .auto)
        XCTAssertEqual(issued.destinations, "I2P · " + Self.b32 + "\nIP · 127.0.0.1:2000")
    }

    func testTheReviewedAddressesAreSaved() async throws {
        let answer: JSONValue = ["key": .string(Self.key), "check_code": "abcd-0123", "endpoint": "127.0.0.1:2000", "previous_endpoint": nil]
        let host = FakeHost { _, _ in .result(answer) }
        let wallet = Wallet(host: await connected(host))
        let review = try await wallet.review(invitation: " " + Self.invitation + "\n", of: try contact("Ada"))
        XCTAssertEqual(review.code, "abcd-0123")
        XCTAssertTrue(review.renews)
        try await wallet.save(review, name: "Ada")
        XCTAssertEqual(host.params("host.glaux.add"), [["invite": .string(Self.invitation), "expected_key": .string(Self.key), "name": "Ada", "endpoint": "127.0.0.1:2000"]])
    }

    func testAnUnsignedTextIsNotAskedAbout() async throws {
        let host = FakeHost { _, _ in .result([:]) }
        let wallet = Wallet(host: await connected(host))
        do {
            _ = try await wallet.review(invitation: "hello", of: nil)
            XCTFail("no invitation")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("unsigned")) }
        XCTAssertFalse(host.asked.contains("host.glaux.preview"))
    }
}

/// Troubles keep their history in the rules, so these run one after another
/// inside one test.
final class TroubleTests: XCTestCase {
    func testATroubleBeginsOnceAndEnds() async throws {
        Troubles.reset()
        defer { Troubles.reset() }
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        func look(_ phase: String) -> Wallet.Look {
            var look = Wallet.Look()
            look.answers = ["status": ["chain": ["configured": true, "phase": "ready"], "onion": ["configured": true]], "onion": ["phase": .string(phase)]]
            return look
        }
        func read(_ phase: String, after seconds: TimeInterval) throws -> (all: Troubles, began: [Troubles.Entry]) {
            try XCTUnwrap(Troubles.read(look(phase), connection: nil, history: true, contacts: true, messagesOff: false, now: now + seconds))
        }
        // written down at once, but the wallet mends it: the owner hears of it after five minutes
        let first = try read("failed", after: 0)
        XCTAssertNil(first.all.headline)
        XCTAssertEqual(first.all.active, 0)
        XCTAssertEqual(first.all.entries.first?.mending, true)
        XCTAssertEqual(first.began.map(\.kind), ["address_tor"])
        for seconds in stride(from: 30, to: 300, by: 30) {
            let still = try read("failed", after: TimeInterval(seconds))
            XCTAssertNil(still.all.headline, "after \(seconds) s")
            XCTAssertTrue(still.began.isEmpty)
        }
        let lasting = try read("failed", after: 300)
        XCTAssertEqual(lasting.all.headline, "address_tor")
        XCTAssertEqual(lasting.all.active, 1)
        XCTAssertTrue(lasting.began.isEmpty, "the same trouble")
        let over = try read("listening", after: 303)
        XCTAssertEqual(over.all.active, 0)
        XCTAssertEqual(over.all.report.first?.resolved, now + 303)
        Troubles.note(source: "Send", "No answer", now: now)
        Troubles.note(source: "Send", "No answer", now: now)
        XCTAssertEqual(Troubles.log().first?.count, 2)
    }

    func testPeersAreAskedForWithoutTheirAddresses() async throws {
        let host = FakeHost { _, _ in .result(["tor": false, "rows": [["address": "#1", "state": "rate", "down": 2048], ["address": "#2", "delay": 90]]]) }
        let peers = try await Wallet(host: await connected(host)).peers(.look, limits: Peers.Limits(), reveal: false, sort: .response, turned: false)
        XCTAssertEqual(peers.rows.map(\.address), ["#2", "#1"])
        XCTAssertTrue(peers.canReplace)
        XCTAssertEqual(host.params("paycore.chain.checkpoint_control"), [["request": ["action": "peers", "replace": false, "reveal": false, "min_kib": 32, "max_ms": 350]]])
    }
}
