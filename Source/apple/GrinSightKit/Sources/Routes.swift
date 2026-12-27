import Foundation

/// A part of the wallet with a route of its own.
public enum Service: String, Sendable, CaseIterable {
    case board = "board_route"
    case exchange = "exchange_route"
}

public enum ServiceRoute: String, Sendable, CaseIterable { case off, tor, direct }

extension Connection {
    /// What the owner chose for one service; `nil` while it follows the
    /// connection as a whole.
    public func chosen(_ service: Service) -> ServiceRoute? { raw[service.rawValue].string.flatMap(ServiceRoute.init) }

    /// Where a service goes that is switched on.
    public func route(_ service: Service) -> ServiceRoute {
        if let chosen = chosen(service), chosen != .off { return chosen }
        return raw[service == .board ? "board_wants_direct" : "exchange_wants_direct"].isTrue ? .direct : .tor
    }

    fileprivate func follows(_ earlier: Connection) -> Bool {
        guard let before = earlier.revision, let revision else { return false }
        return way == earlier.way && revision == before + 1
    }
}

/// The servers messages go through. The rest of this file of settings is kept
/// as the other window wrote it.
public struct Relays: Sendable, Equatable {
    public let payments: [String]
    public let chats: [String]
    /// What was read; a change is refused when the file is another one by then.
    let base: JSONValue
    /// The file is there and cannot be read.
    public let unreadable: Bool
    /// Switched off for a while; each comes back to the roles it had.
    public let off: [Off]

    public struct Off: Sendable, Equatable {
        public let url: String
        public let payments: Bool
        public let chats: Bool
    }

    init(_ read: JSONValue) {
        payments = read["payments"].array.compactMap(\.string)
        chats = read["chats"].array.compactMap(\.string)
        base = read["base"]
        unreadable = read["unreadable"].isTrue
        off = read["off"].array.compactMap { row in row["url"].filled.map { Off(url: $0, payments: row["pay"].isTrue, chats: row["chat"].isTrue) } }
    }
}

extension Place {
    public func relays() throws -> Relays { Relays(try Rules.call("network.relays", ["first": .string(first)])) }

    /// Saves the lists; the wallet process has to be told of them after that.
    public func save(_ relays: Relays, payments: String, chats: String) throws -> Relays {
        Relays(try Rules.call("network.save_relays", ["first": .string(first), "base": relays.base, "payments": .string(payments), "chats": .string(chats)]))
    }

    /// One relay out of both lists, or back into them.
    public func turn(_ relay: String, on: Bool, in relays: Relays) throws -> Relays {
        Relays(try Rules.call("network.switch_relay", ["first": .string(first), "base": relays.base, "url": .string(relay), "on": .bool(on)]))
    }

    /// The owner's own nodes, one address a line.
    public func nodes() throws -> String { try Rules.call("network.nodes", ["first": .string(first)]).string ?? "" }

    public func save(nodes: String, profile: String) throws -> String {
        try Rules.call("network.save_nodes", ["first": .string(first), "profile": .string(profile), "text": .string(nodes)]).string ?? ""
    }
}

/// Each of these changes one route, bound to the connection that was on the
/// screen. What the wallet answers is compared with what was asked.
extension Wallet {
    public func choose(_ service: Service, _ route: ServiceRoute, from current: Connection) async throws -> Connection {
        guard let revision = current.revision, !current.isPending, !(route == .tor && current.isDirect) else { throw RuleError("connection") }
        let answer = try await host.call("host.connection", [
            "action": "services", "confirmed": true, "expected_revision": .unsigned(revision), service.rawValue: .string(route.rawValue),
        ], wait: .slow)
        guard let now = Connection(answer), now.chosen(service) == route, now.follows(current) else { throw RuleError("connection") }
        return now
    }

    /// Messages and the payments of contacts: over Tor, or past it.
    public func chooseMessages(direct: Bool, from current: Connection) async throws -> Connection {
        guard let revision = current.revision, !current.isPending, !current.isDirect else { throw RuleError("connection") }
        let answer = try await host.call("host.connection", ["action": "nostr_route", "nostr_direct": .bool(direct), "confirmed": true, "expected_revision": .unsigned(revision)], wait: .slow)
        guard let now = Connection(answer), !now.isDirect, now.nostrDirect == direct else { throw RuleError("connection") }
        return now
    }

    /// Blocks: over Tor, or past it.
    public func chooseBlocks(overTor: Bool, from current: Connection) async throws -> Connection {
        guard let revision = current.revision, !current.isPending, !current.isDirect else { throw RuleError("connection") }
        let answer = try await host.call("host.connection", ["action": "sync_over_tor", "enabled": .bool(overTor), "confirmed": true, "expected_revision": .unsigned(revision)], wait: .slow)
        guard let now = Connection(answer), !now.isDirect, now.syncOverTor == overTor else { throw RuleError("connection") }
        return now
    }

    /// Turns a service on or off by the way its route is kept: with the
    /// connection when it was chosen there once, by its own switch otherwise.
    /// Gives the changed connection, if there is one.
    public func turn(_ service: Service, on: Bool, direct: Bool, from current: Connection?) async throws -> Connection? {
        if let current, current.chosen(service) != nil { return try await choose(service, on ? (direct ? .direct : .tor) : .off, from: current) }
        switch service {
        case .board: try await enableBoard(on, direct: direct)
        case .exchange: try await enableExchange(on, direct: direct)
        }
        return nil
    }

    /// Tells the wallet process of the saved lists, and whether messages go at
    /// all. An answer about other lists is not taken for a yes.
    public func apply(messages on: Bool, _ relays: Relays) async throws {
        let answer = try await host.call("host.nostr", ["enabled": .bool(on), "route_settings": relays.base], wait: .slow)
        let there = answer["available"].bool
        guard there != nil, answer["configured"].isTrue == (on && there == true), !on || there == false || answer["route_settings"] == relays.base else { throw RuleError("relays_not_applied") }
    }
}
