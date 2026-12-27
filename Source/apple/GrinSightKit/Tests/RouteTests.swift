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

    func testAServiceIsAllowedDirectlyOnceItAsks() async throws {
        let host = FakeHost { method, _ in
            switch method {
            case "host.board.status": return .result(["available": true, "enabled": true, "phase": "consent", "route": "direct", "direct_allowed": false])
            case "host.exchange.status": return .result(["available": true, "enabled": true, "route": "tor", "reason": ""])
            default: return .result([:])
            }
        }
        let wallet = Wallet(host: await connected(host))
        let left = await wallet.allowServicesDirectly(Wallet.Wishes()) { true }
        XCTAssertEqual([left.board, left.exchange], [false, true], "the exchange has not left its old route yet")
        XCTAssertEqual(host.params("host.board.configure"), [["direct_allowed": true, "confirmed": true]])
        XCTAssertFalse(host.asked.contains("host.exchange.configure"))
        let off = FakeHost { _, _ in .result(["available": true, "enabled": false, "phase": "consent", "reason": "exchange_direct_consent"]) }
        let none = await Wallet(host: await connected(off)).allowServicesDirectly(Wallet.Wishes()) { true }
        XCTAssertTrue(none.isEmpty)
        XCTAssertFalse(off.asked.contains { $0.hasSuffix("configure") }, "what is off stays off")
        let refused = FakeHost { method, _ in method.hasSuffix("configure") ? .refusal("busy") : .result(["enabled": true, "phase": "consent", "reason": "exchange_direct_consent"]) }
        let kept = await Wallet(host: await connected(refused)).allowServicesDirectly(Wallet.Wishes()) { true }
        XCTAssertEqual(kept, Wallet.Wishes(), "asked again in the next round")
        let late = FakeHost { _, _ in .result(["enabled": true, "phase": "ready", "reason": "exchange_direct_consent"]) }
        _ = await Wallet(host: await connected(late)).allowServicesDirectly(Wallet.Wishes()) { false }
        XCTAssertFalse(late.asked.contains("host.exchange.configure"), "turned off meanwhile")
    }

    func testAnOlderRecordNeverReplacesANewerOne() throws {
        let old = try now()
        let new = try XCTUnwrap(Connection(Self.connection(["revision": 8, "way": "direct"])))
        XCTAssertEqual(Connection.latest(new, old), new)
        XCTAssertEqual(Connection.latest(old, new), new)
        XCTAssertEqual(Connection.latest(old, nil), old)
        XCTAssertEqual(Connection.latest(nil, old), old)
    }

    func testBareTorStartsOnlyForWhoNeedsNoBridges() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("grinsight-test-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let profile = folder.appendingPathComponent("profile-2").path
        var options = TorCheck.Options()
        XCTAssertTrue(TorCheck.startsPlain(options, profile: profile))
        options.blocked = true
        XCTAssertFalse(TorCheck.startsPlain(options, profile: profile))
        options.blocked = false
        options.ways.remove(.tor)
        XCTAssertFalse(TorCheck.startsPlain(options, profile: profile))
        options.ways.insert(.tor)
        try Data("obfs4 192.0.2.7:443 0123456789ABCDEF0123456789ABCDEF01234567 cert=a iat-mode=0\n".utf8).write(to: folder.appendingPathComponent("tor-bridges.txt"))
        XCTAssertFalse(TorCheck.startsPlain(options, profile: profile), "bridges saved by another wallet of this folder")
    }
}
