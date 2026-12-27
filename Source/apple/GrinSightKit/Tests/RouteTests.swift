import XCTest
@testable import GrinSightKit

/// One route is changed at a time, bound to the connection on the screen, and
/// an answer about something else is not taken for a yes.
final class RouteTests: XCTestCase {
    private static func connection(_ more: [String: JSONValue] = [:]) -> JSONValue {
        let base: [String: JSONValue] = ["way": "tor", "revision": 7, "route_profile": 0, "asked": true, "sync_over_tor": false, "nostr_direct": false,
                                         "board_route": nil, "exchange_route": nil, "board_wants_direct": false, "exchange_wants_direct": true]
        return .object(base.merging(more) { _, new in new })
    }

    private func now() throws -> Connection { try XCTUnwrap(Connection(Self.connection())) }

    func testAServiceFollowsTheConnectionUntilItIsChosen() throws {
        let plain = try now()
        XCTAssertNil(plain.chosen(.exchange))
        XCTAssertEqual(plain.route(.exchange), .direct)
        XCTAssertEqual(plain.route(.board), .tor)
        let chosen = try XCTUnwrap(Connection(Self.connection(["exchange_route": "tor"])))
        XCTAssertEqual(chosen.chosen(.exchange), .tor)
        XCTAssertEqual(chosen.route(.exchange), .tor)
    }

    func testARouteIsChosenAgainstTheRevisionThatWasSeen() async throws {
        let answer = Self.connection(["exchange_route": "direct", "revision": 8])
        let host = FakeHost { _, _ in .result(answer) }
        let wallet = Wallet(host: await connected(host))
        let changed = try await wallet.choose(.exchange, .direct, from: try now())
        XCTAssertEqual(changed.revision, 8)
        XCTAssertEqual(host.params("host.connection"), [["action": "services", "confirmed": true, "expected_revision": 7, "exchange_route": "direct"]])
        do {
            _ = try await wallet.choose(.board, .off, from: try now())
            XCTFail("the answer says nothing of the board")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("connection")) }
    }

    func testWithoutTorNoServiceIsSentOverTor() async throws {
        let host = FakeHost { _, _ in .result([:]) }
        let wallet = Wallet(host: await connected(host))
        let direct = try XCTUnwrap(Connection(Self.connection(["way": "direct"])))
        do {
            _ = try await wallet.choose(.board, .tor, from: direct)
            XCTFail("there is no Tor to go through")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("connection")) }
        XCTAssertEqual(host.asked.filter { $0 == "host.connection" }.count, 0)
    }

    func testRelaysAreInForceOnlyWhenTheWalletNamesTheSameOnes() async throws {
        let base: JSONValue = ["relay": "wss://a.example", "chat_relay": ""]
        let relays = Relays(["payments": ["wss://a.example"], "chats": [], "base": base])
        let good = FakeHost { _, _ in .result(["available": true, "configured": true, "route_settings": base]) }
        try await Wallet(host: await connected(good)).apply(messages: true, relays)
        XCTAssertEqual(good.params("host.nostr"), [["enabled": true, "route_settings": base]])
        let other = FakeHost { _, _ in .result(["available": true, "configured": true, "route_settings": ["relay": "wss://b.example"]]) }
        let wallet = Wallet(host: await connected(other))
        do {
            try await wallet.apply(messages: true, relays)
            XCTFail("other relays are in force")
        } catch { XCTAssertEqual(error as? RuleError, RuleError("relays_not_applied")) }
    }
}
