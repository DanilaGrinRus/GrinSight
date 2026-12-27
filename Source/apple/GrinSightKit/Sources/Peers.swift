import Foundation

/// The nodes the wallet is connected to.
public struct Peers: Sendable, Equatable {
    public struct Row: Sendable, Equatable, Identifiable {
        /// A number while addresses are hidden.
        public let address: String
        /// `ip`, `tor`, `onion`.
        public let way: String
        /// KiB a second.
        public let down: String
        public let up: String
        /// Milliseconds.
        public let delay: UInt64?
        public let height: UInt64?
        /// Seconds.
        public let age: UInt64
        /// `bulk`, `headers`, `sync`, or anything else for the tip.
        public let role: String
        /// `rate` and `delay` are too slow; `sampling`, `active`.
        public let state: String
        public var id: String { address }
    }

    public enum Column: UInt64, Sendable, CaseIterable { case address, download, upload, response, height, uptime }

    public let overTor: Bool?
    public let rows: [Row]
    public let down: String
    public let up: String
    /// A slow node is there that can be replaced.
    public let canReplace: Bool
    public let requested: UInt64
    public let pending: UInt64
    public let done: UInt64
    public let onions: UInt64
    public let onionLive: UInt64
    public let onionRejected: UInt64

    init(_ read: JSONValue) {
        overTor = read["tor"].bool
        rows = read["rows"].array.map { row in
            Row(address: row["address"].string ?? "", way: row["way"].string ?? "ip", down: row["down"].string ?? "", up: row["up"].string ?? "", delay: row["delay"].uint,
                height: row["height"].uint, age: row["age"].uint ?? 0, role: row["role"].string ?? "", state: row["state"].string ?? "")
        }
        down = read["down"].string ?? ""
        up = read["up"].string ?? ""
        canReplace = read["can_replace"].isTrue
        requested = read["requested"].uint ?? 0
        pending = read["pending"].uint ?? 0
        done = read["done"].uint ?? 0
        onions = read["onions"].uint ?? 0
        onionLive = read["onion_live"].uint ?? 0
        onionRejected = read["onion_rejected"].uint ?? 0
    }

    /// From when a node counts as slow.
    public struct Limits: Sendable, Equatable {
        /// KiB a second.
        public var rate: Int64 = 32
        /// Milliseconds.
        public var delay: Int64 = 350
        public init() {}
    }

    public enum Request: Sendable, Equatable {
        case look
        /// Looks for others in place of the slow ones.
        case replace
        /// Uses these limits from now on.
        case limits
        /// Nodes inside Tor for this session, one address a line.
        case onions(String)
    }
}

extension Wallet {
    /// `reveal`: with the addresses, which the owner asked to see.
    public func peers(_ request: Peers.Request, limits: Peers.Limits, reveal: Bool, sort: Peers.Column, turned: Bool) async throws -> Peers {
        var asked: [String: JSONValue] = ["action": "peers", "replace": .bool(request == .replace), "reveal": .bool(reveal), "min_kib": .integer(limits.rate), "max_ms": .integer(limits.delay)]
        if request == .limits { asked["apply_limits"] = true }
        if case .onions(let list) = request { asked["onions"] = .string(list) }
        let data = try await host.call("paycore.chain.checkpoint_control", ["request": .object(asked)])
        return Peers(try Rules.call("peers.view", ["data": data, "sort": .unsigned(sort.rawValue + (turned ? 6 : 0))]))
    }
}
